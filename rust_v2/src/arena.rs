use std::fmt::Write as FmtWrite;
use std::fs::{self, OpenOptions};
use std::io::{Write as IoWrite, stdout};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::grid::{BitMask256, GridInfo, INF_DIST};
use crate::json::{parse_json, to_json_string, JsonVal};
use crate::polish::score_config_plan;
use crate::roles::allocate_fleet_roles;
use crate::seeder::{seed_day_fast, TacticalStyle};
use crate::sim::{simulate_day_trace, FlatPlan, SimTraceResult, TrafficTracker};
use crate::solver::{
    lookahead_pick_admissible, score_external_plan, solve_day_matheuristic, MatheuristicOptions,
    SolverProblem,
};
use crate::wire::{encode_wire_plan, make_emergency_wait_plan, parse_match_config, MatchConfig};

pub(crate) mod akashi;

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

fn same_plan(a: &FlatPlan, b: &FlatPlan, num_agents: usize) -> bool {
    let len = a.total_len;
    len == b.total_len
        && a.offsets[..=num_agents] == b.offsets[..=num_agents]
        && a.kinds[..len] == b.kinds[..len]
        && a.vals[..len] == b.vals[..len]
}

fn dump_shadow_trace(
    day: usize,
    label: &str,
    cfg: &MatchConfig,
    prob: &SolverProblem,
    road_state: &[i32],
    roles: &[i32],
    trace: &SimTraceResult,
) {
    for (agent, &role) in roles[..cfg.num_agents].iter().enumerate() {
        let mut collected = Vec::new();
        let mut refuels = Vec::new();
        let mut roads = Vec::new();
        let mut seen_spots = BitMask256::default();
        for (step, cells) in trace.trace_cells.iter().enumerate() {
            let cell = cells[agent] as usize;
            let prior = step.checked_sub(1).map(|t| trace.trace_cells[t][agent] as usize);
            if cfg.is_road[cell] != 0 && prior != Some(cell) {
                let status = match road_state[cell] {
                    2 => "jammed",
                    1 => "busy",
                    _ => "clear",
                };
                roads.push((step, cell, status));
            }
            if step == 0 || role != 0 {
                continue;
            }
            let spot = cfg.cell_spot[cell];
            if trace.agent_collected_spots[agent].get(spot) && !seen_spots.get(spot) {
                seen_spots.set(spot);
                collected.push((step, cell, spot, cfg.spot_chain[spot as usize]));
            }
            let prior_cell = trace.trace_cells[step - 1][agent] as usize;
            let move_cost = if prior_cell == cell {
                0
            } else {
                i32::from(prob.grid.fuel_cost[prior_cell])
            };
            // A refill can restore the same fuel seen on the previous tick after a move.
            let remaining = trace.trace_fuels[step - 1][agent] - move_cost;
            if trace.trace_fuels[step][agent] > remaining {
                if let Some(tanker) = (0..cfg.num_agents)
                    .find(|&i| roles[i] == 1 && cells[i] == cells[agent])
                {
                    refuels.push((step, agent, tanker));
                }
            }
        }
        println!(
            "[shadow-dump] day={day} plan={label} agent={agent} role={role} start=({},{}) end=({},{}) collected={collected:?} refuels={refuels:?} roads={roads:?}",
            trace.trace_cells[0][agent], trace.trace_fuels[0][agent],
            trace.end_cells[agent], trace.end_fuels[agent],
        );
    }
}

fn bench_live_es_enabled() -> bool {
    std::env::var_os("HEXUDON_BENCH_LIVE_ES").as_deref() == Some(std::ffi::OsStr::new("1"))
}

fn bench_matheuristic_options<'a>(
    live_es: bool,
    search_variant: u64,
    previous_spot_tours: Option<&'a [Vec<i32>]>,
    extra_candidate: Option<&'a FlatPlan>,
) -> MatheuristicOptions<'a> {
    MatheuristicOptions {
        enable_early_stop: live_es,
        coverage_columns: search_variant % 3 == 2,
        previous_spot_tours,
        extra_candidate,
        ..MatheuristicOptions::default()
    }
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
    extra_candidate: Option<&FlatPlan>,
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
        let day_seed = arena_day_seed(day_1idx, search_variant);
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
            bench_matheuristic_options(
                bench_live_es_enabled(),
                search_variant,
                previous_spot_tours,
                extra_candidate,
            ),
        );
        if let Some(candidate) = extra_candidate {
            let kept = same_plan(candidate, &summary.plan, na);
            println!(
                "[shadow-seed] day={day_1idx} solver_kept={kept} solver_chains={} solver_score={}",
                summary.daily_chains, summary.canonical_score,
            );
        }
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
            let keeps_rollout_pick = summary.next_day_switched
                && best_trace.as_ref().is_some_and(|first| {
                    lookahead_pick_admissible(
                        day_1idx as i32,
                        eff_cfg.day_steps.len() as i32,
                        (first.daily_chain_mask.popcount_andnot(&t0_state.match_chains), first.daily_chains),
                        (summary.new_match_chains, summary.daily_chains),
                    )
                });
            if best_trace.is_none() || p2_score > best_score || preserves_solo_coverage || keeps_rollout_pick
            {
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

/// Solve day d+1 for team 0 from the end state in its day-d trace.
/// The tracker contains traffic through day d-1.
#[allow(clippy::too_many_arguments)]
fn probe_solve_next_day(
    eff_cfg: &MatchConfig,
    tracker: &TrafficTracker,
    rival_traces: &[SimTraceResult],
    alt: &SimTraceResult,
    t0_state: &TeamRuntimeState,
    t0_roles: &[i32],
    d: usize,
    n_teams: i32,
    budget_sec: f64,
    eff_threads: usize,
) -> (SimTraceResult, TeamRuntimeState, bool) {
    // Day d+1 roads from this alternative's own stays plus the real rival stays.
    // `tracker` has not recorded day d yet at this point.
    let mut alt_tracker = tracker.clone();
    alt_tracker.record_stays(d, &alt.stays, &eff_cfg.is_road);
    for tr in rival_traces {
        alt_tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
    }
    let next_road = alt_tracker.compute_road_state(
        d + 1,
        eff_cfg.num_cells,
        &eff_cfg.is_road,
        n_teams,
    );
    let next_grid = Box::new(GridInfo::new(
        eff_cfg.width,
        eff_cfg.height,
        &eff_cfg.terrain,
        &next_road,
    ));
    // Same own-only prev stays the real loop passes on the next day.
    let mut next_prev = vec![0i32; eff_cfg.num_cells];
    for c in 0..eff_cfg.num_cells.min(alt.stays.len()) {
        if eff_cfg.is_road[c] != 0 {
            next_prev[c] = alt.stays[c];
        }
    }
    let mut alt_state = t0_state.clone();
    alt_state.apply_trace(eff_cfg.num_agents, alt);
    let (n_trace, _n_plan, _n_score, n_invalid, _n_ms) = solve_team0_day(
        eff_cfg,
        &next_grid,
        &next_road,
        Some(&next_prev),
        t0_roles,
        &alt_state,
        d + 1,
        budget_sec,
        eff_threads,
        0,
        None,
        None,
    );
    (n_trace, alt_state, n_invalid)
}

/// Roles forced through an env var named HEXUDON_ROLES_<P|T...>=1, one letter per
/// agent (P = patrol 0, T = tanker 1). None when no such var is set.
fn forced_roles_from_env(na: usize) -> Option<Vec<i32>> {
    for (k, v) in std::env::vars_os() {
        let (Some(k), Some(v)) = (k.to_str(), v.to_str()) else {
            continue;
        };
        let Some(code) = k.strip_prefix("HEXUDON_ROLES_") else {
            continue;
        };
        if v != "1" {
            continue;
        }
        let roles: Vec<i32> = code
            .chars()
            .map(|c| match c {
                'P' => 0,
                'T' => 1,
                _ => panic!("{k}: role letters must be P or T"),
            })
            .collect();
        assert_eq!(roles.len(), na, "{k}: expected {na} role letters");
        return Some(roles);
    }
    None
}

/// Budget of each role-search trial match, per day.
const ROLE_SEARCH_BUDGET_SEC: f64 = 0.5;
/// Brand guard (always on): share of the day the C013 engine plans in; HEXUDON gets the rest.
pub(crate) const ENGINE_GUARD_SHARE: f64 = 0.85;

/// Whether HEXUDON plans alone instead of with the C013 engine. On VN maps (16 maps, 42 s/day)
/// C013 lost daily brands under jams where HEXUDON alone lost none, and the brand guard's 15%
/// slice could not repair them:
/// - Small fleet: 4 agents or fewer (medium: 4 brand-days on 2 of 4 maps).
/// - Long match: 10 days or more (vhard: 1 brand-day on 1 of 3 maps, mixed
///   udons). C013 looks one day ahead, so long matches give jams more chances.
/// - Short day: every day 35 s or shorter (VN easy, 30 s). With
///   the udon refit, HEXUDON alone beat the fixed C013 engine on the real VKU easy map
///   (516 vs 512) and Keasy0 (431 vs 428), and matched the best real team on 25 of 42 re-solved
///   server days (C013 itself stays at 111 on day 1, the field reaches 112).
pub(crate) fn skip_engine(cfg: &MatchConfig) -> bool {
    cfg.num_agents <= 4
        || cfg.day_steps.len() >= 10
        || (!cfg.day_seconds.is_empty() && cfg.day_seconds.iter().all(|&s| s <= 35.0))
}

/// The planning time to ask the C013 engine for when its reply must arrive within `left`.
/// C013 returns a little after its own limit, and a reply past the cutoff retires the engine
/// for the rest of the match, so keep 0.8 s plus 1/30 of the time as slack.
pub(crate) fn engine_budget_ms(left: Duration) -> u64 {
    let ms = left.as_millis() as u64;
    ms.saturating_sub(800 + ms / 30)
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
    let search_on = std::env::var_os("HEXUDON_ROLE_SEARCH").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    if !search_on || cfg.num_agents <= 1 || forced_roles_from_env(cfg.num_agents).is_some() {
        return run_arena_with_roles(
            suite,
            map_name,
            cfg,
            num_teams,
            budget_sec,
            threads,
            ref_top1,
            verbose_days,
            None,
        );
    }

    // The allocator's own pick is always a candidate, so search can only add options.
    let mut search_cfg = cfg.clone();
    search_cfg.players = num_teams.max(1);
    let timing_on = std::env::var_os("HEXUDON_ARENA_TIMING").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    let base_roles_start = timing_on.then(Instant::now);
    let base = crate::roles::allocate_fleet_roles_offline(&search_cfg);
    if let Some(start) = base_roles_start {
        eprintln!(
            "[arena-timing] phase=search_base_roles ms={:.0}",
            start.elapsed().as_secs_f64() * 1000.0,
        );
    }
    let code = |roles: &[i32]| {
        roles
            .iter()
            .map(|&role| if role == 0 { 'P' } else { 'T' })
            .collect::<String>()
    };
    let trial_budget = budget_sec.min(ROLE_SEARCH_BUDGET_SEC);
    let mut best: Option<((i32, i32, i32), Vec<i32>)> = None;
    for cand in role_search_candidates(cfg.num_agents, &base) {
        let t = Instant::now();
        let (row, _) = run_arena_with_roles(
            suite,
            map_name,
            cfg,
            num_teams,
            trial_budget,
            threads,
            None,
            false,
            Some(cand.clone()),
        );
        let key = (row.unique_chains, row.daily_sum, row.udons);
        eprintln!(
            "[role-search] roles={} unique={} daily={} udons={} ms={:.0}",
            code(&cand),
            key.0,
            key.1,
            key.2,
            t.elapsed().as_secs_f64() * 1000.0,
        );
        if best.as_ref().map_or(true, |(bk, _)| key > *bk) {
            best = Some((key, cand));
        }
    }
    let chosen = best.map(|(_, r)| r).unwrap_or(base.clone());
    eprintln!("[role-search] chosen={} base={}", code(&chosen), code(&base));
    run_arena_with_roles(
        suite,
        map_name,
        cfg,
        num_teams,
        budget_sec,
        threads,
        ref_top1,
        verbose_days,
        Some(chosen),
    )
}

/// One role vector per tanker position with exactly one tanker, plus `base`, deduplicated.
fn role_search_candidates(na: usize, base: &[i32]) -> Vec<Vec<i32>> {
    let mut out = vec![base.to_vec()];
    for i in 0..na {
        let mut v = vec![0; na];
        v[i] = 1;
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

/// Arena body with the team-0 roles supplied by the caller (None = allocator
/// + HEXUDON_ROLES_* override, the current behaviour).
fn run_arena_with_roles(
    suite: &str,
    map_name: &str,
    cfg: &MatchConfig,
    num_teams: i32,
    budget_sec: f64,
    threads: usize,
    ref_top1: Option<(i32, i32)>,
    verbose_days: bool,
    forced_t0_roles: Option<Vec<i32>>,
) -> (MapBenchRow, ArenaMatchDetail) {
    let t_start = Instant::now();
    let timing_on = std::env::var_os("HEXUDON_ARENA_TIMING").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    let step_probe = std::env::var_os("HEXUDON_STEP_PROBE").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    let eff_threads = resolve_threads(threads);
    let n_teams = num_teams.max(1);
    let mut eff_cfg = cfg.clone();
    eff_cfg.players = n_teams;

    let na = eff_cfg.num_agents;
    let n_days = eff_cfg.day_steps.len();
    let forced_t0_roles = forced_t0_roles.or_else(|| forced_roles_from_env(na));

    let t0_roles = forced_t0_roles.unwrap_or_else(|| {
        let t0_roles_start = timing_on.then(Instant::now);
        let roles = crate::roles::allocate_fleet_roles_for_arena(&eff_cfg, eff_threads);
        if let Some(start) = t0_roles_start {
            eprintln!(
                "[arena-timing] phase=t0_roles_offline ms={:.0}",
                start.elapsed().as_secs_f64() * 1000.0,
            );
        }
        roles
    });
    let rival_roles = if n_teams > 1 {
        let rival_roles_start = timing_on.then(Instant::now);
        let roles = allocate_fleet_roles(&eff_cfg, 0.0);
        if let Some(start) = rival_roles_start {
            eprintln!(
                "[arena-timing] phase=rival_roles ms={:.0}",
                start.elapsed().as_secs_f64() * 1000.0,
            );
        }
        roles
    } else {
        Vec::new()
    };
    let akashi_on = n_teams > 1 && akashi::enabled();
    let akashi_budget_ms = (budget_sec * 1000.0).round() as u64;
    let (mut akashi_solver, akashi_roles) = if akashi_on {
        match akashi::Solver::start(&eff_cfg, akashi_budget_ms) {
            Ok((solver, roles)) => (Some(solver), Some(roles)),
            Err(err) => {
                eprintln!("[akashi] error team=1 phase=select: {err}");
                (None, None)
            }
        }
    } else {
        (None, None)
    };
    let t1_roles = akashi_roles.as_deref().unwrap_or(&rival_roles);
    // Akashi (Kyopronitac/procon37-public) C013 supplies a plan from HEXUDON's own state.
    let akashi_shadow = (akashi_on
        && std::env::var_os("HEXUDON_ARENA_AKASHI_SHADOW").as_deref()
            == Some(std::ffi::OsStr::new("1")))
    .then(|| akashi::Solver::start(&eff_cfg, akashi_budget_ms).ok().map(|(solver, _)| solver))
    .flatten();
    let shadow_dump = std::env::var_os("HEXUDON_ARENA_SHADOW_DUMP").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    let shadow_seed = std::env::var_os("HEXUDON_ARENA_SHADOW_SEED").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    let state_dump = std::env::var_os("HEXUDON_ARENA_STATE_DUMP")
        .filter(|path| !path.is_empty());
    let dump_losses = std::env::var_os("HEXUDON_ARENA_STATE_DUMP_LOSSES").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    let dump_all = std::env::var_os("HEXUDON_ARENA_STATE_DUMP_ALL").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    if verbose_days {
        println!("  [roles] team0={:?} rivals={:?}", t0_roles, rival_roles);
        if akashi_solver.is_some() {
            println!(
                "[akashi] selected team=1 roles={}",
                format_roles_short(t1_roles),
            );
        }
    }

    let mut tracker = TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed);
    let congestion_probe = std::env::var_os("HEXUDON_CONGESTION_PROBE").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    // Rival-only traffic, so the probe can rebuild a day's roads without team 0.
    let mut rival_tracker =
        congestion_probe.then(|| TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed));
    let mut t0_state = TeamRuntimeState::new(&eff_cfg);
    let mut rivals: Vec<TeamRuntimeState> = (1..n_teams)
        .map(|_| TeamRuntimeState::new(&eff_cfg))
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
        let day_start = timing_on.then(Instant::now);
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

        let probe_on = std::env::var_os("HEXUDON_NEXT_DAY_PROBE").as_deref()
            == Some(std::ffi::OsStr::new("1"));
        if probe_on {
            if let Ok(mut sink) = crate::solver::NEXT_DAY_PROBE_ALTS.lock() {
                sink.clear();
            }
        }
        let t0_solve_start = timing_on.then(Instant::now);
        let (t0_trace, t0_plan, t0_score, was_invalid, t0_ms) = solve_team0_day(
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
            None,
        );
        let t0_solve_ms = t0_solve_start.map_or(0.0, |start| start.elapsed().as_secs_f64() * 1000.0);
        tick_dump(0, d, &t0_trace, na);
        if was_invalid {
            invalid_days += 1;
        }

        if step_probe {
            let new_chains_day = t0_trace.daily_chain_mask.popcount_andnot(&t0_state.match_chains);
            let end_fuels = t0_trace.trace_fuels.last().unwrap_or(&t0_trace.end_fuels);
            let (mut patrol_move, mut patrol_stay) = (0, 0);
            let (mut patrol_stay_jam, mut patrol_stay_busy) = (0, 0);
            let (mut tanker_move, mut tanker_stay) = (0, 0);
            for (i, &agent_role) in t0_roles[..na].iter().enumerate() {
                let (mut moves, mut move_busy, mut move_jam) = (0, 0, 0);
                let (mut stays, mut stay_busy, mut stay_jam) = (0, 0, 0);
                // The simulator keeps the agent at the origin until the move completes.
                for cells in t0_trace.trace_cells.windows(2) {
                    let cell = cells[1][i];
                    let state = road_state[cell as usize];
                    if cell == cells[0][i] {
                        stays += 1;
                        stay_busy += usize::from(state == 1);
                        stay_jam += usize::from(state == 2);
                    } else {
                        moves += 1;
                        move_busy += usize::from(state == 1);
                        move_jam += usize::from(state == 2);
                    }
                }
                let role = if agent_role == 0 {
                    patrol_move += moves;
                    patrol_stay += stays;
                    patrol_stay_jam += stay_jam;
                    patrol_stay_busy += stay_busy;
                    'P'
                } else {
                    tanker_move += moves;
                    tanker_stay += stays;
                    'T'
                };
                let spots = t0_trace.agent_collected_spots[i].popcount();
                let end_fuel = end_fuels[i];
                eprintln!(
                    "[step-probe] day={d} agent={i} role={role} steps={ds} move={moves} stay={stays} stay_busy={stay_busy} stay_jam={stay_jam} move_busy={move_busy} move_jam={move_jam} spots={spots} end_fuel={end_fuel} new_chains_day={new_chains_day}"
                );
            }
            eprintln!(
                "[step-probe] day={d} summary patrol_move={patrol_move} patrol_stay={patrol_stay} patrol_stay_jam={patrol_stay_jam} patrol_stay_busy={patrol_stay_busy} tanker_move={tanker_move} tanker_stay={tanker_stay}"
            );
        }

        let probe_alts: Vec<(FlatPlan, SimTraceResult)> = if probe_on {
            crate::solver::NEXT_DAY_PROBE_ALTS
                .lock()
                .map(|mut sink| std::mem::take(&mut *sink))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        if std::env::var_os("HEXUDON_DAY_ORACLE").as_deref() == Some(std::ffi::OsStr::new("1")) {
            // Use the same start state and solver options for every restart.
            // Multiples of 3 keep coverage columns off, and variant 0 repeats the original seed.
            const ORACLE_RESTARTS: u64 = 12;
            for k in 0..=ORACLE_RESTARTS {
                let variant = k * 3;
                let (o_trace, _o_plan, _o_score, o_invalid, o_ms) = solve_team0_day(
                    &eff_cfg,
                    &grid,
                    &road_state,
                    prev_stays_opt,
                    &t0_roles,
                    &t0_state,
                    d,
                    budget_sec,
                    eff_threads,
                    variant,
                    prev_spot_tours.as_deref(),
                    None,
                );
                eprintln!(
                    "[day-oracle] day={} variant={} chains={} new={} udons={} invalid={} ms={:.0} executed_chains={}",
                    d,
                    variant,
                    o_trace.daily_chains,
                    o_trace.daily_chain_mask.popcount_andnot(&t0_state.match_chains),
                    o_trace.udons,
                    o_invalid,
                    o_ms,
                    t0_trace.daily_chains,
                );
            }
        }

        let mut rival_traces: Vec<SimTraceResult> = vec![SimTraceResult::default(); rivals.len()];
        let mut rivals_ms = 0.0;
        if !rivals.is_empty() {
            let cfg_ref = &eff_cfg;
            let rs_ref = road_state.as_slice();
            let grid_ref: &GridInfo = &grid;
            let r_roles_ref = rival_roles.as_slice();
            let simulate = |state: &TeamRuntimeState, roles: &[i32], plan: &FlatPlan, strict| {
                simulate_day_trace(
                    grid_ref,
                    if strict { ds } else { ds.max(0) },
                    cfg_ref.fuel_limit,
                    cfg_ref.num_spots,
                    na,
                    &cfg_ref.cell_spot,
                    &cfg_ref.spot_chain,
                    &cfg_ref.spot_stock,
                    roles,
                    &state.agent_cells,
                    &state.agent_fuels,
                    None,
                    plan,
                    strict,
                )
            };

            let rivals_start = timing_on.then(Instant::now);
            let mut first_seeded = 0;
            if let Some(solver) = &akashi_solver {
                let day = d - 1;
                let ends_at = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() + akashi_budget_ms.div_ceil(1000);
                let teams = std::iter::once((&t0_state, t0_roles.as_slice())).chain(
                    rivals.iter().enumerate().map(|(idx, state)| {
                        (state, if idx == 0 { t1_roles } else { r_roles_ref })
                    }),
                );
                let state = akashi::observation(cfg_ref, day, ends_at, rs_ref, teams);
                let team = &rivals[0];
                let trace = solver
                    .plan_day(day, ds, state, grid_ref, &team.agent_cells, true)
                    .and_then(|plan| {
                        let trace = simulate(team, t1_roles, &plan, true);
                        if trace.valid {
                            Ok(trace)
                        } else {
                            Err(format!("invalid plan (simulator code {})", trace.error_code))
                        }
                    });
                match trace {
                    Ok(trace) => {
                        if verbose_days {
                            println!(
                                "[akashi] team=1 day={d} plan=accepted chains={} udons={}",
                                trace.daily_chains, trace.udons
                            );
                        }
                        tick_dump(1, d, &trace, na);
                        rival_traces[0] = trace;
                        first_seeded = 1;
                    }
                    Err(err) => {
                        eprintln!("[akashi] error team=1 day={d}: {err}");
                        akashi_solver = None;
                    }
                }
            }

            // Bench-only: dump the pre-day state of every day for the offline day micro-bench.
            if dump_all {
                if let Some(dir) = state_dump.as_deref() {
                    match dump_arena_state(
                        Path::new(dir), map_name, cfg_ref, d, &t0_state, &t0_roles,
                        rs_ref, prev_stays_opt, t0_trace.daily_chains, t0_trace.udons,
                    ) {
                        Ok(path) => println!("[arena-state] {}", path.display()),
                        Err(err) => eprintln!("[arena-state] day={d}: {err}"),
                    }
                }
            }

            if let Some(shadow) = &akashi_shadow {
                let day = d - 1;
                let ends_at = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() + akashi_budget_ms.div_ceil(1000);
                // Team 0 takes id 1, the id the observation reports as the solver's own team.
                let teams = std::iter::once((&rivals[0], t1_roles))
                    .chain(std::iter::once((&t0_state, t0_roles.as_slice())))
                    .chain(rivals[1..].iter().map(|state| (state, r_roles_ref)));
                let state = akashi::observation(cfg_ref, day, ends_at, rs_ref, teams);
                match shadow.plan_day(day, ds, state, grid_ref, &t0_state.agent_cells, true) {
                    Ok(plan) => {
                        let tr = simulate(&t0_state, &t0_roles, &plan, true);
                        println!(
                            "[shadow] day={d} valid={} chains={} udons={} | hex chains={} udons={}",
                            tr.valid, tr.daily_chains, tr.udons, t0_trace.daily_chains, t0_trace.udons
                        );
                        let shadow_won = tr.valid && tr.daily_chains > t0_trace.daily_chains;
                        let rival_won = first_seeded == 1
                            && rival_traces[0].daily_chains > t0_trace.daily_chains;
                        if shadow_won || (dump_losses && tr.valid && rival_won) {
                            if let Some(dir) = state_dump.as_deref() {
                                match dump_arena_state(
                                    Path::new(dir), map_name, cfg_ref, d, &t0_state, &t0_roles,
                                    rs_ref, prev_stays_opt, t0_trace.daily_chains, tr.daily_chains,
                                ) {
                                    Ok(path) => println!("[arena-state] {}", path.display()),
                                    Err(err) => eprintln!("[arena-state] day={d}: {err}"),
                                }
                            }
                        }
                        if shadow_won {
                            if shadow_dump {
                                let prob = SolverProblem::from_config(
                                    cfg_ref,
                                    rs_ref,
                                    prev_stays_opt,
                                    &cfg_ref.spot_stock,
                                    &t0_state.match_chains,
                                    &t0_roles,
                                    &t0_state.agent_cells,
                                    &t0_state.agent_fuels,
                                    d as i32,
                                    0,
                                );
                                let missing: Vec<_> = (0..cfg_ref.num_chains as i32)
                                    .filter(|&id| {
                                        tr.daily_chain_mask.get(id) && !t0_trace.daily_chain_mask.get(id)
                                    })
                                    .collect();
                                println!("[shadow-dump] day={d} steps={ds} shadow_only_chains={missing:?} match_mask={:?}", t0_state.match_chains.w);
                                for (label, plan, trace) in
                                    [("shadow", &plan, &tr), ("hex", &t0_plan, &t0_trace)]
                                {
                                    let score = score_config_plan(
                                        cfg_ref, prev_stays_opt, &t0_state.match_chains,
                                        &t0_roles, d as i32, trace,
                                    );
                                    let objective = score_external_plan(&prob, plan);
                                    println!("[shadow-dump] day={d} plan={label} canonical_score={score} core_objective={objective:?}");
                                    dump_shadow_trace(d, label, cfg_ref, &prob, rs_ref, &t0_roles, trace);
                                }
                            }
                            if shadow_seed && budget_sec > 0.0 {
                                // Keep the match on its original trajectory for subsequent comparisons.
                                let (seeded_trace, seeded_plan, seeded_score, _, _) = solve_team0_day(
                                    cfg_ref, grid_ref, rs_ref, prev_stays_opt, &t0_roles, &t0_state,
                                    d, budget_sec, eff_threads, 0, prev_spot_tours.as_deref(),
                                    Some(&plan),
                                );
                                let kept = same_plan(&seeded_plan, &plan, na);
                                println!("[shadow-seed] day={d} arena_kept={kept} arena_chains={} arena_score={seeded_score}", seeded_trace.daily_chains);
                            }
                        }
                    }
                    Err(err) => eprintln!("[shadow] error day={d}: {err}"),
                }
            }

            let seeded = &rivals[first_seeded..];
            let worker_cnt = eff_threads.max(1).min(seeded.len().max(1));
            let chunk_sz = seeded.len().div_ceil(worker_cnt).max(1);
            std::thread::scope(|scope| {
                for (ci, (st_chunk, tr_chunk)) in seeded
                    .chunks(chunk_sz)
                    .zip(rival_traces[first_seeded..].chunks_mut(chunk_sz))
                    .enumerate()
                {
                    let base_idx = first_seeded + ci * chunk_sz;
                    scope.spawn(move || {
                        for (off, r_state) in st_chunk.iter().enumerate() {
                            let team_idx = base_idx + off + 1;
                            let roles = if team_idx == 1 { t1_roles } else { r_roles_ref };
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
                                roles,
                                &r_state.agent_cells,
                                &r_state.agent_fuels,
                                d as i32,
                                style,
                            );
                            let mut tr = simulate(r_state, roles, &seed_out.plan, true);
                            if !tr.valid {
                                let wait_p = make_emergency_wait_plan(na, ds);
                                tr = simulate(r_state, roles, &wait_p, false);
                            }
                            tr_chunk[off] = tr;
                        }
                    });
                }
            });
            if let Some(start) = rivals_start {
                rivals_ms = start.elapsed().as_secs_f64() * 1000.0;
            }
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

        if probe_on && d < n_days {
            // The executed plan first, then the solver's same-coverage alternatives.
            let alts = std::iter::once((true, &t0_trace))
                .chain(probe_alts.iter().map(|(_, trace)| (false, trace)));
            let mut seen: Vec<(Vec<i32>, Vec<i32>)> = Vec::new();
            for (alt_idx, (executed, alt)) in alts.enumerate() {
                let key = (
                    alt.end_cells[..na].to_vec(),
                    alt.end_fuels[..na].iter().map(|f| f >> 2).collect::<Vec<i32>>(),
                );
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                let (n_trace, alt_state, n_invalid) = probe_solve_next_day(
                    &eff_cfg,
                    &tracker,
                    &rival_traces,
                    alt,
                    &t0_state,
                    &t0_roles,
                    d,
                    n_teams,
                    budget_sec,
                    eff_threads,
                );
                eprintln!(
                    "[next-day-probe] day={} alt={} executed={} today_chains={} today_new={} today_udons={} next_chains={} next_new={} next_udons={} next_invalid={}",
                    d,
                    alt_idx,
                    executed,
                    alt.daily_chains,
                    alt.daily_chain_mask.popcount_andnot(&t0_state.match_chains),
                    alt.udons,
                    n_trace.daily_chains,
                    n_trace.daily_chain_mask.popcount_andnot(&alt_state.match_chains),
                    n_trace.udons,
                    n_invalid,
                );
            }
        }

        if d < n_days
            && std::env::var_os("HEXUDON_LAST_DAY_PROBE").as_deref()
                == Some(std::ffi::OsStr::new("1"))
        {
            // The shortened schedule makes day d the last day. Use the same
            // seed and starting state as the executed solve.
            let mut last_cfg = eff_cfg.clone();
            last_cfg.day_steps.truncate(d);
            last_cfg.day_seconds.truncate(d);
            let (g_trace, _g_plan, _g_score, g_invalid, _g_ms) = solve_team0_day(
                &last_cfg,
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
                None,
            );
            // Tomorrow is solved with the real config, from the greedy end state.
            let (n_trace, g_state, n_invalid) = probe_solve_next_day(
                &eff_cfg,
                &tracker,
                &rival_traces,
                &g_trace,
                &t0_state,
                &t0_roles,
                d,
                n_teams,
                budget_sec,
                eff_threads,
            );
            let fuel_sum = |t: &SimTraceResult| t.end_fuels[..na].iter().sum::<i32>();
            eprintln!(
                "[last-day-probe] day={} exec_chains={} exec_new={} exec_udons={} exec_end_fuel={} greedy_chains={} greedy_new={} greedy_udons={} greedy_end_fuel={} greedy_invalid={} greedy_next_chains={} greedy_next_new={} greedy_next_invalid={}",
                d,
                t0_trace.daily_chains,
                t0_trace.daily_chain_mask.popcount_andnot(&t0_state.match_chains),
                t0_trace.udons,
                fuel_sum(&t0_trace),
                g_trace.daily_chains,
                g_trace.daily_chain_mask.popcount_andnot(&t0_state.match_chains),
                g_trace.udons,
                fuel_sum(&g_trace),
                g_invalid,
                n_trace.daily_chains,
                n_trace.daily_chain_mask.popcount_andnot(&g_state.match_chains),
                n_invalid,
            );
        }

        if let (true, Some(rival_tracker)) = (d >= 2, &rival_tracker) {
            // Same seed and start state as the executed solve; only the roads change.
            let count = |rs: &[i32], v: i32| rs.iter().filter(|&&s| s == v).count();
            let solve_on = |rs: &[i32]| {
                let g = Box::new(GridInfo::new(
                    eff_cfg.width,
                    eff_cfg.height,
                    &eff_cfg.terrain,
                    rs,
                ));
                solve_team0_day(
                    &eff_cfg,
                    &g,
                    rs,
                    prev_stays_opt,
                    &t0_roles,
                    &t0_state,
                    d,
                    budget_sec,
                    eff_threads,
                    0,
                    prev_spot_tours.as_deref(),
                    None,
                )
            };
            let free_road = vec![0i32; eff_cfg.num_cells];
            let (f_trace, _, _, f_invalid, _) = solve_on(&free_road);
            let noself_road =
                rival_tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, n_teams);
            let (s_trace, _, _, s_invalid, _) = solve_on(&noself_road);
            eprintln!(
                "[congestion-probe] day={} exec_chains={} exec_udons={} real_jam={} real_cong={} free_chains={} free_udons={} free_invalid={} noself_chains={} noself_udons={} noself_invalid={} noself_jam={} noself_cong={}",
                d,
                t0_trace.daily_chains,
                t0_trace.udons,
                count(&road_state, 2),
                count(&road_state, 1),
                f_trace.daily_chains,
                f_trace.udons,
                f_invalid,
                s_trace.daily_chains,
                s_trace.udons,
                s_invalid,
                count(&noself_road, 2),
                count(&noself_road, 1),
            );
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
            if let Some(rival_tracker) = &mut rival_tracker {
                rival_tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
            }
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
        if verbose_days && akashi_on {
            println!(
                "  [eod d={d}] t0 new={} cells={:?} fuels={:?} | t1 new={} cells={:?} fuels={:?}",
                t0_state.match_chains.popcount(),
                t0_state.agent_cells, t0_state.agent_fuels, rivals[0].match_chains.popcount(), rivals[0].agent_cells, rivals[0].agent_fuels
            );
        }
        if let Some(start) = day_start {
            eprintln!(
                "[arena-timing] day={} steps={} t0_solve_ms={:.0} t0_reported_ms={:.0} rivals_ms={:.0} day_total_ms={:.0}",
                d,
                ds,
                t0_solve_ms,
                t0_ms,
                rivals_ms,
                start.elapsed().as_secs_f64() * 1000.0,
            );
        }
    }

    if akashi_on {
        let team = &rivals[0];
        println!(
            "[akashi] team=1 roles={} daily={} new={} udons={}",
            format_roles_short(t1_roles),
            team.daily_sum,
            team.match_chains.popcount(),
            team.udons,
        );
    }
    for (i, r) in rivals.iter().enumerate() {
        println!(
            "[arena-final] team={} chains={} daily={} udons={}",
            i + 1,
            r.match_chains.popcount(),
            r.daily_sum,
            r.udons
        );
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
        roles: t0_roles,
    };

    if timing_on {
        eprintln!(
            "[arena-timing] phase=match_total ms={:.0}",
            t_start.elapsed().as_secs_f64() * 1000.0,
        );
    }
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
    let mut t0_roles = crate::roles::allocate_fleet_roles_offline(&eff_cfg);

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
            None,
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

mod bench;
pub use bench::{
    apply_ref_leaderboard, bench_jp_official, bench_vn_mock_contest, bench_vn_practice,
    bench_vn_practice_with_retries, parse_jp_leaderboard, parse_vn_leaderboard,
    write_bench_results, write_bench_results_with_budget,
};
use bench::*;

mod diagnose;
pub use diagnose::{
    classify_day_missed_chains, diagnose_map, diagnose_map_ext, LossClass, MissedChainDiag,
};

mod checkpoint;
pub use checkpoint::solve_saved_state;
use checkpoint::*;

#[cfg(test)]
mod tests;

/// Diagnostic: per-tick cells and fuels of a team's executed day (HEXUDON_ARENA_TICK_DUMP).
fn tick_dump(team: usize, day: usize, trace: &crate::sim::SimTraceResult, na: usize) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var_os("HEXUDON_ARENA_TICK_DUMP").as_deref() == Some(std::ffi::OsStr::new("1"))) {
        return;
    }
    for (t, (cells, fuels)) in trace.trace_cells.iter().zip(&trace.trace_fuels).enumerate() {
        eprintln!("[tick] team={team} day={day} t={t} cells={:?} fuels={:?}", &cells[..na], &fuels[..na]);
    }
}
