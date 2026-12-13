//! Parallel two-day role trials inspired by the Akashi C013 solver from
//! Kyopronitac/procon37-public (see AKASHI-SURVEY.md, section 4).
//! The race uses HEXUDON's day solver, strict simulator and contest scoring.

use std::cmp::Reverse;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{BitMask256, GridInfo};
use crate::polish::{simulate_prob_trace, AkashiTerminal};
use crate::seeder::{seed_day_fast, TacticalStyle};
use crate::sim::{simulate_day_trace, SimTraceResult, TrafficTracker};
use crate::solver::{road_forecast, solve_day_matheuristic, MatheuristicOptions, SolverProblem};
use crate::wire::MatchConfig;

use super::{allocate_fleet_roles_online, role_code, roles_vec_from_tankers, RoleTrialDay};

const RETURN_RESERVE: Duration = Duration::from_millis(25);
const REPLAY_RESERVE: Duration = Duration::from_millis(50);
const MIN_SEARCH: Duration = Duration::from_millis(8);
const SEEDS: [u64; 2] = [2026, 0x6A09_E667_F3BC_C909];
const FUEL_HORIZON_EMPTY_PENALTY: i64 = 100_000_000;
const FUEL_HORIZON_SHORTFALL_WEIGHT: i64 = 160_000;

/// Daily-chain value in quarter chains: 4 * day1 daily + 3 * day2 daily.
fn daily_value(trial: &Trial) -> i64 {
    4 * i64::from(trial.day1.daily) + trial.day2.as_ref().map_or(0, |d| 3 * i64::from(d.daily))
}

/// Keep the baseline unless another vector's day-1 daily + 0.75 * day-2 daily
/// beats it by at least one chain. Race scores within a chain are noise
/// (race1: picks flipped between runs on 4-agent maps).
fn margin_winner(trials: &[Option<&Trial>]) -> usize {
    let Some(base) = trials.first().copied().flatten() else {
        return winning_candidate(trials.iter().map(|t| t.map(|t| t.score)));
    };
    let best = trials
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            t.map(|t| ((!t.fuel_horizon.infeasible, daily_value(t), t.score), Reverse(i)))
        })
        .max()
        .map_or(0, |(_, Reverse(i))| i);
    if base.fuel_horizon.infeasible && trials[best].is_some_and(|t| !t.fuel_horizon.infeasible) {
        return best;
    }
    let best_value = trials[best].map_or(i64::MIN, daily_value);
    if best_value - daily_value(base) >= 4 { best } else { 0 }
}

pub(super) fn select(
    cfg: &MatchConfig,
    deadline: Instant,
    num_threads: usize,
    allocate_baseline: impl FnOnce(&MatchConfig, Instant) -> Vec<i32> + Send + 'static,
) -> Vec<i32> {
    let started = Instant::now();
    let collect_until = deadline.checked_sub(RETURN_RESERVE).unwrap_or(deadline);
    let baseline_until =
        (started + deadline.saturating_duration_since(started) / 10).min(collect_until);
    let baseline = bounded_baseline(cfg, baseline_until, num_threads, allocate_baseline);

    // Candidate order is also the tie order, even when the baseline is a singleton.
    let mut candidates = vec![baseline];
    for tanker in 0..cfg.num_agents {
        let roles = roles_vec_from_tankers(cfg.num_agents, &[tanker]);
        if roles != candidates[0] {
            candidates.push(roles);
        }
    }
    let candidates = Arc::new(candidates);
    let mut results: Vec<(Option<Trial>, Duration)> = (0..candidates.len())
        .map(|_| (None, Duration::ZERO))
        .collect();

    let race_started = Instant::now();
    if cfg.num_agents > 0
        && !cfg.day_steps.is_empty()
        && collect_until.saturating_duration_since(race_started) >= REPLAY_RESERVE + MIN_SEARCH
    {
        let (send, recv) = mpsc::channel();
        let jobs = Arc::clone(&candidates);
        let cfg = cfg.clone();
        // The coordinator owns its inputs. If any solver tail overruns, the caller
        // can still return at the cutoff while the scoped workers finish unwinding.
        let _ = thread::Builder::new().spawn(move || {
            run_waves(&cfg, &jobs, num_threads.max(1), collect_until, send);
        });
        while let Ok((index, trial, elapsed)) =
            recv.recv_timeout(collect_until.saturating_duration_since(Instant::now()))
        {
            if Instant::now() >= collect_until {
                break;
            }
            let (best, wall) = &mut results[index];
            *wall = (*wall).max(elapsed);
            if let Some(trial) = trial {
                if best
                    .as_ref()
                    .is_none_or(|incumbent| trial.score > incumbent.score)
                {
                    *best = Some(trial);
                }
            }
        }
    }

    let trial_refs: Vec<Option<&Trial>> = results.iter().map(|(t, _)| t.as_ref()).collect();
    let winner = margin_winner(&trial_refs);
    let race_elapsed = race_started.elapsed();
    for (roles, (trial, elapsed)) in candidates.iter().zip(&results) {
        let (day1, day2, score) = trial.as_ref().map_or_else(
            || ("-".into(), "-".into(), "na".into()),
            |trial| {
                (
                    trial.day1.log_value(),
                    trial
                        .day2
                        .as_ref()
                        .map_or_else(|| "-".into(), RoleTrialDay::log_value),
                    format!("{:.2}", trial.score as f64 / 4.0),
                )
            },
        );
        let elapsed = if elapsed.is_zero() {
            race_elapsed
        } else {
            *elapsed
        };
        let fh_tag = trial
            .as_ref()
            .filter(|t| t.fuel_horizon.penalty > 0 || t.fuel_horizon.infeasible)
            .map_or_else(String::new, |t| {
                format!(
                    " fh_empty={} fh_sf={} fh_minf={} fh_pen={:.2}",
                    t.fuel_horizon.pre_last_empty_patrols,
                    t.fuel_horizon.total_shortfall,
                    t.fuel_horizon.min_pre_last_fuel,
                    t.fuel_horizon.penalty as f64 / 4.0,
                )
            });
        eprintln!(
            "[role-race] cand={} day1={day1} day2={day2} score={score} ms={}{fh_tag}",
            role_code(roles),
            elapsed.as_millis()
        );
    }
    let roles = candidates[winner].clone();
    eprintln!(
        "[role-race] chosen={} ms={}",
        role_code(&roles),
        started.elapsed().as_millis()
    );
    roles
}

fn bounded_baseline(
    cfg: &MatchConfig,
    until: Instant,
    num_threads: usize,
    allocate: impl FnOnce(&MatchConfig, Instant) -> Vec<i32> + Send + 'static,
) -> Vec<i32> {
    if let Some(solve_until) = until
        .checked_sub(Duration::from_millis(10))
        .filter(|&stop| stop > Instant::now())
    {
        let (send, recv) = mpsc::channel();
        let cfg = cfg.clone();
        let _ = thread::Builder::new().spawn(move || {
            let roles = allocate(&cfg, solve_until);
            if Instant::now() < until {
                let _ = send.send(roles);
            }
        });
        if let Ok(roles) = recv.recv_timeout(until.saturating_duration_since(Instant::now())) {
            return roles;
        }
    }
    allocate_fleet_roles_online(cfg, Instant::now(), num_threads, true)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FuelHorizonReport {
    pre_last_empty_patrols: i32,
    total_shortfall: i64,
    min_pre_last_fuel: i32,
    penalty: i64,
    infeasible: bool,
}

fn fuel_horizon_penalty(
    pre_last_empty_patrols: i32,
    total_shortfall: i64,
    np: usize,
) -> (i64, bool) {
    let infeasible = pre_last_empty_patrols > 0
        || total_shortfall >= (np as i64).saturating_mul(25);
    let penalty = i64::from(pre_last_empty_patrols)
        .saturating_mul(FUEL_HORIZON_EMPTY_PENALTY)
        .saturating_add(total_shortfall.saturating_mul(FUEL_HORIZON_SHORTFALL_WEIGHT));
    (penalty, infeasible)
}

fn project_no_tanker_fuel_horizon(
    day_steps: &[i32],
    fuel_limit: i32,
    day2_end_fuels: &[i32],
) -> FuelHorizonReport {
    let np = day2_end_fuels.len();
    if day_steps.len() < 3 || fuel_limit <= 0 || np == 0 {
        return FuelHorizonReport::default();
    }
    let obs_steps =
        (i64::from(day_steps[0].max(0)) + i64::from(day_steps[1].max(0))).max(1) as f64;
    let burns: Vec<f64> = day2_end_fuels
        .iter()
        .map(|&ef| (fuel_limit - ef.clamp(0, fuel_limit)).max(0) as f64)
        .collect();
    let fleet_rate = burns.iter().sum::<f64>() / (np as f64 * obs_steps);

    let mut pre_last_empty_patrols = 0i32;
    let mut total_shortfall_f = 0.0f64;
    let mut min_pre_last_fuel = fuel_limit;
    for a in 0..np {
        let rate_a = 0.5 * (burns[a] / obs_steps) + 0.5 * fleet_rate;
        let mut f = day2_end_fuels[a].clamp(0, fuel_limit) as f64;
        let mut hit_zero_pre_last = f <= 0.0;
        let mut min_pre_a = f;
        for (di, &ds_raw) in day_steps.iter().enumerate().skip(2) {
            let ds = ds_raw.max(0) as f64;
            let need = rate_a * ds;
            let is_last = di + 1 == day_steps.len();
            total_shortfall_f += (need - f).max(0.0);
            f = (f - need).max(0.0);
            if !is_last {
                min_pre_a = min_pre_a.min(f);
                if f <= 0.0 {
                    hit_zero_pre_last = true;
                }
            }
        }
        if hit_zero_pre_last {
            pre_last_empty_patrols += 1;
        }
        min_pre_last_fuel = min_pre_last_fuel.min(min_pre_a.floor() as i32);
    }
    let total_shortfall = total_shortfall_f.round() as i64;
    let (penalty, infeasible) = fuel_horizon_penalty(pre_last_empty_patrols, total_shortfall, np);
    FuelHorizonReport {
        pre_last_empty_patrols,
        total_shortfall,
        min_pre_last_fuel,
        penalty,
        infeasible,
    }
}

/// Whole-match fuel feasibility check for no-tanker role vectors (observed
/// Day-1+2 burn-rate projection plus a fast forward simulation across Days
/// 3..=N); vectors whose projected fuel hits 0 before the last day are penalised.
fn simulate_no_tanker_fuel_horizon(
    cfg: &MatchConfig,
    roles: &[i32],
    day1_trace: &SimTraceResult,
    day2_trace: &SimTraceResult,
    deadline: Instant,
) -> FuelHorizonReport {
    let na = cfg.num_agents.min(roles.len());
    if na < 2 || cfg.day_steps.len() < 3 || !roles[..na].iter().all(|&r| r == 0) {
        return FuelHorizonReport::default();
    }
    let mut report =
        project_no_tanker_fuel_horizon(&cfg.day_steps, cfg.fuel_limit, &day2_trace.end_fuels[..na]);
    if deadline.saturating_duration_since(Instant::now()) < Duration::from_millis(8) {
        return report;
    }

    let mut tracker = TrafficTracker::new(cfg.busy, cfg.jammed);
    tracker.record_stays(1, &day1_trace.stays, &cfg.is_road);
    tracker.record_stays(2, &day2_trace.stays, &cfg.is_road);
    let mut cells = day2_trace.end_cells[..na].to_vec();
    let mut fuels = day2_trace.end_fuels[..na].to_vec();
    let mut match_chains = day1_trace.daily_chain_mask;
    match_chains.bitor_assign(&day2_trace.daily_chain_mask);
    let mut sim_hit_empty = vec![false; na];
    let mut sim_min_pre_last = fuels.iter().copied().min().unwrap_or(cfg.fuel_limit);
    let mut completed_sim_day = false;
    let n_days = cfg.day_steps.len();
    let rollout_div = cfg.players.max(1);

    for d in 3..=n_days {
        if deadline.saturating_duration_since(Instant::now()) < Duration::from_millis(4) {
            break;
        }
        let ds = cfg.day_steps[d - 1];
        let road_state = tracker.compute_road_state(d, cfg.num_cells, &cfg.is_road, rollout_div);
        let seed_out = seed_day_fast(
            cfg,
            &road_state,
            &cfg.spot_stock,
            &match_chains,
            &roles[..na],
            &cells,
            &fuels,
            d as i32,
            TacticalStyle::Blitz,
        );
        let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &road_state));
        let tr = simulate_day_trace(
            &grid,
            ds,
            cfg.fuel_limit,
            cfg.num_spots,
            na,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &roles[..na],
            &cells,
            &fuels,
            None,
            &seed_out.plan,
            true,
        );
        if !tr.valid {
            break;
        }
        completed_sim_day = true;
        tracker.record_stays(d, &tr.stays, &cfg.is_road);
        cells.copy_from_slice(&tr.end_cells[..na]);
        fuels.copy_from_slice(&tr.end_fuels[..na]);
        match_chains.bitor_assign(&tr.daily_chain_mask);
        if d < n_days {
            for (a, &ef) in fuels.iter().enumerate() {
                sim_min_pre_last = sim_min_pre_last.min(ef);
                if ef <= 2 {
                    sim_hit_empty[a] = true;
                }
            }
        }
    }

    if completed_sim_day {
        let sim_empty = sim_hit_empty.iter().filter(|&&b| b).count() as i32;
        report.min_pre_last_fuel = report.min_pre_last_fuel.min(sim_min_pre_last);
        if sim_empty > report.pre_last_empty_patrols {
            report.pre_last_empty_patrols = sim_empty;
            let (pen, inf) =
                fuel_horizon_penalty(report.pre_last_empty_patrols, report.total_shortfall, na);
            report.penalty = pen;
            report.infeasible = inf;
        }
    }
    report
}

struct Trial {
    day1: RoleTrialDay,
    day2: Option<RoleTrialDay>,
    score: i64,
    fuel_horizon: FuelHorizonReport,
}

fn weighted_score(day1: &RoleTrialDay, day2: Option<&RoleTrialDay>) -> i64 {
    // Keep exact quarter-point precision and charge the final evaluated state's penalty once.
    4 * day1.points + day2.map_or(0, |d| 3 * d.points) - 4 * day2.unwrap_or(day1).terminal_penalty
}

fn winning_candidate(scores: impl IntoIterator<Item = Option<i64>>) -> usize {
    scores
        .into_iter()
        .enumerate()
        .filter_map(|(index, score)| score.map(|s| (s, Reverse(index))))
        .max()
        .map_or(0, |(_, Reverse(index))| index)
}

type Outcome = (usize, Option<Trial>, Duration);

struct RaceInput<'a> {
    cfg: &'a MatchConfig,
    initial_roads: Vec<i32>,
    initial_fuels: Vec<i32>,
    terminal: Arc<AkashiTerminal>,
}

struct TrialRun<'a> {
    input: &'a RaceInput<'a>,
    roles: &'a [i32],
    seed: u64,
    threads: usize,
}

impl TrialRun<'_> {
    fn solve_day(
        &self,
        roads: &[i32],
        previous: Option<&SimTraceResult>,
        stop: Instant,
    ) -> Option<(SimTraceResult, RoleTrialDay)> {
        let solve_until = stop.checked_sub(REPLAY_RESERVE)?;
        let budget = solve_until.checked_duration_since(Instant::now())?;
        if budget < MIN_SEARCH {
            return None;
        }
        let cfg = self.input.cfg;
        let na = cfg.num_agents;
        let day = if previous.is_some() { 2 } else { 1 };
        let (chains, cells, fuels, stays) = match previous {
            Some(trace) => (
                trace.daily_chain_mask,
                &trace.end_cells[..na],
                &trace.end_fuels[..na],
                Some(trace.stays.as_slice()),
            ),
            None => (
                BitMask256::default(),
                cfg.agent_starts.as_slice(),
                self.input.initial_fuels.as_slice(),
                None,
            ),
        };
        let summary = solve_day_matheuristic(
            cfg,
            roads,
            stays,
            &cfg.spot_stock,
            &chains,
            self.roles,
            cells,
            fuels,
            day as i32,
            budget.as_secs_f64() * 1_000.0,
            self.seed.wrapping_add((day - 1) as u64 * 97),
            self.threads,
            MatheuristicOptions {
                deadline: Some(solve_until),
                enable_gpu_mc: false,
                role_trial: true,
                ..MatheuristicOptions::default()
            },
        );
        if Instant::now() >= stop {
            return None;
        }
        let prob = SolverProblem::from_config(
            cfg,
            roads,
            stays,
            &cfg.spot_stock,
            &chains,
            self.roles,
            cells,
            fuels,
            day as i32,
            0,
        );
        let trace = simulate_prob_trace(&prob, &summary.plan);
        if !trace.valid {
            return None;
        }
        let score = RoleTrialDay::from_trace(
            self.roles,
            &chains,
            &trace,
            &self.input.terminal,
            day == cfg.day_steps.len(),
        );
        (Instant::now() < stop).then_some((trace, score))
    }

    fn evaluate(&self, day1_until: Instant, until: Instant) -> Option<Trial> {
        let cfg = self.input.cfg;
        let (trace, day1) = self.solve_day(&self.input.initial_roads, None, day1_until)?;
        let (day2_trace, day2) = if cfg.day_steps.len() >= 2 {
            // Role selection has no observed rival routes or previous day of traffic.
            let forecast = road_forecast::next_day(
                cfg,
                &[],
                &trace.stays,
                &[],
                &[],
                &self.input.initial_roads,
            );
            let (tr2, d2) = self.solve_day(&forecast, Some(&trace), until)?;
            (Some(tr2), Some(d2))
        } else {
            (None, None)
        };
        let fuel_horizon = if self.roles.iter().all(|&r| r == 0)
            && cfg.num_agents >= 2
            && cfg.day_steps.len() >= 3
        {
            day2_trace
                .as_ref()
                .map_or_else(FuelHorizonReport::default, |tr2| {
                    simulate_no_tanker_fuel_horizon(cfg, self.roles, &trace, tr2, until)
                })
        } else {
            FuelHorizonReport::default()
        };
        let score = weighted_score(&day1, day2.as_ref()).saturating_sub(fuel_horizon.penalty);
        Some(Trial {
            day1,
            day2,
            score,
            fuel_horizon,
        })
    }
}

fn run_waves(
    cfg: &MatchConfig,
    candidates: &[Vec<i32>],
    threads: usize,
    deadline: Instant,
    send: mpsc::Sender<Outcome>,
) {
    let input = RaceInput {
        cfg,
        initial_roads: vec![0; cfg.num_cells],
        initial_fuels: vec![cfg.fuel_limit; cfg.num_agents],
        terminal: AkashiTerminal::for_map(cfg.width, cfg.height, &cfg.terrain, &cfg.spot_cell),
    };
    let wave_size = threads.min(candidates.len());
    let waves = candidates.len().div_ceil(wave_size);
    let threads_per_candidate = threads / wave_size;
    let seeds = &SEEDS[..SEEDS.len().min(threads_per_candidate)];
    for (wave, roles_chunk) in candidates.chunks(wave_size).enumerate() {
        let started = Instant::now();
        let budget = deadline.saturating_duration_since(started) / (waves - wave) as u32;
        if budget < REPLAY_RESERVE + MIN_SEARCH {
            break;
        }
        let until = started + budget;
        let day1_until = if cfg.day_steps.len() >= 2 {
            started + budget.mul_f64(0.6)
        } else {
            until
        };
        thread::scope(|scope| {
            for (offset, roles) in roles_chunk.iter().enumerate() {
                for (seed_idx, &seed) in seeds.iter().enumerate() {
                    let index = wave * wave_size + offset;
                    let trial_run = TrialRun {
                        input: &input,
                        roles,
                        seed,
                        threads: (threads_per_candidate - seed_idx).div_ceil(seeds.len()),
                    };
                    let send = &send;
                    let _ = thread::Builder::new().spawn_scoped(scope, move || {
                        let trial = trial_run.evaluate(day1_until, until);
                        let _ = send.send((index, trial, started.elapsed()));
                    });
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::polish::canonical_contest_score;

    #[test]
    fn score_discounts_day_two_and_charges_only_the_final_penalty() {
        let day1 = RoleTrialDay {
            new: 2,
            daily: 2,
            udons: 3,
            points: canonical_contest_score(2, 2, 3),
            terminal_penalty: 100_000,
        };
        let day2 = RoleTrialDay {
            new: 1,
            daily: 2,
            udons: 5,
            points: canonical_contest_score(1, 2, 5),
            terminal_penalty: 400_000,
        };
        assert_eq!(weighted_score(&day1, Some(&day2)), 111_401_100_000);
        assert_eq!(weighted_score(&day1, None), 80_800_800_000);

        let extra_day1_chain = RoleTrialDay {
            points: canonical_contest_score(3, 3, 3),
            ..day1
        };
        let extra_day2_chain = RoleTrialDay {
            points: canonical_contest_score(2, 3, 5),
            ..day2
        };
        assert!(
            weighted_score(&extra_day1_chain, Some(&day2))
                > weighted_score(&day1, Some(&extra_day2_chain))
        );
    }

    #[test]
    fn candidate_ties_keep_baseline_then_lower_tanker_index() {
        assert_eq!(winning_candidate([Some(10), Some(10), Some(10)]), 0);
        assert_eq!(winning_candidate([Some(9), Some(10), Some(10)]), 1);
        assert_eq!(winning_candidate([None, None, Some(-10)]), 2);
        assert_eq!(winning_candidate([None, None, None]), 0);
    }

    #[test]
    fn margin_keeps_baseline_unless_a_chain_ahead() {
        let day = |daily| RoleTrialDay { new: daily, daily, udons: 0, points: i64::from(daily), terminal_penalty: 0 };
        let trial = |d1, d2| Trial {
            day1: day(d1),
            day2: Some(day(d2)),
            score: i64::from(d1 * 4 + d2 * 3),
            fuel_horizon: FuelHorizonReport::default(),
        };
        let (base, close, far) = (trial(16, 18), trial(17, 17), trial(17, 18));
        assert_eq!(margin_winner(&[Some(&base), Some(&close)]), 0);
        assert_eq!(margin_winner(&[Some(&base), Some(&close), Some(&far)]), 2);
        assert_eq!(margin_winner(&[None, Some(&close)]), 1);
    }

    #[test]
    fn fuel_horizon_rejects_pre_last_depletion() {
        // 6-day schedule where Days 1-2 (230 steps) leave 337/512 fuel, but Days 3-6 (663 steps)
        // drain all 7 patrols to 0 before the last day.
        let days = [129, 101, 241, 204, 122, 96];
        let starved = project_no_tanker_fuel_horizon(&days, 512, &[337; 7]);
        assert!(starved.infeasible);
        assert_eq!(starved.pre_last_empty_patrols, 7);
        assert!(starved.total_shortfall > 0);
        assert_eq!(starved.min_pre_last_fuel, 0);
        assert!(starved.penalty >= 7 * FUEL_HORIZON_EMPTY_PENALTY);

        // Abundant fuel with the exact same burn rate (175/230) stays positive through Day 6.
        let abundant = project_no_tanker_fuel_horizon(&days, 900, &[725; 7]);
        assert!(!abundant.infeasible);
        assert_eq!(abundant.pre_last_empty_patrols, 0);
        assert_eq!(abundant.total_shortfall, 0);
        assert!(abundant.min_pre_last_fuel > 0);
        assert_eq!(abundant.penalty, 0);

        // Verify both winning_candidate and margin_winner overturn an infeasible no-tanker
        // baseline that had a +10 udon 2-day lead over a feasible 1-tanker vector.
        let d_base = |udons| RoleTrialDay {
            new: 16,
            daily: 16,
            udons,
            points: canonical_contest_score(16, 16, i64::from(udons)),
            terminal_penalty: 0,
        };
        let d2_base = |udons| RoleTrialDay {
            new: 0,
            daily: 16,
            udons,
            points: canonical_contest_score(0, 16, i64::from(udons)),
            terminal_penalty: 0,
        };
        let no_tk = Trial {
            day1: d_base(55),
            day2: Some(d2_base(45)),
            score: weighted_score(&d_base(55), Some(&d2_base(45))).saturating_sub(starved.penalty),
            fuel_horizon: starved,
        };
        let with_tk = Trial {
            day1: d_base(50),
            day2: Some(d2_base(40)),
            score: weighted_score(&d_base(50), Some(&d2_base(40))),
            fuel_horizon: FuelHorizonReport::default(),
        };
        assert_eq!(
            winning_candidate([Some(no_tk.score), Some(with_tk.score)]),
            1
        );
        assert_eq!(margin_winner(&[Some(&no_tk), Some(&with_tk)]), 1);

        // On abundant fuel (zero penalty, feasible), the no-tanker +10 udon lead is preserved.
        let no_tk_ok = Trial {
            day1: d_base(55),
            day2: Some(d2_base(45)),
            score: weighted_score(&d_base(55), Some(&d2_base(45))),
            fuel_horizon: abundant,
        };
        assert_eq!(
            winning_candidate([Some(no_tk_ok.score), Some(with_tk.score)]),
            0
        );
        assert_eq!(margin_winner(&[Some(&no_tk_ok), Some(&with_tk)]), 0);
    }

    #[test]
    fn simulate_no_tanker_fuel_horizon_runs_remaining_days_on_grid() {
        let make_cfg = |fuel_limit: i32| -> MatchConfig {
            let terrain = vec![3i32; 10]; // internal terrain 3 = smooth road: 1 step, 2 fuel
            let is_road = vec![1u8; 10];
            let spot_cell = vec![0i32, 4, 9];
            let spot_chain = vec![0i32, 1, 2];
            let spot_stock = vec![2i32, 2, 2];
            let mut cell_spot = vec![-1i32; 10];
            cell_spot[0] = 0;
            cell_spot[4] = 1;
            cell_spot[9] = 2;
            MatchConfig {
                width: 10,
                height: 1,
                num_cells: 10,
                terrain: terrain.clone(),
                is_road,
                spots: vec![
                    crate::wire::SpotDef {
                        spot_id: 0,
                        pos: 0,
                        brand: 0,
                        dense_chain: 0,
                        stocks: 2,
                    },
                    crate::wire::SpotDef {
                        spot_id: 1,
                        pos: 4,
                        brand: 1,
                        dense_chain: 1,
                        stocks: 2,
                    },
                    crate::wire::SpotDef {
                        spot_id: 2,
                        pos: 9,
                        brand: 2,
                        dense_chain: 2,
                        stocks: 2,
                    },
                ],
                num_spots: 3,
                num_chains: 3,
                chain_ids_sorted: vec![0, 1, 2],
                cell_spot,
                spot_cell: spot_cell.clone(),
                spot_chain: spot_chain.clone(),
                spot_stock,
                num_agents: 2,
                agent_starts: vec![0, 9],
                day_steps: vec![12, 12, 24, 24, 24, 12],
                day_seconds: vec![10.0; 6],
                fuel_limit,
                players: 4,
                busy: 3.0,
                jammed: 6.0,
                starts_at: 0.0,
                base_chain_dist: crate::grid::build_base_chain_dist(
                    10,
                    1,
                    &terrain,
                    3,
                    3,
                    &spot_cell,
                    &spot_chain,
                ),
            }
        };

        let roles = [0i32, 0];
        let mut tr1 = SimTraceResult {
            valid: true,
            stays: vec![0; 10],
            ..Default::default()
        };
        tr1.end_cells[0] = 9;
        tr1.end_cells[1] = 0;

        let mut tr2_low = tr1.clone();
        tr2_low.end_fuels[0] = 24;
        tr2_low.end_fuels[1] = 24;
        let cfg_low = make_cfg(48);
        let rep_low = simulate_no_tanker_fuel_horizon(
            &cfg_low,
            &roles,
            &tr1,
            &tr2_low,
            Instant::now() + Duration::from_secs(2),
        );
        assert!(rep_low.infeasible);
        assert!(rep_low.pre_last_empty_patrols > 0);
        assert!(rep_low.penalty > 0);

        let mut tr2_hi = tr1.clone();
        tr2_hi.end_fuels[0] = 220;
        tr2_hi.end_fuels[1] = 220;
        let cfg_hi = make_cfg(250);
        let rep_hi = simulate_no_tanker_fuel_horizon(
            &cfg_hi,
            &roles,
            &tr1,
            &tr2_hi,
            Instant::now() + Duration::from_secs(2),
        );
        assert!(!rep_hi.infeasible);
        assert_eq!(rep_hi.pre_last_empty_patrols, 0);
        assert_eq!(rep_hi.penalty, 0);
    }
}
