use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering as AtomicOrd};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{
    sssp_edge_weights, BitMask256, GridInfo, SplitMix64, SsspScratch, ACT_SAFE_CAP, INF_DIST,
    MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS, MAX_CHAINS, MAX_FRONT, MAX_SPOTS,
};
use crate::sim::{simulate_internal_fast, FlatPlan, SimEvalOut};

mod joint_partition;
pub(crate) mod road_forecast;
mod robust_eod;
mod state;
pub use state::{CandidateState, DecodedMetrics, LegPoint, DecodeWorkspace};
pub(crate) use state::{normalize_refuels, canonicalize_state, approx_route_steps, record_spot_visit, append_tanker_moves_until, append_tanker_moves, append_patrol_moves_tracked};
use state::*;
mod eod;
pub(crate) use eod::*;
mod decode;
pub use decode::decode_and_score;
pub(crate) use decode::*;
mod eval_init;
pub(crate) use eval_init::*;
mod mutate;
pub use mutate::mutate_candidate;
pub(crate) use mutate::*;
mod sa;
pub(crate) use sa::*;
mod budget;
pub use budget::solve_day_full;
use budget::*;
mod solo_lookahead;
pub(crate) use solo_lookahead::*;
mod day_plan;
pub use day_plan::{DaySolveSummary, MatheuristicOptions, solve_day_matheuristic};
use day_plan::*;
mod two_day;
use two_day::*;
mod robust;
use robust::*;
mod rollout;
pub(crate) use rollout::*;

struct CompactPathRows {
    grid: Box<GridInfo>,
    road_pen: [u64; MAX_CELLS],
    tanker_road_pen: [u64; MAX_CELLS],
    spot_bonus: [u64; MAX_CELLS],
    ready: [bool; MAX_CELLS],
}

pub struct SolverProblem {
    pub grid: GridInfo,
    pub day_steps: i32,
    pub fuel_limit: i32,
    pub num_spots: usize,
    pub num_chains: usize,
    pub has_multi_spot_chains: bool,
    pub num_agents: usize,
    pub current_day: i32,
    pub total_days: i32,
    pub is_last_day: bool,
    pub next_day_steps: i32,
    pub horizon_min_steps: i32,
    pub eve_of_bottleneck: bool,
    pub fragile_roads: bool,
    pub matheuristic_mode: bool,

    pub prev_road_stays: [i32; MAX_CELLS],
    pub busy_th: f64,
    pub jam_th: f64,
    pub players: i32,
    pub road_pen: [u64; MAX_CELLS],
    pub spot_bonus: [u64; MAX_CELLS],

    pub cell_spot: [i32; MAX_CELLS],
    pub spot_cell: [i32; MAX_SPOTS],
    pub spot_chain: [i32; MAX_SPOTS],
    pub spot_stock: [i32; MAX_SPOTS],
    pub match_chain_mask: BitMask256,
    pub rescue_priority_mask: BitMask256,

    pub agent_type: [i32; MAX_AGENTS],
    pub agent_cell: [i32; MAX_AGENTS],
    pub agent_fuel: [i32; MAX_AGENTS],
    pub agent_daily_coll: [BitMask256; MAX_AGENTS],

    pub patrol_ids: [usize; MAX_AGENTS],
    pub num_patrols: usize,
    pub tanker_ids: [usize; MAX_AGENTS],
    pub num_tankers: usize,

    pub starve_fuel_line: i32,
    pub danger_fuel_line: i32,
    pub safe_fuel_line: i32,
    pub today_refuel_line: i32,
    pub tanker_hub_cell: i32,
    pub relay_cells: [i32; 16],
    pub relay_cnt: usize,

    pub apsp_steps: Arc<Vec<i32>>,
    pub apsp_fuel: Arc<Vec<i32>>,
    pub apsp_dir: Arc<Vec<i8>>,
    pub(crate) compact_apsp: bool,
    compact_path_rows: Option<Box<CompactPathRows>>,
    pub tk_steps: Arc<Vec<i32>>,
    pub tk_dir: Arc<Vec<i8>>,
    pub nearest_spots: Arc<Vec<u16>>,
    pub base_chain_dist: Vec<u8>,
    pub(crate) akashi_terminal: Option<Arc<crate::polish::AkashiTerminal>>,
}

/// Exact structural/cost key for deduplicating Stage-2 APSP tables across finalists and days.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ApspCacheKey {
    pub w: i32,
    pub h: i32,
    pub step_cost: Vec<u8>,
    pub fuel_cost: Vec<u8>,
    pub is_pond: Vec<u8>,
    pub is_road: Vec<u8>,
    pub spot_cell: Vec<i32>,
    pub road_pen: Vec<u64>,
    pub tk_road_pen: Vec<u64>,
    pub spot_bonus: Vec<u64>,
    pub compact: bool,
    pub relay_grid_mode: bool,
}

/// Shared immutable APSP payload plus environment-independent hub/relay geometry.
pub(crate) struct CachedApsp {
    pub compact_apsp: bool,
    pub apsp_steps: Arc<Vec<i32>>,
    pub apsp_fuel: Arc<Vec<i32>>,
    pub apsp_dir: Arc<Vec<i8>>,
    pub tk_steps: Arc<Vec<i32>>,
    pub tk_dir: Arc<Vec<i8>>,
    pub nearest_spots: Arc<Vec<u16>>,
    pub tanker_hub_cell: Option<i32>,
    pub relay_cells: [i32; 16],
    pub relay_cnt: usize,
}

enum ApspCacheSlot {
    InFlight,
    Ready(Arc<CachedApsp>),
}

/// Thread-safe exact-key APSP cache with deadline-bounded single-flight deduplication.
pub(crate) struct ApspCache {
    state: Mutex<HashMap<ApspCacheKey, ApspCacheSlot>>,
    cv: Condvar,
}

struct InFlightGuard<'a> {
    cache: &'a ApspCache,
    key: Option<ApspCacheKey>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            if let Ok(mut guard) = self.cache.state.lock() {
                if matches!(guard.get(&key), Some(ApspCacheSlot::InFlight)) {
                    guard.remove(&key);
                }
                self.cache.cv.notify_all();
            }
        }
    }
}

impl ApspCache {
    /// Creates an empty per-allocation APSP cache.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(HashMap::new()),
            cv: Condvar::new(),
        }
    }

    #[cfg(test)]
    pub fn len_ready(&self) -> usize {
        self.state
            .lock()
            .map(|g| {
                g.values()
                    .filter(|s| matches!(s, ApspCacheSlot::Ready(_)))
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().map(|g| g.is_empty()).unwrap_or(true)
    }

    /// Releases cached multi-MB APSP buffers off the deadline-bounded return path.
    pub fn drop_async(self) {
        if !self.is_empty() {
            let _ = thread::spawn(move || drop(self));
        }
    }

    /// Returns a cached APSP entry or computes it once across concurrent callers sharing `key`.
    pub fn get_or_compute<F>(
        &self,
        key: ApspCacheKey,
        deadline: Option<Instant>,
        compute: F,
    ) -> Option<Arc<CachedApsp>>
    where
        F: FnOnce() -> Option<CachedApsp>,
    {
        let mut guard = self.state.lock().ok()?;
        loop {
            if let Some(dl) = deadline {
                if Instant::now() >= dl {
                    return None;
                }
            }
            match guard.get(&key) {
                Some(ApspCacheSlot::Ready(entry)) => return Some(Arc::clone(entry)),
                Some(ApspCacheSlot::InFlight) => {
                    guard = if let Some(dl) = deadline {
                        let rem = dl.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            return None;
                        }
                        self.cv.wait_timeout(guard, rem).ok()?.0
                    } else {
                        self.cv.wait(guard).ok()?
                    };
                }
                None => {
                    guard.insert(key.clone(), ApspCacheSlot::InFlight);
                    break;
                }
            }
        }
        drop(guard);

        let mut in_flight_guard = InFlightGuard {
            cache: self,
            key: Some(key.clone()),
        };

        let computed = compute()?;
        let arc = Arc::new(computed);
        if let Ok(mut guard) = self.state.lock() {
            guard.insert(key, ApspCacheSlot::Ready(Arc::clone(&arc)));
            in_flight_guard.key = None;
            self.cv.notify_all();
        }
        Some(arc)
    }
}

impl SolverProblem {
    #[allow(clippy::too_many_arguments)]
    pub fn from_slices(
        width: i32,
        height: i32,
        day_steps: i32,
        fuel_limit: i32,
        num_spots: usize,
        num_chains: usize,
        num_agents: usize,
        current_day: i32,
        total_days: i32,
        terrain: &[i32],
        road_state: &[i32],
        cell_spot: &[i32],
        spot_cell: &[i32],
        spot_chain: &[i32],
        spot_stock: &[i32],
        match_chain_mask: BitMask256,
        agent_type: &[i32],
        agent_cell: &[i32],
        agent_fuel: &[i32],
        agent_daily_coll: &[BitMask256],
        future_day_steps: &[i32],
        prev_road_stays: Option<&[i32]>,
        busy_threshold: f64,
        jam_threshold: f64,
        players: i32,
        apsp_threads: usize,
    ) -> Box<Self> {
        Self::from_slices_with_base_dist(
            width, height, day_steps, fuel_limit, num_spots, num_chains, num_agents,
            current_day, total_days, terrain, road_state, cell_spot, spot_cell,
            spot_chain, spot_stock, match_chain_mask, agent_type, agent_cell,
            agent_fuel, agent_daily_coll, future_day_steps, prev_road_stays,
            busy_threshold, jam_threshold, players, apsp_threads, None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_slices_with_base_dist(
        width: i32,
        height: i32,
        day_steps: i32,
        fuel_limit: i32,
        num_spots: usize,
        num_chains: usize,
        num_agents: usize,
        current_day: i32,
        total_days: i32,
        terrain: &[i32],
        road_state: &[i32],
        cell_spot: &[i32],
        spot_cell: &[i32],
        spot_chain: &[i32],
        spot_stock: &[i32],
        match_chain_mask: BitMask256,
        agent_type: &[i32],
        agent_cell: &[i32],
        agent_fuel: &[i32],
        agent_daily_coll: &[BitMask256],
        future_day_steps: &[i32],
        prev_road_stays: Option<&[i32]>,
        busy_threshold: f64,
        jam_threshold: f64,
        players: i32,
        apsp_threads: usize,
        precomputed_base_chain_dist: Option<&[u8]>,
    ) -> Box<Self> {
        let n = (width * height) as usize;
        let rem_days = (total_days - current_day).max(0) as usize;
        let next_ds = if rem_days > 0 {
            future_day_steps.first().copied().unwrap_or(75)
        } else {
            0
        };
        let is_last = current_day >= total_days;
        let eff_players = players.max(1);
        let eff_busy = if busy_threshold > 0.0 { busy_threshold } else { 4.0 };
        let eff_jam = if jam_threshold > eff_busy {
            jam_threshold
        } else {
            eff_busy * 2.0
        };
        let look_k = if eff_jam * (eff_players as f64) <= 2.5 {
            4usize
        } else {
            2usize
        };
        let mut horizon_min_ds = next_ds;
        for i in 1..rem_days.min(look_k) {
            let d_i = future_day_steps.get(i).copied().unwrap_or(next_ds);
            if d_i < horizon_min_ds {
                horizon_min_ds = d_i;
            }
        }
        let mut future_sum = 0i32;
        for i in 0..rem_days {
            future_sum += future_day_steps.get(i).copied().unwrap_or(day_steps);
        }
        let fragile_roads = !is_last && (eff_busy * (eff_players as f64) <= 2.5);
        let eve_cap = if eff_jam * (eff_players as f64) <= 2.5 {
            82
        } else {
            75
        };
        let eve_bottleneck = !is_last
            && (eff_busy * (eff_players as f64) <= 6.5)
            && (next_ds <= eve_cap || (fragile_roads && horizon_min_ds <= 76));
        let base_chain_dist = match precomputed_base_chain_dist {
            Some(bcd) if bcd.len() == n * num_chains => bcd.to_vec(),
            _ => crate::grid::build_base_chain_dist(
                width,
                height,
                terrain,
                num_chains,
                num_spots,
                spot_cell,
                spot_chain,
            ),
        };

        let akashi_terminal = crate::polish::AkashiTerminal::for_day(
            is_last, width, height, terrain, &spot_cell[..num_spots],
        );
        let mut prob = Box::new(Self {
            grid: GridInfo::new(width, height, terrain, road_state),
            day_steps,
            fuel_limit,
            num_spots,
            num_chains,
            has_multi_spot_chains: num_spots > num_chains && num_chains > 0,
            num_agents,
            current_day,
            total_days,
            is_last_day: is_last,
            next_day_steps: next_ds,
            horizon_min_steps: horizon_min_ds,
            eve_of_bottleneck: eve_bottleneck,
            fragile_roads,
            matheuristic_mode: false,
            prev_road_stays: [0; MAX_CELLS],
            busy_th: eff_busy,
            jam_th: eff_jam,
            players: eff_players,
            road_pen: [0; MAX_CELLS],
            spot_bonus: [0; MAX_CELLS],
            cell_spot: [-1; MAX_CELLS],
            spot_cell: [0; MAX_SPOTS],
            spot_chain: [0; MAX_SPOTS],
            spot_stock: [0; MAX_SPOTS],
            match_chain_mask,
            rescue_priority_mask: BitMask256::default(),
            agent_type: [0; MAX_AGENTS],
            agent_cell: [0; MAX_AGENTS],
            agent_fuel: [0; MAX_AGENTS],
            agent_daily_coll: [BitMask256::default(); MAX_AGENTS],
            patrol_ids: [0; MAX_AGENTS],
            num_patrols: 0,
            tanker_ids: [0; MAX_AGENTS],
            num_tankers: 0,
            starve_fuel_line: 0,
            danger_fuel_line: 0,
            safe_fuel_line: 0,
            today_refuel_line: fuel_limit.min(((day_steps * 55) / 100).max(14)),
            tanker_hub_cell: 0,
            relay_cells: [0; 16],
            relay_cnt: 0,
            apsp_steps: Arc::new(Vec::new()),
            apsp_fuel: Arc::new(Vec::new()),
            apsp_dir: Arc::new(Vec::new()),
            compact_apsp: false,
            compact_path_rows: None,
            tk_steps: Arc::new(Vec::new()),
            tk_dir: Arc::new(Vec::new()),
            nearest_spots: Arc::new(Vec::new()),
            base_chain_dist,
            akashi_terminal,
        });

        prob.cell_spot[..n].copy_from_slice(&cell_spot[..n]);
        if let Some(prs) = prev_road_stays {
            let copy_n = n.min(prs.len());
            prob.prev_road_stays[..copy_n].copy_from_slice(&prs[..copy_n]);
        }
        if num_spots > 0 {
            prob.spot_cell[..num_spots].copy_from_slice(&spot_cell[..num_spots]);
            prob.spot_chain[..num_spots].copy_from_slice(&spot_chain[..num_spots]);
            prob.spot_stock[..num_spots].copy_from_slice(&spot_stock[..num_spots]);
        }
        for a in 0..num_agents {
            prob.agent_type[a] = agent_type[a];
            prob.agent_cell[a] = agent_cell[a];
            prob.agent_fuel[a] = agent_fuel[a];
            if a < agent_daily_coll.len() {
                prob.agent_daily_coll[a] = agent_daily_coll[a];
            }
            if agent_type[a] == 0 {
                let idx = prob.num_patrols;
                prob.patrol_ids[idx] = a;
                prob.num_patrols += 1;
            } else {
                let idx = prob.num_tankers;
                prob.tanker_ids[idx] = a;
                prob.num_tankers += 1;
            }
        }
        let (stl, dl, sl) = crate::polish::compute_fuel_lines_ext(
            prob.is_last_day,
            fuel_limit,
            next_ds,
            future_sum,
            prob.num_tankers > 0,
            true,
        );
        prob.starve_fuel_line = stl;
        prob.danger_fuel_line = dl;
        prob.safe_fuel_line = sl;
        if apsp_threads > 0 {
            prob.precompute_apsp(apsp_threads);
        }
        prob
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_config(
        cfg: &crate::wire::MatchConfig,
        road_state: &[i32],
        prev_road_stays: Option<&[i32]>,
        spot_stocks: &[i32],
        match_collected_chains: &BitMask256,
        agent_types: &[i32],
        agent_cells: &[i32],
        agent_fuels: &[i32],
        current_day_1idx: i32,
        apsp_threads: usize,
    ) -> Box<Self> {
        let total_days = cfg.day_steps.len().max(1) as i32;
        let day_idx = (current_day_1idx - 1).clamp(0, total_days - 1) as usize;
        let day_steps = cfg.day_steps.get(day_idx).copied().unwrap_or(0);
        let fut_steps = if day_idx + 1 < cfg.day_steps.len() {
            &cfg.day_steps[day_idx + 1..]
        } else {
            &[]
        };
        let daily_coll = [BitMask256::default(); MAX_AGENTS];
        let bcd_opt = (cfg.base_chain_dist.len() == cfg.num_cells * cfg.num_chains)
            .then_some(cfg.base_chain_dist.as_slice());
        Self::from_slices_with_base_dist(
            cfg.width,
            cfg.height,
            day_steps,
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_chains,
            cfg.num_agents,
            current_day_1idx,
            total_days,
            &cfg.terrain,
            road_state,
            &cfg.cell_spot,
            &cfg.spot_cell,
            &cfg.spot_chain,
            spot_stocks,
            *match_collected_chains,
            agent_types,
            agent_cells,
            agent_fuels,
            &daily_coll[..cfg.num_agents],
            fut_steps,
            prev_road_stays,
            cfg.busy,
            cfg.jammed,
            cfg.players,
            apsp_threads,
            bcd_opt,
        )
    }

    #[inline(always)]
    fn patrol_path_index(&self, mode: usize, from: i32, to: i32) -> usize {
        let row = if self.compact_apsp {
            (from as usize) * 2 + (mode & 1)
        } else {
            (from as usize) * 4 + mode
        };
        row * self.grid.n + to as usize
    }
    #[inline(always)]
    pub fn p_steps(&self, m: usize, u: i32, v: i32) -> i32 {
        self.apsp_steps[self.patrol_path_index(m, u, v)]
    }
    #[inline(always)]
    pub fn p_fuel(&self, m: usize, u: i32, v: i32) -> i32 {
        self.apsp_fuel[self.patrol_path_index(m, u, v)]
    }
    #[inline(always)]
    pub fn p_dir(&self, m: usize, u: i32, v: i32) -> i8 {
        self.apsp_dir[self.patrol_path_index(m, u, v)]
    }
    #[inline(always)]
    pub(crate) fn has_tanker_detour_paths(&self) -> bool {
        // Compact patrol tables alias mode 3 to the minimum-fuel path.
        !self.compact_apsp && !self.apsp_dir.is_empty()
    }
    #[inline(always)]
    pub fn t_steps(&self, u: i32, v: i32) -> i32 {
        let n = self.grid.n;
        self.tk_steps[(u as usize) * n + v as usize]
    }
    #[inline(always)]
    pub fn t_dir(&self, u: i32, v: i32) -> i8 {
        let n = self.grid.n;
        self.tk_dir[(u as usize) * n + v as usize]
    }
    #[inline(always)]
    pub fn near_spot(&self, cell_u: i32, rank: usize) -> usize {
        self.nearest_spots[(cell_u as usize) * self.num_spots + rank] as usize
    }

    pub fn precompute_apsp(&mut self, n_threads: usize) {
        self.precompute_apsp_until(n_threads, None, false);
    }

    fn prepare_apsp_penalties(&mut self) -> [u64; MAX_CELLS] {
        let n = self.grid.n;

        // Precompute proactive 2-day sliding-window road-jam penalties & stocked-spot tie-break bonuses
        if !self.is_last_day {
            let eff_ds = if self.fragile_roads {
                self.horizon_min_steps
            } else {
                self.next_day_steps
            };
            let urgency: f64 = if eff_ds <= 76 {
                1.35
            } else if eff_ds <= 88 {
                1.10
            } else {
                0.90
            };
            let eff_players = (self.players.max(1)) as f64;
            let ultra_fragile = self.jam_th * eff_players <= 2.5;
            let high_jam_sens = self.fragile_roads || ultra_fragile;
            for c in 0..n {
                if self.grid.is_road[c] != 0 {
                    let sc_c = self.grid.step_cost[c] as i32;
                    let prev_c = if self.current_day >= 2 { self.prev_road_stays[c] } else { 0 };
                    let proj_flow = (prev_c + sc_c) as f64 / eff_players;
                    if proj_flow >= self.jam_th {
                        let base_pen = if eff_ds >= 90
                            || (self.matheuristic_mode && self.day_steps <= 68 && self.next_day_steps >= 90)
                        {
                            // Tomorrow+horizon has >= 90 steps (e.g. Day 8 64s -> 110s):
                            // unlock 1-step smooth roads for both Tanker and Patrols today!
                            2_200.0
                        } else if self.matheuristic_mode && self.day_steps <= 68 && ultra_fragile {
                            // Today itself is an ultra-tight bottleneck day (e.g. Day 7 65s -> Day 8 64s):
                            // keep road_pen * urgency < 30_000 (`23_625` / `18_225`) so `mode 1` (eco)
                            // never triggers `penalty * 2 = 75_600` (+8-step mountain/pond detours)!
                            if sc_c >= 2 { 17_500.0 } else { 13_500.0 }
                        } else if ultra_fragile {
                            if sc_c >= 2 { 140_000.0 } else { 105_000.0 }
                        } else if high_jam_sens {
                            if sc_c >= 2 { 13_500.0 } else { 9_500.0 }
                        } else if sc_c >= 2 {
                            7_500.0
                        } else {
                            4_500.0
                        };
                        self.road_pen[c] = self.road_pen[c].max((base_pen * urgency).round() as u64);
                    } else if proj_flow >= self.busy_th {
                        let base_busy = if self.day_steps <= 68 || eff_ds >= 90 {
                            // Today itself is a bottleneck day OR tomorrow has >= 90 steps:
                            // never burn 7..12 detour steps avoiding un-jammed smooth roads!
                            if high_jam_sens { 2_800.0 } else { 1_200.0 }
                        } else if self.matheuristic_mode
                            && ultra_fragile
                            && self.current_day >= 4
                            && self.day_steps >= 78
                            && eff_ds <= 72
                        {
                            // Setup day (>= 78s, e.g. 95s Day 4 / 79s Day 5 / 96s Day 6) before <= 72s bottleneck:
                            // 62_000 * 1.35 = 83_700 (< 90_000) preserves Tanker's 14k-vs-45k smooth-vs-jam gap
                            // while giving Patrol detour/balanced/eco 201k (~6.4 plains) smooth-road avoidance!
                            62_000.0
                        } else if ultra_fragile {
                            30_000.0
                        } else if high_jam_sens {
                            3_400.0
                        } else {
                            1_400.0
                        };
                        self.road_pen[c] =
                            self.road_pen[c].max((base_busy * urgency).round() as u64);
                    }
                }
            }
        }
        for s in 0..self.num_spots {
            if self.spot_stock[s] > 0 {
                let sc = self.spot_cell[s] as usize;
                if sc < n {
                    self.spot_bonus[sc] = self.spot_bonus[sc].max(140);
                }
            }
        }

        let mut tk_road_pen = self.road_pen;
        if self.current_day >= 3 && self.day_steps <= 68 {
            let prefer_plains_over_busy_rd = !self.is_last_day
                && self.next_day_steps <= 72
                && (self.jam_th * (self.players.max(1) as f64) <= 2.5);
            for c in 0..n {
                if prefer_plains_over_busy_rd
                    && self.grid.is_road[c] != 0
                    && self.grid.step_cost[c] >= 2
                {
                    tk_road_pen[c] = tk_road_pen[c].clamp(32_000, 38_000);
                } else {
                    tk_road_pen[c] = tk_road_pen[c].min(25_000);
                }
            }
        } else if self.matheuristic_mode
            && !self.is_last_day
            && self.current_day >= 2
            && self.day_steps >= 74
            && (self.jam_th * (self.players.max(1) as f64) <= 2.5)
            && self.horizon_min_steps <= 76
        {
            for c in 0..n {
                if self.grid.is_road[c] != 0 {
                    tk_road_pen[c] = tk_road_pen[c].max(95_000);
                }
            }
        }
        tk_road_pen
    }

    fn compute_apsp_tables(
        &self,
        tk_road_pen: &[u64; MAX_CELLS],
        n_threads: usize,
        deadline: Option<Instant>,
        compact: bool,
    ) -> Option<CachedApsp> {
        let expired = || deadline.is_some_and(|d| Instant::now() >= d);
        if expired() {
            return None;
        }
        let n = self.grid.n;
        let nn = n * n;
        let mode_map: &[i32] = if compact { &[0, 1] } else { &[0, 1, 3, 4] };
        let modes = mode_map.len();
        let mut apsp_steps = vec![INF_DIST; modes * nn];
        let mut apsp_fuel = vec![INF_DIST; modes * nn];
        let mut apsp_dir = vec![-1; modes * nn];
        let mut tk_steps = vec![INF_DIST; nn];
        let mut tk_dir = vec![-1; nn];

        let patrol_weights: Vec<_> = mode_map
            .iter()
            .map(|&mode| sssp_edge_weights(&self.grid, mode, &self.road_pen, &self.spot_bonus))
            .collect();
        let tanker_weights = sssp_edge_weights(&self.grid, 2, tk_road_pen, &[0; MAX_CELLS]);
        let nt = if n >= 192 && n_threads > 1 {
            n_threads.min(16)
        } else {
            1
        };
        if nt <= 1 {
            let mut dummy_fuel = vec![0i32; n];
            let mut shortest_path = SsspScratch::new(n);
            for s in 0..n {
                if expired() {
                    return None;
                }
                for (m, weights) in patrol_weights.iter().enumerate() {
                    let off = (s * modes + m) * n;
                    shortest_path.compute_weighted(
                        &self.grid,
                        s,
                        weights,
                        &mut apsp_steps[off..off + n],
                        &mut apsp_fuel[off..off + n],
                        &mut apsp_dir[off..off + n],
                    );
                }
                let toff = s * n;
                shortest_path.compute_weighted(
                    &self.grid,
                    s,
                    &tanker_weights,
                    &mut tk_steps[toff..toff + n],
                    &mut dummy_fuel[..],
                    &mut tk_dir[toff..toff + n],
                );
            }
        } else {
            let chunk_s = (n + nt - 1) / nt;
            let grid_ref = &self.grid;
            let patrol_weights = &patrol_weights;
            let tanker_weights = &tanker_weights;
            thread::scope(|scope| {
                for (ci, ((((sc, fc), dc), tk_sc), tk_dc)) in apsp_steps
                    .chunks_mut(chunk_s * modes * n)
                    .zip(apsp_fuel.chunks_mut(chunk_s * modes * n))
                    .zip(apsp_dir.chunks_mut(chunk_s * modes * n))
                    .zip(tk_steps.chunks_mut(chunk_s * n))
                    .zip(tk_dir.chunks_mut(chunk_s * n))
                    .enumerate()
                {
                    let s_base = ci * chunk_s;
                    let rows = tk_sc.len() / n;
                    scope.spawn(move || {
                        let mut dummy_fuel = vec![0i32; n];
                        let mut shortest_path = SsspScratch::new(n);
                        for r in 0..rows {
                            if expired() {
                                break;
                            }
                            let s = s_base + r;
                            for (m, weights) in patrol_weights.iter().enumerate() {
                                let off = (r * modes + m) * n;
                                shortest_path.compute_weighted(
                                    grid_ref,
                                    s,
                                    weights,
                                    &mut sc[off..off + n],
                                    &mut fc[off..off + n],
                                    &mut dc[off..off + n],
                                );
                            }
                            let toff = r * n;
                            shortest_path.compute_weighted(
                                grid_ref,
                                s,
                                tanker_weights,
                                &mut tk_sc[toff..toff + n],
                                &mut dummy_fuel[..],
                                &mut tk_dc[toff..toff + n],
                            );
                        }
                    });
                }
            });
        }
        if expired() {
            return None;
        }

        // Precompute sorted nearest spots per cell for fast spatial SA insertion
        let ns = self.num_spots;
        let mut nearest_spots = vec![0u16; n * ns.max(1)];
        if ns > 0 {
            let mut order_buf = [0u16; MAX_SPOTS];
            for c in 0..n {
                if c & 31 == 0 && expired() {
                    return None;
                }
                for s in 0..ns {
                    order_buf[s] = s as u16;
                }
                let row_off = c * modes * n;
                order_buf[..ns].sort_unstable_by_key(|&si| {
                    apsp_steps[row_off + self.spot_cell[si as usize] as usize]
                });
                let base = c * ns;
                nearest_spots[base..base + ns].copy_from_slice(&order_buf[..ns]);
            }
        }

        let mut best_sum = i64::MAX;
        let mut best_c_opt: Option<i32> = None;
        for c in 0..n {
            if self.grid.is_pond[c] != 0 || self.grid.is_road[c] != 0 {
                continue;
            }
            let mut sdist = 0i64;
            let row_off = c * n;
            for s in 0..self.num_spots {
                let d = tk_steps[row_off + self.spot_cell[s] as usize];
                sdist += if d >= INF_DIST { 10000 } else { d as i64 };
            }
            if sdist < best_sum {
                best_sum = sdist;
                best_c_opt = Some(c as i32);
            }
        }

        let mut relay_cells = [0i32; 16];
        let mut relay_cnt = 0usize;
        let n_i = n as i32;
        if self.matheuristic_mode && self.current_day >= 2 && self.grid.w >= 8 && n_i >= 64 {
            // Blueprint C2.4.3: 4x4 2D grid relay hubs across the entire map!
            let gw = self.grid.w;
            let gh = (n_i / gw).max(1);
            for gy in 0..4i32 {
                for gx in 0..4i32 {
                    if relay_cnt >= 16 {
                        break;
                    }
                    let tx = ((2 * gx + 1) * gw) / 8;
                    let ty = ((2 * gy + 1) * gh) / 8;
                    let tcell = ty.clamp(0, gh - 1) * gw + tx.clamp(0, gw - 1);
                    let mut best_rc = -1i32;
                    let mut best_rd = i32::MAX;
                    for c in 0..n_i {
                        let cu = c as usize;
                        if self.grid.is_pond[cu] == 0
                            && self.grid.is_road[cu] == 0
                            && !relay_cells[..relay_cnt].contains(&c)
                        {
                            let d = hex_cell_dist(gw, tcell, c);
                            if d < best_rd {
                                best_rd = d;
                                best_rc = c;
                            }
                        }
                    }
                    if best_rc >= 0 {
                        relay_cells[relay_cnt] = best_rc;
                        relay_cnt += 1;
                    }
                }
            }
        } else {
            for k in 0..16i32 {
                if relay_cnt >= 16 {
                    break;
                }
                let tgt = ((k * n_i + n_i / 32) / 16).min(n_i - 1);
                let mut found = -1i32;
                for delta in 0..n_i {
                    let c1 = tgt + delta;
                    if c1 < n_i {
                        let u1 = c1 as usize;
                        if self.grid.is_pond[u1] == 0
                            && self.grid.is_road[u1] == 0
                            && !relay_cells[..relay_cnt].contains(&c1)
                        {
                            found = c1;
                            break;
                        }
                    }
                    if delta > 0 {
                        let c2 = tgt - delta;
                        if c2 >= 0 {
                            let u2 = c2 as usize;
                            if self.grid.is_pond[u2] == 0
                                && self.grid.is_road[u2] == 0
                                && !relay_cells[..relay_cnt].contains(&c2)
                            {
                                found = c2;
                                break;
                            }
                        }
                    }
                }
                if found >= 0 {
                    relay_cells[relay_cnt] = found;
                    relay_cnt += 1;
                }
            }
        }
        if expired() {
            return None;
        }
        Some(CachedApsp {
            compact_apsp: compact,
            apsp_steps: Arc::new(apsp_steps),
            apsp_fuel: Arc::new(apsp_fuel),
            apsp_dir: Arc::new(apsp_dir),
            tk_steps: Arc::new(tk_steps),
            tk_dir: Arc::new(tk_dir),
            nearest_spots: Arc::new(nearest_spots),
            tanker_hub_cell: best_c_opt,
            relay_cells,
            relay_cnt,
        })
    }

    fn apply_cached_apsp(&mut self, cached: &CachedApsp) {
        self.compact_path_rows = None;
        self.compact_apsp = cached.compact_apsp;
        self.apsp_steps = Arc::clone(&cached.apsp_steps);
        self.apsp_fuel = Arc::clone(&cached.apsp_fuel);
        self.apsp_dir = Arc::clone(&cached.apsp_dir);
        self.tk_steps = Arc::clone(&cached.tk_steps);
        self.tk_dir = Arc::clone(&cached.tk_dir);
        self.nearest_spots = Arc::clone(&cached.nearest_spots);
        self.tanker_hub_cell = cached.tanker_hub_cell.unwrap_or_else(|| {
            if self.num_patrols > 0 {
                self.agent_cell[self.patrol_ids[0]]
            } else {
                0
            }
        });
        self.relay_cells = cached.relay_cells;
        self.relay_cnt = cached.relay_cnt;
    }

    pub(crate) fn precompute_apsp_until(
        &mut self,
        n_threads: usize,
        deadline: Option<Instant>,
        compact: bool,
    ) -> bool {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return false;
        }
        self.compact_path_rows = None;
        let tk_road_pen = self.prepare_apsp_penalties();
        let Some(cached) = self.compute_apsp_tables(&tk_road_pen, n_threads, deadline, compact)
        else {
            return false;
        };
        self.apply_cached_apsp(&cached);
        true
    }

    pub(crate) fn precompute_apsp_cached_until(
        &mut self,
        n_threads: usize,
        deadline: Option<Instant>,
        compact: bool,
        cache: &ApspCache,
    ) -> bool {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return false;
        }
        self.compact_path_rows = None;
        let tk_road_pen = self.prepare_apsp_penalties();
        let n = self.grid.n;
        let key = ApspCacheKey {
            w: self.grid.w,
            h: self.grid.h,
            step_cost: self.grid.step_cost[..n].to_vec(),
            fuel_cost: self.grid.fuel_cost[..n].to_vec(),
            is_pond: self.grid.is_pond[..n].to_vec(),
            is_road: self.grid.is_road[..n].to_vec(),
            spot_cell: self.spot_cell[..self.num_spots].to_vec(),
            road_pen: self.road_pen[..n].to_vec(),
            tk_road_pen: tk_road_pen[..n].to_vec(),
            spot_bonus: self.spot_bonus[..n].to_vec(),
            compact,
            relay_grid_mode: self.matheuristic_mode && self.current_day >= 2,
        };
        let Some(cached) = cache.get_or_compute(key, deadline, || {
            self.compute_apsp_tables(&tk_road_pen, n_threads, deadline, compact)
        }) else {
            return false;
        };
        self.apply_cached_apsp(&cached);
        !deadline.is_some_and(|d| Instant::now() >= d)
    }

    /// Sparse-source compact APSP for next-day Held-Karp feasibility probes (`< 1 ms` vs `28 ms` full APSP).
    /// Computes exact patrol (modes 0, 1) and tanker SSSP ONLY from `{agent_cell} ∪ {spot_cell}`.
    fn precompute_sources_apsp_until(&mut self, deadline: Option<Instant>) -> Option<usize> {
        let expired = || deadline.is_some_and(|d| Instant::now() >= d);
        if expired() {
            return None;
        }
        let n = self.grid.n;
        let nn = n * n;
        if !self.is_last_day {
            let eff_ds = if self.fragile_roads {
                self.horizon_min_steps
            } else {
                self.next_day_steps
            };
            let urgency: f64 = if eff_ds <= 76 {
                1.35
            } else if eff_ds <= 88 {
                1.10
            } else {
                0.90
            };
            let eff_players = (self.players.max(1)) as f64;
            let ultra_fragile = self.jam_th * eff_players <= 2.5;
            let high_jam_sens = self.fragile_roads || ultra_fragile;
            for c in 0..n {
                if self.grid.is_road[c] != 0 {
                    let sc_c = self.grid.step_cost[c] as i32;
                    let prev_c = if self.current_day >= 2 { self.prev_road_stays[c] } else { 0 };
                    let proj_flow = (prev_c + sc_c) as f64 / eff_players;
                    if proj_flow >= self.jam_th {
                        let base_pen = if eff_ds >= 90
                            || (self.matheuristic_mode && self.day_steps <= 68 && self.next_day_steps >= 90)
                        {
                            2_200.0
                        } else if self.matheuristic_mode && self.day_steps <= 68 && ultra_fragile {
                            if sc_c >= 2 { 17_500.0 } else { 13_500.0 }
                        } else if ultra_fragile {
                            if sc_c >= 2 { 140_000.0 } else { 105_000.0 }
                        } else if high_jam_sens {
                            if sc_c >= 2 { 13_500.0 } else { 9_500.0 }
                        } else if sc_c >= 2 {
                            7_500.0
                        } else {
                            4_500.0
                        };
                        self.road_pen[c] = self.road_pen[c].max((base_pen * urgency).round() as u64);
                    } else if proj_flow >= self.busy_th {
                        let base_busy = if self.day_steps <= 68 || eff_ds >= 90 {
                            if high_jam_sens { 2_800.0 } else { 1_200.0 }
                        } else if self.matheuristic_mode
                            && ultra_fragile
                            && self.current_day >= 4
                            && self.day_steps >= 78
                            && eff_ds <= 72
                        {
                            62_000.0
                        } else if ultra_fragile {
                            30_000.0
                        } else if high_jam_sens {
                            3_400.0
                        } else {
                            1_400.0
                        };
                        self.road_pen[c] =
                            self.road_pen[c].max((base_busy * urgency).round() as u64);
                    }
                }
            }
        }
        for s in 0..self.num_spots {
            if self.spot_stock[s] > 0 {
                let sc = self.spot_cell[s] as usize;
                if sc < n {
                    self.spot_bonus[sc] = self.spot_bonus[sc].max(140);
                }
            }
        }
        self.compact_apsp = true;
        let modes = 2usize;
        if self.apsp_steps.len() != modes * nn {
            self.compact_path_rows = None;
            self.apsp_steps = Arc::new(vec![INF_DIST; modes * nn]);
            self.apsp_fuel = Arc::new(vec![INF_DIST; modes * nn]);
            self.apsp_dir = Arc::new(vec![-1; modes * nn]);
            self.tk_steps = Arc::new(vec![INF_DIST; nn]);
            self.tk_dir = Arc::new(vec![-1; nn]);
        }

        let mut tk_road_pen = self.road_pen;
        if self.current_day >= 3 && self.day_steps <= 68 {
            let prefer_plains_over_busy_rd = !self.is_last_day
                && self.next_day_steps <= 72
                && (self.jam_th * (self.players.max(1) as f64) <= 2.5);
            for c in 0..n {
                if prefer_plains_over_busy_rd
                    && self.grid.is_road[c] != 0
                    && self.grid.step_cost[c] >= 2
                {
                    tk_road_pen[c] = tk_road_pen[c].clamp(32_000, 38_000);
                } else {
                    tk_road_pen[c] = tk_road_pen[c].min(25_000);
                }
            }
        } else if self.matheuristic_mode
            && !self.is_last_day
            && self.current_day >= 2
            && self.day_steps >= 74
            && (self.jam_th * (self.players.max(1) as f64) <= 2.5)
            && self.horizon_min_steps <= 76
        {
            for c in 0..n {
                if self.grid.is_road[c] != 0 {
                    tk_road_pen[c] = tk_road_pen[c].max(95_000);
                }
            }
        }


        let mut need_src = vec![false; n];
        for a in 0..self.num_agents {
            let c = self.agent_cell[a];
            if c >= 0 && (c as usize) < n {
                need_src[c as usize] = true;
            }
        }
        for s in 0..self.num_spots {
            let c = self.spot_cell[s];
            if c >= 0 && (c as usize) < n {
                need_src[c as usize] = true;
            }
        }
        if self.compact_path_rows.as_ref().is_none_or(|rows| {
            self.grid != *rows.grid
                || self.road_pen != rows.road_pen
                || tk_road_pen != rows.tanker_road_pen
                || self.spot_bonus != rows.spot_bonus
        }) {
            self.compact_path_rows = Some(Box::new(CompactPathRows {
                grid: Box::new(self.grid.clone()),
                road_pen: self.road_pen,
                tanker_road_pen: tk_road_pen,
                spot_bonus: self.spot_bonus,
                ready: [false; MAX_CELLS],
            }));
        }
        let rows = self.compact_path_rows.as_mut().unwrap();
        for (need, &ready) in need_src.iter_mut().zip(&rows.ready) {
            *need &= !ready;
        }
        if !need_src.contains(&true) {
            return (!expired()).then_some(0);
        }

        let patrol_weights = [
            sssp_edge_weights(&self.grid, 0, &self.road_pen, &self.spot_bonus),
            sssp_edge_weights(&self.grid, 1, &self.road_pen, &self.spot_bonus),
        ];
        let tanker_weights = sssp_edge_weights(&self.grid, 2, &tk_road_pen, &[0; MAX_CELLS]);
        let mut dummy_fuel = vec![0i32; n];
        let mut shortest_path = SsspScratch::new(n);
        let mut rows_built = 0;
        let apsp_steps = Arc::make_mut(&mut self.apsp_steps);
        let apsp_fuel = Arc::make_mut(&mut self.apsp_fuel);
        let apsp_dir = Arc::make_mut(&mut self.apsp_dir);
        let tk_steps = Arc::make_mut(&mut self.tk_steps);
        let tk_dir = Arc::make_mut(&mut self.tk_dir);
        for (s, &need) in need_src.iter().enumerate() {
            if !need {
                continue;
            }
            if expired() {
                return None;
            }
            for (m, weights) in patrol_weights.iter().enumerate() {
                let off = (s * modes + m) * n;
                shortest_path.compute_weighted(
                    &self.grid,
                    s,
                    weights,
                    &mut apsp_steps[off..off + n],
                    &mut apsp_fuel[off..off + n],
                    &mut apsp_dir[off..off + n],
                );
            }
            let toff = s * n;
            shortest_path.compute_weighted(
                &self.grid,
                s,
                &tanker_weights,
                &mut tk_steps[toff..toff + n],
                &mut dummy_fuel[..],
                &mut tk_dir[toff..toff + n],
            );
            rows.ready[s] = true;
            rows_built += 1;
        }
        (!expired()).then_some(rows_built)
    }
}

fn experiment_enabled(name: &str) -> bool {
    std::env::var_os(name).as_deref() == Some(std::ffi::OsStr::new("1"))
}

#[cfg(test)]
mod tests;
