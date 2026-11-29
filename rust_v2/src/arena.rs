use std::collections::{HashMap, HashSet};
use std::fmt::Write as FmtWrite;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write as IoWrite, stdout};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::grid::{compute_sssp_mode, BitMask256, GridInfo, INF_DIST, MAX_CELLS};
use crate::json::{parse_json, to_json_string, JsonVal};
use crate::polish::score_config_plan;
use crate::roles::{allocate_fleet_roles, inspect_fleet_roles, RoleCandidateEval};
use crate::seeder::{seed_day_fast, TacticalStyle};
use crate::sim::{simulate_day_trace, FlatPlan, SimTraceResult, TrafficTracker};
use crate::solver::{solve_day_matheuristic, MatheuristicOptions};
use crate::wire::{encode_wire_plan, make_emergency_wait_plan, parse_match_config, MatchConfig};

#[derive(Clone, Debug, PartialEq)]
pub struct MapBenchRow {
    pub suite: String,
    pub map_name: String,
    pub teams: i32,
    pub unique_chains: i32,
    pub num_chains: i32,
    pub daily_sum: i32,
    pub ceiling: i32,
    pub pct_ceiling: f64,
    pub udons: i32,
    pub rank: i32,
    pub ref_rank: Option<i32>,
    pub ref_teams: Option<i32>,
    pub ref_top1_daily: Option<i32>,
    pub ref_top1_udons: Option<i32>,
    pub invalid_days: i32,
    pub elapsed_sec: f64,
    pub roles: Vec<i32>,
}

#[derive(Clone, Debug)]
pub(crate) struct DayTraceSnap {
    pub start_cells: Vec<i32>,
    pub start_fuels: Vec<i32>,
    pub end_fuels: Vec<i32>,
    pub collected_mask: BitMask256,
    pub daily_chains: i32,
    pub udons: i32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ArenaMatchDetail {
    pub day_road_states: Vec<Vec<i32>>,
    pub total_road_stays_per_day: Vec<i64>,
    pub day_snaps: Vec<DayTraceSnap>,
}

#[derive(Clone)]
pub(crate) struct TeamRuntimeState {
    pub(crate) agent_cells: Vec<i32>,
    pub(crate) agent_fuels: Vec<i32>,
    pub(crate) match_chains: BitMask256,
    pub(crate) daily_sum: i32,
    pub(crate) udons: i32,
}

impl TeamRuntimeState {
    pub(crate) fn new(cfg: &MatchConfig) -> Self {
        Self {
            agent_cells: cfg.agent_starts.clone(),
            agent_fuels: vec![cfg.fuel_limit; cfg.num_agents],
            match_chains: BitMask256::default(),
            daily_sum: 0,
            udons: 0,
        }
    }

    pub(crate) fn apply_trace(&mut self, num_agents: usize, tr: &SimTraceResult) {
        let na = num_agents.min(tr.end_cells.len()).min(self.agent_cells.len());
        self.agent_cells[..na].copy_from_slice(&tr.end_cells[..na]);
        self.agent_fuels[..na].copy_from_slice(&tr.end_fuels[..na]);
        self.match_chains.bitor_assign(&tr.daily_chain_mask);
        self.daily_sum += tr.daily_chains;
        self.udons += tr.udons;
    }
}

pub fn resolve_threads(threads: usize) -> usize {
    if threads > 0 {
        threads
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(16)
            .min(16)
    }
}

pub fn matches_map_filter(map_name: &str, filter: Option<&str>) -> bool {
    let Some(raw) = filter else {
        return true;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name_lc = map_name.to_ascii_lowercase();
    let mut any_tok = false;
    for tok in trimmed.split(',') {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        any_tok = true;
        if name_lc.contains(&t.to_ascii_lowercase()) {
            return true;
        }
    }
    !any_tok
}

#[allow(clippy::too_many_arguments)]
fn solve_team0_day(
    eff_cfg: &MatchConfig,
    grid: &GridInfo,
    road_state: &[i32],
    prev_stays_opt: Option<&[i32]>,
    t0_roles: &[i32],
    t0_state: &TeamRuntimeState,
    day_1idx: usize,
    budget_sec: f64,
    eff_threads: usize,
    search_variant: u64,
    previous_spot_tours: Option<&[Vec<i32>]>,
) -> (SimTraceResult, FlatPlan, i64, bool, f64) {
    let day_t0 = Instant::now();
    let na = eff_cfg.num_agents;
    let day_0idx = day_1idx - 1;
    let ds = eff_cfg.day_steps[day_0idx];

    let seed_out = seed_day_fast(
        eff_cfg,
        road_state,
        &eff_cfg.spot_stock,
        &t0_state.match_chains,
        t0_roles,
        &t0_state.agent_cells,
        &t0_state.agent_fuels,
        day_1idx as i32,
        TacticalStyle::Blitz,
    );
    let p1_trace = simulate_day_trace(
        grid,
        ds,
        eff_cfg.fuel_limit,
        eff_cfg.num_spots,
        na,
        &eff_cfg.cell_spot,
        &eff_cfg.spot_chain,
        &eff_cfg.spot_stock,
        t0_roles,
        &t0_state.agent_cells,
        &t0_state.agent_fuels,
        None,
        &seed_out.plan,
        true,
    );

    let mut best_trace: Option<SimTraceResult> = None;
    let mut best_plan: Option<FlatPlan> = None;
    let mut best_score = i64::MIN / 2;
    if p1_trace.valid {
        best_score = score_config_plan(
            eff_cfg,
            prev_stays_opt,
            &t0_state.match_chains,
            t0_roles,
            day_1idx as i32,
            &p1_trace,
        );
        best_trace = Some(p1_trace);
        best_plan = Some(seed_out.plan);
    }

    if budget_sec > 0.0 {
        let day_seed = 2026u64.wrapping_add((day_0idx as u64).wrapping_mul(97))
            ^ search_variant.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let summary = solve_day_matheuristic(
            eff_cfg,
            road_state,
            prev_stays_opt,
            &eff_cfg.spot_stock,
            &t0_state.match_chains,
            t0_roles,
            &t0_state.agent_cells,
            &t0_state.agent_fuels,
            day_1idx as i32,
            budget_sec * 1000.0,
            day_seed,
            eff_threads,
            MatheuristicOptions {
                coverage_columns: search_variant % 3 == 2,
                previous_spot_tours,
                ..MatheuristicOptions::default()
            },
        );
        let p2_trace = simulate_day_trace(
            grid,
            ds,
            eff_cfg.fuel_limit,
            eff_cfg.num_spots,
            na,
            &eff_cfg.cell_spot,
            &eff_cfg.spot_chain,
            &eff_cfg.spot_stock,
            t0_roles,
            &t0_state.agent_cells,
            &t0_state.agent_fuels,
            None,
            &summary.plan,
            true,
        );
        if p2_trace.valid {
            let p2_score = score_config_plan(
                eff_cfg,
                prev_stays_opt,
                &t0_state.match_chains,
                t0_roles,
                day_1idx as i32,
                &p2_trace,
            );
            let preserves_solo_coverage = eff_cfg.players == 1
                && best_trace.as_ref().is_some_and(|first| {
                    p2_trace.daily_chains == first.daily_chains
                        && p2_trace.daily_chain_mask.popcount_andnot(&t0_state.match_chains)
                            == first.daily_chain_mask.popcount_andnot(&t0_state.match_chains)
                });
            if best_trace.is_none() || p2_score > best_score || preserves_solo_coverage {
                best_score = p2_score;
                best_trace = Some(p2_trace);
                best_plan = Some(summary.plan);
            }
        }
    }

    let (final_trace, final_plan, was_invalid) = match (best_trace, best_plan) {
        (Some(tr), Some(pl)) => (tr, pl, false),
        _ => {
            let wait_plan = make_emergency_wait_plan(na, ds);
            let mut tr = simulate_day_trace(
                grid,
                ds,
                eff_cfg.fuel_limit,
                eff_cfg.num_spots,
                na,
                &eff_cfg.cell_spot,
                &eff_cfg.spot_chain,
                &eff_cfg.spot_stock,
                t0_roles,
                &t0_state.agent_cells,
                &t0_state.agent_fuels,
                None,
                &wait_plan,
                true,
            );
            if !tr.valid {
                tr = simulate_day_trace(
                    grid,
                    ds.max(0),
                    eff_cfg.fuel_limit,
                    eff_cfg.num_spots,
                    na,
                    &eff_cfg.cell_spot,
                    &eff_cfg.spot_chain,
                    &eff_cfg.spot_stock,
                    t0_roles,
                    &t0_state.agent_cells,
                    &t0_state.agent_fuels,
                    None,
                    &wait_plan,
                    false,
                );
            }
            best_score = score_config_plan(
                eff_cfg,
                prev_stays_opt,
                &t0_state.match_chains,
                t0_roles,
                day_1idx as i32,
                &tr,
            );
            (tr, wait_plan, true)
        }
    };

    let elapsed_ms = day_t0.elapsed().as_secs_f64() * 1000.0;
    (final_trace, final_plan, best_score, was_invalid, elapsed_ms)
}

pub(crate) fn run_multi_team_arena_with_detail(
    suite: &str,
    map_name: &str,
    cfg: &MatchConfig,
    num_teams: i32,
    budget_sec: f64,
    threads: usize,
    ref_top1: Option<(i32, i32)>,
    verbose_days: bool,
) -> (MapBenchRow, ArenaMatchDetail) {
    let n_teams = num_teams.max(1);
    let mut eff_cfg = cfg.clone();
    eff_cfg.players = n_teams;
    let t0_roles = allocate_fleet_roles(&eff_cfg, 250.0);
    let rival_roles = if n_teams > 1 {
        allocate_fleet_roles(&eff_cfg, 0.0)
    } else {
        Vec::new()
    };
    run_arena_with_fixed_roles(
        suite,
        map_name,
        &eff_cfg,
        &t0_roles,
        &rival_roles,
        budget_sec,
        threads,
        ref_top1,
        verbose_days,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_arena_with_fixed_roles(
    suite: &str,
    map_name: &str,
    eff_cfg: &MatchConfig,
    t0_roles: &[i32],
    rival_roles: &[i32],
    budget_sec: f64,
    threads: usize,
    ref_top1: Option<(i32, i32)>,
    verbose_days: bool,
) -> (MapBenchRow, ArenaMatchDetail) {
    let t_start = Instant::now();
    let eff_threads = resolve_threads(threads);
    let n_teams = eff_cfg.players.max(1);
    let na = eff_cfg.num_agents;
    let n_days = eff_cfg.day_steps.len();

    let mut tracker = TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed);
    let mut t0_state = TeamRuntimeState::new(eff_cfg);
    let mut rivals: Vec<TeamRuntimeState> = (1..n_teams)
        .map(|_| TeamRuntimeState::new(eff_cfg))
        .collect();

    let mut prev_road_stays = vec![0i32; eff_cfg.num_cells];
    let mut has_prev_stays = false;
    let mut prev_spot_tours: Option<Vec<Vec<i32>>> = None;
    let mut invalid_days = 0i32;
    let mut detail = ArenaMatchDetail {
        day_road_states: Vec::with_capacity(n_days),
        total_road_stays_per_day: Vec::with_capacity(n_days),
        day_snaps: Vec::with_capacity(n_days),
    };

    for d in 1..=n_days {
        let ds = eff_cfg.day_steps[d - 1];
        let road_state = tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, n_teams);
        detail.day_road_states.push(road_state.clone());
        let grid = Box::new(GridInfo::new(
            eff_cfg.width,
            eff_cfg.height,
            &eff_cfg.terrain,
            &road_state,
        ));

        let prev_stays_opt = if has_prev_stays {
            Some(prev_road_stays.as_slice())
        } else {
            None
        };

        let (t0_trace, _t0_plan, t0_score, was_invalid, t0_ms) = solve_team0_day(
            &eff_cfg,
            &grid,
            &road_state,
            prev_stays_opt,
            &t0_roles,
            &t0_state,
            d,
            budget_sec,
            eff_threads,
            0,
            prev_spot_tours.as_deref(),
        );
        if was_invalid {
            invalid_days += 1;
        }

        let mut rival_traces: Vec<SimTraceResult> = vec![SimTraceResult::default(); rivals.len()];
        if !rivals.is_empty() {
            let worker_cnt = eff_threads.max(1).min(rivals.len());
            let chunk_sz = (rivals.len() + worker_cnt - 1) / worker_cnt;
            let cfg_ref = &eff_cfg;
            let rs_ref = road_state.as_slice();
            let grid_ref: &GridInfo = &grid;
            let r_roles_ref = rival_roles;

            std::thread::scope(|scope| {
                for (ci, (st_chunk, tr_chunk)) in rivals
                    .chunks(chunk_sz)
                    .zip(rival_traces.chunks_mut(chunk_sz))
                    .enumerate()
                {
                    let base_idx = ci * chunk_sz;
                    scope.spawn(move || {
                        for (off, r_state) in st_chunk.iter().enumerate() {
                            let team_idx = base_idx + off + 1;
                            let style = match team_idx % 3 {
                                1 => TacticalStyle::Blitz,
                                2 => TacticalStyle::Balanced,
                                _ => TacticalStyle::Eco,
                            };
                            let seed_out = seed_day_fast(
                                cfg_ref,
                                rs_ref,
                                &cfg_ref.spot_stock,
                                &r_state.match_chains,
                                r_roles_ref,
                                &r_state.agent_cells,
                                &r_state.agent_fuels,
                                d as i32,
                                style,
                            );
                            let mut tr = simulate_day_trace(
                                grid_ref,
                                ds,
                                cfg_ref.fuel_limit,
                                cfg_ref.num_spots,
                                na,
                                &cfg_ref.cell_spot,
                                &cfg_ref.spot_chain,
                                &cfg_ref.spot_stock,
                                r_roles_ref,
                                &r_state.agent_cells,
                                &r_state.agent_fuels,
                                None,
                                &seed_out.plan,
                                true,
                            );
                            if !tr.valid {
                                let wait_p = make_emergency_wait_plan(na, ds);
                                tr = simulate_day_trace(
                                    grid_ref,
                                    ds.max(0),
                                    cfg_ref.fuel_limit,
                                    cfg_ref.num_spots,
                                    na,
                                    &cfg_ref.cell_spot,
                                    &cfg_ref.spot_chain,
                                    &cfg_ref.spot_stock,
                                    r_roles_ref,
                                    &r_state.agent_cells,
                                    &r_state.agent_fuels,
                                    None,
                                    &wait_p,
                                    false,
                                );
                            }
                            tr_chunk[off] = tr;
                        }
                    });
                }
            });
        }

        if verbose_days {
            let new_c = t0_trace
                .daily_chain_mask
                .popcount_andnot(&t0_state.match_chains);
            let cong = road_state.iter().filter(|&&s| s == 1).count();
            let jam = road_state.iter().filter(|&&s| s == 2).count();
            println!(
                "  [{} d={}/{}] chains={}/+{} udons={} cong={}/jam={} score={} ms={:.1}",
                map_name,
                d,
                n_days,
                t0_trace.daily_chains,
                new_c,
                t0_trace.udons,
                cong,
                jam,
                t0_score,
                t0_ms
            );
            let _ = stdout().flush();
        }

        let mut day_road_stays_sum = 0i64;
        for c in 0..eff_cfg.num_cells.min(t0_trace.stays.len()) {
            if eff_cfg.is_road[c] != 0 {
                day_road_stays_sum += t0_trace.stays[c] as i64;
            }
        }
        tracker.record_stays(d, &t0_trace.stays, &eff_cfg.is_road);
        for tr in &rival_traces {
            for c in 0..eff_cfg.num_cells.min(tr.stays.len()) {
                if eff_cfg.is_road[c] != 0 {
                    day_road_stays_sum += tr.stays[c] as i64;
                }
            }
            tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
        }
        detail.total_road_stays_per_day.push(day_road_stays_sum);

        prev_road_stays.fill(0);
        for c in 0..eff_cfg.num_cells.min(t0_trace.stays.len()) {
            if eff_cfg.is_road[c] != 0 {
                prev_road_stays[c] = t0_trace.stays[c];
            }
        }
        has_prev_stays = true;

        detail.day_snaps.push(DayTraceSnap {
            start_cells: t0_state.agent_cells.clone(),
            start_fuels: t0_state.agent_fuels.clone(),
            end_fuels: t0_trace.end_fuels[..na].to_vec(),
            collected_mask: t0_trace.daily_chain_mask,
            daily_chains: t0_trace.daily_chains,
            udons: t0_trace.udons,
        });
        if n_teams == 1 && t0_trace.valid && t0_trace.daily_chains >= (eff_cfg.num_chains as i32) - 2 {
            let mut tours = vec![Vec::new(); na];
            let mut seen = [BitMask256::default(); crate::grid::MAX_AGENTS];
            for cells in t0_trace.trace_cells.iter().skip(1) {
                for a in 0..na {
                    let spot = eff_cfg.cell_spot[cells[a] as usize];
                    if t0_trace.agent_collected_spots[a].get(spot) && !seen[a].get(spot) {
                        seen[a].set(spot);
                        tours[a].push(spot);
                    }
                }
            }
            prev_spot_tours = Some(tours);
        } else {
            prev_spot_tours = None;
        }
        t0_state.apply_trace(na, &t0_trace);
        for (r_state, tr) in rivals.iter_mut().zip(rival_traces.iter()) {
            r_state.apply_trace(na, tr);
        }
    }

    let unique_chains = t0_state.match_chains.popcount();
    let t0_tuple = (unique_chains, t0_state.daily_sum, t0_state.udons);
    let mut rank = 1i32;
    for r in &rivals {
        let r_tuple = (r.match_chains.popcount(), r.daily_sum, r.udons);
        if r_tuple > t0_tuple {
            rank += 1;
        }
    }

    let num_chains = eff_cfg.num_chains as i32;
    let ceiling = num_chains * (n_days as i32);
    let pct_ceiling = if ceiling > 0 {
        100.0 * (t0_state.daily_sum as f64) / (ceiling as f64)
    } else {
        100.0
    };
    let elapsed_sec = t_start.elapsed().as_secs_f64();

    let row = MapBenchRow {
        suite: suite.to_string(),
        map_name: map_name.to_string(),
        teams: n_teams,
        unique_chains,
        num_chains,
        daily_sum: t0_state.daily_sum,
        ceiling,
        pct_ceiling,
        udons: t0_state.udons,
        rank,
        ref_rank: None,
        ref_teams: None,
        ref_top1_daily: ref_top1.map(|x| x.0),
        ref_top1_udons: ref_top1.map(|x| x.1),
        invalid_days,
        elapsed_sec,
        roles: t0_roles.to_vec(),
    };

    (row, detail)
}

pub fn run_multi_team_arena_map(
    suite: &str,
    map_name: &str,
    cfg: &MatchConfig,
    num_teams: i32,
    budget_sec: f64,
    threads: usize,
    ref_top1: Option<(i32, i32)>,
    verbose_days: bool,
) -> MapBenchRow {
    run_multi_team_arena_with_detail(
        suite,
        map_name,
        cfg,
        num_teams,
        budget_sec,
        threads,
        ref_top1,
        verbose_days,
    )
    .0
}

pub fn run_vn_practice_map(
    map_name: &str,
    cfg: &MatchConfig,
    budget_sec: f64,
    threads: usize,
    ref_top1: Option<(i32, i32)>,
    verbose_days: bool,
) -> MapBenchRow {
    run_vn_practice_map_with_retries(map_name, cfg, budget_sec, threads, ref_top1, verbose_days, 0)
}

fn search_full_coverage<T>(
    mut path: Vec<T>,
    days: usize,
    retries: usize,
    mut advance: impl FnMut(usize, usize, &T) -> Option<T>,
) -> Option<Vec<T>> {
    let mut tried = vec![0; days + 1];
    for attempt in 1..=retries {
        while path.len() > 1 && tried[path.len()] >= 3 {
            tried[path.len()] = 0;
            path.pop();
        }
        let day = path.len();
        let state = path.last()?;
        tried[day] += 1;
        if let Some(next) = advance(day, attempt, state) {
            path.push(next);
            if day == days {
                return Some(path);
            }
            tried[day + 1] = 0;
        }
    }
    None
}

fn run_vn_practice_map_with_retries(
    map_name: &str,
    cfg: &MatchConfig,
    budget_sec: f64,
    threads: usize,
    ref_top1: Option<(i32, i32)>,
    verbose_days: bool,
    coverage_retries: usize,
) -> MapBenchRow {
    let t_start = Instant::now();
    let eff_threads = resolve_threads(threads);
    let n_teams = cfg.players.max(1);
    let mut eff_cfg = cfg.clone();
    eff_cfg.players = n_teams;

    let na = eff_cfg.num_agents;
    let n_days = eff_cfg.day_steps.len();
    let mut t0_roles = allocate_fleet_roles(&eff_cfg, 250.0);

    #[derive(Clone)]
    struct Checkpoint {
        tracker: TrafficTracker,
        team: TeamRuntimeState,
        invalid_days: i32,
        spot_tours: Option<Vec<Vec<i32>>>,
    }
    let initial = Checkpoint {
        tracker: TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed),
        team: TeamRuntimeState::new(&eff_cfg),
        invalid_days: 0,
        spot_tours: None,
    };
    let target = eff_cfg.num_chains as i32;
    let retry = coverage_retries > 0 && budget_sec > 0.0 && n_teams == 1;
    let mut prefix = if retry { vec![initial.clone()] } else { Vec::new() };

    let advance = |d: usize, variant: usize, state: &Checkpoint, roles: &[i32]| {
        let road_state = state.tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, n_teams);
        let grid = Box::new(GridInfo::new(
            eff_cfg.width,
            eff_cfg.height,
            &eff_cfg.terrain,
            &road_state,
        ));
        let prev_stays_opt = state.tracker.daily_stops.get(d.saturating_sub(1)).map(Vec::as_slice);

        let (t0_trace, _t0_plan, t0_score, was_invalid, t0_ms) = solve_team0_day(
            &eff_cfg,
            &grid,
            &road_state,
            prev_stays_opt,
            roles,
            &state.team,
            d,
            budget_sec,
            eff_threads,
            variant as u64,
            state.spot_tours.as_deref().filter(|_| variant % 3 != 2),
        );

        if verbose_days && variant == 0 {
            let new_c = t0_trace
                .daily_chain_mask
                .popcount_andnot(&state.team.match_chains);
            let cong = road_state.iter().filter(|&&s| s == 1).count();
            let jam = road_state.iter().filter(|&&s| s == 2).count();
            println!(
                "  [{} d={}/{}] chains={}/+{} udons={} cong={}/jam={} score={} ms={:.1}",
                map_name,
                d,
                n_days,
                t0_trace.daily_chains,
                new_c,
                t0_trace.udons,
                cong,
                jam,
                t0_score,
                t0_ms
            );
            let _ = stdout().flush();
        }

        let spot_tours = if n_teams == 1 && t0_trace.valid && t0_trace.daily_chains >= target - 2 {
            let mut tours = vec![Vec::new(); na];
            let mut seen = [BitMask256::default(); crate::grid::MAX_AGENTS];
            for cells in t0_trace.trace_cells.iter().skip(1) {
                for a in 0..na {
                    let spot = eff_cfg.cell_spot[cells[a] as usize];
                    if t0_trace.agent_collected_spots[a].get(spot) && !seen[a].get(spot) {
                        seen[a].set(spot);
                        tours[a].push(spot);
                    }
                }
            }
            Some(tours)
        } else {
            None
        };
        let mut next = Checkpoint {
            tracker: state.tracker.clone(),
            team: state.team.clone(),
            invalid_days: state.invalid_days + i32::from(was_invalid),
            spot_tours,
        };
        next.tracker.record_stays(d, &t0_trace.stays, &eff_cfg.is_road);
        next.team.apply_trace(na, &t0_trace);
        next
    };
    let mut current = initial.clone();
    for d in 1..=n_days {
        let next = advance(d, 0, &current, &t0_roles);
        if prefix.len() == d && next.invalid_days == 0 && next.team.daily_sum == d as i32 * target {
            prefix.push(next.clone());
        }
        current = next;
    }
    let mut role_trials = 0;
    if retry && eff_cfg.jammed <= 2.5 && n_days > 0
        && current.team.daily_sum < n_days as i32 * target
        && t0_roles.iter().filter(|&&role| role == 1).count() == 1
    {
        let initial_tanker = t0_roles.iter().position(|&role| role == 1).unwrap();
        let starts_to_try = (coverage_retries / (3 * n_days)).min(na.saturating_sub(1));
        for tanker in (0..na).filter(|&a| a != initial_tanker).take(starts_to_try) {
            let mut roles = vec![0; na];
            roles[tanker] = 1;
            let mut alt = initial.clone();
            let mut alt_prefix = vec![initial.clone()];
            for day in 1..=n_days {
                role_trials += 1;
                alt = advance(day, role_trials, &alt, &roles);
                if alt_prefix.len() == day && alt.invalid_days == 0
                    && alt.team.daily_sum == day as i32 * target
                {
                    alt_prefix.push(alt.clone());
                }
            }
            println!("  [{map_name} coverage] tanker={} full through day {}/{} score={}",
                tanker + 1, alt_prefix.len() - 1, n_days, alt.team.daily_sum);
            if alt.invalid_days == 0
                && (alt.team.daily_sum, alt.team.udons) > (current.team.daily_sum, current.team.udons)
            {
                current = alt;
                prefix = alt_prefix;
                t0_roles = roles;
                if current.team.daily_sum == n_days as i32 * target {
                    break;
                }
            }
        }
    }
    let coverage_retries = coverage_retries - role_trials;
    if coverage_retries > 0 && retry && current.team.daily_sum < n_days as i32 * target {
        let mut attempted = 0;
        let mut deepest = prefix.len() - 1;
        let mut closest = None;
        let incumbent_gap = n_days as i32 * target - current.team.daily_sum;
        let branch_budget = coverage_retries.saturating_sub(n_days).max(1);
        let found = search_full_coverage(prefix, n_days, branch_budget, |d, variant, state| {
            attempted = variant;
            let next = advance(d, role_trials + variant, state, &t0_roles);
            let gap = d as i32 * target - next.team.daily_sum;
            if next.invalid_days == 0 && gap < incumbent_gap
                && n_days - d <= coverage_retries.saturating_sub(branch_budget)
                && closest.as_ref().is_none_or(|(key, _)| (d, -gap) > *key)
            {
                closest = Some(((d, -gap), next.clone()));
            }
            if gap == 0 && next.invalid_days == 0 && d > deepest {
                deepest = d;
                println!("  [{map_name} coverage] full through day {d}/{n_days} at attempt {variant}");
            }
            (next.invalid_days == 0 && next.team.daily_sum == d as i32 * target).then_some(next)
        });
        if let Some(mut path) = found {
            if verbose_days {
                for (i, pair) in path.windows(2).enumerate() {
                    println!(
                        "  [{map_name} coverage day={}] chains={} udons={}",
                        i + 1,
                        pair[1].team.daily_sum - pair[0].team.daily_sum,
                        pair[1].team.udons - pair[0].team.udons,
                    );
                }
            }
            current = path.pop().unwrap();
            println!("  [{map_name} coverage] full after {} extra day solves", attempted + role_trials);
        } else {
            if let Some(((last_day, _), mut next)) = closest {
                for day in last_day + 1..=n_days {
                    attempted += 1;
                    next = advance(day, attempted + role_trials, &next, &t0_roles);
                }
                if next.invalid_days == 0 && next.team.daily_sum > current.team.daily_sum {
                    current = next;
                }
            }
            println!("  [{map_name} coverage] best {} after {} extra day solves",
                current.team.daily_sum, attempted + role_trials);
        }
    }
    let t0_state = current.team;
    let invalid_days = current.invalid_days;

    let unique_chains = t0_state.match_chains.popcount();
    let num_chains = eff_cfg.num_chains as i32;
    let ceiling = num_chains * (n_days as i32);
    let pct_ceiling = if ceiling > 0 {
        100.0 * (t0_state.daily_sum as f64) / (ceiling as f64)
    } else {
        100.0
    };

    MapBenchRow {
        suite: "vn".to_string(),
        map_name: map_name.to_string(),
        teams: n_teams,
        unique_chains,
        num_chains,
        daily_sum: t0_state.daily_sum,
        ceiling,
        pct_ceiling,
        udons: t0_state.udons,
        rank: 1,
        ref_rank: None,
        ref_teams: None,
        ref_top1_daily: ref_top1.map(|x| x.0),
        ref_top1_udons: ref_top1.map(|x| x.1),
        invalid_days,
        elapsed_sec: t_start.elapsed().as_secs_f64(),
        roles: t0_roles,
    }
}

pub fn apply_ref_leaderboard(row: &mut MapBenchRow, lb: &[(i32, i32, i32)]) {
    if lb.is_empty() {
        return;
    }
    let (_, d1, u1) = lb.iter().copied().max().unwrap();
    row.ref_top1_daily = Some(d1);
    row.ref_top1_udons = Some(u1);
    let ours = (row.unique_chains, row.daily_sum, row.udons);
    let better = lb.iter().filter(|&&t| t > ours).count() as i32;
    row.ref_rank = Some(1 + better);
    row.ref_teams = Some(lb.len() as i32);
}

pub fn parse_vn_leaderboard(entry: &JsonVal) -> Vec<(i32, i32, i32)> {
    entry
        .get("leaderboard")
        .and_then(|v| v.as_arr())
        .unwrap_or(&[])
        .iter()
        .filter_map(|item| {
            let c = item.get("chains")?.as_i32()?;
            let d = item.get("daily")?.as_i32()?;
            let u = item.get("udons").and_then(|x| x.as_i32()).unwrap_or(0);
            Some((c, d, u))
        })
        .collect()
}

pub fn parse_jp_leaderboard(tops_doc: Option<&JsonVal>, stem: &str) -> Vec<(i32, i32, i32)> {
    tops_doc
        .and_then(|doc| doc.get(stem))
        .and_then(|v| v.as_arr())
        .unwrap_or(&[])
        .iter()
        .filter_map(|r| {
            let cols = r.as_arr()?;
            let c = cols.get(2)?.as_i32()?;
            let d = cols.get(3)?.as_i32()?;
            let u = cols.get(4).and_then(|x| x.as_i32()).unwrap_or(0);
            Some((c, d, u))
        })
        .collect()
}

fn format_real_rank(row: &MapBenchRow) -> Option<String> {
    match (row.ref_rank, row.ref_teams) {
        (Some(k), Some(n)) => Some(format!("real #{}/{}", k, n)),
        (Some(k), None) => Some(format!("real #{}", k)),
        _ => None,
    }
}

fn suite_deficit_to_top1(rows: &[&MapBenchRow]) -> i32 {
    rows.iter()
        .filter_map(|r| r.ref_top1_daily.map(|d1| (d1 - r.daily_sum).max(0)))
        .sum()
}

fn format_roles_short(roles: &[i32]) -> String {
    roles
        .iter()
        .map(|&r| if r == 1 { 'T' } else { 'P' })
        .collect()
}

fn print_table_header(title: &str) {
    println!("\n=== {} ===", title);
    println!(
        "{:<16} | {:>5} | {:>5} | {:<8} | {:>7} | {:>10} | {:>6} | {:>6} | {:>9} | {:>5} | {:>10} | {:>3} | {:>7}",
        "map", "size", "teams", "roles", "chains", "daily/ceil", "%ceil", "udons", "ref#1", "arena", "real", "inv", "time"
    );
    println!(
        "{:-<16}-+-{:-<5}-+-{:-<5}-+-{:-<8}-+-{:-<7}-+-{:-<10}-+-{:-<6}-+-{:-<6}-+-{:-<9}-+-{:-<5}-+-{:-<10}-+-{:-<3}-+-{:-<7}",
        "", "", "", "", "", "", "", "", "", "", "", "", ""
    );
    let _ = stdout().flush();
}

fn print_table_row(row: &MapBenchRow, width: i32, height: i32) {
    let size_s = format!("{}x{}", width, height);
    let roles_s = format_roles_short(&row.roles);
    let chains_s = format!("{}/{}", row.unique_chains, row.num_chains);
    let daily_s = format!("{}/{}", row.daily_sum, row.ceiling);
    let pct_s = format!("{:.1}%", row.pct_ceiling);
    let ref_s = match (row.ref_top1_daily, row.ref_top1_udons) {
        (Some(d), Some(u)) => format!("{}/{}", d, u),
        (Some(d), None) => format!("{}", d),
        _ => "-".to_string(),
    };
    let arena_s = format!("#{}", row.rank);
    let real_s = format_real_rank(row).unwrap_or_else(|| "-".to_string());
    let time_s = format!("{:.2}s", row.elapsed_sec);
    println!(
        "{:<16} | {:>5} | {:>5} | {:<8} | {:>7} | {:>10} | {:>6} | {:>6} | {:>9} | {:>5} | {:>10} | {:>3} | {:>7}",
        row.map_name,
        size_s,
        row.teams,
        roles_s,
        chains_s,
        daily_s,
        pct_s,
        row.udons,
        ref_s,
        arena_s,
        real_s,
        row.invalid_days,
        time_s
    );
    let _ = stdout().flush();
}

fn print_suite_footer(suite_label: &str, rows: &[MapBenchRow]) {
    if rows.is_empty() {
        println!("--- {}: 0 maps matched filter ---", suite_label);
        return;
    }
    let refs: Vec<&MapBenchRow> = rows.iter().collect();
    let tot_chains: i32 = rows.iter().map(|r| r.unique_chains).sum();
    let max_chains: i32 = rows.iter().map(|r| r.num_chains).sum();
    let tot_daily: i32 = rows.iter().map(|r| r.daily_sum).sum();
    let tot_ceil: i32 = rows.iter().map(|r| r.ceiling).sum();
    let mean_pct: f64 = rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (rows.len() as f64);
    let tot_udons: i32 = rows.iter().map(|r| r.udons).sum();
    let arena1_cnt = rows.iter().filter(|r| r.rank == 1).count();
    let real_maps = rows.iter().filter(|r| r.ref_rank.is_some()).count();
    let real1_cnt = rows.iter().filter(|r| r.ref_rank == Some(1)).count();
    let deficit = suite_deficit_to_top1(&refs);
    let tot_inv: i32 = rows.iter().map(|r| r.invalid_days).sum();
    let tot_sec: f64 = rows.iter().map(|r| r.elapsed_sec).sum();
    println!(
        "--- {} TOTAL ({} maps): chains={}/{}, daily={}/{}, mean_%ceil={:.2}%, udons={}, arena_#1={}/{}, real_#1={}/{}, deficit_to_top1={}, inv={}, time={:.2}s ---",
        suite_label,
        rows.len(),
        tot_chains,
        max_chains,
        tot_daily,
        tot_ceil,
        mean_pct,
        tot_udons,
        arena1_cnt,
        rows.len(),
        real1_cnt,
        real_maps,
        deficit,
        tot_inv,
        tot_sec
    );
    let _ = stdout().flush();
}

fn extract_top1_pair(entry: &JsonVal) -> Option<(i32, i32)> {
    let t1 = entry.get("top1")?;
    if t1.is_null() {
        return None;
    }
    let d = t1.get("daily").and_then(|v| v.as_i32())?;
    let u = t1.get("udons").and_then(|v| v.as_i32()).unwrap_or(0);
    if d <= 0 && u <= 0 && t1.get("team_name").and_then(|s| s.as_str()) == Some("None") {
        return None;
    }
    Some((d, u))
}

pub fn bench_vn_mock_contest(
    repo_root: &Path,
    budget_sec: f64,
    threads: usize,
    filter: Option<&str>,
    verbose_days: bool,
) -> Result<Vec<MapBenchRow>, String> {
    let path = repo_root.join(".bench/vn/mock_contest_maps.json");
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;
    let doc = parse_json(&raw)
        .map_err(|e| format!("failed to parse {}: {}", path.display(), e))?;
    let maps = doc
        .get("maps")
        .and_then(|v| v.as_arr())
        .ok_or_else(|| format!("missing 'maps' array in {}", path.display()))?;

    let eff_threads = resolve_threads(threads);
    print_table_header(&format!(
        "VN Mock Contest 20-Team Arena (budget={:.2}s/day, threads={})",
        budget_sec, eff_threads
    ));

    let mut rows = Vec::new();
    for entry in maps {
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "map entry missing 'name'".to_string())?;
        if !matches_map_filter(name, filter) {
            continue;
        }
        let cfg_val = entry
            .get("config")
            .ok_or_else(|| format!("map {} missing 'config'", name))?;
        let cfg = parse_match_config(cfg_val)
            .map_err(|e| format!("map {} invalid config: {}", name, e))?;
        let ref_top1 = extract_top1_pair(entry);
        let num_teams = cfg.players.max(2);
        let row = run_multi_team_arena_map(
            "mock",
            name,
            &cfg,
            num_teams,
            budget_sec,
            eff_threads,
            ref_top1,
            verbose_days,
        );
        print_table_row(&row, cfg.width, cfg.height);
        rows.push(row);
    }

    print_suite_footer("MOCK", &rows);
    Ok(rows)
}

pub fn bench_vn_practice(
    repo_root: &Path,
    budget_sec: f64,
    threads: usize,
    filter: Option<&str>,
    verbose_days: bool,
) -> Result<Vec<MapBenchRow>, String> {
    bench_vn_practice_with_retries(repo_root, budget_sec, threads, filter, verbose_days, 0)
}

pub fn bench_vn_practice_with_retries(
    repo_root: &Path,
    budget_sec: f64,
    threads: usize,
    filter: Option<&str>,
    verbose_days: bool,
    coverage_retries: usize,
) -> Result<Vec<MapBenchRow>, String> {
    let path = repo_root.join(".bench/vn/practice_maps.json");
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;
    let doc = parse_json(&raw)
        .map_err(|e| format!("failed to parse {}: {}", path.display(), e))?;
    let maps = doc
        .get("maps")
        .and_then(|v| v.as_arr())
        .ok_or_else(|| format!("missing 'maps' array in {}", path.display()))?;

    let eff_threads = resolve_threads(threads);
    print_table_header(&format!(
        "VN Practice Solo Benchmark (budget={:.2}s/day, threads={})",
        budget_sec, eff_threads
    ));

    let mut rows = Vec::new();
    for entry in maps {
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "map entry missing 'name'".to_string())?;
        if !matches_map_filter(name, filter) {
            continue;
        }
        let cfg_val = entry
            .get("config")
            .ok_or_else(|| format!("map {} missing 'config'", name))?;
        let cfg = parse_match_config(cfg_val)
            .map_err(|e| format!("map {} invalid config: {}", name, e))?;
        let ref_top1 = extract_top1_pair(entry);
        let mut row = run_vn_practice_map_with_retries(
            name,
            &cfg,
            budget_sec,
            eff_threads,
            ref_top1,
            verbose_days,
            coverage_retries,
        );
        apply_ref_leaderboard(&mut row, &parse_vn_leaderboard(entry));

        print_table_row(&row, cfg.width, cfg.height);
        rows.push(row);
    }

    print_suite_footer("VN PRACTICE", &rows);
    Ok(rows)
}

pub fn bench_jp_official(
    repo_root: &Path,
    budget_sec: f64,
    threads: usize,
    teams_override: Option<i32>,
    filter: Option<&str>,
    verbose_days: bool,
) -> Result<Vec<MapBenchRow>, String> {
    let maps_dir = repo_root.join("official/jp/maps");
    let rd = fs::read_dir(&maps_dir)
        .map_err(|e| format!("failed to list {}: {}", maps_dir.display(), e))?;

    let mut map_files = Vec::new();
    for item in rd {
        let entry = item.map_err(|e| format!("dir entry error: {}", e))?;
        let p = entry.path();
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.to_ascii_lowercase().ends_with(".json")
            || fname.eq_ignore_ascii_case("example_config.json")
        {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        map_files.push((stem.to_string(), p));
    }
    map_files.sort_by(|a, b| a.0.cmp(&b.0));

    let tops_path = repo_root.join("official/jp/results/top_scores.json");
    let tops_doc = fs::read_to_string(&tops_path)
        .ok()
        .and_then(|s| parse_json(&s).ok());

    let teams = teams_override.unwrap_or(10).max(1);
    let eff_threads = resolve_threads(threads);
    print_table_header(&format!(
        "JP Official 18-Map Benchmark (teams={}, budget={:.2}s/day, threads={})",
        teams, budget_sec, eff_threads
    ));

    let mut rows = Vec::new();
    for (stem, path) in &map_files {
        if !matches_map_filter(stem, filter) {
            continue;
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;
        let val = parse_json(&raw)
            .map_err(|e| format!("failed to parse {}: {}", path.display(), e))?;
        let cfg = parse_match_config(&val)
            .map_err(|e| format!("map {} invalid config: {}", stem, e))?;

        let lb = parse_jp_leaderboard(tops_doc.as_ref(), stem);
        let ref_top1 = lb.first().map(|&(_, d, u)| (d, u));

        let mut row = run_multi_team_arena_map(
            "jp",
            stem,
            &cfg,
            teams,
            budget_sec,
            eff_threads,
            ref_top1,
            verbose_days,
        );
        apply_ref_leaderboard(&mut row, &lb);
        print_table_row(&row, cfg.width, cfg.height);
        rows.push(row);
    }

    print_suite_footer("JP OFFICIAL", &rows);
    Ok(rows)
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn format_utc_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", year, m, d, hh, mm, ss)
}

fn row_to_json(r: &MapBenchRow) -> JsonVal {
    JsonVal::Obj(vec![
        ("suite".to_string(), JsonVal::Str(r.suite.clone())),
        ("map_name".to_string(), JsonVal::Str(r.map_name.clone())),
        ("teams".to_string(), JsonVal::Num(r.teams as f64)),
        (
            "unique_chains".to_string(),
            JsonVal::Num(r.unique_chains as f64),
        ),
        ("num_chains".to_string(), JsonVal::Num(r.num_chains as f64)),
        ("daily_sum".to_string(), JsonVal::Num(r.daily_sum as f64)),
        ("ceiling".to_string(), JsonVal::Num(r.ceiling as f64)),
        ("pct_ceiling".to_string(), JsonVal::Num(round2(r.pct_ceiling))),
        ("udons".to_string(), JsonVal::Num(r.udons as f64)),
        ("arena_rank".to_string(), JsonVal::Num(r.rank as f64)),
        (
            "ref_rank".to_string(),
            r.ref_rank
                .map(|v| JsonVal::Num(v as f64))
                .unwrap_or(JsonVal::Null),
        ),
        (
            "ref_teams".to_string(),
            r.ref_teams
                .map(|v| JsonVal::Num(v as f64))
                .unwrap_or(JsonVal::Null),
        ),
        (
            "real_rank".to_string(),
            format_real_rank(r)
                .map(JsonVal::Str)
                .unwrap_or(JsonVal::Null),
        ),
        (
            "ref_top1_daily".to_string(),
            r.ref_top1_daily
                .map(|v| JsonVal::Num(v as f64))
                .unwrap_or(JsonVal::Null),
        ),
        (
            "ref_top1_udons".to_string(),
            r.ref_top1_udons
                .map(|v| JsonVal::Num(v as f64))
                .unwrap_or(JsonVal::Null),
        ),
        (
            "invalid_days".to_string(),
            JsonVal::Num(r.invalid_days as f64),
        ),
        (
            "elapsed_sec".to_string(),
            JsonVal::Num(round3(r.elapsed_sec)),
        ),
        (
            "roles".to_string(),
            JsonVal::Arr(r.roles.iter().map(|&v| JsonVal::Num(v as f64)).collect()),
        ),
    ])
}

fn suite_summary_json(rows: &[&MapBenchRow]) -> JsonVal {
    let count = rows.len();
    let chains: i32 = rows.iter().map(|r| r.unique_chains).sum();
    let max_chains: i32 = rows.iter().map(|r| r.num_chains).sum();
    let daily: i32 = rows.iter().map(|r| r.daily_sum).sum();
    let ceiling: i32 = rows.iter().map(|r| r.ceiling).sum();
    let mean_pct = if count > 0 {
        round2(rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (count as f64))
    } else {
        0.0
    };
    let udons: i32 = rows.iter().map(|r| r.udons).sum();
    let arena_rank1 = rows.iter().filter(|r| r.rank == 1).count();
    let ref_maps = rows.iter().filter(|r| r.ref_rank.is_some()).count();
    let ref_rank1 = rows.iter().filter(|r| r.ref_rank == Some(1)).count();
    let deficit = suite_deficit_to_top1(rows);
    let inv: i32 = rows.iter().map(|r| r.invalid_days).sum();
    let sec = round3(rows.iter().map(|r| r.elapsed_sec).sum::<f64>());
    JsonVal::Obj(vec![
        ("maps".to_string(), JsonVal::Num(count as f64)),
        ("chains".to_string(), JsonVal::Num(chains as f64)),
        ("max_chains".to_string(), JsonVal::Num(max_chains as f64)),
        ("daily_sum".to_string(), JsonVal::Num(daily as f64)),
        ("ceiling".to_string(), JsonVal::Num(ceiling as f64)),
        ("mean_pct_ceiling".to_string(), JsonVal::Num(mean_pct)),
        ("udons".to_string(), JsonVal::Num(udons as f64)),
        ("arena_rank1_count".to_string(), JsonVal::Num(arena_rank1 as f64)),
        ("ref_maps".to_string(), JsonVal::Num(ref_maps as f64)),
        ("ref_rank1_count".to_string(), JsonVal::Num(ref_rank1 as f64)),
        ("deficit_to_top1".to_string(), JsonVal::Num(deficit as f64)),
        ("invalid_days".to_string(), JsonVal::Num(inv as f64)),
        ("elapsed_sec".to_string(), JsonVal::Num(sec)),
    ])
}

fn write_pretty_json(val: &JsonVal, indent: usize, out: &mut String) {
    match val {
        JsonVal::Null | JsonVal::Bool(_) | JsonVal::Num(_) | JsonVal::Str(_) => {
            out.push_str(&to_json_string(val));
        }
        JsonVal::Arr(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            let all_primitives = items.iter().all(|v| {
                matches!(
                    v,
                    JsonVal::Null | JsonVal::Bool(_) | JsonVal::Num(_) | JsonVal::Str(_)
                )
            });
            if all_primitives && items.len() <= 16 {
                out.push_str(&to_json_string(val));
                return;
            }
            out.push_str("[\n");
            let child_pad = " ".repeat(indent + 2);
            for (i, item) in items.iter().enumerate() {
                out.push_str(&child_pad);
                write_pretty_json(item, indent + 2, out);
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        JsonVal::Obj(pairs) => {
            if pairs.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            let child_pad = " ".repeat(indent + 2);
            for (i, (k, v)) in pairs.iter().enumerate() {
                out.push_str(&child_pad);
                out.push_str(&to_json_string(&JsonVal::Str(k.clone())));
                out.push_str(": ");
                write_pretty_json(v, indent + 2, out);
                if i + 1 < pairs.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
    }
}

pub fn write_bench_results_with_budget(
    repo_root: &Path,
    out_path: &Path,
    rows: &[MapBenchRow],
    budget_sec: Option<f64>,
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {}", parent.display(), e))?;
        }
    }

    let ts = format_utc_iso8601();
    let total_inv: i32 = rows.iter().map(|r| r.invalid_days).sum();
    let total_sec = round3(rows.iter().map(|r| r.elapsed_sec).sum::<f64>());
    let mock_rows: Vec<&MapBenchRow> = rows.iter().filter(|r| r.suite == "mock").collect();
    let vn_rows: Vec<&MapBenchRow> = rows.iter().filter(|r| r.suite == "vn").collect();
    let jp_rows: Vec<&MapBenchRow> = rows.iter().filter(|r| r.suite == "jp").collect();

    let eff_budget = budget_sec.unwrap_or(0.0);

    let mut root_pairs = vec![
        ("timestamp".to_string(), JsonVal::Str(ts.clone())),
        (
            "solver".to_string(),
            JsonVal::Str("rust_v2_standalone".to_string()),
        ),
        ("budget_sec".to_string(), JsonVal::Num(round3(eff_budget))),
        ("total_maps".to_string(), JsonVal::Num(rows.len() as f64)),
        ("invalid_days".to_string(), JsonVal::Num(total_inv as f64)),
        ("elapsed_sec".to_string(), JsonVal::Num(total_sec)),
    ];
    if !mock_rows.is_empty() {
        root_pairs.push(("mock_summary".to_string(), suite_summary_json(&mock_rows)));
    }
    if !vn_rows.is_empty() {
        root_pairs.push(("vn_summary".to_string(), suite_summary_json(&vn_rows)));
    }
    if !jp_rows.is_empty() {
        root_pairs.push(("jp_summary".to_string(), suite_summary_json(&jp_rows)));
    }
    root_pairs.push((
        "rows".to_string(),
        JsonVal::Arr(rows.iter().map(row_to_json).collect()),
    ));

    let doc = JsonVal::Obj(root_pairs);
    let mut pretty = String::new();
    write_pretty_json(&doc, 0, &mut pretty);
    pretty.push('\n');
    fs::write(out_path, pretty.as_bytes())
        .map_err(|e| format!("failed to write {}: {}", out_path.display(), e))?;

    let collab_dir = repo_root.join(".collab");
    fs::create_dir_all(&collab_dir)
        .map_err(|e| format!("failed to create {}: {}", collab_dir.display(), e))?;
    let sb_path = collab_dir.join("scoreboard.jsonl");

    let mut sb_pairs = vec![
        ("timestamp".to_string(), JsonVal::Str(ts)),
        (
            "solver".to_string(),
            JsonVal::Str("rust_v2_standalone".to_string()),
        ),
        ("budget_sec".to_string(), JsonVal::Num(round3(eff_budget))),
        ("invalid_days".to_string(), JsonVal::Num(total_inv as f64)),
    ];
    if !mock_rows.is_empty() {
        let mc: i32 = mock_rows.iter().map(|r| r.unique_chains).sum();
        let md: i32 = mock_rows.iter().map(|r| r.daily_sum).sum();
        let mceil: i32 = mock_rows.iter().map(|r| r.ceiling).sum();
        let mu: i32 = mock_rows.iter().map(|r| r.udons).sum();
        let mpct = round2(
            mock_rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (mock_rows.len() as f64),
        );
        let mr1 = mock_rows.iter().filter(|r| r.rank == 1).count();
        let minv: i32 = mock_rows.iter().map(|r| r.invalid_days).sum();
        sb_pairs.push(("mock_maps".to_string(), JsonVal::Num(mock_rows.len() as f64)));
        sb_pairs.push(("mock_chains".to_string(), JsonVal::Num(mc as f64)));
        sb_pairs.push(("mock_daily".to_string(), JsonVal::Num(md as f64)));
        sb_pairs.push(("mock_ceiling".to_string(), JsonVal::Num(mceil as f64)));
        sb_pairs.push(("mock_mean_pct".to_string(), JsonVal::Num(mpct)));
        sb_pairs.push(("mock_udons".to_string(), JsonVal::Num(mu as f64)));
        sb_pairs.push(("mock_rank1".to_string(), JsonVal::Num(mr1 as f64)));
        sb_pairs.push(("mock_invalid_days".to_string(), JsonVal::Num(minv as f64)));
    }
    if !vn_rows.is_empty() {
        let vc: i32 = vn_rows.iter().map(|r| r.unique_chains).sum();
        let vd: i32 = vn_rows.iter().map(|r| r.daily_sum).sum();
        let vceil: i32 = vn_rows.iter().map(|r| r.ceiling).sum();
        let vu: i32 = vn_rows.iter().map(|r| r.udons).sum();
        let vpct = round2(
            vn_rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (vn_rows.len() as f64),
        );
        let vr1 = vn_rows.iter().filter(|r| r.rank == 1).count();
        let vrr1 = vn_rows.iter().filter(|r| r.ref_rank == Some(1)).count();
        let vdef = suite_deficit_to_top1(&vn_rows);
        let vinv: i32 = vn_rows.iter().map(|r| r.invalid_days).sum();
        sb_pairs.push(("vn_maps".to_string(), JsonVal::Num(vn_rows.len() as f64)));
        sb_pairs.push(("vn_chains".to_string(), JsonVal::Num(vc as f64)));
        sb_pairs.push(("vn_daily".to_string(), JsonVal::Num(vd as f64)));
        sb_pairs.push(("vn_ceiling".to_string(), JsonVal::Num(vceil as f64)));
        sb_pairs.push(("vn_mean_pct".to_string(), JsonVal::Num(vpct)));
        sb_pairs.push(("vn_udons".to_string(), JsonVal::Num(vu as f64)));
        sb_pairs.push(("vn_arena_rank1".to_string(), JsonVal::Num(vr1 as f64)));
        sb_pairs.push(("vn_real_rank1".to_string(), JsonVal::Num(vrr1 as f64)));
        sb_pairs.push(("vn_deficit_to_top1".to_string(), JsonVal::Num(vdef as f64)));
        sb_pairs.push(("vn_invalid_days".to_string(), JsonVal::Num(vinv as f64)));
    }
    if !jp_rows.is_empty() {
        let jc: i32 = jp_rows.iter().map(|r| r.unique_chains).sum();
        let jd: i32 = jp_rows.iter().map(|r| r.daily_sum).sum();
        let jceil: i32 = jp_rows.iter().map(|r| r.ceiling).sum();
        let ju: i32 = jp_rows.iter().map(|r| r.udons).sum();
        let jpct = round2(
            jp_rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (jp_rows.len() as f64),
        );
        let jr1 = jp_rows.iter().filter(|r| r.rank == 1).count();
        let jrr1 = jp_rows.iter().filter(|r| r.ref_rank == Some(1)).count();
        let jdef = suite_deficit_to_top1(&jp_rows);
        let jinv: i32 = jp_rows.iter().map(|r| r.invalid_days).sum();
        sb_pairs.push(("jp_maps".to_string(), JsonVal::Num(jp_rows.len() as f64)));
        sb_pairs.push(("jp_chains".to_string(), JsonVal::Num(jc as f64)));
        sb_pairs.push(("jp_daily".to_string(), JsonVal::Num(jd as f64)));
        sb_pairs.push(("jp_ceiling".to_string(), JsonVal::Num(jceil as f64)));
        sb_pairs.push(("jp_mean_pct".to_string(), JsonVal::Num(jpct)));
        sb_pairs.push(("jp_udons".to_string(), JsonVal::Num(ju as f64)));
        sb_pairs.push(("jp_arena_rank1".to_string(), JsonVal::Num(jr1 as f64)));
        sb_pairs.push(("jp_real_rank1".to_string(), JsonVal::Num(jrr1 as f64)));
        sb_pairs.push(("jp_deficit_to_top1".to_string(), JsonVal::Num(jdef as f64)));
        sb_pairs.push(("jp_invalid_days".to_string(), JsonVal::Num(jinv as f64)));
    }

    let per_map_pairs: Vec<(String, JsonVal)> = rows
        .iter()
        .map(|r| {
            let mut key = String::new();
            if rows.iter().any(|o| o.map_name == r.map_name && o.suite != r.suite) {
                let _ = write!(key, "{}:{}", r.suite, r.map_name);
            } else {
                key.push_str(&r.map_name);
            }
            let mut mp = vec![
                ("daily".to_string(), JsonVal::Num(r.daily_sum as f64)),
                ("udons".to_string(), JsonVal::Num(r.udons as f64)),
                ("arena_rank".to_string(), JsonVal::Num(r.rank as f64)),
            ];
            if let Some(rr) = r.ref_rank {
                mp.push(("ref_rank".to_string(), JsonVal::Num(rr as f64)));
            }
            (key, JsonVal::Obj(mp))
        })
        .collect();
    sb_pairs.push(("per_map".to_string(), JsonVal::Obj(per_map_pairs)));

    let mut line = to_json_string(&JsonVal::Obj(sb_pairs));
    line.push('\n');
    let mut fh = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&sb_path)
        .map_err(|e| format!("failed to open {}: {}", sb_path.display(), e))?;
    fh.write_all(line.as_bytes())
        .map_err(|e| format!("failed to append {}: {}", sb_path.display(), e))?;

    Ok(())
}

pub fn write_bench_results(
    repo_root: &Path,
    out_path: &Path,
    rows: &[MapBenchRow],
) -> Result<(), String> {
    write_bench_results_with_budget(repo_root, out_path, rows, None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossClass {
    UnreachableSteps,
    UnreachableFuel,
    ReachableMissed,
}

impl LossClass {
    pub fn as_str(self) -> &'static str {
        match self {
            LossClass::UnreachableSteps => "UNREACHABLE_STEPS",
            LossClass::UnreachableFuel => "UNREACHABLE_FUEL",
            LossClass::ReachableMissed => "REACHABLE_MISSED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissedChainDiag {
    pub chain_idx: usize,
    pub brand: i32,
    pub class: LossClass,
    pub min_steps: Option<i32>,
    pub min_fuel_deficit: Option<i32>,
    pub tanker_rescuable: bool,
}

fn propagate_step_fuel_dp(grid: &GridInfo, ds: usize, tanker_mode: bool, dp: &mut [i32]) {
    let n = grid.n;
    for t in 0..ds {
        let row_t = t * n;
        let row_next = (t + 1) * n;
        for u in 0..n {
            if dp[row_t + u] < dp[row_next + u] {
                dp[row_next + u] = dp[row_t + u];
            }
        }
        for u in 0..n {
            let cur_f = dp[row_t + u];
            if cur_f >= INF_DIST || grid.is_pond[u] != 0 {
                continue;
            }
            let sc = grid.step_cost[u].max(1) as usize;
            if t + sc > ds {
                continue;
            }
            let fc = if tanker_mode { 0 } else { grid.fuel_cost[u] as i32 };
            let nf = cur_f + fc;
            let dst_row = (t + sc) * n;
            for dir in 0..6 {
                let nb = grid.neigh[u][dir];
                if nb >= 0 {
                    let v = nb as usize;
                    if nf < dp[dst_row + v] {
                        dp[dst_row + v] = nf;
                    }
                }
            }
        }
    }
}

/// Exact step/fuel DP classifier for every chain not in `collected_mask`.
pub fn classify_day_missed_chains(
    cfg: &MatchConfig,
    grid: &GridInfo,
    day_steps: i32,
    roles: &[i32],
    start_cells: &[i32],
    start_fuels: &[i32],
    collected_mask: &BitMask256,
) -> Vec<MissedChainDiag> {
    let ds = day_steps.max(0) as usize;
    let n = grid.n;
    let na = cfg.num_agents.min(roles.len()).min(start_cells.len()).min(start_fuels.len());

    let mut tanker_dp = vec![INF_DIST; (ds + 1) * n];
    let mut any_tanker = false;
    for r in 0..na {
        if roles[r] == 1 && start_cells[r] >= 0 && (start_cells[r] as usize) < n {
            tanker_dp[start_cells[r] as usize] = 0;
            any_tanker = true;
        }
    }
    if any_tanker {
        propagate_step_fuel_dp(grid, ds, true, &mut tanker_dp);
    }

    struct PatrolReach {
        init_fuel: i32,
        solo_dp: Vec<i32>,
        rescued: Vec<bool>,
    }
    let mut patrols = Vec::new();
    for a in 0..na {
        if roles[a] != 0 || start_cells[a] < 0 || (start_cells[a] as usize) >= n {
            continue;
        }
        let coloc = (0..na).any(|r| roles[r] == 1 && start_cells[r] == start_cells[a]);
        let init_fuel = if coloc { cfg.fuel_limit } else { start_fuels[a] };
        let mut solo_dp = vec![INF_DIST; (ds + 1) * n];
        solo_dp[start_cells[a] as usize] = 0;
        propagate_step_fuel_dp(grid, ds, false, &mut solo_dp);

        let mut rescued = vec![false; n];
        for v in 0..n {
            if solo_dp[ds * n + v] <= init_fuel {
                rescued[v] = true;
            }
        }
        if any_tanker {
            let mut cur_dp = solo_dp.clone();
            let mut cur_cap = init_fuel;
            for _ in 0..2 {
                let mut next_dp = vec![INF_DIST; (ds + 1) * n];
                for t in 0..=ds {
                    let off = t * n;
                    for m in 0..n {
                        if cur_dp[off + m] <= cur_cap && tanker_dp[off + m] == 0 {
                            next_dp[off + m] = 0;
                        }
                    }
                }
                propagate_step_fuel_dp(grid, ds, false, &mut next_dp);
                for v in 0..n {
                    if next_dp[ds * n + v] <= cfg.fuel_limit {
                        rescued[v] = true;
                    }
                }
                cur_dp = next_dp;
                cur_cap = cfg.fuel_limit;
            }
        }
        patrols.push(PatrolReach {
            init_fuel,
            solo_dp,
            rescued,
        });
    }

    let mut out = Vec::new();
    for c in 0..cfg.num_chains {
        if collected_mask.get(c as i32) {
            continue;
        }
        let brand = cfg.chain_ids_sorted.get(c).copied().unwrap_or(c as i32);
        let mut min_steps: Option<i32> = None;
        let mut solo_ok = false;
        let mut tanker_ok = false;
        let mut min_deficit: Option<i32> = None;

        for sp in 0..cfg.num_spots {
            if cfg.spot_chain[sp] != c as i32 || cfg.spot_stock[sp] <= 0 {
                continue;
            }
            let v = cfg.spot_cell[sp] as usize;
            for p in &patrols {
                if p.solo_dp[ds * n + v] >= INF_DIST {
                    continue;
                }
                if let Some(ts) = (0..=ds).find(|&t| p.solo_dp[t * n + v] < INF_DIST) {
                    min_steps = Some(min_steps.map_or(ts as i32, |m| m.min(ts as i32)));
                }
                let f_need = p.solo_dp[ds * n + v];
                if f_need <= p.init_fuel {
                    solo_ok = true;
                } else {
                    let def = f_need - p.init_fuel;
                    min_deficit = Some(min_deficit.map_or(def, |m| m.min(def)));
                }
                if p.rescued[v] {
                    tanker_ok = true;
                }
            }
        }

        let class = if min_steps.is_none() {
            LossClass::UnreachableSteps
        } else if solo_ok {
            LossClass::ReachableMissed
        } else {
            LossClass::UnreachableFuel
        };
        out.push(MissedChainDiag {
            chain_idx: c,
            brand,
            class,
            min_steps,
            min_fuel_deficit: if class == LossClass::UnreachableFuel { min_deficit } else { None },
            tanker_rescuable: class == LossClass::UnreachableFuel && tanker_ok,
        });
    }
    out
}

const CHECKPOINT_SCHEMA_VERSION: i32 = 1;
const SOLO_SEED_POLICY: &str = "vn_solo_v0";

fn compute_map_hash(cfg: &MatchConfig) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(cfg.width as u64);
    mix(cfg.height as u64);
    mix(cfg.players as u64);
    mix(cfg.fuel_limit as u64);
    mix(cfg.busy.to_bits());
    mix(cfg.jammed.to_bits());
    for &t in &cfg.terrain {
        mix(t as u64);
    }
    for &a in &cfg.agent_starts {
        mix(a as u64);
    }
    for &ds in &cfg.day_steps {
        mix(ds as u64);
    }
    for sp in &cfg.spots {
        mix(sp.pos as u64);
        mix(sp.brand as u64);
        mix(sp.stocks as u64);
    }
    format!("0x{:016x}", h)
}

fn encode_mask_hex(m: &BitMask256) -> JsonVal {
    JsonVal::Arr(
        m.w.iter()
            .map(|&w| JsonVal::Str(format!("0x{:016x}", w)))
            .collect(),
    )
}

fn decode_mask_hex(v: &JsonVal) -> Result<BitMask256, String> {
    let arr = v
        .as_arr()
        .ok_or_else(|| "match_mask must be a 4-element hex array".to_string())?;
    if arr.len() != 4 {
        return Err(format!("match_mask length {} != 4", arr.len()));
    }
    let mut out = BitMask256::default();
    for (i, item) in arr.iter().enumerate() {
        let s = item
            .as_str()
            .ok_or_else(|| format!("match_mask[{}] must be a hex string", i))?;
        let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
        out.w[i] = u64::from_str_radix(hex, 16)
            .map_err(|e| format!("invalid hex in match_mask[{}] '{}': {}", i, s, e))?;
    }
    Ok(out)
}

fn extract_solo_spot_tours(
    eff_cfg: &MatchConfig,
    t0_trace: &SimTraceResult,
) -> Option<Vec<Vec<i32>>> {
    let target = eff_cfg.num_chains as i32;
    if eff_cfg.players == 1 && t0_trace.valid && t0_trace.daily_chains >= target - 2 {
        let na = eff_cfg.num_agents;
        let mut tours = vec![Vec::new(); na];
        let mut seen = [BitMask256::default(); crate::grid::MAX_AGENTS];
        for cells in t0_trace.trace_cells.iter().skip(1) {
            for a in 0..na {
                let spot = eff_cfg.cell_spot[cells[a] as usize];
                if spot >= 0 && t0_trace.agent_collected_spots[a].get(spot) && !seen[a].get(spot) {
                    seen[a].set(spot);
                    tours[a].push(spot);
                }
            }
        }
        Some(tours)
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SoloDayCheckpoint {
    version: i32,
    map_hash: String,
    day: usize,
    seed_policy: String,
    roles: Vec<i32>,
    positions: Vec<i32>,
    fuels: Vec<i32>,
    match_mask: BitMask256,
    accum_daily_chains: i32,
    accum_udons: i32,
    invalid_days: i32,
    prev_spot_tours: Option<Vec<Vec<i32>>>,
    preceding_stays: Vec<(usize, Vec<i32>)>,
    recorded_road_state: Vec<i32>,
}

impl SoloDayCheckpoint {
    fn capture(
        eff_cfg: &MatchConfig,
        map_hash: &str,
        day: usize,
        roles: &[i32],
        tracker: &TrafficTracker,
        team: &TeamRuntimeState,
        invalid_days: i32,
        spot_tours: Option<&[Vec<i32>]>,
        road_state: &[i32],
    ) -> Self {
        let mut preceding_stays = Vec::new();
        for k in [day.saturating_sub(2), day.saturating_sub(1)] {
            if k >= 1 && preceding_stays.iter().all(|&(ek, _)| ek != k) {
                let row = tracker
                    .daily_stops
                    .get(k)
                    .cloned()
                    .unwrap_or_else(|| vec![0i32; eff_cfg.num_cells]);
                preceding_stays.push((k, row));
            }
        }
        Self {
            version: CHECKPOINT_SCHEMA_VERSION,
            map_hash: map_hash.to_string(),
            day,
            seed_policy: SOLO_SEED_POLICY.to_string(),
            roles: roles.to_vec(),
            positions: team.agent_cells.clone(),
            fuels: team.agent_fuels.clone(),
            match_mask: team.match_chains,
            accum_daily_chains: team.daily_sum,
            accum_udons: team.udons,
            invalid_days,
            prev_spot_tours: spot_tours.map(|s| s.to_vec()),
            preceding_stays,
            recorded_road_state: road_state.to_vec(),
        }
    }

    fn to_json(&self) -> JsonVal {
        let tours_val = match &self.prev_spot_tours {
            Some(tours) => JsonVal::Arr(
                tours
                    .iter()
                    .map(|t| JsonVal::Arr(t.iter().map(|&s| JsonVal::Num(s as f64)).collect()))
                    .collect(),
            ),
            None => JsonVal::Null,
        };
        let stays_val = JsonVal::Arr(
            self.preceding_stays
                .iter()
                .map(|(d, row)| {
                    JsonVal::Obj(vec![
                        ("day".to_string(), JsonVal::Num(*d as f64)),
                        (
                            "stays".to_string(),
                            JsonVal::Arr(row.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
                        ),
                    ])
                })
                .collect(),
        );
        JsonVal::Obj(vec![
            ("version".to_string(), JsonVal::Num(self.version as f64)),
            ("map_hash".to_string(), JsonVal::Str(self.map_hash.clone())),
            ("day".to_string(), JsonVal::Num(self.day as f64)),
            ("seed_policy".to_string(), JsonVal::Str(self.seed_policy.clone())),
            (
                "roles".to_string(),
                JsonVal::Arr(self.roles.iter().map(|&r| JsonVal::Num(r as f64)).collect()),
            ),
            (
                "positions".to_string(),
                JsonVal::Arr(self.positions.iter().map(|&c| JsonVal::Num(c as f64)).collect()),
            ),
            (
                "fuels".to_string(),
                JsonVal::Arr(self.fuels.iter().map(|&f| JsonVal::Num(f as f64)).collect()),
            ),
            ("match_mask".to_string(), encode_mask_hex(&self.match_mask)),
            ("accum_daily_chains".to_string(), JsonVal::Num(self.accum_daily_chains as f64)),
            ("accum_udons".to_string(), JsonVal::Num(self.accum_udons as f64)),
            ("invalid_days".to_string(), JsonVal::Num(self.invalid_days as f64)),
            ("prev_spot_tours".to_string(), tours_val),
            ("preceding_stays".to_string(), stays_val),
            (
                "recorded_road_state".to_string(),
                JsonVal::Arr(
                    self.recorded_road_state
                        .iter()
                        .map(|&s| JsonVal::Num(s as f64))
                        .collect(),
                ),
            ),
        ])
    }

    fn parse_i32_vec(v: Option<&JsonVal>, name: &str) -> Result<Vec<i32>, String> {
        let arr = v
            .and_then(|x| x.as_arr())
            .ok_or_else(|| format!("missing or invalid array '{}'", name))?;
        arr.iter()
            .enumerate()
            .map(|(i, x)| {
                x.as_i32()
                    .ok_or_else(|| format!("invalid integer at {}[{}]", name, i))
            })
            .collect()
    }

    fn from_json(v: &JsonVal) -> Result<Self, String> {
        let version = v
            .get("version")
            .and_then(|x| x.as_i32())
            .ok_or_else(|| "missing checkpoint version".to_string())?;
        let map_hash = v
            .get("map_hash")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "missing checkpoint map_hash".to_string())?
            .to_string();
        let day = v
            .get("day")
            .and_then(|x| x.as_i32())
            .filter(|&d| d >= 1)
            .ok_or_else(|| "missing or invalid checkpoint day".to_string())?
            as usize;
        let seed_policy = v
            .get("seed_policy")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "missing checkpoint seed_policy".to_string())?
            .to_string();
        let roles = Self::parse_i32_vec(v.get("roles"), "roles")?;
        let positions = Self::parse_i32_vec(v.get("positions"), "positions")?;
        let fuels = Self::parse_i32_vec(v.get("fuels"), "fuels")?;
        let match_mask = decode_mask_hex(
            v.get("match_mask")
                .ok_or_else(|| "missing checkpoint match_mask".to_string())?,
        )?;
        let accum_daily_chains = v
            .get("accum_daily_chains")
            .and_then(|x| x.as_i32())
            .ok_or_else(|| "missing accum_daily_chains".to_string())?;
        let accum_udons = v
            .get("accum_udons")
            .and_then(|x| x.as_i32())
            .ok_or_else(|| "missing accum_udons".to_string())?;
        let invalid_days = v
            .get("invalid_days")
            .and_then(|x| x.as_i32())
            .ok_or_else(|| "missing invalid_days".to_string())?;
        let prev_spot_tours = match v.get("prev_spot_tours") {
            None | Some(JsonVal::Null) => None,
            Some(tv) => {
                let outer = tv
                    .as_arr()
                    .ok_or_else(|| "prev_spot_tours must be null or array".to_string())?;
                let mut tours = Vec::with_capacity(outer.len());
                for (ai, inner) in outer.iter().enumerate() {
                    tours.push(Self::parse_i32_vec(
                        Some(inner),
                        &format!("prev_spot_tours[{}]", ai),
                    )?);
                }
                Some(tours)
            }
        };
        let ps_arr = v
            .get("preceding_stays")
            .and_then(|x| x.as_arr())
            .ok_or_else(|| "missing preceding_stays".to_string())?;
        let mut preceding_stays = Vec::with_capacity(ps_arr.len());
        for (idx, item) in ps_arr.iter().enumerate() {
            let sd = item
                .get("day")
                .and_then(|x| x.as_i32())
                .filter(|&d| d >= 1)
                .ok_or_else(|| format!("invalid preceding_stays[{}].day", idx))?
                as usize;
            let row = Self::parse_i32_vec(
                item.get("stays"),
                &format!("preceding_stays[{}].stays", idx),
            )?;
            preceding_stays.push((sd, row));
        }
        let recorded_road_state =
            Self::parse_i32_vec(v.get("recorded_road_state"), "recorded_road_state")?;
        Ok(Self {
            version,
            map_hash,
            day,
            seed_policy,
            roles,
            positions,
            fuels,
            match_mask,
            accum_daily_chains,
            accum_udons,
            invalid_days,
            prev_spot_tours,
            preceding_stays,
            recorded_road_state,
        })
    }

    fn restore(
        &self,
        eff_cfg: &MatchConfig,
        expected_hash: &str,
    ) -> Result<(Vec<i32>, TrafficTracker, TeamRuntimeState, i32, Option<Vec<Vec<i32>>>), String>
    {
        if self.version != CHECKPOINT_SCHEMA_VERSION {
            return Err(format!(
                "unsupported checkpoint version {} (expected {})",
                self.version, CHECKPOINT_SCHEMA_VERSION
            ));
        }
        if self.map_hash != expected_hash {
            return Err(format!(
                "checkpoint map_hash {} != current map_hash {}",
                self.map_hash, expected_hash
            ));
        }
        if self.seed_policy != SOLO_SEED_POLICY {
            return Err(format!(
                "checkpoint seed_policy '{}' != '{}'",
                self.seed_policy, SOLO_SEED_POLICY
            ));
        }
        if self.roles.len() != eff_cfg.num_agents
            || self.positions.len() != eff_cfg.num_agents
            || self.fuels.len() != eff_cfg.num_agents
        {
            return Err("checkpoint agent array length mismatch".to_string());
        }
        let mut tracker = TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed);
        for (sd, stays) in &self.preceding_stays {
            if stays.len() != eff_cfg.num_cells {
                return Err(format!(
                    "preceding_stays day {} length {} != num_cells {}",
                    sd,
                    stays.len(),
                    eff_cfg.num_cells
                ));
            }
            tracker.record_stays(*sd, stays, &eff_cfg.is_road);
        }
        let recomputed_rs =
            tracker.compute_road_state(self.day, eff_cfg.num_cells, &eff_cfg.is_road, 1);
        if recomputed_rs != self.recorded_road_state {
            return Err(format!(
                "recomputed road_state at day {} does not match recorded_road_state",
                self.day
            ));
        }
        let team = TeamRuntimeState {
            agent_cells: self.positions.clone(),
            agent_fuels: self.fuels.clone(),
            match_chains: self.match_mask,
            daily_sum: self.accum_daily_chains,
            udons: self.accum_udons,
        };
        Ok((
            self.roles.clone(),
            tracker,
            team,
            self.invalid_days,
            self.prev_spot_tours.clone(),
        ))
    }
}

fn find_checkpoint_in_doc(doc: &JsonVal, day: usize) -> Result<SoloDayCheckpoint, String> {
    let cps = doc
        .get("checkpoints")
        .and_then(|x| x.as_arr())
        .ok_or_else(|| "state-in JSON missing 'checkpoints' array".to_string())?;
    for item in cps {
        if item.get("day").and_then(|x| x.as_i32()) == Some(day as i32) {
            return SoloDayCheckpoint::from_json(item);
        }
    }
    Err(format!("checkpoint for day {} not found in state-in JSON", day))
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
struct SoloReplayStepOut {
    day: usize,
    road_state: Vec<i32>,
    end_cells: Vec<i32>,
    end_fuels: Vec<i32>,
    daily_mask: BitMask256,
    end_match_mask: BitMask256,
    accum_daily_chains: i32,
    accum_udons: i32,
    next_spot_tours: Option<Vec<Vec<i32>>>,
}

#[cfg(test)]
fn record_solo_actions_to_checkpoint_json(
    cfg: &MatchConfig,
    roles: &[i32],
    daily_wire_actions: &[Vec<Vec<i32>>],
) -> Result<(String, Vec<SoloReplayStepOut>), String> {
    use crate::wire::decode_wire_plan;
    let mut eff_cfg = cfg.clone();
    eff_cfg.players = 1;
    let n_days = eff_cfg.day_steps.len();
    if daily_wire_actions.len() != n_days {
        return Err("daily_wire_actions length != n_days".to_string());
    }
    let map_hash = compute_map_hash(&eff_cfg);
    let na = eff_cfg.num_agents;
    let mut tracker = TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed);
    let mut team = TeamRuntimeState::new(&eff_cfg);
    let mut invalid_days = 0i32;
    let mut spot_tours: Option<Vec<Vec<i32>>> = None;
    let mut cp_jsons = Vec::with_capacity(n_days + 1);
    let mut day_jsons = Vec::with_capacity(n_days);
    let mut steps_out = Vec::with_capacity(n_days);

    for d in 1..=n_days {
        let road_state = tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, 1);
        let cp = SoloDayCheckpoint::capture(
            &eff_cfg,
            &map_hash,
            d,
            roles,
            &tracker,
            &team,
            invalid_days,
            spot_tours.as_deref(),
            &road_state,
        );
        cp_jsons.push(cp.to_json());

        let grid = GridInfo::new(eff_cfg.width, eff_cfg.height, &eff_cfg.terrain, &road_state);
        let plan = decode_wire_plan(&grid, &team.agent_cells, &daily_wire_actions[d - 1])?;
        let tr = simulate_day_trace(
            &grid,
            eff_cfg.day_steps[d - 1],
            eff_cfg.fuel_limit,
            eff_cfg.num_spots,
            na,
            &eff_cfg.cell_spot,
            &eff_cfg.spot_chain,
            &eff_cfg.spot_stock,
            roles,
            &team.agent_cells,
            &team.agent_fuels,
            None,
            &plan,
            true,
        );
        if !tr.valid {
            return Err(format!("day {} recorded actions invalid: err={}", d, tr.error_code));
        }
        spot_tours = extract_solo_spot_tours(&eff_cfg, &tr);
        tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
        team.apply_trace(na, &tr);
        let wire_enc = encode_wire_plan(na, &plan);
        let act_json = JsonVal::Arr(
            wire_enc
                .iter()
                .map(|seq| JsonVal::Arr(seq.iter().map(|&v| JsonVal::Num(v as f64)).collect()))
                .collect(),
        );
        day_jsons.push(JsonVal::Obj(vec![
            ("day".to_string(), JsonVal::Num(d as f64)),
            ("accepted_actions".to_string(), act_json),
        ]));
        steps_out.push(SoloReplayStepOut {
            day: d,
            road_state,
            end_cells: team.agent_cells.clone(),
            end_fuels: team.agent_fuels.clone(),
            daily_mask: tr.daily_chain_mask,
            end_match_mask: team.match_chains,
            accum_daily_chains: team.daily_sum,
            accum_udons: team.udons,
            next_spot_tours: spot_tours.clone(),
        });
        let _ = &mut invalid_days;
    }

    let doc = JsonVal::Obj(vec![
        ("version".to_string(), JsonVal::Num(CHECKPOINT_SCHEMA_VERSION as f64)),
        ("map_hash".to_string(), JsonVal::Str(map_hash)),
        ("checkpoints".to_string(), JsonVal::Arr(cp_jsons)),
        ("days".to_string(), JsonVal::Arr(day_jsons)),
    ]);
    Ok((to_json_string(&doc), steps_out))
}

#[cfg(test)]
fn replay_recorded_window_from_checkpoint(
    cfg: &MatchConfig,
    doc: &JsonVal,
    from_day: usize,
    to_day: usize,
) -> Result<Vec<SoloReplayStepOut>, String> {
    use crate::wire::decode_wire_plan;
    let mut eff_cfg = cfg.clone();
    eff_cfg.players = 1;
    let n_days = eff_cfg.day_steps.len();
    if from_day == 0 || to_day == 0 || from_day > to_day || to_day > n_days {
        return Err(format!("invalid replay window {}..={} for {} days", from_day, to_day, n_days));
    }
    let map_hash = compute_map_hash(&eff_cfg);
    let cp = find_checkpoint_in_doc(doc, from_day)?;
    let (roles, mut tracker, mut team, _inv, _) = cp.restore(&eff_cfg, &map_hash)?;
    let mut spot_tours;
    let days_arr = doc
        .get("days")
        .and_then(|x| x.as_arr())
        .ok_or_else(|| "missing days array in checkpoint doc".to_string())?;
    let na = eff_cfg.num_agents;
    let mut out = Vec::with_capacity(to_day - from_day + 1);

    for d in from_day..=to_day {
        let day_entry = days_arr
            .iter()
            .find(|item| item.get("day").and_then(|x| x.as_i32()) == Some(d as i32))
            .ok_or_else(|| format!("recorded actions for day {} not found", d))?;
        let raw_acts = day_entry
            .get("accepted_actions")
            .and_then(|x| x.as_arr())
            .ok_or_else(|| format!("missing accepted_actions on day {}", d))?;
        let mut wire: Vec<Vec<i32>> = Vec::with_capacity(raw_acts.len());
        for (ai, av) in raw_acts.iter().enumerate() {
            wire.push(SoloDayCheckpoint::parse_i32_vec(
                Some(av),
                &format!("accepted_actions[{}]", ai),
            )?);
        }
        let road_state = tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, 1);
        let grid = GridInfo::new(eff_cfg.width, eff_cfg.height, &eff_cfg.terrain, &road_state);
        let plan = decode_wire_plan(&grid, &team.agent_cells, &wire)?;
        let tr = simulate_day_trace(
            &grid,
            eff_cfg.day_steps[d - 1],
            eff_cfg.fuel_limit,
            eff_cfg.num_spots,
            na,
            &eff_cfg.cell_spot,
            &eff_cfg.spot_chain,
            &eff_cfg.spot_stock,
            &roles,
            &team.agent_cells,
            &team.agent_fuels,
            None,
            &plan,
            true,
        );
        if !tr.valid {
            return Err(format!("replayed day {} invalid: err={}", d, tr.error_code));
        }
        spot_tours = extract_solo_spot_tours(&eff_cfg, &tr);
        tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
        team.apply_trace(na, &tr);
        out.push(SoloReplayStepOut {
            day: d,
            road_state,
            end_cells: team.agent_cells.clone(),
            end_fuels: team.agent_fuels.clone(),
            daily_mask: tr.daily_chain_mask,
            end_match_mask: team.match_chains,
            accum_daily_chains: team.daily_sum,
            accum_udons: team.udons,
            next_spot_tours: spot_tours.clone(),
        });
    }
    Ok(out)
}

pub fn diagnose_map(
    repo_root: &Path,
    map_name: &str,
    cfg_json: &JsonVal,
    teams: i32,
    budget_sec: f64,
    threads: usize,
    out_path: &Path,
) -> Result<(), String> {
    diagnose_map_ext(
        repo_root, map_name, cfg_json, teams, budget_sec, threads, out_path, 1, None, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn diagnose_map_ext(
    repo_root: &Path,
    map_name: &str,
    cfg_json: &JsonVal,
    teams: i32,
    budget_sec: f64,
    threads: usize,
    out_path: &Path,
    from_day: usize,
    to_day: Option<usize>,
    state_in: Option<&Path>,
) -> Result<(), String> {
    let cfg = parse_match_config(cfg_json).map_err(|e| format!("{}: {}", map_name, e))?;
    let n_days = cfg.day_steps.len();
    let end_day = to_day.unwrap_or(n_days);
    if from_day == 0 || end_day == 0 || from_day > end_day || end_day > n_days {
        return Err(format!(
            "invalid day window {}..={} for {}-day map {}",
            from_day, end_day, n_days, map_name
        ));
    }
    if from_day > 1 && state_in.is_none() {
        return Err("diagnose --from-day > 1 requires --state-in <FILE>".to_string());
    }
    let eff_teams = teams.max(1);
    let windowed = from_day > 1 || to_day.is_some() || state_in.is_some();
    if windowed && eff_teams != 1 {
        return Err("windowed replay currently supports solo VN (--teams 1) only".to_string());
    }

    let tops_doc = fs::read_to_string(repo_root.join("official/jp/results/top_scores.json"))
        .ok()
        .and_then(|s| parse_json(&s).ok());
    let jp_lb = parse_jp_leaderboard(tops_doc.as_ref(), map_name);
    let ref_top1 = jp_lb.first().map(|&(_, d, u)| (d, u));

    let mut cp_jsons: Vec<JsonVal> = Vec::new();
    let mut day_actions_jsons: Vec<Option<JsonVal>> = Vec::new();
    let mut prefix_summary_opt: Option<(i32, i32)> = None;
    let mut window_summary_opt: Option<(usize, usize, i32, i32, i32)> = None;
    let mut map_hash_opt: Option<String> = None;

    let (mut row, detail, solved_start_day) = if eff_teams == 1 {
        let t_start = Instant::now();
        let eff_threads = resolve_threads(threads);
        let mut eff_cfg = cfg.clone();
        eff_cfg.players = 1;
        let na = eff_cfg.num_agents;
        let map_hash = compute_map_hash(&eff_cfg);
        map_hash_opt = Some(map_hash.clone());

        let (roles, mut tracker, mut team, mut invalid_days, mut spot_tours) =
            if let Some(in_path) = state_in {
                let raw_in = fs::read_to_string(in_path)
                    .map_err(|e| format!("read {}: {}", in_path.display(), e))?;
                let in_doc = parse_json(&raw_in)
                    .map_err(|e| format!("parse {}: {}", in_path.display(), e))?;
                let cp = find_checkpoint_in_doc(&in_doc, from_day)?;
                cp.restore(&eff_cfg, &map_hash)?
            } else {
                let r = allocate_fleet_roles(&eff_cfg, 250.0);
                (
                    r,
                    TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed),
                    TeamRuntimeState::new(&eff_cfg),
                    0i32,
                    None,
                )
            };

        let prefix_daily = team.daily_sum;
        let prefix_udons = team.udons;
        prefix_summary_opt = Some((prefix_daily, prefix_udons));

        let mut detail = ArenaMatchDetail {
            day_road_states: Vec::with_capacity(end_day - from_day + 1),
            total_road_stays_per_day: Vec::with_capacity(end_day - from_day + 1),
            day_snaps: Vec::with_capacity(end_day - from_day + 1),
        };

        for d in from_day..=end_day {
            let road_state = tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, 1);
            let cp = SoloDayCheckpoint::capture(
                &eff_cfg,
                &map_hash,
                d,
                &roles,
                &tracker,
                &team,
                invalid_days,
                spot_tours.as_deref(),
                &road_state,
            );
            cp_jsons.push(cp.to_json());

            let grid = Box::new(GridInfo::new(
                eff_cfg.width,
                eff_cfg.height,
                &eff_cfg.terrain,
                &road_state,
            ));
            let prev_stays_opt = tracker.daily_stops.get(d.saturating_sub(1)).map(Vec::as_slice);
            let (t0_trace, t0_plan, _t0_score, was_invalid, _t0_ms) = solve_team0_day(
                &eff_cfg,
                &grid,
                &road_state,
                prev_stays_opt,
                &roles,
                &team,
                d,
                budget_sec,
                eff_threads,
                0,
                spot_tours.as_deref(),
            );

            let mut stays_sum = 0i64;
            for c in 0..eff_cfg.num_cells.min(t0_trace.stays.len()) {
                if eff_cfg.is_road[c] != 0 {
                    stays_sum += t0_trace.stays[c] as i64;
                }
            }
            detail.day_road_states.push(road_state);
            detail.total_road_stays_per_day.push(stays_sum);
            detail.day_snaps.push(DayTraceSnap {
                start_cells: team.agent_cells.clone(),
                start_fuels: team.agent_fuels.clone(),
                end_fuels: t0_trace.end_fuels[..na].to_vec(),
                collected_mask: t0_trace.daily_chain_mask,
                daily_chains: t0_trace.daily_chains,
                udons: t0_trace.udons,
            });
            let wire_enc = encode_wire_plan(na, &t0_plan);
            day_actions_jsons.push(Some(JsonVal::Arr(
                wire_enc
                    .iter()
                    .map(|seq| JsonVal::Arr(seq.iter().map(|&v| JsonVal::Num(v as f64)).collect()))
                    .collect(),
            )));

            spot_tours = extract_solo_spot_tours(&eff_cfg, &t0_trace);
            invalid_days += i32::from(was_invalid);
            tracker.record_stays(d, &t0_trace.stays, &eff_cfg.is_road);
            team.apply_trace(na, &t0_trace);
        }

        if end_day < n_days {
            let next_d = end_day + 1;
            let next_rs =
                tracker.compute_road_state(next_d, eff_cfg.num_cells, &eff_cfg.is_road, 1);
            let next_cp = SoloDayCheckpoint::capture(
                &eff_cfg,
                &map_hash,
                next_d,
                &roles,
                &tracker,
                &team,
                invalid_days,
                spot_tours.as_deref(),
                &next_rs,
            );
            cp_jsons.push(next_cp.to_json());
        }

        let win_days = (end_day - from_day + 1) as i32;
        let win_ceil = (eff_cfg.num_chains as i32) * win_days;
        let win_daily = team.daily_sum - prefix_daily;
        let win_udons = team.udons - prefix_udons;
        window_summary_opt = Some((from_day, end_day, win_daily, win_ceil, win_udons));

        let unique_chains = team.match_chains.popcount();
        let num_chains = eff_cfg.num_chains as i32;
        let total_days_eval = end_day as i32;
        let ceiling = num_chains * total_days_eval;
        let pct_ceiling = if ceiling > 0 {
            100.0 * (team.daily_sum as f64) / (ceiling as f64)
        } else {
            100.0
        };
        let row = MapBenchRow {
            suite: "diagnose".to_string(),
            map_name: map_name.to_string(),
            teams: 1,
            unique_chains,
            num_chains,
            daily_sum: team.daily_sum,
            ceiling,
            pct_ceiling,
            udons: team.udons,
            rank: 1,
            ref_rank: None,
            ref_teams: None,
            ref_top1_daily: ref_top1.map(|x| x.0),
            ref_top1_udons: ref_top1.map(|x| x.1),
            invalid_days,
            elapsed_sec: t_start.elapsed().as_secs_f64(),
            roles,
        };
        (row, detail, from_day)
    } else {
        let (r, det) = run_multi_team_arena_with_detail(
            "diagnose",
            map_name,
            &cfg,
            eff_teams,
            budget_sec,
            threads,
            ref_top1,
            false,
        );
        day_actions_jsons.resize(det.day_snaps.len(), None);
        (r, det, 1usize)
    };
    apply_ref_leaderboard(&mut row, &jp_lb);

    let real_s = format_real_rank(&row).unwrap_or_else(|| "-".to_string());
    println!(
        "\n=== DIAGNOSE {} ({}x{}, chains={}, days={}..={}, teams={}, roles={}, budget={:.2}s) ===",
        map_name,
        cfg.width,
        cfg.height,
        cfg.num_chains,
        solved_start_day,
        end_day,
        eff_teams,
        format_roles_short(&row.roles),
        budget_sec
    );
    println!(
        "Result: chains={}/{}, daily={}/{} ({:.1}%), udons={}, ref#1={:?}, rank={} ({}), elapsed={:.3}s",
        row.unique_chains,
        row.num_chains,
        row.daily_sum,
        row.ceiling,
        row.pct_ceiling,
        row.udons,
        row.ref_top1_daily,
        row.rank,
        real_s,
        row.elapsed_sec
    );
    if let (Some((p_d, p_u)), Some((wf, wt, w_d, w_c, w_u))) =
        (prefix_summary_opt, window_summary_opt)
    {
        println!(
            "Window (days {}..={}): daily={}/{}, udons={} | Prefix (days 1..{}): daily={}, udons={}",
            wf, wt, w_d, w_c, w_u, wf, p_d, p_u
        );
    }
    println!(
        "{:>3} | {:>5} | {:>8} | {:>10} | {:>7} | {:>13} | {:>18} | {:>12}",
        "day", "steps", "busy/jam", "p_fuel", "got/tot", "unreach_steps", "unreach_fuel(tank)", "reach_missed"
    );
    println!(
        "{:-<3}-+-{:-<5}-+-{:-<8}-+-{:-<10}-+-{:-<7}-+-{:-<13}-+-{:-<18}-+-{:-<12}",
        "", "", "", "", "", "", "", ""
    );

    let mut tot_steps = 0usize;
    let mut tot_fuel = 0usize;
    let mut tot_tanker_resc = 0usize;
    let mut tot_missed = 0usize;
    let mut day_jsons = Vec::with_capacity(detail.day_snaps.len());

    for (idx, snap) in detail.day_snaps.iter().enumerate() {
        let day_1idx = solved_start_day + idx;
        let ds = cfg.day_steps[day_1idx - 1];
        let rs = &detail.day_road_states[idx];
        let busy = rs.iter().filter(|&&s| s == 1).count();
        let jams = rs.iter().filter(|&&s| s == 2).count();
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, rs);
        let diags = classify_day_missed_chains(
            &cfg,
            &grid,
            ds,
            &row.roles,
            &snap.start_cells,
            &snap.start_fuels,
            &snap.collected_mask,
        );

        let u_steps = diags.iter().filter(|x| x.class == LossClass::UnreachableSteps).count();
        let u_fuel = diags.iter().filter(|x| x.class == LossClass::UnreachableFuel).count();
        let u_tank = diags.iter().filter(|x| x.tanker_rescuable).count();
        let r_miss = diags.iter().filter(|x| x.class == LossClass::ReachableMissed).count();
        tot_steps += u_steps;
        tot_fuel += u_fuel;
        tot_tanker_resc += u_tank;
        tot_missed += r_miss;

        let p_fuels: Vec<i32> = (0..cfg.num_agents)
            .filter(|&a| row.roles[a] == 0)
            .map(|a| snap.start_fuels[a])
            .collect();
        let f_min = p_fuels.iter().copied().min().unwrap_or(0);
        let f_max = p_fuels.iter().copied().max().unwrap_or(0);

        println!(
            "{:>3} | {:>5} | {:>8} | {:>10} | {:>7} | {:>13} | {:>18} | {:>12}",
            day_1idx,
            ds,
            format!("{}/{}", busy, jams),
            format!("{}..{}", f_min, f_max),
            format!("{}/{}", snap.daily_chains, cfg.num_chains),
            u_steps,
            format!("{} ({})", u_fuel, u_tank),
            r_miss
        );

        let missed_arr: Vec<JsonVal> = diags
            .iter()
            .map(|m| {
                JsonVal::Obj(vec![
                    ("chain_idx".to_string(), JsonVal::Num(m.chain_idx as f64)),
                    ("brand".to_string(), JsonVal::Num(m.brand as f64)),
                    ("class".to_string(), JsonVal::Str(m.class.as_str().to_string())),
                    (
                        "min_steps".to_string(),
                        m.min_steps.map(|v| JsonVal::Num(v as f64)).unwrap_or(JsonVal::Null),
                    ),
                    (
                        "min_fuel_deficit".to_string(),
                        m.min_fuel_deficit.map(|v| JsonVal::Num(v as f64)).unwrap_or(JsonVal::Null),
                    ),
                    ("tanker_rescuable".to_string(), JsonVal::Bool(m.tanker_rescuable)),
                ])
            })
            .collect();
        let mut day_fields = vec![
            ("day".to_string(), JsonVal::Num(day_1idx as f64)),
            ("day_steps".to_string(), JsonVal::Num(ds as f64)),
            ("busy_roads".to_string(), JsonVal::Num(busy as f64)),
            ("jammed_roads".to_string(), JsonVal::Num(jams as f64)),
            (
                "start_cells".to_string(),
                JsonVal::Arr(snap.start_cells.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
            ),
            (
                "start_fuels".to_string(),
                JsonVal::Arr(snap.start_fuels.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
            ),
            ("patrol_fuel_min".to_string(), JsonVal::Num(f_min as f64)),
            ("patrol_fuel_max".to_string(), JsonVal::Num(f_max as f64)),
            ("collected_chains".to_string(), JsonVal::Num(snap.daily_chains as f64)),
            ("udons".to_string(), JsonVal::Num(snap.udons as f64)),
            ("unreachable_steps".to_string(), JsonVal::Num(u_steps as f64)),
            ("unreachable_fuel".to_string(), JsonVal::Num(u_fuel as f64)),
            ("tanker_rescuable".to_string(), JsonVal::Num(u_tank as f64)),
            ("reachable_missed".to_string(), JsonVal::Num(r_miss as f64)),
            ("missed_chains".to_string(), JsonVal::Arr(missed_arr)),
        ];
        if let Some(Some(acts_j)) = day_actions_jsons.get(idx) {
            day_fields.push(("accepted_actions".to_string(), acts_j.clone()));
        }
        day_jsons.push(JsonVal::Obj(day_fields));
    }

    let dominant = [
        (tot_steps, "UNREACHABLE_STEPS"),
        (tot_fuel, "UNREACHABLE_FUEL"),
        (tot_missed, "REACHABLE_MISSED"),
    ]
    .into_iter()
    .max_by_key(|x| x.0)
    .map(|x| x.1)
    .unwrap_or("NONE");

    println!(
        "--- TOTAL MISSED CHAIN-DAYS = {} : UNREACHABLE_STEPS={} | UNREACHABLE_FUEL={} (tanker_rescuable={}) | REACHABLE_MISSED={} -> dominant={} ---",
        tot_steps + tot_fuel + tot_missed,
        tot_steps,
        tot_fuel,
        tot_tanker_resc,
        tot_missed,
        dominant
    );

    if let Some(p) = out_path.parent() {
        if !p.as_os_str().is_empty() {
            let _ = fs::create_dir_all(p);
        }
    }
    let mut top_fields = vec![
        ("version".to_string(), JsonVal::Num(CHECKPOINT_SCHEMA_VERSION as f64)),
        ("map_name".to_string(), JsonVal::Str(map_name.to_string())),
        ("budget_sec".to_string(), JsonVal::Num(round3(budget_sec))),
        ("teams".to_string(), JsonVal::Num(eff_teams as f64)),
        ("from_day".to_string(), JsonVal::Num(solved_start_day as f64)),
        ("to_day".to_string(), JsonVal::Num(end_day as f64)),
        ("bench_row".to_string(), row_to_json(&row)),
    ];
    if let Some(mh) = map_hash_opt {
        top_fields.push(("map_hash".to_string(), JsonVal::Str(mh)));
    }
    if let Some((p_d, p_u)) = prefix_summary_opt {
        top_fields.push((
            "prefix".to_string(),
            JsonVal::Obj(vec![
                ("days_before".to_string(), JsonVal::Num(solved_start_day.saturating_sub(1) as f64)),
                ("daily_sum".to_string(), JsonVal::Num(p_d as f64)),
                ("udons".to_string(), JsonVal::Num(p_u as f64)),
            ]),
        ));
    }
    if let Some((wf, wt, w_d, w_c, w_u)) = window_summary_opt {
        top_fields.push((
            "window".to_string(),
            JsonVal::Obj(vec![
                ("from_day".to_string(), JsonVal::Num(wf as f64)),
                ("to_day".to_string(), JsonVal::Num(wt as f64)),
                ("days_solved".to_string(), JsonVal::Num((wt - wf + 1) as f64)),
                ("daily_sum".to_string(), JsonVal::Num(w_d as f64)),
                ("ceiling".to_string(), JsonVal::Num(w_c as f64)),
                ("udons".to_string(), JsonVal::Num(w_u as f64)),
            ]),
        ));
    }
    top_fields.push((
        "totals".to_string(),
        JsonVal::Obj(vec![
            ("missed_chain_days".to_string(), JsonVal::Num((tot_steps + tot_fuel + tot_missed) as f64)),
            ("unreachable_steps".to_string(), JsonVal::Num(tot_steps as f64)),
            ("unreachable_fuel".to_string(), JsonVal::Num(tot_fuel as f64)),
            ("tanker_rescuable".to_string(), JsonVal::Num(tot_tanker_resc as f64)),
            ("reachable_missed".to_string(), JsonVal::Num(tot_missed as f64)),
            ("dominant_class".to_string(), JsonVal::Str(dominant.to_string())),
        ]),
    ));
    if !cp_jsons.is_empty() {
        top_fields.push(("checkpoints".to_string(), JsonVal::Arr(cp_jsons)));
    }
    top_fields.push(("days".to_string(), JsonVal::Arr(day_jsons)));

    let doc = JsonVal::Obj(top_fields);
    let mut pretty = String::new();
    write_pretty_json(&doc, 0, &mut pretty);
    pretty.push('\n');
    fs::write(out_path, pretty.as_bytes())
        .map_err(|e| format!("write {}: {}", out_path.display(), e))?;
    println!("Saved diagnostics -> {}", out_path.display());
    Ok(())
}

#[derive(Clone, Debug)]
pub struct RoleSweepOptions {
    pub maps_dir: PathBuf,
    pub map_filter: Option<String>,
    pub teams: i32,
    pub budget_sec: f64,
    pub max_r: usize,
    pub threads: usize,
    pub limit: usize,
    pub out_jsonl: PathBuf,
    pub resume: bool,
}

fn enum_tanker_combos_rec(
    na: usize,
    r: usize,
    start: usize,
    cur: &mut Vec<usize>,
    out: &mut Vec<Vec<usize>>,
) {
    if cur.len() == r {
        out.push(cur.clone());
        return;
    }
    for i in start..na {
        cur.push(i);
        enum_tanker_combos_rec(na, r, i + 1, cur, out);
        cur.pop();
    }
}

fn enumerate_tanker_configs(na: usize, max_r: usize) -> Vec<Vec<usize>> {
    let cap_r = max_r.min(na.saturating_sub(1));
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for r in 0..=cap_r {
        enum_tanker_combos_rec(na, r, 0, &mut cur, &mut out);
    }
    out
}

fn terrain_label(internal_t: i32) -> &'static str {
    match internal_t {
        0 => "PLAIN",
        1 => "MOUNTAIN",
        2 => "POND",
        3 => "ROAD",
        _ => "UNKNOWN",
    }
}

fn format_eta(sec: f64) -> String {
    if !sec.is_finite() || sec < 0.0 {
        return "?".to_string();
    }
    let s = sec.round() as u64;
    if s >= 3600 {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}s", s)
    }
}

fn collect_role_sweep_maps(opts: &RoleSweepOptions) -> Result<Vec<(String, PathBuf)>, String> {
    if let Some(ref mf) = opts.map_filter {
        let cand = PathBuf::from(mf);
        if cand.is_file() {
            let stem = cand
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("custom_map")
                .to_string();
            return Ok(vec![(stem, cand)]);
        }
    }
    if !opts.maps_dir.is_dir() {
        return Err(format!(
            "maps directory does not exist: {}",
            opts.maps_dir.display()
        ));
    }
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    let rd = fs::read_dir(&opts.maps_dir)
        .map_err(|e| format!("read_dir {}: {}", opts.maps_dir.display(), e))?;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let fl = fname.to_ascii_lowercase();
        if !fl.ends_with(".json") || fl == "manifest.json" || fl == "example_config.json" {
            continue;
        }
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(fname)
            .to_string();
        if matches_map_filter(&stem, opts.map_filter.as_deref()) {
            entries.push((stem, p));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if opts.limit > 0 && entries.len() > opts.limit {
        entries.truncate(opts.limit);
    }
    if entries.is_empty() {
        return Err(format!(
            "no matching .json map files found in {}",
            opts.maps_dir.display()
        ));
    }
    Ok(entries)
}

#[derive(Clone, Debug)]
struct SweepRecSummary {
    map_name: String,
    r: usize,
    tanker_ids: Vec<usize>,
    is_roles_pick: bool,
    in_eval_cands: bool,
    rollout_key: Option<(i32, i32, i32, i32, i32, i32)>,
    unique_chains: i32,
    num_chains: i32,
    daily_sum: i32,
    ceiling: i32,
    udons: i32,
    invalid_days: i32,
    elapsed_sec: f64,
    u_steps: usize,
    u_fuel: usize,
    u_tank: usize,
    r_missed: usize,
    tanker_spot_dist_sum: i64,
    max_tanker_patrol_dist: i32,
}

impl SweepRecSummary {
    fn rank_key(&self) -> (i32, i32, i32, i32, i32) {
        (
            if self.invalid_days == 0 { 1 } else { 0 },
            self.unique_chains,
            self.daily_sum,
            self.udons,
            -(self.r as i32),
        )
    }

    fn from_json(v: &JsonVal) -> Option<Self> {
        let map_name = v.get("map")?.as_str()?.to_string();
        let tanker_ids: Vec<usize> = v
            .get("tanker_ids")?
            .as_arr()?
            .iter()
            .filter_map(|x| x.as_i32().map(|n| n.max(0) as usize))
            .collect();
        let rollout_key = v.get("rollout_key").and_then(|rk| {
            let a = rk.as_arr()?;
            if a.len() == 6 {
                Some((
                    a[0].as_i32()?,
                    a[1].as_i32()?,
                    a[2].as_i32()?,
                    a[3].as_i32()?,
                    a[4].as_i32()?,
                    a[5].as_i32()?,
                ))
            } else {
                None
            }
        });
        Some(Self {
            map_name,
            r: v.get("r")?.as_i32()?.max(0) as usize,
            tanker_ids,
            is_roles_pick: v.get("is_roles_pick").and_then(|x| x.as_bool()).unwrap_or(false),
            in_eval_cands: v.get("in_eval_cands").and_then(|x| x.as_bool()).unwrap_or(false),
            rollout_key,
            unique_chains: v.get("unique_chains")?.as_i32()?,
            num_chains: v.get("num_chains").and_then(|x| x.as_i32()).unwrap_or(0),
            daily_sum: v.get("daily_sum")?.as_i32()?,
            ceiling: v.get("ceiling").and_then(|x| x.as_i32()).unwrap_or(0),
            udons: v.get("udons")?.as_i32()?,
            invalid_days: v.get("invalid_days").and_then(|x| x.as_i32()).unwrap_or(0),
            elapsed_sec: v.get("elapsed_sec").and_then(|x| x.as_f64()).unwrap_or(0.0),
            u_steps: v.get("missed_unreachable_steps").and_then(|x| x.as_i32()).unwrap_or(0) as usize,
            u_fuel: v.get("missed_unreachable_fuel").and_then(|x| x.as_i32()).unwrap_or(0) as usize,
            u_tank: v.get("missed_tanker_rescuable").and_then(|x| x.as_i32()).unwrap_or(0) as usize,
            r_missed: v.get("missed_reachable_missed").and_then(|x| x.as_i32()).unwrap_or(0) as usize,
            tanker_spot_dist_sum: v
                .get("tanker_spot_dist_sum")
                .and_then(|x| x.as_i32())
                .unwrap_or(-1) as i64,
            max_tanker_patrol_dist: v
                .get("max_tanker_patrol_dist")
                .and_then(|x| x.as_i32())
                .unwrap_or(0),
        })
    }
}

fn write_role_sweep_summary_csv(csv_path: &Path, map_order: &[String], by_map: &HashMap<String, Vec<SweepRecSummary>>) {
    let mut csv = String::from(
        "map,configs_done,roles_pick_tk,pick_uniq,pick_daily,pick_udons,oracle_best_tk,best_uniq,best_daily,best_udons,gap_uniq,gap_daily,gap_udons,best_in_eval_cands,pick_rank_in_sweep,best_miss_steps,best_miss_fuel,best_miss_reach\n",
    );
    for m in map_order {
        let Some(recs) = by_map.get(m) else {
            continue;
        };
        if recs.is_empty() {
            continue;
        }
        let mut sorted = recs.clone();
        sorted.sort_by(|a, b| b.rank_key().cmp(&a.rank_key()));
        let best = &sorted[0];
        let pick_opt = recs.iter().find(|r| r.is_roles_pick);
        let pick_rank = pick_opt
            .and_then(|p| sorted.iter().position(|x| x.tanker_ids == p.tanker_ids).map(|i| i + 1))
            .unwrap_or(0);
        let fmt_tk = |ids: &[usize]| -> String {
            ids.iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join("+")
        };
        let (p_tk, p_u, p_d, p_ud) = match pick_opt {
            Some(p) => (fmt_tk(&p.tanker_ids), p.unique_chains, p.daily_sum, p.udons),
            None => ("?".to_string(), 0, 0, 0),
        };
        let _ = writeln!(
            csv,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            m,
            recs.len(),
            p_tk,
            p_u,
            p_d,
            p_ud,
            fmt_tk(&best.tanker_ids),
            best.unique_chains,
            best.daily_sum,
            best.udons,
            best.unique_chains - p_u,
            best.daily_sum - p_d,
            best.udons - p_ud,
            best.in_eval_cands,
            pick_rank,
            best.u_steps,
            best.u_fuel,
            best.r_missed,
        );
    }
    let _ = fs::write(csv_path, csv.as_bytes());
}

pub fn run_role_sweep(opts: &RoleSweepOptions) -> Result<(), String> {
    let maps = collect_role_sweep_maps(opts)?;
    if let Some(parent) = opts.out_jsonl.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create_dir_all {}: {}", parent.display(), e))?;
        }
    }
    let csv_path = opts.out_jsonl.with_extension("summary.csv");

    let mut done_keys: HashSet<(String, Vec<usize>)> = HashSet::new();
    let mut by_map: HashMap<String, Vec<SweepRecSummary>> = HashMap::new();
    if opts.resume && opts.out_jsonl.exists() {
        let f = fs::File::open(&opts.out_jsonl)
            .map_err(|e| format!("open {} for resume: {}", opts.out_jsonl.display(), e))?;
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(jv) = parse_json(trimmed) {
                if let Some(rec) = SweepRecSummary::from_json(&jv) {
                    done_keys.insert((rec.map_name.clone(), rec.tanker_ids.clone()));
                    by_map.entry(rec.map_name.clone()).or_default().push(rec);
                }
            }
        }
        println!(
            "[role-sweep] resume loaded {} completed configs from {}",
            done_keys.len(),
            opts.out_jsonl.display()
        );
    }

    let mut out_file = OpenOptions::new()
        .create(true)
        .append(opts.resume)
        .write(true)
        .truncate(!opts.resume)
        .open(&opts.out_jsonl)
        .map_err(|e| format!("open {} for write: {}", opts.out_jsonl.display(), e))?;

    let map_names_order: Vec<String> = maps.iter().map(|(n, _)| n.clone()).collect();
    let total_maps = maps.len();
    let run_t0 = Instant::now();
    let mut configs_run_now = 0usize;
    let mut elapsed_run_sec = 0.0f64;

    println!(
        "=== ROLE-SWEEP START: {} maps | teams={} | budget={:.2}s/day | max_r={} | out={} ===",
        total_maps,
        if opts.teams == 0 {
            "map_default".to_string()
        } else {
            opts.teams.to_string()
        },
        opts.budget_sec,
        opts.max_r,
        opts.out_jsonl.display()
    );
    let _ = stdout().flush();

    // Estimate total configs lazily by reading agent counts once per map
    let mut parsed_maps: Vec<(String, MatchConfig, Vec<Vec<usize>>)> = Vec::with_capacity(total_maps);
    let mut total_configs_all = 0usize;
    for (m_name, m_path) in &maps {
        let raw = fs::read_to_string(m_path)
            .map_err(|e| format!("read {}: {}", m_path.display(), e))?;
        let jv = parse_json(&raw)
            .map_err(|e| format!("parse {}: {}", m_path.display(), e))?;
        let mut cfg = parse_match_config(&jv)
            .map_err(|e| format!("config {}: {}", m_path.display(), e))?;
        if opts.teams > 0 {
            cfg.players = opts.teams;
        }
        let combos = enumerate_tanker_configs(cfg.num_agents, opts.max_r);
        total_configs_all += combos.len();
        parsed_maps.push((m_name.clone(), cfg, combos));
    }
    let mut remaining_configs_all: usize = parsed_maps
        .iter()
        .map(|(mn, _, combos)| {
            combos
                .iter()
                .filter(|tk| !done_keys.contains(&(mn.clone(), (*tk).clone())))
                .count()
        })
        .sum();

    println!(
        "[role-sweep] total_configs={} | pending_configs={}",
        total_configs_all, remaining_configs_all
    );
    let _ = stdout().flush();

    for (mi, (map_name, eff_cfg, combos)) in parsed_maps.iter().enumerate() {
        let na = eff_cfg.num_agents;
        let n_teams = eff_cfg.players.max(1);
        let (roles_pick, cand_evals): (Vec<i32>, Vec<RoleCandidateEval>) =
            inspect_fleet_roles(eff_cfg, 250.0);
        let rival_roles = if n_teams > 1 {
            allocate_fleet_roles(eff_cfg, 0.0)
        } else {
            Vec::new()
        };

        // Precompute smooth-road distances from each agent start for tanker geometry metrics
        let smooth_rs = vec![0i32; eff_cfg.num_cells];
        let smooth_grid = Box::new(GridInfo::new(
            eff_cfg.width,
            eff_cfg.height,
            &eff_cfg.terrain,
            &smooth_rs,
        ));
        let zero_pen: Box<[u64; MAX_CELLS]> = vec![0u64; MAX_CELLS]
            .into_boxed_slice()
            .try_into()
            .unwrap();
        let mut agent_to_cell_steps: Vec<Vec<i32>> = Vec::with_capacity(na);
        let mut out_steps = vec![INF_DIST; eff_cfg.num_cells];
        let mut out_fuel = vec![INF_DIST; eff_cfg.num_cells];
        let mut out_dir = vec![-1i8; eff_cfg.num_cells];
        for a in 0..na {
            let src = eff_cfg.agent_starts[a].max(0) as usize;
            if src < eff_cfg.num_cells {
                compute_sssp_mode(
                    &smooth_grid,
                    src,
                    2,
                    &zero_pen,
                    &zero_pen,
                    &mut out_steps,
                    &mut out_fuel,
                    &mut out_dir,
                );
                agent_to_cell_steps.push(out_steps.clone());
            } else {
                agent_to_cell_steps.push(vec![INF_DIST; eff_cfg.num_cells]);
            }
        }

        let n_combos = combos.len();
        let mut pending_in_map = combos
            .iter()
            .filter(|tk| !done_keys.contains(&(map_name.clone(), (*tk).clone())))
            .count();

        for (ci, tk_ids) in combos.iter().enumerate() {
            if done_keys.contains(&(map_name.clone(), tk_ids.clone())) {
                continue;
            }
            let mut t0_roles = vec![0i32; na];
            for &t in tk_ids {
                if t < na {
                    t0_roles[t] = 1;
                }
            }
            let is_roles_pick = t0_roles == roles_pick;
            let eval_match = cand_evals.iter().find(|ce| ce.roles == t0_roles);
            let in_eval_cands = eval_match.is_some();
            let rollout_key = eval_match.and_then(|ce| ce.rollout_key);

            let (row, detail) = run_arena_with_fixed_roles(
                "role_sweep",
                map_name,
                eff_cfg,
                &t0_roles,
                &rival_roles,
                opts.budget_sec,
                opts.threads,
                None,
                false,
            );

            // Per-day diagnostics
            let mut day_min_pf = Vec::with_capacity(detail.day_snaps.len());
            let mut day_jams = Vec::with_capacity(detail.day_snaps.len());
            let mut u_steps = 0usize;
            let mut u_fuel = 0usize;
            let mut u_tank = 0usize;
            let mut r_missed = 0usize;

            for (d_idx, snap) in detail.day_snaps.iter().enumerate() {
                let ds = eff_cfg.day_steps[d_idx];
                let rs = &detail.day_road_states[d_idx];
                let jams = rs.iter().filter(|&&s| s == 2).count() as i32;
                day_jams.push(jams);

                let mut min_pf = eff_cfg.fuel_limit;
                for a in 0..na {
                    if t0_roles[a] == 0 {
                        min_pf = min_pf.min(snap.end_fuels[a]);
                    }
                }
                day_min_pf.push(min_pf);

                let g = GridInfo::new(eff_cfg.width, eff_cfg.height, &eff_cfg.terrain, rs);
                let diags = classify_day_missed_chains(
                    eff_cfg,
                    &g,
                    ds,
                    &t0_roles,
                    &snap.start_cells,
                    &snap.start_fuels,
                    &snap.collected_mask,
                );
                u_steps += diags.iter().filter(|x| x.class == LossClass::UnreachableSteps).count();
                u_fuel += diags.iter().filter(|x| x.class == LossClass::UnreachableFuel).count();
                u_tank += diags.iter().filter(|x| x.tanker_rescuable).count();
                r_missed += diags.iter().filter(|x| x.class == LossClass::ReachableMissed).count();
            }

            // Tanker geometry features
            let tanker_terrains: Vec<&str> = tk_ids
                .iter()
                .map(|&t| {
                    let c = eff_cfg.agent_starts[t].max(0) as usize;
                    if c < eff_cfg.terrain.len() {
                        terrain_label(eff_cfg.terrain[c])
                    } else {
                        "UNKNOWN"
                    }
                })
                .collect();
            let tanker_spot_dist_sum: i64 = if tk_ids.is_empty() {
                -1
            } else {
                let mut sum = 0i64;
                for s in 0..eff_cfg.num_spots {
                    let sc = eff_cfg.spot_cell[s].max(0) as usize;
                    let md = tk_ids
                        .iter()
                        .map(|&t| agent_to_cell_steps[t].get(sc).copied().unwrap_or(INF_DIST))
                        .min()
                        .unwrap_or(INF_DIST);
                    sum += if md >= INF_DIST { 10_000 } else { md as i64 };
                }
                sum
            };
            let max_tanker_patrol_dist: i32 = if tk_ids.is_empty() {
                0
            } else {
                let mut mx = 0i32;
                for p in 0..na {
                    if t0_roles[p] != 0 {
                        continue;
                    }
                    let pc = eff_cfg.agent_starts[p].max(0) as usize;
                    let md = tk_ids
                        .iter()
                        .map(|&t| agent_to_cell_steps[t].get(pc).copied().unwrap_or(INF_DIST))
                        .min()
                        .unwrap_or(INF_DIST);
                    if md > mx {
                        mx = md;
                    }
                }
                mx
            };

            let json_rec = JsonVal::Obj(vec![
                ("map".into(), JsonVal::Str(map_name.clone())),
                ("teams".into(), JsonVal::Num(n_teams as f64)),
                ("budget_sec".into(), JsonVal::Num(round3(opts.budget_sec))),
                ("agents".into(), JsonVal::Num(na as f64)),
                ("r".into(), JsonVal::Num(tk_ids.len() as f64)),
                (
                    "tanker_ids".into(),
                    JsonVal::Arr(tk_ids.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
                ),
                (
                    "roles".into(),
                    JsonVal::Arr(t0_roles.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
                ),
                ("is_roles_pick".into(), JsonVal::Bool(is_roles_pick)),
                ("in_eval_cands".into(), JsonVal::Bool(in_eval_cands)),
                (
                    "rollout_key".into(),
                    rollout_key.map_or(JsonVal::Null, |k| {
                        JsonVal::Arr(vec![
                            JsonVal::Num(k.0 as f64),
                            JsonVal::Num(k.1 as f64),
                            JsonVal::Num(k.2 as f64),
                            JsonVal::Num(k.3 as f64),
                            JsonVal::Num(k.4 as f64),
                            JsonVal::Num(k.5 as f64),
                        ])
                    }),
                ),
                ("unique_chains".into(), JsonVal::Num(row.unique_chains as f64)),
                ("num_chains".into(), JsonVal::Num(row.num_chains as f64)),
                ("daily_sum".into(), JsonVal::Num(row.daily_sum as f64)),
                ("ceiling".into(), JsonVal::Num(row.ceiling as f64)),
                ("udons".into(), JsonVal::Num(row.udons as f64)),
                ("invalid_days".into(), JsonVal::Num(row.invalid_days as f64)),
                ("elapsed_sec".into(), JsonVal::Num(round3(row.elapsed_sec))),
                (
                    "tanker_terrains".into(),
                    JsonVal::Arr(
                        tanker_terrains
                            .iter()
                            .map(|s| JsonVal::Str((*s).to_string()))
                            .collect(),
                    ),
                ),
                (
                    "tanker_spot_dist_sum".into(),
                    JsonVal::Num(tanker_spot_dist_sum as f64),
                ),
                (
                    "max_tanker_patrol_dist".into(),
                    JsonVal::Num(max_tanker_patrol_dist as f64),
                ),
                (
                    "day_min_patrol_fuel".into(),
                    JsonVal::Arr(day_min_pf.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
                ),
                (
                    "day_jams".into(),
                    JsonVal::Arr(day_jams.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
                ),
                ("missed_unreachable_steps".into(), JsonVal::Num(u_steps as f64)),
                ("missed_unreachable_fuel".into(), JsonVal::Num(u_fuel as f64)),
                ("missed_tanker_rescuable".into(), JsonVal::Num(u_tank as f64)),
                ("missed_reachable_missed".into(), JsonVal::Num(r_missed as f64)),
            ]);

            writeln!(out_file, "{}", to_json_string(&json_rec))
                .map_err(|e| format!("write {}: {}", opts.out_jsonl.display(), e))?;
            out_file
                .flush()
                .map_err(|e| format!("flush {}: {}", opts.out_jsonl.display(), e))?;

            let summary_rec = SweepRecSummary {
                map_name: map_name.clone(),
                r: tk_ids.len(),
                tanker_ids: tk_ids.clone(),
                is_roles_pick,
                in_eval_cands,
                rollout_key,
                unique_chains: row.unique_chains,
                num_chains: row.num_chains,
                daily_sum: row.daily_sum,
                ceiling: row.ceiling,
                udons: row.udons,
                invalid_days: row.invalid_days,
                elapsed_sec: row.elapsed_sec,
                u_steps,
                u_fuel,
                u_tank,
                r_missed,
                tanker_spot_dist_sum,
                max_tanker_patrol_dist,
            };
            by_map.entry(map_name.clone()).or_default().push(summary_rec);
            done_keys.insert((map_name.clone(), tk_ids.clone()));

            configs_run_now += 1;
            elapsed_run_sec += row.elapsed_sec;
            remaining_configs_all = remaining_configs_all.saturating_sub(1);
            pending_in_map = pending_in_map.saturating_sub(1);

            let avg_cfg_sec = elapsed_run_sec / (configs_run_now as f64);
            let map_eta = format_eta(avg_cfg_sec * (pending_in_map as f64));
            let total_eta = format_eta(avg_cfg_sec * (remaining_configs_all as f64));

            println!(
                "[{}/{} {}] [{}/{} r={} tk={:?} pick={} eval={}] uniq={}/{} daily={}/{} ud={} inv={} minF={:?} jam={:?} miss(S/F/R)={}/{}/{} ({:.1}s) | eta map={} all={}",
                mi + 1,
                total_maps,
                map_name,
                ci + 1,
                n_combos,
                tk_ids.len(),
                tk_ids,
                if is_roles_pick { "*" } else { "-" },
                if in_eval_cands { "Y" } else { "N" },
                row.unique_chains,
                row.num_chains,
                row.daily_sum,
                row.ceiling,
                row.udons,
                row.invalid_days,
                day_min_pf,
                day_jams,
                u_steps,
                u_fuel,
                r_missed,
                row.elapsed_sec,
                map_eta,
                total_eta
            );
            let _ = stdout().flush();
        }

        if let Some(recs) = by_map.get(map_name) {
            if !recs.is_empty() {
                let mut sorted = recs.clone();
                sorted.sort_by(|a, b| b.rank_key().cmp(&a.rank_key()));
                let best = &sorted[0];
                let pick_opt = recs.iter().find(|r| r.is_roles_pick);
                let (p_tk, p_u, p_d, p_ud) = match pick_opt {
                    Some(p) => (p.tanker_ids.clone(), p.unique_chains, p.daily_sum, p.udons),
                    None => (Vec::new(), 0, 0, 0),
                };
                println!(
                    "  ==> [MAP DONE {}] roles_pick={:?} (uniq={}, daily={}, ud={}) | oracle_best={:?} (uniq={}, daily={}, ud={}) | gap_uniq={} gap_daily={:+} | best_in_eval={}",
                    map_name,
                    p_tk,
                    p_u,
                    p_d,
                    p_ud,
                    best.tanker_ids,
                    best.unique_chains,
                    best.daily_sum,
                    best.udons,
                    best.unique_chains - p_u,
                    best.daily_sum - p_d,
                    best.in_eval_cands
                );
                let _ = stdout().flush();
            }
        }
        write_role_sweep_summary_csv(&csv_path, &map_names_order, &by_map);
    }

    println!(
        "=== ROLE-SWEEP COMPLETE ({} maps, {} configs run in {}) -> {} & {} ===",
        total_maps,
        configs_run_now,
        format_eta(run_t0.elapsed().as_secs_f64()),
        opts.out_jsonl.display(),
        csv_path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_search_rewinds_to_change_the_previous_day() {
        let result = search_full_coverage(vec![0, 1], 2, 5, |day, _, before| match (day, before) {
            (1, 0) => Some(2),
            (2, 2) => Some(3),
            _ => None,
        });
        assert_eq!(result, Some(vec![0, 2, 3]));
    }

    #[test]
    fn test_20_team_arena_shared_traffic_and_ranking() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let raw = std::fs::read_to_string(root.join(".bench/vn/mock_contest_maps.json"))
            .expect("read mock_contest_maps.json");
        let doc = parse_json(&raw).expect("parse mock_contest_maps.json");
        let maps = doc.get("maps").and_then(|v| v.as_arr()).expect("maps array");
        let q11_entry = maps
            .iter()
            .find(|m| m.get("name").and_then(|n| n.as_str()) == Some("Q11"))
            .expect("Q11 present");

        let mut cfg = parse_match_config(q11_entry.get("config").unwrap()).expect("Q11 config");
        assert_eq!((cfg.width, cfg.height), (25, 25));
        assert_eq!(cfg.players, 19);
        assert_eq!(&cfg.day_steps[..2], &[126, 110]);
        cfg.day_steps = vec![126, 110];

        let row = run_multi_team_arena_map(
            "mock",
            "Q11_2d",
            &cfg,
            19,
            0.12,
            4,
            None,
            false,
        );
        assert_eq!(row.suite, "mock");
        assert_eq!(row.map_name, "Q11_2d");
        assert_eq!(row.teams, 19);
        assert_eq!(row.invalid_days, 0);
        assert_eq!(row.rank, 1);
        assert!(row.daily_sum > 0, "expected daily_sum > 0, got {}", row.daily_sum);
        assert_eq!(row.ceiling, (cfg.num_chains as i32) * 2);

        // Verify 20-team shared TrafficTracker: with busy=1.0, jammed=2.0 (official JP/Q18 thresholds),
        // a single team crossing a road (1..3 stays / 20 < 0.2) could never congest a road alone,
        // whereas 20 teams traversing shared roads on Day 1 push flow >= 1.0 -> congested/jammed on Day 2.
        let mut shared_cfg = cfg.clone();
        shared_cfg.busy = 1.0;
        shared_cfg.jammed = 2.0;
        let (shared_row, detail) = run_multi_team_arena_with_detail(
            "mock",
            "Q11_20t_traffic",
            &shared_cfg,
            20,
            0.0,
            4,
            None,
            false,
        );
        assert_eq!(shared_row.invalid_days, 0);
        assert_eq!(detail.day_road_states.len(), 2);
        assert!(detail.day_road_states[0].iter().all(|&s| s == 0));
        assert!(
            detail.total_road_stays_per_day[0] >= 20,
            "expected >= 20 shared road stays on Day 1 across 20 teams, got {}",
            detail.total_road_stays_per_day[0]
        );
        let d2_congested_or_jammed = detail.day_road_states[1].iter().filter(|&&s| s >= 1).count();
        assert!(
            d2_congested_or_jammed > 0,
            "expected >= 1 congested/jammed road cell on Day 2 from 20-team shared traffic"
        );
    }

    #[test]
    fn test_filter_and_write_bench_results_roundtrip() {
        assert!(matches_map_filter("Q01", None));
        assert!(matches_map_filter("Q01", Some("")));
        assert!(matches_map_filter("Q01", Some("q01")));
        assert!(matches_map_filter("semi_m2", Some("r1_m1, SEMI_M2")));
        assert!(!matches_map_filter("Q01", Some("Q2")));

        let tmp = std::env::temp_dir().join(format!(
            "hexudon_arena_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let out_file = tmp.join(".bench/test_out.json");
        let rows = vec![MapBenchRow {
            suite: "vn".to_string(),
            map_name: "Q2".to_string(),
            teams: 1,
            unique_chains: 32,
            num_chains: 32,
            daily_sum: 320,
            ceiling: 320,
            pct_ceiling: 100.0,
            udons: 520,
            rank: 1,
            ref_rank: Some(1),
            ref_teams: Some(3),
            ref_top1_daily: Some(320),
            ref_top1_udons: Some(509),
            invalid_days: 0,
            elapsed_sec: 1.25,
            roles: vec![0, 0, 0, 0, 1],
        }];

        write_bench_results_with_budget(&tmp, &out_file, &rows, Some(0.25))
            .expect("write_bench_results");
        let parsed_out =
            parse_json(&fs::read_to_string(&out_file).expect("read out_file")).expect("valid json");
        assert_eq!(
            parsed_out.get("solver").and_then(|v| v.as_str()),
            Some("rust_v2_standalone")
        );
        assert_eq!(parsed_out.get("invalid_days").and_then(|v| v.as_i32()), Some(0));
        let row0 = &parsed_out.get("rows").unwrap().as_arr().unwrap()[0];
        assert_eq!(row0.get("arena_rank").and_then(|v| v.as_i32()), Some(1));
        assert_eq!(row0.get("ref_rank").and_then(|v| v.as_i32()), Some(1));
        assert_eq!(row0.get("real_rank").and_then(|v| v.as_str()), Some("real #1/3"));

        let sb_raw =
            fs::read_to_string(tmp.join(".collab/scoreboard.jsonl")).expect("read scoreboard");
        let lines: Vec<&str> = sb_raw.lines().collect();
        assert_eq!(lines.len(), 1);
        let sb_json = parse_json(lines[0]).expect("valid jsonl line");
        assert_eq!(
            sb_json.get("solver").and_then(|v| v.as_str()),
            Some("rust_v2_standalone")
        );
        assert_eq!(sb_json.get("vn_daily").and_then(|v| v.as_i32()), Some(320));
        assert_eq!(sb_json.get("invalid_days").and_then(|v| v.as_i32()), Some(0));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_truthful_ref_rank_and_deficit() {
        let make = |chains: i32, daily: i32, udons: i32| MapBenchRow {
            suite: "jp".to_string(),
            map_name: "final_m1".to_string(),
            teams: 10,
            unique_chains: chains,
            num_chains: 25,
            daily_sum: daily,
            ceiling: 175,
            pct_ceiling: 82.8,
            udons,
            rank: 1,
            ref_rank: None,
            ref_teams: None,
            ref_top1_daily: None,
            ref_top1_udons: None,
            invalid_days: 0,
            elapsed_sec: 1.0,
            roles: vec![0, 0, 0, 0, 1],
        };

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let tops = parse_json(
            &fs::read_to_string(root.join("official/jp/results/top_scores.json")).unwrap(),
        )
        .unwrap();
        let lb = parse_jp_leaderboard(Some(&tops), "final_m1");
        assert_eq!(lb.len(), 5);

        // Worse than #4 Ichinoseki (25,147,174) -> #5/5, beating #5 New Mongol (25,145,155)
        let mut r_145 = make(25, 145, 157);
        apply_ref_leaderboard(&mut r_145, &lb);
        assert_eq!(r_145.ref_rank, Some(5));
        assert_eq!(r_145.ref_teams, Some(5));
        assert_eq!(r_145.ref_top1_daily, Some(159));
        assert_eq!(format_real_rank(&r_145).as_deref(), Some("real #5/5"));

        // Exact tie with #1 Tokyo (25,159,171) -> 0 strictly better -> #1/5
        let mut r_tie = make(25, 159, 171);
        apply_ref_leaderboard(&mut r_tie, &lb);
        assert_eq!(r_tie.ref_rank, Some(1));

        // Beat #1 -> #1/5
        let mut r_beat = make(25, 160, 175);
        apply_ref_leaderboard(&mut r_beat, &lb);
        assert_eq!(r_beat.ref_rank, Some(1));

        // Worse than all 5 -> #6/5
        let mut r_worse = make(25, 140, 120);
        apply_ref_leaderboard(&mut r_worse, &lb);
        assert_eq!(r_worse.ref_rank, Some(6));

        // Deficit = max(0, 159-145) + max(0, 159-160) = 14 + 0 = 14
        let deficit = suite_deficit_to_top1(&[&r_145, &r_beat]);
        assert_eq!(deficit, 14);
    }

    #[test]
    fn test_diagnose_chain_loss_classifier_all_three_classes() {
        let cfg_raw = r#"{
          "daySeconds": [30], "daySteps": [6], "fuelLimits": 20,
          "players": 1, "busyThreshold": 2, "jammedThreshold": 4,
          "agents": [0, 0],
          "spots": [
            {"pos": 1, "brand": 10, "stocks": 2},
            {"pos": 2, "brand": 20, "stocks": 2},
            {"pos": 3, "brand": 30, "stocks": 2},
            {"pos": 10, "brand": 40, "stocks": 2}
          ],
          "map": {
            "width": 12, "height": 1,
            "cells": [[0,0,0,0,0,0,0,0,0,0,0,0]]
          }
        }"#;
        let cfg = parse_match_config(&parse_json(cfg_raw).unwrap()).unwrap();
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &vec![0; cfg.num_cells]);
        let mut collected = BitMask256::default();
        collected.set(0); // brand 10 collected

        // Case A: no tanker; patrol 0 has 2 fuel (reaches pos 2 in 4s/2f, cannot afford pos 3 in 6s/3f)
        let d_no_tank = classify_day_missed_chains(
            &cfg,
            &grid,
            6,
            &[0, 0],
            &[0, 0],
            &[2, 0],
            &collected,
        );
        assert_eq!(d_no_tank.len(), 3);
        assert_eq!(d_no_tank[0].brand, 20);
        assert_eq!(d_no_tank[0].class, LossClass::ReachableMissed);
        assert_eq!(d_no_tank[0].min_steps, Some(4));

        assert_eq!(d_no_tank[1].brand, 30);
        assert_eq!(d_no_tank[1].class, LossClass::UnreachableFuel);
        assert_eq!(d_no_tank[1].min_steps, Some(6));
        assert_eq!(d_no_tank[1].min_fuel_deficit, Some(1));
        assert!(!d_no_tank[1].tanker_rescuable);

        assert_eq!(d_no_tank[2].brand, 40);
        assert_eq!(d_no_tank[2].class, LossClass::UnreachableSteps);
        assert_eq!(d_no_tank[2].min_steps, None);

        // Case B: agent 1 is a tanker at pos 1; patrol 0 (1 fuel) meets it at t=2 and reaches pos 3 at t=6
        let d_tank = classify_day_missed_chains(
            &cfg,
            &grid,
            6,
            &[0, 1],
            &[0, 1],
            &[1, 20],
            &collected,
        );
        assert_eq!(d_tank[1].brand, 30);
        assert_eq!(d_tank[1].class, LossClass::UnreachableFuel);
        assert!(d_tank[1].tanker_rescuable);
    }

    #[test]
    fn test_replay_checkpoint_matches_recorded_actions() {
        // 1x66 strip: cell 1 is ROAD (wire=1 -> internal=3), cells 0 and 2..66 are PLAIN (wire=0).
        // 64 spots at cells 2..66 with brands 0..64 (dense_chain 0..64, so chain 63 sets bit 63!).
        // busyThreshold = 2, jammedThreshold = 4, players = 1:
        // Day 1 stays[1] = 1 (< 2, smooth on Day 2); Day 2 stays[1] = 1 (< 2 alone, but Day 1+2 sum = 2 >= busy -> BUSY on Day 3!).
        let mut cells_row = vec![0i32; 66];
        cells_row[1] = 1; // wire=1 is ROAD
        let spots_json: Vec<String> = (0..64)
            .map(|b| format!(r#"{{"pos":{},"brand":{},"stocks":3}}"#, b + 2, b))
            .collect();
        let cells_str: Vec<String> = cells_row.iter().map(|c| c.to_string()).collect();
        let raw = format!(
            r#"{{
              "daySeconds": [30, 30, 30, 30],
              "daySteps": [36, 10, 10, 10],
              "fuelLimits": 100,
              "players": 1,
              "busyThreshold": 2,
              "jammedThreshold": 4,
              "agents": [0, 18, 34, 50],
              "spots": [{}],
              "map": {{ "width": 66, "height": 1, "cells": [[{}]] }}
            }}"#,
            spots_json.join(","),
            cells_str.join(",")
        );
        let cfg = parse_match_config(&parse_json(&raw).unwrap()).unwrap();
        assert_eq!(cfg.num_chains, 64);
        let g0 = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &vec![0; cfg.num_cells]);
        let east = crate::grid::direction_between_cells(&g0, 0, 1).unwrap();
        let west = crate::grid::direction_between_cells(&g0, 1, 0).unwrap();

        // Day 1 (36 steps):
        // A0 at 0 -> 1 (plain 2s) -> 2 (smooth road 1s, stays[1]=1!) -> .. -> 17 (15 plain moves = 30s, total 33s + wait 3s = 36s)
        // A1 at 18 -> .. -> 33 (15 plain moves = 30s + wait 6s = 36s)
        // A2 at 34 -> .. -> 49 (15 plain moves = 30s + wait 6s = 36s)
        // A3 at 50 -> .. -> 65 (15 plain moves = 30s + wait 6s = 36s; collects spot at 65 = brand 63 -> sets bit 63!)
        // Total Day 1 chains = 64/64 (>= 62 -> populates prev_spot_tours!).
        let mut d1_a0 = vec![east; 17];
        d1_a0.push(-3);
        let mut d1_other = vec![east; 15];
        d1_other.push(-6);
        let day1_wire = vec![d1_a0, d1_other.clone(), d1_other.clone(), d1_other];

        // At end of Day 1: A0=17, A1=33, A2=49, A3=65.
        // Wait: let's have A0 walk back to 0 on Day 1? 17 moves = 33s leaves 3s. Instead, put a 5th patrol at 0? We have 4 agents;
        // or let A1 start at 2 on Day 2: on Day 2 (10s), if A0 is at 2 on Day 1 end, A0 can step 2 -> 1 -> 2!
        // Let's make A0 start at 17 and walk WEST 17..->1->2: 17->16->..->2 is 15 plain moves (30s), 2->1 is plain (2s, t=32), 1->2 is smooth road (1s, stays[1]=1, t=33), wait 3s (t=36)!
        // Let's check: A0 starts at 17, walks 15 west to 2 (collects 17..2 = 16 spots!), steps 2->1 (2s), steps 1->2 (1s, stays[1]=1!), waits -3!
        let raw_w = format!(
            r#"{{
              "daySeconds": [30, 30, 30, 30],
              "daySteps": [36, 10, 10, 10],
              "fuelLimits": 100,
              "players": 1,
              "busyThreshold": 2,
              "jammedThreshold": 4,
              "agents": [17, 18, 34, 50],
              "spots": [{}],
              "map": {{ "width": 66, "height": 1, "cells": [[{}]] }}
            }}"#,
            spots_json.join(","),
            cells_str.join(",")
        );
        let cfg = parse_match_config(&parse_json(&raw_w).unwrap()).unwrap();
        let mut d1_a0_w = vec![west; 16]; // 17->16->..->2 (15 moves = 30s) then 2->1 (1 move = 2s, total 32s)
        d1_a0_w.push(east); // 1->2 on smooth road (1s, stays[1]=1, total 33s)
        d1_a0_w.push(-3); // wait 3s -> 36s, ends at cell 2!
        let mut d1_p = vec![east; 15];
        d1_p.push(-6);
        let d1_actions = vec![d1_a0_w, d1_p.clone(), d1_p.clone(), d1_p];

        // Day 2 (10 steps): road_state[1] is STILL 0 (Day 1 stays[1]=1 < 2).
        // A0 at 2 steps 2->1 (2s), 1->2 on smooth road (1s, stays[1]=1!), 2->3 (2s), wait -5 -> ends at 3!
        let d2_actions = vec![
            vec![west, east, east, -5],
            vec![west, -8],
            vec![west, -8],
            vec![west, -8],
        ];

        // Day 3 (10 steps): Day 1 stays[1]=1 + Day 2 stays[1]=1 = 2 >= busy(2) -> road_state[1] == 1 (BUSY, step_cost=2)!
        // A0 is at 3: steps 3->2 (2s), 2->1 (2s), 1->2 on BUSY road (now costs 2s! total 6s, stays[1]=2!), wait -4 -> 10s!
        // Note: if road_state[1] had NOT been restored as BUSY (step_cost=2), [west, west, east, -4] would only take 2+2+1+4 = 9 != 10 and FAIL strict trace!
        let d3_actions = vec![
            vec![west, west, east, -4],
            vec![west, -8],
            vec![west, -8],
            vec![west, -8],
        ];

        // Day 4 (10 steps): Day 2 stays[1]=1 + Day 3 stays[1]=2 = 3 (BUSY, step_cost=2; < jammed=4).
        let d4_actions = vec![
            vec![east, -8],
            vec![east, -8],
            vec![east, -8],
            vec![east, -8],
        ];

        let roles = vec![0, 0, 0, 0];
        let all_actions = [d1_actions, d2_actions, d3_actions, d4_actions];
        let (full_doc_str, full_snaps) =
            record_solo_actions_to_checkpoint_json(&cfg, &roles, &all_actions)
                .expect("full 4-day recording must succeed");
        let full_doc = parse_json(&full_doc_str).expect("valid JSON");
        let _ = &day1_wire;

        // Verify bit 63 is set in match_chains after Day 1 and preserved through JSON hex strings
        assert_ne!(full_snaps[0].end_match_mask.w[0] & (1u64 << 63), 0);
        assert!(full_snaps[0].next_spot_tours.is_some());
        // Verify Day 2 road_state[1] == 0 (single day < busy), Day 3 road_state[1] == 1 (two-day sum >= busy)
        assert_eq!(full_snaps[1].road_state[1], 0);
        assert_eq!(full_snaps[2].road_state[1], 1);

        // Resume from middle checkpoint (Day 3..=4) and replay recorded actions
        let replayed = replay_recorded_window_from_checkpoint(&cfg, &full_doc, 3, 4)
            .expect("window replay 3..=4 must succeed");
        assert_eq!(replayed.len(), 2);
        for (offset, rep) in replayed.iter().enumerate() {
            let orig = &full_snaps[2 + offset];
            assert_eq!(rep.road_state, orig.road_state);
            assert_eq!(rep.end_cells, orig.end_cells);
            assert_eq!(rep.end_fuels, orig.end_fuels);
            assert_eq!(rep.daily_mask, orig.daily_mask);
            assert_eq!(rep.end_match_mask, orig.end_match_mask);
            assert_eq!(rep.accum_daily_chains, orig.accum_daily_chains);
            assert_eq!(rep.accum_udons, orig.accum_udons);
            assert_eq!(rep.next_spot_tours, orig.next_spot_tours);
        }

        // Error cases: mismatched map, missing checkpoint, out-of-range bounds
        let mut wrong_cfg = cfg.clone();
        wrong_cfg.busy = 3.0;
        assert!(replay_recorded_window_from_checkpoint(&wrong_cfg, &full_doc, 3, 4).is_err());
        assert!(replay_recorded_window_from_checkpoint(&cfg, &full_doc, 0, 4).is_err());
        assert!(replay_recorded_window_from_checkpoint(&cfg, &full_doc, 3, 2).is_err());
        assert!(replay_recorded_window_from_checkpoint(&cfg, &full_doc, 3, 5).is_err());
        let empty_cp_doc = parse_json(r#"{"checkpoints":[],"days":[]}"#).unwrap();
        assert!(replay_recorded_window_from_checkpoint(&cfg, &empty_cp_doc, 3, 4).is_err());
    }
}
