use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering as AtomicOrd};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{
    sssp_edge_weights, BitMask256, GridInfo, SplitMix64, SsspScratch, ACT_SAFE_CAP, INF_DIST,
    MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS, MAX_CHAINS, MAX_FRONT, MAX_SPOTS,
};
use crate::sim::{simulate_internal_fast, FlatPlan, SimEvalOut};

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
        if !prob.is_last_day {
            let stl_floor = if fuel_limit <= 55 { 12 } else { 8 };
            prob.danger_fuel_line = fuel_limit.min(((next_ds * 45) / 100).max(stl_floor));
            prob.starve_fuel_line =
                prob.danger_fuel_line.min(20.min(((next_ds * 24) / 100).max(stl_floor)));
            prob.safe_fuel_line =
                fuel_limit.min(((future_sum * 55) / 100).max(prob.danger_fuel_line + 10));
        }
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

#[derive(Clone)]
pub struct CandidateState {
    pub len: [u8; MAX_AGENTS],
    pub route: [[i16; MAX_SPOTS]; MAX_AGENTS],
    pub mid_refuel: [[i16; 2]; MAX_AGENTS],
}

impl Default for CandidateState {
    fn default() -> Self {
        Self {
            len: [0; MAX_AGENTS],
            route: [[0; MAX_SPOTS]; MAX_AGENTS],
            mid_refuel: [[-1; 2]; MAX_AGENTS],
        }
    }
}

impl CandidateState {
    #[inline(always)]
    pub fn copy_active_from(&mut self, src: &Self, num_agents: usize) {
        self.len = src.len;
        self.mid_refuel = src.mid_refuel;
        let na = num_agents.min(MAX_AGENTS);
        for a in 0..na {
            let l = src.len[a] as usize;
            if l > 0 {
                self.route[a][..l].copy_from_slice(&src.route[a][..l]);
            }
        }
    }

    #[inline]
    pub fn route_signature(&self, num_agents: usize) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let na = num_agents.min(MAX_AGENTS);
        for a in 0..na {
            let l = self.len[a] as usize;
            h ^= (l as u64).wrapping_add(0x9e37_79b9);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
            for &sp in &self.route[a][..l] {
                h ^= (sp as u16) as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        h
    }

    #[inline]
    pub fn basin_signature(&self, num_agents: usize) -> u64 {
        let mut h: u64 = 0x517c_c1b7_2722_0a95;
        let na = num_agents.min(MAX_AGENTS);
        for a in 0..na {
            let l = self.len[a] as usize;
            let mut set_xor: u64 = 0;
            for &sp in &self.route[a][..l] {
                let mut x = ((sp as u16 as u64) + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                x ^= x >> 30;
                set_xor ^= x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
            }
            let rf = ((self.mid_refuel[a][0] >= 0) as u64)
                | (((self.mid_refuel[a][1] >= 0) as u64) << 1);
            h = h
                .rotate_left(7)
                .wrapping_add(set_xor ^ (rf.wrapping_mul(0x94d0_49bb_1331_11eb)));
        }
        h
    }
}

#[inline(always)]
pub(crate) fn normalize_refuels(st: &mut CandidateState, aid: usize) {
    let len = st.len[aid] as i16;
    let mut r0 = st.mid_refuel[aid][0];
    let mut r1 = st.mid_refuel[aid][1];
    if r0 < 0 || r0 > len {
        r0 = -1;
    }
    if r1 < 0 || r1 > len {
        r1 = -1;
    }
    if r0 == -1 && r1 >= 0 {
        r0 = r1;
        r1 = -1;
    }
    if r0 >= 0 && r1 >= 0 {
        if r0 > r1 {
            std::mem::swap(&mut r0, &mut r1);
        }
        if r0 == r1 {
            r1 = -1;
        }
    }
    st.mid_refuel[aid][0] = r0;
    st.mid_refuel[aid][1] = r1;
}

impl CandidateState {
    fn remap_anchors(&mut self, aid: usize, mut map: impl FnMut(usize) -> Option<usize>) {
        for marker in &mut self.mid_refuel[aid] {
            if *marker > 0 {
                *marker = map(*marker as usize - 1).map_or(-1, |index| (index + 1) as i16);
            }
        }
        normalize_refuels(self, aid);
    }

    fn insert_visit(&mut self, aid: usize, index: usize, spot: i16) {
        let len = self.len[aid] as usize;
        self.route[aid].copy_within(index..len, index + 1);
        self.route[aid][index] = spot;
        self.len[aid] += 1;
        self.remap_anchors(aid, |i| Some(i + usize::from(i >= index)));
    }

    fn remove_visit(&mut self, aid: usize, index: usize) {
        self.route[aid].copy_within(index + 1..self.len[aid] as usize, index);
        self.len[aid] -= 1;
        self.remap_anchors(aid, |i| (i != index).then(|| i - usize::from(i > index)));
    }

    fn replace_visit(&mut self, aid: usize, index: usize, spot: i16) {
        self.route[aid][index] = spot;
        self.remap_anchors(aid, |i| (i != index).then_some(i));
    }

    fn reverse_visits(&mut self, aid: usize, first: usize, last: usize) {
        self.route[aid][first..=last].reverse();
        self.remap_anchors(aid, |i| Some(if (first..=last).contains(&i) { first + last - i } else { i }));
    }

    fn rotate_visits(&mut self, aid: usize, first: usize, last: usize) {
        self.route[aid][first..=last].rotate_left(1);
        self.remap_anchors(aid, |i| Some(if i == first { last } else if (first..=last).contains(&i) { i - 1 } else { i }));
    }
}

#[derive(Clone, Copy)]
pub struct DecodedMetrics {
    pub objective: i64,
    pub new_match_chains: i32,
    pub daily_chains: i32,
    pub udons: i32,
    pub park_bonus: i32,
    pub end_fuel_sum: i32,
    pub valid: bool,
    pub reached_len: [u8; MAX_AGENTS],
    pub actual_refuel: [[i16; 2]; MAX_AGENTS],
    optimistic_probe: Option<i64>,
    tail_start: [i32; MAX_AGENTS],
}

impl Default for DecodedMetrics {
    fn default() -> Self {
        Self {
            objective: i64::MIN / 2,
            new_match_chains: 0,
            daily_chains: 0,
            udons: 0,
            park_bonus: 0,
            end_fuel_sum: 0,
            valid: false,
            reached_len: [0; MAX_AGENTS],
            actual_refuel: [[-1; 2]; MAX_AGENTS],
            optimistic_probe: None,
            tail_start: [0; MAX_AGENTS],
        }
    }
}

#[inline(always)]
pub(crate) fn canonicalize_state(st: &mut CandidateState, m: &DecodedMetrics, prob: &SolverProblem) {
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        st.len[aid] = m.reached_len[aid];
        st.mid_refuel[aid][0] = m.actual_refuel[aid][0];
        st.mid_refuel[aid][1] = m.actual_refuel[aid][1];
        normalize_refuels(st, aid);
    }
}

#[inline(always)]
pub(crate) fn approx_route_steps(prob: &SolverProblem, st: &CandidateState, aid: usize) -> i32 {
    let mut t = (if st.mid_refuel[aid][0] >= 0 { 6 } else { 0 })
        + (if st.mid_refuel[aid][1] >= 0 { 6 } else { 0 });
    let mut prev_c = prob.agent_cell[aid];
    let len = st.len[aid] as usize;
    for i in 0..len {
        let sc = prob.spot_cell[st.route[aid][i] as usize];
        let d = prob.p_steps(0, prev_c, sc);
        t += if d >= INF_DIST { 100 } else { d };
        prev_c = sc;
    }
    t
}

#[derive(Clone, Copy, Default)]
pub struct LegPoint {
    pub t: i16,
    pub fuel: i16,
    pub mode: i8,
    pub prev_idx: i8,
    pub clean_legs: u8,
}

pub struct DecodeWorkspace {
    pub p_kind: Vec<[i32; MAX_ACT_PER_AGENT]>,
    pub p_val: Vec<[i32; MAX_ACT_PER_AGENT]>,
    pub tk_kind: Vec<[i32; MAX_ACT_PER_AGENT]>,
    pub tk_val: Vec<[i32; MAX_ACT_PER_AGENT]>,
    pub pareto_front: Vec<[LegPoint; MAX_FRONT]>,
    pub pareto_fcount: Vec<usize>,
    pub road_stays_cell: Box<[u16; MAX_CELLS]>,
    pub touched_roads: Box<[u16; MAX_CELLS]>,
    pub touched_road_cnt: usize,
    observe_optimistic: bool,
    coordinate_midday: bool,
    archive_tail_visits: bool,
    pub preserve_route_endpoints: bool,
}

impl DecodeWorkspace {
    pub fn new() -> Self {
        let road_stays: Box<[u16; MAX_CELLS]> = vec![0u16; MAX_CELLS]
            .into_boxed_slice()
            .try_into()
            .unwrap();
        let touched: Box<[u16; MAX_CELLS]> = vec![0u16; MAX_CELLS]
            .into_boxed_slice()
            .try_into()
            .unwrap();
        Self {
            p_kind: vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            p_val: vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            tk_kind: vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            tk_val: vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            pareto_front: vec![[LegPoint::default(); MAX_FRONT]; MAX_SPOTS + 1],
            pareto_fcount: vec![0; MAX_SPOTS + 1],
            road_stays_cell: road_stays,
            touched_roads: touched,
            touched_road_cnt: 0,
            observe_optimistic: experiment_enabled("HEXUDON_SHADOW_REJECT"),
            coordinate_midday: experiment_enabled("HEXUDON_MIDDAY_BEAM"),
            archive_tail_visits: experiment_enabled("HEXUDON_ARCHIVE_TAIL"),
            preserve_route_endpoints: false,
        }
    }
}

fn experiment_enabled(name: &str) -> bool {
    std::env::var_os(name).as_deref() == Some(std::ffi::OsStr::new("1"))
}

#[inline(always)]
pub(crate) fn compute_chain_scarcity_bonus(
    prob: &SolverProblem,
    pool: &crate::pool::RoutePool,
    missed_hint: &BitMask256,
) -> [i64; MAX_CHAINS] {
    let mut dual_bonus = [0i64; MAX_CHAINS];
    for ch in 0..prob.num_chains.min(MAX_CHAINS) {
        let has_stock =
            (0..prob.num_spots).any(|s| prob.spot_chain[s] == ch as i32 && prob.spot_stock[s] > 0);
        if !has_stock {
            continue;
        }
        if missed_hint.get(ch as i32) {
            dual_bonus[ch] = if !prob.match_chain_mask.get(ch as i32) {
                20_000_000
            } else {
                8_000_000
            };
        } else {
            let mut cov_shards = 0usize;
            let mut min_steps_col = u16::MAX;
            for p in 0..prob.num_patrols {
                for col in pool.columns_for(p) {
                    if col.chain_mask.get(ch as i32) {
                        cov_shards += 1;
                        if col.steps_used < min_steps_col {
                            min_steps_col = col.steps_used;
                        }
                        break;
                    }
                }
            }
            if cov_shards <= 1
                && min_steps_col != u16::MAX
                && (min_steps_col as i32) * 100 >= prob.day_steps * 88
            {
                dual_bonus[ch] = 3_500_000;
            }
        }
    }
    dual_bonus
}

pub(crate) fn find_outlier_spots(prob: &SolverProblem) -> Vec<usize> {
    if !prob.matheuristic_mode {
        return Vec::new();
    }
    let gw = prob.grid.w.max(1);
    let mut outliers: Vec<(i32, usize)> = Vec::new();
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] <= 0 {
            continue;
        }
        let sc = prob.spot_cell[s];
        let mut min_d2 = i32::MAX;
        for s2 in 0..prob.num_spots {
            if s2 == s || prob.spot_stock[s2] <= 0 {
                continue;
            }
            let sc2 = prob.spot_cell[s2];
            let mut d2 = hex_cell_dist(gw, sc, sc2) * 2;
            if !prob.apsp_steps.is_empty() {
                let ps = prob.p_steps(0, sc, sc2);
                if ps > 0 && ps < INF_DIST && ps > d2 {
                    d2 = ps;
                }
            }
            if d2 < min_d2 {
                min_d2 = d2;
            }
        }
        if min_d2 < i32::MAX && min_d2 >= 20 {
            outliers.push((min_d2, s));
        }
    }
    outliers.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    outliers.into_iter().map(|(_, s)| s).collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn push_outlier_endpoint_cands(
    prob: &SolverProblem,
    fixes: SoloFlankFixes,
    src_st: &CandidateState,
    orig_best_trace: &crate::sim::SimTraceResult,
    outlier_spots: &[usize],
    match_collected_chains: &BitMask256,
    current_daily: i32,
    current_new: i32,
    ep_deadline: Instant,
    search_deadline: Instant,
    ws_ep: &mut DecodeWorkspace,
    pl_ep: &mut FlatPlan,
    mt_ep: &mut DecodedMetrics,
    best_score: &mut i64,
    best_plan: &mut FlatPlan,
    best_trace: &mut crate::sim::SimTraceResult,
    ep_cands: &mut Vec<(i64, FlatPlan, crate::sim::SimTraceResult)>,
) {
    if !prob.matheuristic_mode
        || !fixes.outlier_park
        || prob.is_last_day
        || prob.day_steps < 78
        || prob.next_day_steps <= 0
        || prob.next_day_steps > fixes.tight_reserve_cap()
        || prob.num_patrols < 3
        || outlier_spots.is_empty()
    {
        return;
    }
    let gw = prob.grid.w.max(1);
    ws_ep.preserve_route_endpoints = true;
    for &s_out in outlier_spots {
        if Instant::now() >= ep_deadline || Instant::now() >= search_deadline {
            break;
        }
        let out_c = prob.spot_cell[s_out];
        if prob.patrol_ids[..prob.num_patrols].iter().any(|&p| {
            orig_best_trace.end_cells[p] >= 0
                && hex_cell_dist(gw, orig_best_trace.end_cells[p], out_c) <= 6
        }) {
            continue;
        }
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if Instant::now() >= ep_deadline || Instant::now() >= search_deadline {
                break;
            }
            let mut cand_st = src_st.clone();
            for &p_own in &prob.patrol_ids[..prob.num_patrols] {
                if p_own == aid || out_c != prob.agent_cell[p_own] {
                    for idx in (0..cand_st.len[p_own] as usize).rev() {
                        if cand_st.route[p_own][idx] as usize == s_out {
                            cand_st.remove_visit(p_own, idx);
                        }
                    }
                }
            }
            let len_aid = cand_st.len[aid] as usize;
            if len_aid >= MAX_SPOTS {
                continue;
            }
            cand_st.insert_visit(aid, len_aid, s_out as i16);
            let target_len = cand_st.len[aid];
            decode_and_score(prob, &cand_st, ws_ep, pl_ep, mt_ep);
            if (!mt_ep.valid
                || mt_ep.daily_chains < current_daily
                || mt_ep.reached_len[aid] < target_len)
                && (3..=13).contains(&(target_len as usize))
                && Instant::now() < ep_deadline
            {
                let mut ord_st = cand_st.clone();
                if order_short_solo_route_ext(
                    prob,
                    &mut ord_st,
                    aid,
                    ep_deadline,
                    Some(target_len as usize - 1),
                ) {
                    cand_st = ord_st;
                    decode_and_score(prob, &cand_st, ws_ep, pl_ep, mt_ep);
                }
            }
            let mut eval_sts = Vec::with_capacity(3);
            if mt_ep.valid
                && mt_ep.daily_chains >= current_daily
                && mt_ep.reached_len[aid] == target_len
            {
                eval_sts.push(cand_st.clone());
            }
            if prob.num_tankers > 0 {
                for anchor in [(target_len - 1).max(1), (target_len / 2).max(1)] {
                    let mut rf_st = cand_st.clone();
                    let mut changed_rf = false;
                    for &p in &prob.patrol_ids[..prob.num_patrols] {
                        let req_len = rf_st.len[p];
                        if p == aid && req_len >= 2 {
                            let r_pos = anchor.min(req_len) as i16;
                            if rf_st.mid_refuel[p][0] != r_pos && rf_st.mid_refuel[p][1] != r_pos {
                                if rf_st.mid_refuel[p][0] < 0 {
                                    rf_st.mid_refuel[p][0] = r_pos;
                                } else {
                                    rf_st.mid_refuel[p][1] = r_pos;
                                }
                                normalize_refuels(&mut rf_st, p);
                                changed_rf = true;
                            }
                        } else if mt_ep.reached_len[p] < req_len && req_len >= 1 {
                            let r_pos = (req_len / 2).max(1) as i16;
                            if rf_st.mid_refuel[p][0] < 0 {
                                rf_st.mid_refuel[p][0] = r_pos;
                            } else {
                                rf_st.mid_refuel[p][1] = r_pos;
                            }
                            normalize_refuels(&mut rf_st, p);
                            changed_rf = true;
                        }
                    }
                    if changed_rf {
                        eval_sts.push(rf_st);
                    }
                }
            }
            let mut check_plans = Vec::new();
            for try_st in eval_sts {
                decode_and_score(prob, &try_st, ws_ep, pl_ep, mt_ep);
                if !mt_ep.valid
                    || mt_ep.daily_chains < current_daily
                    || mt_ep.reached_len[aid] < target_len
                {
                    continue;
                }
                check_plans.push(pl_ep.clone());
                if !prob.is_last_day {
                    if let Some(dec_p0) = crate::polish::decongest_roads_for_tomorrow(prob, pl_ep) {
                        check_plans.push(dec_p0);
                    }
                }
                let sw_list = crate::polish::upgrade_tanker_sweep_and_chase(prob, pl_ep);
                if !prob.is_last_day {
                    if let Some(sw0) = sw_list.first() {
                        if let Some(dec_s) = crate::polish::decongest_roads_for_tomorrow(prob, sw0) {
                            check_plans.push(dec_s);
                        }
                    }
                }
                for sw in sw_list {
                    check_plans.push(sw);
                }
            }
            let mut best_out_item: Option<(i64, i64, FlatPlan, crate::sim::SimTraceResult)> = None;
            for cp in check_plans {
                let tr_ep = crate::polish::simulate_prob_trace(prob, &cp);
                if tr_ep.valid
                    && tr_ep.daily_chains == current_daily
                    && tr_ep.daily_chain_mask.popcount_andnot(match_collected_chains) == current_new
                    && prob.patrol_ids[..prob.num_patrols].iter().any(|&p| {
                        tr_ep.end_cells[p] >= 0 && hex_cell_dist(gw, tr_ep.end_cells[p], out_c) <= 6
                    })
                {
                    let sc_ep = crate::polish::canonical_plan_score(prob, &tr_ep);
                    if sc_ep > *best_score {
                        *best_score = sc_ep;
                        *best_trace = tr_ep.clone();
                        *best_plan = cp.clone();
                    }
                    let hub_pen_ep = if prob.num_tankers == 1
                        && prob.next_day_steps <= fixes.tight_flank_cap()
                        && prob.tanker_hub_cell >= 0
                    {
                        let tc_ep = tr_ep.end_cells[prob.tanker_ids[0]].max(0);
                        (hex_cell_dist(gw, tc_ep, prob.tanker_hub_cell) - gw / 4).max(0) as i64
                            * 180_000
                    } else {
                        0
                    };
                    let ep_rank_sc = sc_ep - hub_pen_ep;
                    if best_out_item.as_ref().is_none_or(|b| ep_rank_sc > b.0) {
                        best_out_item = Some((ep_rank_sc, sc_ep, cp, tr_ep));
                    }
                }
            }
            if let Some((_, sc_item, cp_item, tr_item)) = best_out_item {
                ep_cands.push((sc_item, cp_item, tr_item));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
pub(crate) fn solo_lookahead_hk_jam_score(
    matheuristic_mode: bool,
    fixes: SoloFlankFixes,
    current_day_1idx: i32,
    day_steps: i32,
    next_day_steps: i32,
    d2_steps: i32,
    double_bottleneck: bool,
    active_chain_ceiling: i32,
    daily_c: i32,
    hk_feas: i32,
    hk_neg_ov: i32,
    jams_next: i32,
    persistent_jams: i32,
    today_road_cells: i32,
    busy_next: i32,
) -> i32 {
    let hk_jam_guard = matheuristic_mode
        && fixes.hk_jam_guard
        && next_day_steps > 0
        && next_day_steps <= 68;
    let hk_w = if hk_jam_guard { 22 } else { 10 };
    let jam_w_68 = if hk_jam_guard { 3 } else { 2 };
    let ceil_bonus = if hk_feas >= active_chain_ceiling && hk_neg_ov == 0 {
        14
    } else {
        0
    };
    let base_hk = if hk_neg_ov <= -900 {
        daily_c * 9 - 35
    } else {
        hk_feas * hk_w
            + ceil_bonus
            + hk_neg_ov.max(-45)
            + ((hk_neg_ov + 45).min(0) / 3).max(-25)
    };
    let jam_cost = if current_day_1idx == 1 {
        jams_next * 4 + persistent_jams * 4 + busy_next / 12
    } else if double_bottleneck {
        if day_steps >= 84 {
            jams_next * 2 + persistent_jams * 2 + today_road_cells / 3 + busy_next / 4
        } else {
            jams_next + persistent_jams * 2 + today_road_cells / 4 + busy_next / 8
        }
    } else if next_day_steps <= 68 && d2_steps >= 90 {
        jams_next * jam_w_68 + persistent_jams + busy_next / 10
    } else if next_day_steps <= 68 {
        jams_next * jam_w_68 + persistent_jams + busy_next / 8
    } else {
        jams_next + busy_next / 12
    };
    base_hk - jam_cost
}

#[derive(Default)]
struct ShadowRejectStats {
    seen: u64,
    underestimates: u64,
    would_reject: u64,
    accepted: u64,
    records: u64,
}

impl ShadowRejectStats {
    fn observe(&mut self, metrics: &DecodedMetrics, current: i64, temperature: f64, accepted: bool, record: bool) {
        let Some(estimate) = metrics.optimistic_probe else { return };
        self.seen += 1;
        self.underestimates += u64::from(estimate < metrics.objective);
        if estimate < current.saturating_sub((14.0 * temperature) as i64) {
            self.would_reject += 1;
            self.accepted += u64::from(accepted);
            self.records += u64::from(record);
        }
    }

    fn log(&self, phase: &str, island: usize) {
        if self.seen > 0 {
            eprintln!("[shadow-reject] phase={phase} island={island} seen={} underestimates={} would_reject={} accepted={} records={}",
                self.seen, self.underestimates, self.would_reject, self.accepted, self.records);
        }
    }
}

impl Default for DecodeWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::too_many_arguments)]
fn run_pareto_chain_inner(
    prob: &SolverProblem,
    ws: &mut DecodeWorkspace,
    start_cell: i32,
    start_t: i32,
    start_fuel: i32,
    stops: &[i16],
    out_modes: &mut [i8],
    before_refuel: bool,
    earliest_tk_arr_t: i32,
    detour_tier: u8,
) -> (i32, i32, usize) {
    let stop_count = stops.len();
    if stop_count == 0 {
        return (start_t, start_fuel, 0);
    }
    ws.pareto_front[0][0] = LegPoint {
        t: start_t as i16,
        fuel: start_fuel as i16,
        mode: -1,
        prev_idx: -1,
        clean_legs: 0,
    };
    ws.pareto_fcount[0] = 1;

    let mut prev_cell = start_cell;
    let mut max_reached = 0usize;

    for seg in 0..stop_count {
        let dst_cell = prob.spot_cell[stops[seg] as usize];
        let mut modes = [0i32; 4];
        let mut dss = [0i32; 4];
        let mut dfs = [0i32; 4];
        let mut mc = 0usize;

        let use_clean_3d = detour_tier == 1 && prob.matheuristic_mode && !prob.compact_apsp;
        let mode_order: &[usize] = match detour_tier {
            2 => &[3],
            1 if use_clean_3d => &[3, 2, 1, 0],
            1 => &[3, 2, 1],
            _ => &[0, 1, 2, 3],
        };
        for &m in mode_order {
            let (ds, df) = if seg == 0
                && start_t == 0
                && prev_cell == dst_cell
                && prev_cell >= 0
                && (prev_cell as usize) < prob.grid.n
                && prob.grid.step_cost[prev_cell as usize] == 1
                && prob.spot_stock[stops[0] as usize] > 0
            {
                (1, 0)
            } else {
                (prob.p_steps(m, prev_cell, dst_cell), prob.p_fuel(m, prev_cell, dst_cell))
            };
            if ds >= INF_DIST || df >= INF_DIST {
                continue;
            }
            let m_clean = use_clean_3d && m == 3;
            let mut dom = false;
            for k in 0..mc {
                let k_clean = use_clean_3d && modes[k] == 3;
                if dss[k] <= ds && dfs[k] <= df && (k_clean || !m_clean) {
                    dom = true;
                    break;
                }
            }
            if !dom {
                let mut nw = 0usize;
                for k in 0..mc {
                    let k_clean = use_clean_3d && modes[k] == 3;
                    if !(ds <= dss[k] && df <= dfs[k] && (m_clean || !k_clean)) {
                        modes[nw] = modes[k];
                        dss[nw] = dss[k];
                        dfs[nw] = dfs[k];
                        nw += 1;
                    }
                }
                mc = nw;
                modes[mc] = m as i32;
                dss[mc] = ds;
                dfs[mc] = df;
                mc += 1;
            }
        }

        let mut raw = [LegPoint::default(); MAX_FRONT * 4];
        let mut rcount = 0usize;
        for i in 0..ws.pareto_fcount[seg] {
            let pt = ws.pareto_front[seg][i];
            for k in 0..mc {
                let nt = pt.t as i32 + dss[k];
                let nf = pt.fuel as i32 - dfs[k];
                if nt <= prob.day_steps && nf >= 0 {
                    raw[rcount] = LegPoint {
                        t: nt as i16,
                        fuel: nf as i16,
                        mode: modes[k] as i8,
                        prev_idx: i as i8,
                        clean_legs: pt.clean_legs.saturating_add(u8::from(use_clean_3d && modes[k] == 3)),
                    };
                    rcount += 1;
                }
            }
        }
        if rcount == 0 {
            break;
        }

        let mut undom = [LegPoint::default(); MAX_FRONT * 4];
        let mut un_cnt = 0usize;
        if use_clean_3d {
            raw[..rcount].sort_unstable_by(|a, b| match a.t.cmp(&b.t) {
                Ordering::Equal => match b.clean_legs.cmp(&a.clean_legs) {
                    Ordering::Equal => b.fuel.cmp(&a.fuel),
                    ord => ord,
                },
                ord => ord,
            });
            let mut best_f_ge = [-1i32; MAX_SPOTS + 2];
            for i in 0..rcount {
                let cl = (raw[i].clean_legs as usize).min(MAX_SPOTS + 1);
                let rf = raw[i].fuel as i32;
                if rf > best_f_ge[cl] {
                    for slot in &mut best_f_ge[..=cl] {
                        if rf > *slot {
                            *slot = rf;
                        }
                    }
                    undom[un_cnt] = raw[i];
                    un_cnt += 1;
                }
            }
        } else {
            raw[..rcount].sort_unstable_by(|a, b| match a.t.cmp(&b.t) {
                Ordering::Equal => b.fuel.cmp(&a.fuel),
                ord => ord,
            });
            let mut best_f = -1i32;
            for i in 0..rcount {
                if raw[i].fuel as i32 > best_f {
                    best_f = raw[i].fuel as i32;
                    undom[un_cnt] = raw[i];
                    un_cnt += 1;
                }
            }
        }
        let out_n = if un_cnt <= MAX_FRONT {
            ws.pareto_front[seg + 1][..un_cnt].copy_from_slice(&undom[..un_cnt]);
            un_cnt
        } else if prob.current_day >= 2 && MAX_FRONT >= 2 {
            // Preserve both fastest (0) and highest-fuel off-road (un_cnt - 1) Pareto endpoints!
            for k in 0..MAX_FRONT {
                let idx = (k * (un_cnt - 1)) / (MAX_FRONT - 1);
                ws.pareto_front[seg + 1][k] = undom[idx];
            }
            MAX_FRONT
        } else {
            ws.pareto_front[seg + 1][..MAX_FRONT].copy_from_slice(&undom[..MAX_FRONT]);
            MAX_FRONT
        };
        ws.pareto_fcount[seg + 1] = out_n;
        max_reached = seg + 1;
        prev_cell = dst_cell;
    }

    if max_reached == 0 {
        return (start_t, start_fuel, 0);
    }

    let mut best_idx = 0usize;
    let mut best_val = i64::MIN;
    let stl = prob.starve_fuel_line as i64;
    let dl = prob.danger_fuel_line as i64;
    let sl = prob.safe_fuel_line as i64;

    for i in 0..ws.pareto_fcount[max_reached] {
        let pt = ws.pareto_front[max_reached][i];
        let v = if before_refuel {
            let eff_t = (pt.t as i32).max(earliest_tk_arr_t) as i64;
            let hyper_road_save_pre = !prob.is_last_day
                && prob.current_day >= 2
                && prob.day_steps >= 74
                && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
                && prob.horizon_min_steps <= 76;
            if hyper_road_save_pre {
                let clean_pre_w = if !prob.matheuristic_mode {
                    0i64
                } else if prob.day_steps >= 88 {
                    4_800i64
                } else {
                    1_800i64
                };
                -eff_t * 420
                    - (pt.t as i64) * 5
                    + (pt.fuel as i64) * 3_200
                    + (pt.clean_legs as i64) * clean_pre_w
            } else {
                -eff_t * 1_000 - (pt.t as i64) * 5 + (pt.fuel as i64) * 2
            }
        } else if prob.is_last_day {
            // Leave step slack on last day so Stage 4 greedy scavenger can grab extra Udons!
            let rem_s = (prob.day_steps - pt.t as i32) as i64;
            rem_s * 2_500 + (pt.fuel as i64) * 400
        } else {
            let ef = pt.fuel as i64;
            let high_p_ratio = prob.num_tankers == 1 && prob.num_patrols >= 5;
            let (stl_w, dl_w, mid_f_w) = if high_p_ratio {
                (34_000i64, 13_500i64, 3_600i64)
            } else {
                (
                    16_000i64,
                    5_500i64,
                    if prob.fuel_limit < 85 { 2_200i64 } else { 1_100i64 },
                )
            };
            let fv = if ef < stl {
                ef * stl_w
            } else if ef < dl {
                stl * stl_w + (ef - stl) * dl_w
            } else if ef < sl {
                stl * stl_w + (dl - stl) * dl_w + (ef - dl) * mid_f_w
            } else {
                stl * stl_w + (dl - stl) * dl_w + (sl - dl) * mid_f_w + (ef - sl) * 120
            };
            let rem_s = (prob.day_steps - pt.t as i32) as i64;
            let hyper_road_save = (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
                && prob.horizon_min_steps <= 76
                && prob.day_steps >= 72;
            if hyper_road_save {
                // On hyper-fragile setup days, prefer higher remaining fuel + off-road mode-3 legs
                // among already-feasible max_reached tours, while leaving EOD slack (< 48k = 1 clean leg)
                // so the single Tanker can top up the patrol AND stage back to the central hub!
                let (clean_w, slack_cap, slack_w) = if prob.matheuristic_mode {
                    (48_000i64, 18i64, 2_400i64)
                } else {
                    (0i64, 4i64, 2_000i64)
                };
                fv + ef * 16_000 + (pt.clean_legs as i64) * clean_w + rem_s.min(slack_cap) * slack_w
            } else {
                let park_slack = rem_s.min(13);
                let extra_slack = (rem_s - 13).max(0);
                fv + park_slack * 9_500 + extra_slack * 1_400
            }
        };
        if v > best_val {
            best_val = v;
            best_idx = i;
        }
    }

    let mut cur_i = best_idx;
    let end_t = ws.pareto_front[max_reached][cur_i].t as i32;
    let end_f = ws.pareto_front[max_reached][cur_i].fuel as i32;
    for seg in (1..=max_reached).rev() {
        out_modes[seg - 1] = ws.pareto_front[seg][cur_i].mode;
        cur_i = ws.pareto_front[seg][cur_i].prev_idx as usize;
    }
    (end_t, end_f, max_reached)
}

#[allow(clippy::too_many_arguments)]
fn run_pareto_chain(
    prob: &SolverProblem,
    ws: &mut DecodeWorkspace,
    start_cell: i32,
    start_t: i32,
    start_fuel: i32,
    stops: &[i16],
    out_modes: &mut [i8],
    before_refuel: bool,
    earliest_tk_arr_t: i32,
) -> (i32, i32, usize) {
    let hyper_road_save = !prob.is_last_day
        && prob.current_day >= 2
        && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
        && prob.horizon_min_steps <= 76
        && prob.day_steps >= 72
        && !stops.is_empty();
    if hyper_road_save {
        if !prob.compact_apsp && prob.matheuristic_mode && prob.day_steps >= 74 {
            let (dt3, df3, dr3) = run_pareto_chain_inner(
                prob,
                ws,
                start_cell,
                start_t,
                start_fuel,
                stops,
                out_modes,
                before_refuel,
                earliest_tk_arr_t,
                2,
            );
            if dr3 == stops.len() && (before_refuel || df3 >= prob.danger_fuel_line) {
                return (dt3, df3, dr3);
            }
        }
        let (dt, df, dreached) = run_pareto_chain_inner(
            prob,
            ws,
            start_cell,
            start_t,
            start_fuel,
            stops,
            out_modes,
            before_refuel,
            earliest_tk_arr_t,
            1,
        );
        if dreached == stops.len() {
            return (dt, df, dreached);
        }
    }
    run_pareto_chain_inner(
        prob,
        ws,
        start_cell,
        start_t,
        start_fuel,
        stops,
        out_modes,
        before_refuel,
        earliest_tk_arr_t,
        0,
    )
}

#[inline(always)]
pub(crate) fn record_spot_visit(
    prob: &SolverProblem,
    cell: i32,
    aid: usize,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
) {
    let sp = prob.cell_spot[cell as usize];
    if sp >= 0 {
        let spu = sp as usize;
        if !agent_vis[aid].get(sp) && rem_stock[spu] > 0 {
            rem_stock[spu] -= 1;
            agent_vis[aid].set(sp);
            cov_chains.set(prob.spot_chain[spu]);
        }
    }
}

pub(crate) fn append_tanker_moves_until(
    prob: &SolverProblem,
    start_cell: i32,
    target_cell: i32,
    deadline_t: i32,
    cur_t: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
) -> i32 {
    let mut cur = start_cell;
    let lim_t = deadline_t.min(prob.day_steps);
    let try_offroad = prob.has_tanker_detour_paths()
        && !prob.is_last_day
        && (prob.fragile_roads || prob.eve_of_bottleneck);
    while cur != target_cell && *count < max_len {
        let d = if try_offroad && *cur_t + prob.p_steps(3, cur, target_cell) <= lim_t {
            prob.p_dir(3, cur, target_cell)
        } else {
            prob.t_dir(cur, target_cell)
        };
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps {
            break;
        }
        kinds[*count] = 0;
        vals[*count] = d as i32;
        *count += 1;
        *cur_t += sc;
        cur = nb;
    }
    cur
}

pub(crate) fn append_tanker_moves(
    prob: &SolverProblem,
    start_cell: i32,
    target_cell: i32,
    cur_t: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
) -> i32 {
    append_tanker_moves_until(
        prob,
        start_cell,
        target_cell,
        prob.day_steps,
        cur_t,
        kinds,
        vals,
        count,
        max_len,
    )
}

pub(crate) fn append_patrol_moves_tracked(
    prob: &SolverProblem,
    aid: usize,
    start_cell: i32,
    target_cell: i32,
    mode: usize,
    cur_t: &mut i32,
    cur_fuel: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
) -> i32 {
    append_patrol_moves_with_meeting(
        prob, aid, start_cell, target_cell, mode, cur_t, cur_fuel, kinds, vals,
        count, max_len, rem_stock, agent_vis, cov_chains, None, &mut false,
    )
}

fn append_patrol_moves_with_meeting(
    prob: &SolverProblem,
    aid: usize,
    start_cell: i32,
    target_cell: i32,
    mode: usize,
    cur_t: &mut i32,
    cur_fuel: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
    meeting: Option<(i32, i32)>,
    met: &mut bool,
) -> i32 {
    let mut cur = start_cell;
    if cur == target_cell && *count == 0 && *cur_t == 0 && cur >= 0 {
        let cu = cur as usize;
        if cu < prob.grid.n {
            let sp = prob.cell_spot[cu];
            if sp >= 0 && rem_stock[sp as usize] > 0 && !agent_vis[aid].get(sp) {
                if prob.grid.step_cost[cu] == 1 {
                    if *cur_t + 1 <= prob.day_steps && *count < max_len {
                        kinds[*count] = 1;
                        vals[*count] = 1;
                        *count += 1;
                        *cur_t += 1;
                        record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
                    }
                } else {
                    record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
                }
            }
        }
    }
    while cur != target_cell && *count < max_len {
        let d = prob.p_dir(mode, cur, target_cell);
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let fc = prob.grid.fuel_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps || *cur_fuel < fc {
            break;
        }
        if *count == 0 && *cur_t == 0 && sc >= 2 {
            // First action at t=0 takes >=2 steps, so agent still stands on start_cell at t=1 Reflect!
            record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
        }
        kinds[*count] = 0;
        vals[*count] = d as i32;
        *count += 1;
        *cur_t += sc;
        *cur_fuel -= fc;
        cur = nb;
        record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
        if let Some((mc, mt)) = meeting {
            if !*met && cur == mc && *cur_t <= mt && mt <= prob.day_steps {
                if *cur_t < mt && *count < max_len {
                    kinds[*count] = 1;
                    vals[*count] = mt - *cur_t;
                    *count += 1;
                    *cur_t = mt;
                }
                if *cur_t == mt {
                    *cur_fuel = prob.fuel_limit;
                    *met = true;
                }
            }
        }
    }
    cur
}

#[derive(Clone, Copy)]
struct RefuelReq {
    orig_id: usize,
    target_idx: usize,
    requested_idx: usize,
    seg_len: usize,
    meet_cell: i32,
    patrol_arr_t: i32,
    rem_fuel: i32,
    seg_modes: [i8; MAX_SPOTS],
}

impl Default for RefuelReq {
    fn default() -> Self {
        Self {
            orig_id: 0,
            target_idx: 0,
            requested_idx: 0,
            seg_len: 0,
            meet_cell: 0,
            patrol_arr_t: 0,
            rem_fuel: 0,
            seg_modes: [0; MAX_SPOTS],
        }
    }
}

#[derive(Clone, Copy)]
struct PatrolIntercept {
    tanker: usize,
    cell: i32,
    time: i32,
    score: i32,
    extra_mode: Option<usize>,
}

#[derive(Clone, Copy)]
struct TankerSchedule {
    cells: [i32; MAX_AGENTS],
    free_at: [i32; MAX_AGENTS],
    order: [usize; MAX_AGENTS],
    assignment: [usize; MAX_AGENTS],
    served: u8,
    len: usize,
    cost: i32,
}

fn plan_tanker_request_order(
    prob: &SolverProblem,
    requests: &[RefuelReq],
    cells: [i32; MAX_AGENTS],
    times: [i32; MAX_AGENTS],
) -> TankerSchedule {
    const WIDTH: usize = 4;
    let mut best = TankerSchedule {
        cells, free_at: times, order: [0; MAX_AGENTS], assignment: [usize::MAX; MAX_AGENTS],
        served: 0, len: 0, cost: 0,
    };
    let mut front = vec![best];
    let mut next = Vec::with_capacity(WIDTH * requests.len() * prob.num_tankers);
    for _ in 0..requests.len() {
        next.clear();
        for state in &front {
            for (idx, req) in requests.iter().enumerate() {
                if state.served & (1 << idx) != 0 || req.seg_len == 0 || req.target_idx != req.requested_idx {
                    continue;
                }
                for tanker in 0..prob.num_tankers {
                    let travel = prob.t_steps(state.cells[tanker], req.meet_cell);
                    if travel >= INF_DIST {
                        continue;
                    }
                    let arrival = state.free_at[tanker] + travel;
                    let time = 1.max(arrival.max(req.patrol_arr_t));
                    let wait = time - req.patrol_arr_t;
                    if time > prob.day_steps || (req.rem_fuel >= 18
                        && wait > ((prob.day_steps - req.patrol_arr_t) / 2).max(12))
                    {
                        continue;
                    }
                    let mut child = *state;
                    child.order[child.len] = idx;
                    child.assignment[idx] = tanker;
                    child.len += 1;
                    child.served |= 1 << idx;
                    child.cells[tanker] = req.meet_cell;
                    child.free_at[tanker] = time;
                    child.cost += 8 * wait + 3 * travel;
                    next.push(child);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        next.sort_unstable_by_key(|s| (s.cost, s.free_at, s.order, s.assignment));
        next.truncate(WIDTH);
        best = next[0];
        std::mem::swap(&mut front, &mut next);
    }
    best
}

fn find_patrol_intercept(
    prob: &SolverProblem,
    request: &RefuelReq,
    route: &[i16],
    start_cell: i32,
    start_time: i32,
    fuel: i32,
    tanker_cells: &[i32],
    tanker_times: &[i32],
    extra_mode: Option<usize>,
    score_limit: i32,
) -> Option<PatrolIntercept> {
    let legs = request.seg_len + usize::from(extra_mode.is_some());
    let mode_at = |i| if i == request.seg_len { extra_mode.unwrap() } else { request.seg_modes[i] as usize };
    let mut cell = start_cell;
    let mut duration = 0;
    let mut total_burn = 0;
    for (i, &spot) in route[..legs].iter().enumerate() {
        let dst = prob.spot_cell[spot as usize];
        let mode = mode_at(i);
        let steps = prob.p_steps(mode, cell, dst);
        let burn = prob.p_fuel(mode, cell, dst);
        if steps >= INF_DIST || burn >= INF_DIST {
            return None;
        }
        duration += steps;
        total_burn += burn;
        cell = dst;
    }
    let arrival = start_time + duration;
    if arrival > prob.day_steps || total_burn > fuel + prob.fuel_limit {
        return None;
    }

    let mut best = None;
    let mut best_score = score_limit;
    let mut cell = start_cell;
    let mut time = start_time;
    let mut burned = 0;
    let mut moves = 0;
    for (i, &spot) in route[..legs].iter().enumerate() {
        let dst = prob.spot_cell[spot as usize];
        let mode = mode_at(i);
        while cell != dst {
            let dir = prob.p_dir(mode, cell, dst);
            if dir < 0 || moves == ACT_SAFE_CAP {
                return best;
            }
            let from = cell as usize;
            cell = prob.grid.neigh[from][dir as usize];
            time += prob.grid.step_cost[from] as i32;
            burned += prob.grid.fuel_cost[from] as i32;
            moves += 1;
            if cell < 0 || time > prob.day_steps || burned > fuel {
                return best;
            }
            let post_burn = total_burn - burned;
            if time < 1 || post_burn <= 0 || post_burn > prob.fuel_limit {
                continue;
            }
            let path_score = arrival * 8 + post_burn * 3;
            if path_score >= best_score {
                continue;
            }
            for (tanker, (&from, &ready)) in tanker_cells.iter().zip(tanker_times).enumerate() {
                let travel = prob.t_steps(from, cell);
                if travel >= INF_DIST {
                    continue;
                }
                let tk_arr = ready + travel;
                let wait = (tk_arr - time).max(0);
                let t_meet = time + wait;
                let adj_arrival = arrival + wait;
                let is_rd = !prob.is_last_day && prob.grid.is_road[cell as usize] != 0;
                let gap = (tk_arr - time).abs();
                let allow_rd_mismatch = prob.next_day_steps >= 90 || (prob.day_steps <= 68 && gap <= 6);
                if adj_arrival > prob.day_steps || (is_rd && tk_arr != time && !allow_rd_mismatch) {
                    continue;
                }
                let rd_pen = if is_rd && tk_arr != time { gap * 8 + 16 } else { 0 };
                let score = adj_arrival * 8
                    + post_burn * 3
                    + wait * 4
                    + rd_pen
                    + if extra_mode.is_some() { travel * 8 } else { 0 };
                if score < best_score {
                    best = Some(PatrolIntercept { tanker, cell, time: t_meet, score, extra_mode });
                    best_score = score;
                }
            }
        }
    }
    best
}

pub(crate) fn dfs_eod_sweep(
    prob: &SolverProblem,
    cur_c: i32,
    cur_t: i32,
    avail: &[usize],
    p_cell: &[i32; MAX_AGENTS],
    p_t: &[i32; MAX_AGENTS],
    p_f: &[i32; MAX_AGENTS],
    vis_mask: u8,
    cur_val: i64,
    seq: &[usize; MAX_AGENTS],
    seq_len: usize,
    best_val: &mut i64,
    best_seq: &mut [usize; MAX_AGENTS],
    best_len: &mut usize,
) {
    visit_eod_sweeps(prob, cur_c, cur_t, avail, p_cell, p_t, p_f, vis_mask, cur_val, seq,
        seq_len, &mut |_, value, path| {
            if value > *best_val {
                *best_val = value;
                *best_len = path.len();
                best_seq[..path.len()].copy_from_slice(path);
            }
        });
}

pub(crate) fn visit_eod_sweeps(
    prob: &SolverProblem,
    cur_c: i32,
    cur_t: i32,
    avail: &[usize],
    p_cell: &[i32; MAX_AGENTS],
    p_t: &[i32; MAX_AGENTS],
    p_f: &[i32; MAX_AGENTS],
    vis_mask: u8,
    cur_val: i64,
    seq: &[usize; MAX_AGENTS],
    seq_len: usize,
    visit: &mut impl FnMut(u8, i64, &[usize]),
) {
    if seq_len > 0 {
        let mut eff_val = cur_val;
        if prob.grid.is_road[cur_c as usize] != 0 && cur_t >= prob.day_steps {
            eff_val -= 2_500;
        }
        visit(vis_mask, eff_val, &seq[..seq_len]);
    }

    for idx in 0..avail.len() {
        if (vis_mask & (1u8 << idx)) != 0 {
            continue;
        }
        let aid = avail[idx];
        let end_c = p_cell[aid];
        let stop_t = p_t[aid];
        let ds = prob.t_steps(cur_c, end_c);
        if ds >= INF_DIST {
            continue;
        }
        let arr_tk = cur_t + ds;
        let t_meet = 1.max(arr_tk.max(stop_t));
        if t_meet > prob.day_steps {
            continue;
        }
        if prob.num_tankers == 1
            && !prob.is_last_day
            && prob.next_day_steps <= 72
            && prob.grid.w >= 20
            && (p_f[aid] >= prob.starve_fuel_line
                || (prob.matheuristic_mode && prob.next_day_steps <= 68 && p_f[aid] >= 12))
        {
            let max_hub_d = if prob.matheuristic_mode && prob.next_day_steps <= 70 {
                let hungry_line = if prob.current_day >= 2 {
                    (prob.danger_fuel_line + 14).min(44)
                } else {
                    prob.starve_fuel_line
                };
                if p_f[aid] < hungry_line {
                    (prob.grid.w * 2) / 5
                } else {
                    prob.grid.w / 5
                }
            } else {
                (prob.grid.w * 7) / 20
            };
            let d_hub = hex_cell_dist(prob.grid.w, end_c, prob.tanker_hub_cell);
            let req_ret = (d_hub - max_hub_d).max(0) * 2;
            if t_meet + req_ret > prob.day_steps {
                continue;
            }
        }

        let mut gain = 0i64;
        let mut co_mask = 0u8;
        let pre_bottleneck_hungry = if prob.matheuristic_mode
            && prob.current_day >= 2
            && prob.num_tankers == 1
            && !prob.is_last_day
            && prob.next_day_steps <= 70
        {
            (prob.danger_fuel_line + 14).min(44)
        } else {
            prob.danger_fuel_line
        };
        for j in 0..avail.len() {
            if (vis_mask & (1u8 << j)) == 0 {
                let aj = avail[j];
                if p_cell[aj] == end_c && p_t[aj] <= t_meet {
                    let deficit = (prob.fuel_limit - p_f[aj]).max(0) as i64;
                    let mult = if p_f[aj] < prob.starve_fuel_line {
                        1_800
                    } else if p_f[aj] < prob.danger_fuel_line {
                        if prob.current_day >= 2 && pre_bottleneck_hungry > prob.danger_fuel_line {
                            560
                        } else {
                            420
                        }
                    } else if p_f[aj] < pre_bottleneck_hungry {
                        520
                    } else {
                        95
                    };
                    let crit_bonus = if p_f[aj] <= 1 {
                        650_000
                    } else if p_f[aj] < 3 {
                        320_000
                    } else if p_f[aj] < 6 {
                        95_000
                    } else {
                        0
                    };
                    gain += deficit * mult + crit_bonus;
                    co_mask |= 1u8 << j;
                }
            }
        }
        if co_mask == 0 {
            continue;
        }
        if prob.grid.is_road[end_c as usize] != 0 && arr_tk < t_meet {
            gain -= ((t_meet - arr_tk) as i64) * 400;
        }
        let mut nxt_seq = *seq;
        nxt_seq[seq_len] = aid;
        visit_eod_sweeps(
            prob,
            end_c,
            t_meet,
            avail,
            p_cell,
            p_t,
            p_f,
            vis_mask | co_mask,
            cur_val + gain,
            &nxt_seq,
            seq_len + 1,
            visit,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_eod_dispersion_pen(
    base_chain_dist: &[u8],
    spot_cell: &[i32],
    spot_chain: &[i32],
    num_spots: usize,
    width: i32,
    num_cells: usize,
    num_chains: usize,
    current_day: i32,
    danger_line: i32,
    horizon_min_steps: i32,
    next_day_steps: i32,
    match_chain_mask: &BitMask256,
    daily_chain_mask: &BitMask256,
    p_cells: &[i32],
    p_fuels: &[i32],
) -> i64 {
    let np = p_cells.len().min(p_fuels.len());
    if np == 0 || num_chains == 0 || num_cells == 0 || base_chain_dist.len() < num_cells * num_chains
    {
        return 0;
    }
    let ultra_tight_eve = current_day >= 1
        && next_day_steps > 0
        && next_day_steps <= 70
        && num_chains >= 20
        && width >= 24;
    let horizon_tight_eve = !ultra_tight_eve
        && current_day >= 2
        && horizon_min_steps > 0
        && horizon_min_steps <= 70
        && num_chains >= 20
        && width >= 24;
    let tight_eve = ultra_tight_eve || horizon_tight_eve || horizon_min_steps <= 76 || next_day_steps <= 76;
    let slack_d = if tight_eve { 16i64 } else { 22i64 };
    let (w_sum, w_max) = if ultra_tight_eve {
        (3_600i64, 22_000i64)
    } else if tight_eve {
        (3_400i64, 13_500i64)
    } else if next_day_steps <= 88 {
        (1_100i64, 4_500i64)
    } else {
        (500i64, 2_200i64)
    };
    let mut sum_excess = 0i64;
    let mut max_excess = 0i64;
    let mut best_p_of_ch = [usize::MAX; MAX_CHAINS];
    let mut best_raw_of_ch = [180i64; MAX_CHAINS];
    let mut best2_d_of_ch = [180i64; MAX_CHAINS];
    let mut load = [0usize; MAX_AGENTS];
    let nc = num_chains.min(MAX_CHAINS);
    let ns_all = num_spots.min(spot_cell.len()).min(spot_chain.len());
    let use_cong_deadzone_lb = ultra_tight_eve && current_day >= 4 && width > 0;
    let mut ch_near_cell = [-1i32; MAX_CHAINS];
    if use_cong_deadzone_lb || horizon_tight_eve {
        let mut ch_best_hd = [i32::MAX; MAX_CHAINS];
        for s in 0..ns_all {
            let ch = spot_chain[s];
            let sc = spot_cell[s];
            if ch >= 0 && (ch as usize) < nc && sc >= 0 && (sc as usize) < num_cells {
                let cu = ch as usize;
                let mut mhd = i32::MAX;
                for &pc in &p_cells[..np] {
                    if pc >= 0 {
                        let hd = hex_cell_dist(width, pc, sc);
                        if hd < mhd {
                            mhd = hd;
                        }
                    }
                }
                if ch_near_cell[cu] < 0 || mhd < ch_best_hd[cu] {
                    ch_near_cell[cu] = sc;
                    ch_best_hd[cu] = mhd;
                }
            }
        }
    }
    for ch in 0..nc {
        let mut best_d = 180i64;
        let mut best_raw = 180i64;
        let mut best2_d = 180i64;
        let mut best_i = usize::MAX;
        let ch_sc = ch_near_cell[ch];
        for i in 0..np {
            let ec = p_cells[i];
            if ec >= 0 && (ec as usize) < num_cells {
                let raw_d = base_chain_dist[(ec as usize) * num_chains + ch];
                if raw_d < 255 {
                    let eff_raw = if use_cong_deadzone_lb && ch_sc >= 0 {
                        (raw_d as i64).max(((hex_cell_dist(width, ec, ch_sc) * 3) / 2) as i64)
                    } else {
                        raw_d as i64
                    };
                    let f_pen = ((danger_line - p_fuels[i]).max(0) / 2) as i64;
                    let cand = eff_raw + f_pen;
                    if cand < best_d {
                        best2_d = best_d;
                        best_d = cand;
                        best_raw = eff_raw;
                        best_i = i;
                    } else if cand < best2_d {
                        best2_d = cand;
                    }
                }
            }
        }
        best_p_of_ch[ch] = best_i;
        best_raw_of_ch[ch] = best_raw;
        best2_d_of_ch[ch] = best2_d;
        if best_i < MAX_AGENTS {
            load[best_i] += 1;
        }
        let excess = (best_d - slack_d).max(0);
        if excess > 0 {
            let mult = if !match_chain_mask.get(ch as i32) && !daily_chain_mask.get(ch as i32) {
                2i64
            } else {
                1i64
            };
            sum_excess += excess * mult;
            if excess > max_excess {
                max_excess = excess;
            }
        }
    }
    if np >= 2 {
        let cap_per_p = (nc + np - 1) / np + 1;
        let cap_slack = if tight_eve { 20i64 } else { 26i64 };
        for ch in 0..nc {
            let bi = best_p_of_ch[ch];
            if bi < MAX_AGENTS && load[bi] > cap_per_p {
                let cap_ex = ((best2_d_of_ch[ch] - cap_slack).max(0)) / 2;
                if cap_ex > 0 {
                    sum_excess += cap_ex;
                    if cap_ex > max_excess {
                        max_excess = cap_ex;
                    }
                }
            }
        }
    }

    // Exact Capacitated Regret-Voronoi + Open-TSP 3-Point Corridor Steiner/Diameter Penalty on bottleneck eves:
    // 1. Caps each patrol's Voronoi cluster at `cap_p = (nc + np - 1) / np + 1` (e.g. 9 chains on 32-chain/4-patrol maps)
    //    so a lone patrol can NEVER hide 16+ chains behind an uncapacitated Voronoi partition (`[6, 7, 3, 16]`)!
    // 2. Penalizes straddling the midpoint of an elongated cluster (`backtrack = min(d(p,u), d(p,v)) > 0`)
    //    while giving ZERO backtracking penalty to true pendulum endpoints (`d(p,u) == 0` or `d(p,v) == 0`)!
    let mut corridor_pen = 0i64;
    let mut pair_pen = 0i64;
    if ultra_tight_eve && np >= 2 {
        let cap_p = (nc + np - 1) / np + 1;
        let mut cand_mat = [[180i64; MAX_AGENTS]; MAX_CHAINS];
        let mut raw_mat = [[180i64; MAX_AGENTS]; MAX_CHAINS];
        let mut reg_ord = [(0i64, 0usize); MAX_CHAINS];
        for ch in 0..nc {
            let mut d1 = 180i64;
            let mut d2 = 180i64;
            let ch_sc = ch_near_cell[ch];
            for i in 0..np {
                let ec = p_cells[i];
                if ec >= 0 && (ec as usize) < num_cells {
                    let rd = base_chain_dist[(ec as usize) * num_chains + ch];
                    if rd < 255 {
                        let eff_rd = if use_cong_deadzone_lb && ch_sc >= 0 {
                            (rd as i64).max(((hex_cell_dist(width, ec, ch_sc) * 3) / 2) as i64)
                        } else {
                            rd as i64
                        };
                        let fp = (((danger_line.max(38) - p_fuels[i]).max(0) * 2) / 3) as i64;
                        let cd = eff_rd + fp;
                        cand_mat[ch][i] = cd;
                        raw_mat[ch][i] = eff_rd;
                        if cd < d1 {
                            d2 = d1;
                            d1 = cd;
                        } else if cd < d2 {
                            d2 = cd;
                        }
                    }
                }
            }
            reg_ord[ch] = (-(d2 - d1), ch);
        }
        reg_ord[..nc].sort_unstable();

        let mut cap_p_of_ch = [usize::MAX; MAX_CHAINS];
        let mut cap_raw_of_ch = [180i64; MAX_CHAINS];
        let mut cap_load = [0usize; MAX_AGENTS];
        let mut cap_sum_ex = 0i64;
        let mut cap_max_ex = 0i64;
        for &(_, ch) in &reg_ord[..nc] {
            let mut bi = usize::MAX;
            let mut bd = 180i64;
            for i in 0..np {
                if cap_load[i] < cap_p && cand_mat[ch][i] < bd {
                    bd = cand_mat[ch][i];
                    bi = i;
                }
            }
            if bi == usize::MAX {
                for i in 0..np {
                    if cand_mat[ch][i] < bd {
                        bd = cand_mat[ch][i];
                        bi = i;
                    }
                }
            }
            if bi < np {
                cap_p_of_ch[ch] = bi;
                cap_raw_of_ch[ch] = raw_mat[ch][bi];
                cap_load[bi] += 1;
            }
            let cex = (bd - 18).max(0);
            if cex > 0 {
                cap_sum_ex += cex;
                if cex > cap_max_ex {
                    cap_max_ex = cex;
                }
            }
        }
        corridor_pen += cap_sum_ex * 2_800 + cap_max_ex * 11_000;

        let ns = num_spots.min(spot_cell.len()).min(spot_chain.len());
        let mut rep_cell = [-1i32; MAX_CHAINS];
        for s in 0..ns {
            let ch = spot_chain[s];
            if ch >= 0 && (ch as usize) < nc {
                let cu = ch as usize;
                let sc = spot_cell[s];
                if sc >= 0 && (sc as usize) < num_cells {
                    let bi = cap_p_of_ch[cu];
                    if rep_cell[cu] < 0 {
                        rep_cell[cu] = sc;
                    } else if bi < np && width > 0 {
                        if hex_cell_dist(width, p_cells[bi], sc)
                            < hex_cell_dist(width, p_cells[bi], rep_cell[cu])
                        {
                            rep_cell[cu] = sc;
                        }
                    }
                }
            }
        }
        let span_cap = ((next_day_steps * 44) / 100) as i64;
        for i in 0..np {
            let mut v_chs = [0usize; MAX_CHAINS];
            let mut v_len = 0usize;
            let mut min_raw_i = 180i64;
            for ch in 0..nc {
                if cap_p_of_ch[ch] == i && rep_cell[ch] >= 0 {
                    v_chs[v_len] = ch;
                    v_len += 1;
                    if cap_raw_of_ch[ch] < min_raw_i {
                        min_raw_i = cap_raw_of_ch[ch];
                    }
                }
            }
            if v_len >= 1 {
                let f_pen_i = (((danger_line.max(38) - p_fuels[i]).max(0) * 2) / 3) as i64;
                if min_raw_i + f_pen_i > 12 {
                    corridor_pen += (min_raw_i + f_pen_i - 12) * 20_000;
                }
                if v_len >= 2 {
                    let card_lb = min_raw_i + ((v_len as i64 - 1) * 4) + f_pen_i;
                    let mut max_open_lb = card_lb;
                    let mut max_bt = 0i64;
                    for a in 0..v_len {
                        let u = v_chs[a];
                        let ru = rep_cell[u] as usize;
                        let du = cap_raw_of_ch[u];
                        for &v in &v_chs[a + 1..v_len] {
                            let rv = rep_cell[v] as usize;
                            let d1 = base_chain_dist[ru * num_chains + v];
                            let d2 = base_chain_dist[rv * num_chains + u];
                            let duv_raw = d1.min(d2);
                            if duv_raw < 255 {
                                let duv = duv_raw as i64;
                                let bt = du.min(cap_raw_of_ch[v]);
                                let open_lb = duv + bt + f_pen_i;
                                if open_lb > max_open_lb {
                                    max_open_lb = open_lb;
                                }
                                if duv >= 24 {
                                    let bt_eff = (bt - 6).max(0);
                                    if bt_eff > max_bt {
                                        max_bt = bt_eff;
                                    }
                                }
                            }
                        }
                    }
                    if max_open_lb > span_cap {
                        corridor_pen += (max_open_lb - span_cap) * 34_000;
                    }
                    if max_bt > 0 {
                        corridor_pen += max_bt * 22_000;
                    }
                }
            }
        }
        let min_sep = (width * 5) / 12;
        for i in 0..np {
            for j in (i + 1)..np {
                let d_ij = hex_cell_dist(width, p_cells[i], p_cells[j]);
                if d_ij < min_sep {
                    pair_pen += ((min_sep - d_ij) as i64) * 38_000;
                    if current_day >= 3 && width >= 24 && d_ij <= 5 {
                        pair_pen += ((6 - d_ij) as i64) * 95_000;
                    }
                }
            }
        }
        if np >= 4 && width >= 16 && num_cells >= (width * 16) as usize {
            let height = (num_cells as i32) / width;
            let mut q_ch = [0i64; 4];
            for &rc in &rep_cell[..nc] {
                if rc >= 0 {
                    let q = usize::from((rc % width) >= width / 2)
                        + 2 * usize::from((rc / width) >= height / 2);
                    q_ch[q] += 1;
                }
            }
            let mut q_p = [0usize; 4];
            let mut center_cnt = 0usize;
            let mut has_dup_q = false;
            for &pc in &p_cells[..np] {
                if pc >= 0 {
                    let px = pc % width;
                    let py = pc / width;
                    if width >= 24
                        && (px - width / 2).abs() <= 3
                        && (py - height / 2).abs() <= 3
                    {
                        center_cnt += 1;
                        continue;
                    }
                    let q = usize::from(px >= width / 2) + 2 * usize::from(py >= height / 2);
                    q_p[q] += 1;
                    if q_p[q] >= 2 {
                        has_dup_q = true;
                    }
                }
            }
            if has_dup_q || center_cnt > 0 {
                for q in 0..4 {
                    if q_p[q] == 0 && q_ch[q] >= 3 {
                        pair_pen += q_ch[q].max(5) * 115_000;
                    }
                }
            }
        }
    } else if horizon_tight_eve && np >= 2 {
        // Multi-day Pendulum Guard (e.g. Day 5 79s -> Day 6 96s -> Day 7 65s):
        // Never allow all patrols to clump into a single quadrant 2 days before a bottleneck,
        // because starting Day `d` all in one quadrant forces every patrol to exit that quadrant
        // on Day `d` and leaves it 100% empty entering Day `d + 1`!
        let min_sep = width / 3;
        for i in 0..np {
            for j in (i + 1)..np {
                let d_ij = hex_cell_dist(width, p_cells[i], p_cells[j]);
                if d_ij < min_sep {
                    pair_pen += ((min_sep - d_ij) as i64) * 22_000;
                    if d_ij <= 4 {
                        pair_pen += ((5 - d_ij) as i64) * 45_000;
                    }
                }
            }
        }
        if np >= 4 && width >= 16 && num_cells >= (width * 16) as usize {
            let height = (num_cells as i32) / width;
            let mut q_ch = [0i64; 4];
            for &rc in &ch_near_cell[..nc] {
                if rc >= 0 {
                    let q = usize::from((rc % width) >= width / 2)
                        + 2 * usize::from((rc / width) >= height / 2);
                    q_ch[q] += 1;
                }
            }
            let mut q_p = [0usize; 4];
            let mut center_cnt = 0usize;
            let mut has_dup_q = false;
            for &pc in &p_cells[..np] {
                if pc >= 0 {
                    let px = pc % width;
                    let py = pc / width;
                    if (px - width / 2).abs() <= 3 && (py - height / 2).abs() <= 3 {
                        center_cnt += 1;
                        continue;
                    }
                    let q = usize::from(px >= width / 2) + 2 * usize::from(py >= height / 2);
                    q_p[q] += 1;
                    if q_p[q] >= 2 {
                        has_dup_q = true;
                    }
                }
            }
            if has_dup_q || center_cnt > 0 {
                for q in 0..4 {
                    if q_p[q] == 0 && q_ch[q] >= 3 {
                        pair_pen += q_ch[q].max(5) * 48_000;
                    }
                }
            }
        }
    }
    sum_excess * w_sum + max_excess * w_max + corridor_pen + pair_pen
}

#[inline]
pub(crate) fn hex_cell_dist(width: i32, c1: i32, c2: i32) -> i32 {
    if width <= 0 || c1 < 0 || c2 < 0 {
        return 0;
    }
    let x1 = c1 % width;
    let y1 = c1 / width;
    let x2 = c2 % width;
    let y2 = c2 / width;
    let q1 = x1 - ((y1 + 1) >> 1);
    let q2 = x2 - ((y2 + 1) >> 1);
    let dq = q1 - q2;
    let dr = y1 - y2;
    (dq.abs() + dr.abs() + (dq + dr).abs()) >> 1
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SoloFlankFixes {
    pub col_split: bool,
    pub q4_tight76: bool,
    pub corner_span: bool,
    pub outlier_park: bool,
    pub hk_jam_guard: bool,
}

#[inline]
pub(crate) fn solo_env_flag(name: &str) -> Option<bool> {
    let v = std::env::var_os(name)?;
    if v == "1" {
        Some(true)
    } else if v == "0" {
        Some(false)
    } else {
        None
    }
}

impl SoloFlankFixes {
    #[inline]
    pub fn resolve(matheuristic_mode: bool, is_test_build: bool) -> Self {
        if !matheuristic_mode {
            return Self::default();
        }
        let disable_vn_combo = solo_env_flag("HEXUDON_DISABLE_VN_COMBO") == Some(true);
        let default_vn_combo = !is_test_build && !disable_vn_combo;
        let all = solo_env_flag("HEXUDON_FIX_SOLO_ALL") == Some(true);
        let vn_combo = !disable_vn_combo
            && solo_env_flag("HEXUDON_VN_COMBO").unwrap_or(default_vn_combo);
        Self {
            col_split: solo_env_flag("HEXUDON_FIX_COL_SPLIT").unwrap_or(all),
            q4_tight76: solo_env_flag("HEXUDON_FIX_Q4_TIGHT76").unwrap_or(all || vn_combo),
            corner_span: solo_env_flag("HEXUDON_FIX_CORNER_SPAN").unwrap_or(all || vn_combo),
            outlier_park: solo_env_flag("HEXUDON_CAND_OUTLIER_PARK").unwrap_or(vn_combo),
            hk_jam_guard: solo_env_flag("HEXUDON_CAND_HK_JAM_GUARD").unwrap_or(vn_combo),
        }
    }

    #[inline]
    pub fn from_env(matheuristic_mode: bool) -> Self {
        Self::resolve(matheuristic_mode, cfg!(test))
    }

    #[inline(always)]
    pub fn tight_flank_cap(self) -> i32 {
        if self.q4_tight76 { 76 } else { 72 }
    }

    #[inline(always)]
    fn quadrant_distance_threshold(self, spot_count: i32) -> i32 {
        if !self.corner_span && spot_count < 3 { 32 } else { 22 }
    }

    #[inline(always)]
    pub fn tight_reserve_cap(self) -> i32 {
        if self.q4_tight76 { 74 } else { 70 }
    }
}

#[inline(always)]
pub(crate) fn solo_reserve_terminal_window(fragile_roads: bool, next_day_steps: i32) -> bool {
    fragile_roads && next_day_steps <= 76
}

#[inline(always)]
pub(crate) fn solo_allow_terminal_post_loop(
    fragile_roads: bool,
    next_day_steps: i32,
    clean_ceil: i32,
    fixes: SoloFlankFixes,
) -> bool {
    next_day_steps <= 76 && (fragile_roads || (fixes.q4_tight76 && clean_ceil == 0))
}

#[inline(always)]
pub(crate) fn flank_spot_quadrant(
    gw: i32,
    gh: i32,
    sx: i32,
    sy: i32,
    fix_col_split: bool,
) -> Option<usize> {
    if fix_col_split {
        if gw % 2 != 0 && sx == gw / 2 {
            return None;
        }
        Some(usize::from(sx >= gw / 2) + 2 * usize::from(sy >= gh / 2))
    } else {
        if sx == gw / 2 {
            return None;
        }
        Some(usize::from(sx > gw / 2) + 2 * usize::from(sy >= gh / 2))
    }
}

#[inline(always)]
pub(crate) fn flank_patrol_quadrant(
    gw: i32,
    gh: i32,
    px: i32,
    py: i32,
    fix_col_split: bool,
) -> Option<usize> {
    if (px - gw / 2).abs() <= 3 && (py - gh / 2).abs() <= 3 {
        return None;
    }
    if fix_col_split {
        if gw % 2 != 0 && px == gw / 2 {
            return None;
        }
        Some(usize::from(px >= gw / 2) + 2 * usize::from(py >= gh / 2))
    } else {
        if px == gw / 2 {
            return None;
        }
        Some(usize::from(px > gw / 2) + 2 * usize::from(py >= gh / 2))
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SoloSpotFlankMap {
    pub f_ch: [i32; 4],
    pub q_ch: [i32; 4],
    pub active_spots: i32,
    pub east_compact_y: bool,
    pub west_compact_y: bool,
}

impl SoloSpotFlankMap {
    pub(crate) fn build(
        gw: i32,
        gh: i32,
        num_spots: usize,
        spot_cell: &[i32],
        spot_stocks: &[i32],
        fixes: SoloFlankFixes,
    ) -> Self {
        let mut f_ch = [0i32; 4];
        let mut q_ch = [0i32; 4];
        let mut active_spots = 0i32;
        let mut east_min_y = i32::MAX;
        let mut east_max_y = i32::MIN;
        let mut west_min_y = i32::MAX;
        let mut west_max_y = i32::MIN;
        for s in 0..num_spots {
            if spot_stocks[s] > 0 {
                active_spots += 1;
                let sc = spot_cell[s];
                let sx = sc % gw;
                let sy = sc / gw;
                if sx < gw / 4 {
                    f_ch[0] += 1;
                } else if sx >= (gw * 3) / 4 {
                    f_ch[1] += 1;
                }
                if sy < gh / 4 {
                    f_ch[2] += 1;
                } else if sy >= (gh * 3) / 4 {
                    f_ch[3] += 1;
                }
                if sx >= gw / 2 {
                    east_min_y = east_min_y.min(sy);
                    east_max_y = east_max_y.max(sy);
                } else {
                    west_min_y = west_min_y.min(sy);
                    west_max_y = west_max_y.max(sy);
                }
                if let Some(q) = flank_spot_quadrant(gw, gh, sx, sy, fixes.col_split) {
                    q_ch[q] += 1;
                }
            }
        }
        let max_span_y = (gh * 5) / 8;
        let east_compact_y = !fixes.corner_span
            || (east_min_y <= east_max_y && (east_max_y - east_min_y) <= max_span_y);
        let west_compact_y = !fixes.corner_span
            || (west_min_y <= west_max_y && (west_max_y - west_min_y) <= max_span_y);
        Self {
            f_ch,
            q_ch,
            active_spots,
            east_compact_y,
            west_compact_y,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SoloPatrolFlankState {
    pub f_p: [i32; 4],
    pub strict_qp: [i32; 4],
    pub q_worst_d: [i32; 4],
    pub close_pairs: i32,
}

pub(crate) fn eval_patrol_flank_state(
    gw: i32,
    gh: i32,
    n_cells: usize,
    num_spots: usize,
    spot_cell: &[i32],
    spot_stocks: &[i32],
    pc_arr: &[i32],
    fixes: SoloFlankFixes,
    mut spot_dist: impl FnMut(i32, i32) -> i32,
) -> SoloPatrolFlankState {
    let mut f_p = [0i32; 4];
    let mut strict_qp = [0i32; 4];
    let mut q_worst_d = [0i32; 4];
    for &pc in pc_arr {
        if pc >= 0 {
            let px = pc % gw;
            let py = pc / gw;
            if px < (gw * 3) / 8 {
                f_p[0] += 1;
            } else if px >= (gw * 5) / 8 {
                f_p[1] += 1;
            }
            if py < (gh * 3) / 8 {
                f_p[2] += 1;
            } else if py >= (gh * 5) / 8 {
                f_p[3] += 1;
            }
            if let Some(q) = flank_patrol_quadrant(gw, gh, px, py, fixes.col_split) {
                strict_qp[q] += 1;
            }
        }
    }
    for s in 0..num_spots {
        if spot_stocks[s] <= 0 {
            continue;
        }
        let sc = spot_cell[s];
        let sx = sc % gw;
        let sy = sc / gw;
        let Some(q) = flank_spot_quadrant(gw, gh, sx, sy, fixes.col_split) else {
            continue;
        };
        let mut best_d = 255i32;
        for &pc in pc_arr {
            if pc >= 0 && (pc as usize) < n_cells {
                let d = spot_dist(pc, sc);
                if d < best_d {
                    best_d = d;
                }
            }
        }
        if best_d > q_worst_d[q] {
            q_worst_d[q] = best_d;
        }
    }
    let mut close_pairs = 0i32;
    for ia in 0..pc_arr.len() {
        for ib in (ia + 1)..pc_arr.len() {
            if pc_arr[ia] >= 0
                && pc_arr[ib] >= 0
                && hex_cell_dist(gw, pc_arr[ia], pc_arr[ib]) <= 4
            {
                close_pairs += 1;
            }
        }
    }
    SoloPatrolFlankState {
        f_p,
        strict_qp,
        q_worst_d,
        close_pairs,
    }
}

fn endpoint_flank_rank_penalty(
    spots: &SoloSpotFlankMap,
    patrols: &SoloPatrolFlankState,
    fixes: SoloFlankFixes,
) -> i64 {
    let mut penalty = 0;
    for i in 0..4 {
        if spots.f_ch[i] >= 4 && patrols.f_p[i] == 0 {
            penalty += 1_500_000;
        }
        if spots.q_ch[i] >= 3 && patrols.strict_qp[i] == 0 {
            penalty += 1_500_000;
        } else {
            let threshold = fixes.quadrant_distance_threshold(spots.q_ch[i]);
            let distance = patrols.q_worst_d[i];
            if distance >= threshold {
                penalty += i64::from(distance - (threshold - 2)) * 85_000;
            }
        }
    }
    let total = spots.q_ch.iter().sum::<i32>();
    let east_spots = spots.q_ch[1] + spots.q_ch[3];
    let east_patrols = patrols.strict_qp[1] + patrols.strict_qp[3];
    if total >= 20
        && east_spots >= 4
        && east_spots <= (total * 28) / 100
        && east_patrols >= 2
        && spots.east_compact_y
    {
        penalty += i64::from(east_patrols - 1) * 1_200_000;
    }
    penalty + i64::from(patrols.close_pairs) * 900_000
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_solo_lookahead_flank_pen(
    gw: i32,
    gh: i32,
    n_cells: usize,
    num_spots: usize,
    spot_cell: &[i32],
    next_stocks: &[i32],
    pc_arr: &[i32],
    apsp_prob: Option<&SolverProblem>,
    fixes: SoloFlankFixes,
) -> i32 {
    let smap = SoloSpotFlankMap::build(gw, gh, num_spots, spot_cell, next_stocks, fixes);
    let pstate = eval_patrol_flank_state(
        gw,
        gh,
        n_cells,
        num_spots,
        spot_cell,
        next_stocks,
        pc_arr,
        fixes,
        |pc, sc| {
            if fixes.corner_span {
                if let Some(np) = apsp_prob {
                    if sc >= 0 && (sc as usize) < np.grid.n && (pc as usize) < np.grid.n {
                        let ds = np.p_steps(0, pc, sc);
                        if ds >= 0 && ds < INF_DIST {
                            return ds.min(255);
                        }
                    }
                }
            }
            (hex_cell_dist(gw, pc, sc) * 2).min(255)
        },
    );
    let mut flank_pen = 0i32;
    for fi in 0..4 {
        if smap.f_ch[fi] >= 4 && pstate.f_p[fi] == 0 {
            flank_pen += 28;
        }
    }
    for qi in 0..4 {
        if smap.q_ch[qi] >= 3 && pstate.strict_qp[qi] == 0 {
            let base_q_pen = if smap.q_ch[qi] >= 5 { 44 } else { 32 };
            flank_pen += base_q_pen + (pstate.q_worst_d[qi] - 18).max(0) / 2;
        } else if smap.q_ch[qi] >= 1 {
            let q_th = fixes.quadrant_distance_threshold(smap.q_ch[qi]);
            if pstate.q_worst_d[qi] >= q_th {
                flank_pen += pstate.q_worst_d[qi] - (q_th - 2);
            }
        }
    }
    let east_ch = smap.q_ch[1] + smap.q_ch[3];
    let east_p = pstate.strict_qp[1] + pstate.strict_qp[3];
    if smap.active_spots >= 24
        && east_ch >= 4
        && east_ch <= (smap.active_spots * 24) / 100
        && east_p >= 2
        && smap.east_compact_y
    {
        flank_pen += (east_p - 1) * 28;
    }
    let west_ch = smap.q_ch[0] + smap.q_ch[2];
    let west_p = pstate.strict_qp[0] + pstate.strict_qp[2];
    if smap.active_spots >= 24
        && west_ch >= 4
        && west_ch <= (smap.active_spots * 24) / 100
        && west_p >= 2
        && smap.west_compact_y
    {
        flank_pen += (west_p - 1) * 28;
    }
    flank_pen += pstate.close_pairs * 26;
    flank_pen
}

pub(crate) fn compute_tanker_patrol_eod_pen(
    is_last_day: bool,
    width: i32,
    current_day: i32,
    horizon_min_steps: i32,
    danger_line: i32,
    p_cells: &[i32],
    p_fuels: &[i32],
    tk_cells: &[i32],
) -> i64 {
    if is_last_day || tk_cells.is_empty() || width <= 0 || danger_line <= 0 {
        return 0;
    }
    let np = p_cells.len().min(p_fuels.len());
    let mut pen = 0i64;
    let tight_autonomy = current_day >= 2 && horizon_min_steps > 0 && horizon_min_steps <= 70 && width >= 24;
    for i in 0..np {
        let ef = p_fuels[i];
        let pc = p_cells[i];
        let mut min_d = i32::MAX;
        for &tc in tk_cells {
            let d = hex_cell_dist(width, pc, tc);
            if d < min_d {
                min_d = d;
            }
        }
        if min_d < i32::MAX {
            if ef < danger_line {
                let excess = (min_d - 4).max(0) as i64;
                pen += ((danger_line - ef) as i64) * excess * 1_100;
            }
            if tight_autonomy && min_d >= 12 {
                // Remote peninsula patrol far from Tanker on a tight horizon needs 2-day fuel autonomy!
                let auto_req = (danger_line + (min_d - 10) * 3).min(76);
                if ef < auto_req {
                    pen += ((auto_req - ef) as i64) * 18_000;
                }
            }
        }
    }
    pen
}

pub(crate) fn count_stranded_dead_patrols(
    is_last_day: bool,
    width: i32,
    p_cells: &[i32],
    p_fuels: &[i32],
    tk_cells: &[i32],
) -> i64 {
    if is_last_day || width <= 0 || tk_cells.is_empty() {
        return 0;
    }
    let np = p_cells.len().min(p_fuels.len());
    let mut dead = 0i64;
    for i in 0..np {
        let ef = p_fuels[i];
        if ef >= 5 || (width < 28 && ef >= 3) {
            continue;
        }
        let pc = p_cells[i];
        let mut min_d = i32::MAX;
        for &tc in tk_cells {
            let d = hex_cell_dist(width, pc, tc);
            if d < min_d {
                min_d = d;
            }
        }
        if (ef < 3 && min_d > 6) || (width >= 28 && ef < 5 && min_d > 8) {
            dead += 1;
        }
    }
    dead
}

pub(crate) fn pick_eod_tanker_stage_target(
    prob: &SolverProblem,
    tc: i32,
    p_cells: &[i32],
    p_fuels: &[i32],
) -> i32 {
    if prob.is_last_day {
        return -1;
    }
    let np = p_cells.len().min(p_fuels.len());
    let mut best_cell = -1i32;
    let mut best_score = i64::MIN;
    for i in 0..np {
        let ef = p_fuels[i];
        if ef >= prob.danger_fuel_line {
            continue;
        }
        let pc = p_cells[i];
        let d = prob.t_steps(tc, pc);
        if d <= 0 || d >= INF_DIST {
            continue;
        }
        let deficit = (prob.danger_fuel_line - ef).max(1) as i64;
        let crit_stg = if ef <= 1 {
            250_000
        } else if ef < 3 {
            120_000
        } else {
            0
        };
        let sc = deficit * 2_000 + crit_stg - (d as i64) * 35;
        if sc > best_score {
            best_score = sc;
            best_cell = pc;
        }
    }
    if best_cell >= 0 {
        return best_cell;
    }
    if prob.num_tankers == 1 && prob.next_day_steps > 0 && prob.next_day_steps <= 72 && prob.grid.w >= 24 {
        // When no patrol is below `danger_fuel_line` before an ultra-tight bottleneck day,
        // stage the single Tanker back into the central hub box (`<= w/5` of `tanker_hub_cell`),
        // leaning slightly toward the lowest-fuel (< 52) patrol that will need tomorrow's refuel!
        let mut hub_tgt = prob.tanker_hub_cell;
        if prob.matheuristic_mode && hub_tgt >= 0 && prob.next_day_steps <= 70 {
            let mut need_i = usize::MAX;
            let mut need_f = 52i32;
            let mut hungry_cnt = 0usize;
            let mut others_rich = true;
            for i in 0..np {
                if p_cells[i] >= 0 {
                    if p_fuels[i] < 52 {
                        hungry_cnt += 1;
                        if p_fuels[i] < need_f {
                            need_f = p_fuels[i];
                            need_i = i;
                        }
                    } else if p_fuels[i] < 58 {
                        others_rich = false;
                    }
                }
            }
            if need_i < np {
                let w = prob.grid.w;
                let hx = hub_tgt % w;
                let hy = hub_tgt / w;
                let px = p_cells[need_i] % w;
                let py = p_cells[need_i] / w;
                let sole_hungry = prob.current_day >= 2 && hungry_cnt == 1 && others_rich;
                let (tx, ty, max_r) = if sole_hungry {
                    ((hx + px * 2) / 3, (hy + py * 2) / 3, (w * 2) / 5)
                } else {
                    ((hx * 2 + px) / 3, (hy * 2 + py) / 3, w / 5)
                };
                let mut best_c = hub_tgt;
                let mut best_d = i32::MAX;
                for c in 0..(prob.grid.n as i32) {
                    let cu = c as usize;
                    if prob.grid.is_pond[cu] == 0
                        && prob.grid.is_road[cu] == 0
                        && hex_cell_dist(w, c, hub_tgt) <= max_r
                    {
                        let dc = (c % w - tx).abs() + (c / w - ty).abs();
                        if dc < best_d {
                            best_d = dc;
                            best_c = c;
                        }
                    }
                }
                hub_tgt = best_c;
            }
        }
        return if hub_tgt >= 0 && hub_tgt != tc {
            hub_tgt
        } else {
            -1
        };
    }
    let soft_line = prob.safe_fuel_line.min((prob.fuel_limit * 75) / 100);
    for i in 0..np {
        let ef = p_fuels[i];
        if ef >= soft_line {
            continue;
        }
        let pc = p_cells[i];
        let d = prob.t_steps(tc, pc);
        if d <= 0 || d >= INF_DIST {
            continue;
        }
        let sc = ((soft_line - ef).max(1) as i64) * 800 - (d as i64) * 25;
        if sc > best_score {
            best_score = sc;
            best_cell = pc;
        }
    }
    if best_cell >= 0 {
        return best_cell;
    }
    if prob.tanker_hub_cell >= 0 && prob.tanker_hub_cell != tc {
        prob.tanker_hub_cell
    } else {
        -1
    }
}

pub fn decode_and_score(
    prob: &SolverProblem,
    st: &CandidateState,
    ws: &mut DecodeWorkspace,
    plan: &mut FlatPlan,
    metrics: &mut DecodedMetrics,
) {
    decode_and_score_screened(prob, st, ws, plan, metrics, i64::MIN);
}

pub(crate) fn decode_and_score_screened(
    prob: &SolverProblem,
    st: &CandidateState,
    ws: &mut DecodeWorkspace,
    plan: &mut FlatPlan,
    metrics: &mut DecodedMetrics,
    reject_floor_obj: i64,
) {
    let mut p_cnt = [0usize; MAX_AGENTS];
    let mut p_cell = [0i32; MAX_AGENTS];
    let mut p_t = [0i32; MAX_AGENTS];
    let mut p_f = [0i32; MAX_AGENTS];
    let mut p_idx = [0usize; MAX_AGENTS];
    let mut wave0_ok = [false; MAX_AGENTS];

    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&prob.spot_stock[..prob.num_spots]);
    let mut agent_vis = [BitMask256::default(); MAX_AGENTS];
    let mut cov_chains = BitMask256::default();

    metrics.reached_len = [0; MAX_AGENTS];
    metrics.optimistic_probe = None;
    metrics.actual_refuel = [[-1; 2]; MAX_AGENTS];

    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        p_cell[aid] = prob.agent_cell[aid];
        p_t[aid] = 0;
        p_f[aid] = prob.agent_fuel[aid];
        agent_vis[aid] = prob.agent_daily_coll[aid];
    }

    let mut tk_cnt = [0usize; MAX_AGENTS];
    let mut tk_cell = [0i32; MAX_AGENTS];
    let mut tk_t = [0i32; MAX_AGENTS];
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        tk_cell[ti] = prob.agent_cell[tid];
        tk_t[ti] = 0;
    }

    // Stages 1-2: Two-wave mid-day refuel rendezvous routing
    if prob.num_tankers > 0 && prob.day_steps >= 1 {
        for wave in 0..2 {
            let mut reqs = [RefuelReq::default(); MAX_AGENTS];
            let mut req_cnt = 0usize;

            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let len = st.len[aid] as usize;
                let r = st.mid_refuel[aid][wave];
                if r < 0 || (r as usize) > len {
                    continue;
                }
                let ru = r as usize;
                if wave == 1 && (!wave0_ok[aid] || ru <= p_idx[aid]) {
                    continue;
                }

                let start_idx = p_idx[aid];
                let seg_len = ru - start_idx;
                let mut end_t = p_t[aid];
                let mut end_f = p_f[aid];
                let mut reached = 0usize;
                let mut modes = [0i8; MAX_SPOTS];
                if seg_len > 0 {
                    let dst_last = prob.spot_cell[st.route[aid][ru - 1] as usize];
                    let earliest_tk_arr_t = (0..prob.num_tankers)
                        .map(|ti| {
                            let d = prob.t_steps(tk_cell[ti], dst_last);
                            if d >= INF_DIST {
                                prob.day_steps + 1
                            } else {
                                tk_t[ti].saturating_add(d)
                            }
                        })
                        .min()
                        .unwrap_or(0);
                    let (et, ef, rc) = run_pareto_chain(
                        prob,
                        ws,
                        p_cell[aid],
                        p_t[aid],
                        p_f[aid],
                        &st.route[aid][start_idx..ru],
                        &mut modes,
                        true,
                        earliest_tk_arr_t,
                    );
                    end_t = et;
                    end_f = ef;
                    reached = rc;
                }
                let actual_seg = if seg_len == 0 { 0 } else { reached };
                let actual_r = start_idx + actual_seg;
                let mc = if actual_seg == 0 {
                    p_cell[aid]
                } else {
                    prob.spot_cell[st.route[aid][actual_r - 1] as usize]
                };
                reqs[req_cnt].orig_id = aid;
                reqs[req_cnt].target_idx = actual_r;
                reqs[req_cnt].requested_idx = ru;
                reqs[req_cnt].seg_len = actual_seg;
                reqs[req_cnt].meet_cell = mc;
                reqs[req_cnt].patrol_arr_t = end_t;
                reqs[req_cnt].rem_fuel = if actual_seg == 0 { p_f[aid] } else { end_f };
                if actual_seg > 0 {
                    reqs[req_cnt].seg_modes[..actual_seg].copy_from_slice(&modes[..actual_seg]);
                }
                req_cnt += 1;
            }
            if req_cnt == 0 {
                continue;
            }

            let mut order = [0usize; MAX_AGENTS];
            for i in 0..req_cnt {
                order[i] = i;
            }
            order[..req_cnt].sort_unstable_by(|&a, &b| reqs[a].patrol_arr_t.cmp(&reqs[b].patrol_arr_t));
            if req_cnt == 2 && prob.num_tankers >= 2 {
                let r0 = &reqs[order[0]];
                let r1 = &reqs[order[1]];
                let d00 = prob.t_steps(tk_cell[0], r0.meet_cell);
                let d01 = prob.t_steps(tk_cell[1], r0.meet_cell);
                let d10 = prob.t_steps(tk_cell[0], r1.meet_cell);
                let d11 = prob.t_steps(tk_cell[1], r1.meet_cell);
                if d00 < d01 && d11 >= INF_DIST && d10 < INF_DIST && d01 < INF_DIST {
                    order.swap(0, 1);
                } else if d00 < INF_DIST && d01 < INF_DIST && d10 < INF_DIST && d11 < INF_DIST {
                    let m_keep = 1.max((tk_t[0] + d00).max(r0.patrol_arr_t))
                        + 1.max((tk_t[1] + d11).max(r1.patrol_arr_t));
                    let m_swap = 1.max((tk_t[1] + d01).max(r0.patrol_arr_t))
                        + 1.max((tk_t[0] + d10).max(r1.patrol_arr_t));
                    if d00 <= d01 && m_swap < m_keep {
                        order.swap(0, 1);
                    }
                }
            }
            let mut recommended = [usize::MAX; MAX_AGENTS];
            if ws.coordinate_midday && (2..=4).contains(&req_cnt) && prob.num_tankers <= 2 {
                let schedule = plan_tanker_request_order(prob, &reqs[..req_cnt], tk_cell, tk_t);
                let old_order = order;
                order[..schedule.len].copy_from_slice(&schedule.order[..schedule.len]);
                let rest = old_order[..req_cnt].iter().copied()
                    .filter(|&idx| schedule.served & (1 << idx) == 0);
                for (slot, idx) in order[schedule.len..req_cnt].iter_mut().zip(rest) {
                    *slot = idx;
                }
                recommended = schedule.assignment;
            } else if prob.num_tankers == 1 && (2..=4).contains(&req_cnt) {
                // Exact single-tanker TSP-TW over all <= 24 request permutations (< 350ns):
                // accounts for each patrol's post-refuel suffix steps & mandatory fuel need so we
                // maximize full-route completions (`fin_t <= day_steps`), then served count, then min overflow!
                let mut suf_steps = [0i32; 4];
                let mut must_rf = [false; 4];
                for ri in 0..req_cnt {
                    let rq_i = &reqs[ri];
                    let aid_i = rq_i.orig_id;
                    let len_i = st.len[aid_i] as usize;
                    let mut ss = 0i32;
                    let mut sf_eco = 0i32;
                    let mut prev_c = rq_i.meet_cell;
                    if rq_i.requested_idx > rq_i.target_idx && rq_i.target_idx < len_i {
                        // Missing-leg intercept: include remaining legs from `target_idx`
                    }
                    for k_i in rq_i.target_idx..len_i {
                        let dst_i = prob.spot_cell[st.route[aid_i][k_i] as usize];
                        let d0 = prob.p_steps(0, prev_c, dst_i);
                        let f1 = prob.p_fuel(1, prev_c, dst_i);
                        ss = if d0 >= INF_DIST { 500 } else { ss.saturating_add(d0) };
                        sf_eco = if f1 >= INF_DIST { 500 } else { sf_eco.saturating_add(f1) };
                        prev_c = dst_i;
                    }
                    suf_steps[ri] = ss;
                    must_rf[ri] = rq_i.seg_len == 0
                        || rq_i.requested_idx > rq_i.target_idx
                        || sf_eco > rq_i.rem_fuel;
                }

                let mut best_perm = [0usize; 4];
                best_perm[..req_cnt].copy_from_slice(&order[..req_cnt]);
                let mut best_key = (i32::MIN, i32::MIN, i32::MIN, i32::MIN, i32::MIN);
                let mut perm = [0usize; 4];
                for i in 0..req_cnt {
                    perm[i] = i;
                }
                loop {
                    let mut cur_c = tk_cell[0];
                    let mut cur_t = tk_t[0];
                    let mut full_ok = 0i32;
                    let mut served = 0i32;
                    let mut tot_ov = 0i32;
                    let mut max_fin = 0i32;
                    let mut cost = 0i32;
                    for &ri in &perm[..req_cnt] {
                        let rq_i = &reqs[ri];
                        let d = prob.t_steps(cur_c, rq_i.meet_cell);
                        if d >= INF_DIST {
                            if must_rf[ri] {
                                tot_ov += 60;
                            }
                            continue;
                        }
                        let t_m = 1.max((cur_t + d).max(rq_i.patrol_arr_t));
                        if t_m <= prob.day_steps {
                            let wait = (t_m - rq_i.patrol_arr_t).max(0);
                            let fin_t = t_m.saturating_add(suf_steps[ri]);
                            if !must_rf[ri] && rq_i.seg_len > 0 && rq_i.rem_fuel >= 18 {
                                let max_tol = ((prob.day_steps - rq_i.patrol_arr_t) / 2).max(12);
                                if fin_t > prob.day_steps || wait > max_tol {
                                    continue;
                                }
                            }
                            served += 1;
                            if fin_t <= prob.day_steps {
                                full_ok += 1;
                            } else {
                                tot_ov += fin_t - prob.day_steps;
                            }
                            if fin_t > max_fin {
                                max_fin = fin_t;
                            }
                            cost += t_m + wait * 2;
                            cur_c = rq_i.meet_cell;
                            cur_t = t_m;
                        } else if must_rf[ri] {
                            tot_ov += (t_m - prob.day_steps) + suf_steps[ri];
                        }
                    }
                    let key = (full_ok, served, -tot_ov, -max_fin, -cost);
                    if key > best_key {
                        best_key = key;
                        best_perm[..req_cnt].copy_from_slice(&perm[..req_cnt]);
                    }
                    let mut i = req_cnt - 1;
                    while i > 0 && perm[i - 1] >= perm[i] {
                        i -= 1;
                    }
                    if i == 0 {
                        break;
                    }
                    let mut j = req_cnt - 1;
                    while perm[j] <= perm[i - 1] {
                        j -= 1;
                    }
                    perm.swap(i - 1, j);
                    perm[i..req_cnt].reverse();
                }
                order[..req_cnt].copy_from_slice(&best_perm[..req_cnt]);
            }

            for oi in 0..req_cnt {
                let idx = order[oi];
                if oi > 0 && prob.num_tankers == 1 {
                    // Re-time prefix Pareto modes against the Tanker's ACTUAL post-`oi-1` position & clock,
                    // allowing the 2nd patrol to save fuel/avoid roads (and reach `requested_idx` on eco/detour)!
                    let aid_re = reqs[idx].orig_id;
                    let ru_re = reqs[idx].requested_idx;
                    let sidx_re = p_idx[aid_re];
                    if ru_re > sidx_re {
                        let dst_last_re = prob.spot_cell[st.route[aid_re][ru_re - 1] as usize];
                        let d_tk_re = prob.t_steps(tk_cell[0], dst_last_re);
                        let tk_eta_re = if d_tk_re >= INF_DIST {
                            prob.day_steps + 1
                        } else {
                            tk_t[0].saturating_add(d_tk_re)
                        };
                        let mut modes_re = [0i8; MAX_SPOTS];
                        let (et_re, ef_re, rc_re) = run_pareto_chain(
                            prob,
                            ws,
                            p_cell[aid_re],
                            p_t[aid_re],
                            p_f[aid_re],
                            &st.route[aid_re][sidx_re..ru_re],
                            &mut modes_re,
                            true,
                            tk_eta_re,
                        );
                        let act_r_re = sidx_re + rc_re;
                        reqs[idx].target_idx = act_r_re;
                        reqs[idx].seg_len = rc_re;
                        reqs[idx].meet_cell = if rc_re == 0 {
                            p_cell[aid_re]
                        } else {
                            prob.spot_cell[st.route[aid_re][act_r_re - 1] as usize]
                        };
                        reqs[idx].patrol_arr_t = et_re;
                        reqs[idx].rem_fuel = if rc_re == 0 { p_f[aid_re] } else { ef_re };
                        if rc_re > 0 {
                            reqs[idx].seg_modes[..rc_re].copy_from_slice(&modes_re[..rc_re]);
                        }
                    }
                }
                let rq = &reqs[idx];
                let aid = rq.orig_id;
                let mut best_ti: Option<usize> = None;
                let mut best_mc = rq.meet_cell;
                let mut best_meet_t = INF_DIST;
                let mut best_score = INF_DIST;
                let mut best_slack = INF_DIST;
                let mut best_p_mode = 1usize;

                if rq.seg_len > 0 {
                    for ti in 0..prob.num_tankers {
                        let d = prob.t_steps(tk_cell[ti], rq.meet_cell);
                        if d < INF_DIST {
                            let arr_tk = tk_t[ti] + d;
                            let t_meet = 1.max(arr_tk.max(rq.patrol_arr_t));
                            if t_meet <= prob.day_steps {
                                let rd_p = if !prob.is_last_day
                                    && prob.grid.is_road[rq.meet_cell as usize] != 0
                                    && arr_tk != rq.patrol_arr_t
                                {
                                    6
                                } else {
                                    0
                                };
                                let sc_val = t_meet * 8 + rd_p;
                                let slack = (arr_tk - rq.patrol_arr_t).abs();
                                if ti == recommended[idx]
                                    || sc_val < best_score
                                    || (sc_val == best_score && slack < best_slack)
                                {
                                    best_score = sc_val;
                                    best_meet_t = t_meet;
                                    best_slack = slack;
                                    best_mc = rq.meet_cell;
                                    best_ti = Some(ti);
                                    if ti == recommended[idx] {
                                        break;
                                    }
                                }
                            }
                        }
                    }

                } else if rq.requested_idx == rq.target_idx
                    || (wave == 0 && p_f[aid] < prob.today_refuel_line)
                {
                    let first_spot_cell = if p_idx[aid] < st.len[aid] as usize {
                        prob.spot_cell[st.route[aid][p_idx[aid]] as usize]
                    } else {
                        -1
                    };
                    let hyper_road_save = !prob.is_last_day
                        && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
                        && prob.horizon_min_steps <= 76
                        && prob.day_steps >= 72;
                    let p_modes: &[usize] = if hyper_road_save { &[1] } else { &[0, 1] };
                    let mut cand_cells = [0i32; 2 + MAX_SPOTS + 16 + 24];
                    for ti in 0..prob.num_tankers {
                        let mut cc = 0usize;
                        cand_cells[cc] = p_cell[aid];
                        cc += 1;
                        cand_cells[cc] = tk_cell[ti];
                        cc += 1;
                        // Trace actual shortest path cells between Tanker and Patrol for exact halfway intercept!
                        let mut cur_mid = tk_cell[ti];
                        let mut traced = 0usize;
                        while cur_mid != p_cell[aid] && traced < 24 {
                            let d_m = prob.t_dir(cur_mid, p_cell[aid]);
                            if d_m < 0 {
                                break;
                            }
                            let nxt_m = prob.grid.neigh[cur_mid as usize][d_m as usize];
                            if nxt_m < 0 || nxt_m == p_cell[aid] {
                                break;
                            }
                            cand_cells[cc] = nxt_m;
                            cc += 1;
                            cur_mid = nxt_m;
                            traced += 1;
                        }
                        for s in 0..prob.num_spots {
                            cand_cells[cc] = prob.spot_cell[s];
                            cc += 1;
                        }
                        for rci in 0..prob.relay_cnt {
                            cand_cells[cc] = prob.relay_cells[rci];
                            cc += 1;
                        }
                        for ci in 0..cc {
                            let mc = cand_cells[ci];
                            let ts = prob.t_steps(tk_cell[ti], mc);
                            if ts >= INF_DIST {
                                continue;
                            }
                            let arr_tk = tk_t[ti] + ts;
                            let mut next_d = if first_spot_cell >= 0 {
                                prob.p_steps(0, mc, first_spot_cell)
                            } else {
                                0
                            };
                            if next_d >= INF_DIST {
                                next_d = 500;
                            }
                            let rd_pen = if !prob.is_last_day && prob.grid.is_road[mc as usize] != 0 {
                                12
                            } else {
                                0
                            };
                            for &pm in p_modes {
                                if prob.p_fuel(pm, p_cell[aid], mc) > p_f[aid] {
                                    continue;
                                }
                                let ps = prob.p_steps(pm, p_cell[aid], mc);
                                if ps >= INF_DIST {
                                    continue;
                                }
                                let arr_p = p_t[aid] + ps;
                                let t_meet = 1.max(arr_p.max(arr_tk));
                                if t_meet > prob.day_steps {
                                    continue;
                                }
                                let score = t_meet * 4 + next_d + rd_pen;
                                let slack = (arr_tk - arr_p).abs();
                                if score < best_score
                                    || (score == best_score
                                        && (t_meet < best_meet_t
                                            || (t_meet == best_meet_t && slack < best_slack)))
                                {
                                    best_score = score;
                                    best_meet_t = t_meet;
                                    best_slack = slack;
                                    best_mc = mc;
                                    best_ti = Some(ti);
                                    best_p_mode = pm;
                                }
                            }
                        }
                    }
                }

                let start_idx = p_idx[aid];
                let missing_leg = rq.requested_idx > rq.target_idx;
                let route = &st.route[aid][start_idx..rq.requested_idx];
                let find_meeting = |extra_mode, limit| find_patrol_intercept(
                    prob, rq, route, p_cell[aid], p_t[aid], p_f[aid],
                    &tk_cell[..prob.num_tankers], &tk_t[..prob.num_tankers], extra_mode, limit,
                );
                let mut intercept = None;
                if missing_leg {
                    let mut limit = INF_DIST;
                    for mode in [0, 1, 2] {
                        if let Some(candidate) = find_meeting(Some(mode), limit) {
                            limit = candidate.score;
                            intercept = Some(candidate);
                        }
                    }
                }
                if intercept.is_none() && rq.seg_len > 0
                    && (best_ti.is_none() || best_meet_t > rq.patrol_arr_t)
                {
                    intercept = find_meeting(None, best_score);
                }
                if let Some(m) = intercept {
                    best_ti = Some(m.tanker);
                    best_mc = m.cell;
                    best_meet_t = m.time;
                }

                // Only skip a long-wait refuel if the patrol ALREADY has enough fuel (`suf_f_eco <= rq.rem_fuel`)
                // to finish 100% of its remaining spots without refueling! Never cancel a mandatory refuel!
                if rq.seg_len > 0 && best_ti.is_some() && rq.rem_fuel >= 18 && !missing_leg {
                    let max_tol_wait = ((prob.day_steps - rq.patrol_arr_t) / 2).max(12);
                    if best_meet_t - rq.patrol_arr_t > max_tol_wait {
                        let len_s = st.len[aid] as usize;
                        let mut suf_f_eco = 0i32;
                        let mut suf_s_fast = 0i32;
                        let mut prev_s = rq.meet_cell;
                        for k_s in rq.target_idx..len_s {
                            let dst_s = prob.spot_cell[st.route[aid][k_s] as usize];
                            let f1 = prob.p_fuel(1, prev_s, dst_s);
                            let s0 = prob.p_steps(0, prev_s, dst_s);
                            suf_f_eco = if f1 >= INF_DIST { 500 } else { suf_f_eco.saturating_add(f1) };
                            suf_s_fast = if s0 >= INF_DIST { 500 } else { suf_s_fast.saturating_add(s0) };
                            prev_s = dst_s;
                        }
                        if suf_f_eco <= rq.rem_fuel
                            && (best_meet_t.saturating_add(suf_s_fast) > prob.day_steps
                                || best_meet_t - rq.patrol_arr_t > max_tol_wait + 6)
                        {
                            best_ti = None;
                        }
                    }
                }

                if let Some(ti) = best_ti {
                    let cur_tk = tk_cell[ti];
                    let mut ct_tk = tk_t[ti];
                    let reached_tk = append_tanker_moves_until(
                        prob,
                        cur_tk,
                        best_mc,
                        best_meet_t,
                        &mut ct_tk,
                        &mut ws.tk_kind[ti],
                        &mut ws.tk_val[ti],
                        &mut tk_cnt[ti],
                        ACT_SAFE_CAP,
                    );
                    if reached_tk == best_mc && ct_tk < best_meet_t && tk_cnt[ti] < ACT_SAFE_CAP {
                        ws.tk_kind[ti][tk_cnt[ti]] = 1;
                        ws.tk_val[ti][tk_cnt[ti]] = best_meet_t - ct_tk;
                        tk_cnt[ti] += 1;
                        ct_tk = best_meet_t;
                    }
                    tk_cell[ti] = reached_tk;
                    tk_t[ti] = ct_tk;
                    let tanker_met = reached_tk == best_mc && ct_tk == best_meet_t;

                    let mut cur = p_cell[aid];
                    let mut ct = p_t[aid];
                    let mut cf = p_f[aid];
                    let mut reached = 0usize;
                    let mut met_mid_leg = false;
                    let extra_mode = intercept.and_then(|m| m.extra_mode);
                    let legs = rq.seg_len + usize::from(extra_mode.is_some());
                    if legs == 0 {
                        if best_mc != cur {
                            cur = append_patrol_moves_tracked(
                                prob,
                                aid,
                                cur,
                                best_mc,
                                best_p_mode,
                                &mut ct,
                                &mut cf,
                                &mut ws.p_kind[aid],
                                &mut ws.p_val[aid],
                                &mut p_cnt[aid],
                                ACT_SAFE_CAP,
                                &mut rem_stock,
                                &mut agent_vis,
                                &mut cov_chains,
                            );
                        }
                    } else {
                        for i in 0..legs {
                            let dst = prob.spot_cell[st.route[aid][start_idx + i] as usize];
                            let mode = if i < rq.seg_len { rq.seg_modes[i] as usize } else { extra_mode.unwrap() };
                            cur = append_patrol_moves_with_meeting(
                                prob,
                                aid,
                                cur,
                                dst,
                                mode,
                                &mut ct,
                                &mut cf,
                                &mut ws.p_kind[aid],
                                &mut ws.p_val[aid],
                                &mut p_cnt[aid],
                                ACT_SAFE_CAP,
                                &mut rem_stock,
                                &mut agent_vis,
                                &mut cov_chains,
                                (intercept.is_some() && tanker_met).then_some((best_mc, best_meet_t)),
                                &mut met_mid_leg,
                            );
                            if cur != dst {
                                break;
                            }
                            reached += 1;
                        }
                    }
                    if intercept.is_none()
                        && tanker_met
                        && cur == best_mc
                        && ct < best_meet_t
                        && best_meet_t <= prob.day_steps
                        && p_cnt[aid] < ACT_SAFE_CAP
                    {
                        if p_cnt[aid] == 0 && ct == 0 {
                            record_spot_visit(
                                prob,
                                cur,
                                aid,
                                &mut rem_stock,
                                &mut agent_vis,
                                &mut cov_chains,
                            );
                        }
                        ws.p_kind[aid][p_cnt[aid]] = 1;
                        ws.p_val[aid][p_cnt[aid]] = best_meet_t - ct;
                        p_cnt[aid] += 1;
                        ct = best_meet_t;
                    }
                    p_cell[aid] = cur;
                    p_t[aid] = ct;
                    p_idx[aid] = start_idx + reached;
                    let met_at_endpoint = intercept.is_none() && tanker_met
                        && cur == best_mc && ct == best_meet_t;
                    p_f[aid] = if met_at_endpoint { prob.fuel_limit } else { cf };
                    if met_at_endpoint || met_mid_leg {
                        metrics.actual_refuel[aid][wave] = p_idx[aid] as i16;
                        if wave == 0 {
                            wave0_ok[aid] = true;
                        }
                    }
                }
            }
        }
    }

    // Stage 3: Emit remaining patrol suffix routes
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let start_idx = p_idx[aid];
        let len = st.len[aid] as usize;
        if start_idx < len {
            let mut cur = p_cell[aid];
            let mut ct = p_t[aid];
            let mut cf = p_f[aid];
            let mut modes = [0i8; MAX_SPOTS];
            let (_et, _ef, reached) = run_pareto_chain(
                prob,
                ws,
                cur,
                ct,
                cf,
                &st.route[aid][start_idx..len],
                &mut modes,
                false,
                0,
            );
            for i in 0..reached {
                let dst = prob.spot_cell[st.route[aid][start_idx + i] as usize];
                cur = append_patrol_moves_tracked(
                    prob,
                    aid,
                    cur,
                    dst,
                    modes[i] as usize,
                    &mut ct,
                    &mut cf,
                    &mut ws.p_kind[aid],
                    &mut ws.p_val[aid],
                    &mut p_cnt[aid],
                    ACT_SAFE_CAP,
                    &mut rem_stock,
                    &mut agent_vis,
                    &mut cov_chains,
                );
            }
            p_cell[aid] = cur;
            p_t[aid] = ct;
            p_f[aid] = cf;
            metrics.reached_len[aid] = (start_idx + reached) as u8;
        } else {
            metrics.reached_len[aid] = start_idx as u8;
        }
    }

    // Account for standing t=1 spot collection for any patrol that hasn't moved yet
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        if p_cnt[aid] == 0 && prob.day_steps >= 1 {
            record_spot_visit(
                prob,
                p_cell[aid],
                aid,
                &mut rem_stock,
                &mut agent_vis,
                &mut cov_chains,
            );
        }
    }

    // Stage 4: In-Loop EOD Tail Udon Scavenger + Overnight Spot Parking + Multi-Patrol Sequential EOD Sweep
    if ws.archive_tail_visits {
        metrics.tail_start = p_t;
    }
    if prob.is_last_day {
        for _round in 0..16 {
            let mut any_ext = false;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let cur = p_cell[aid];
                let mut ct = p_t[aid];
                let mut cf = p_f[aid];
                let rem = prob.day_steps - ct;
                if rem < 1 || cf < 1 || p_cnt[aid] >= ACT_SAFE_CAP - 8 {
                    continue;
                }
                let mut best_s: Option<(usize, usize)> = None;
                let mut best_key = (i32::MIN, i32::MIN, i32::MIN, i32::MIN);
                for s in 0..prob.num_spots {
                    if rem_stock[s] <= 0 || agent_vis[aid].get(s as i32) {
                        continue;
                    }
                    let dst = prob.spot_cell[s];
                    if dst == cur {
                        continue;
                    }
                    let ch = prob.spot_chain[s];
                    let new_daily = if !cov_chains.get(ch) { 1 } else { 0 };
                    let new_match = if new_daily == 1 && !prob.match_chain_mask.get(ch) { 1 } else { 0 };
                    for &mm in &[0usize, 2usize, 1usize] {
                        let ds = prob.p_steps(mm, cur, dst);
                        let df = prob.p_fuel(mm, cur, dst);
                        if ds <= rem && df <= cf && ds < INF_DIST {
                            let key = (new_match, new_daily, -ds, -df);
                            if key > best_key {
                                best_key = key;
                                best_s = Some((s, mm));
                            }
                        }
                    }
                }
                if let Some((bs, bm)) = best_s {
                    let dst = prob.spot_cell[bs];
                    let reached_c = append_patrol_moves_tracked(
                        prob,
                        aid,
                        cur,
                        dst,
                        bm,
                        &mut ct,
                        &mut cf,
                        &mut ws.p_kind[aid],
                        &mut ws.p_val[aid],
                        &mut p_cnt[aid],
                        ACT_SAFE_CAP,
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    if reached_c != cur {
                        p_cell[aid] = reached_c;
                        p_t[aid] = ct;
                        p_f[aid] = cf;
                        any_ext = true;
                    }
                }
            }
            if !any_ext {
                break;
            }
        }
    } else {
        let mut chain_park_cnt = [0i32; MAX_CHAINS];
        for pi in 0..prob.num_patrols {
            let sp = prob.cell_spot[p_cell[prob.patrol_ids[pi]] as usize];
            if sp >= 0 {
                let ch = prob.spot_chain[sp as usize] as usize;
                if ch < MAX_CHAINS {
                    chain_park_cnt[ch] += 1;
                }
            }
        }

        let tight_horizon = prob.fuel_limit < 85;
        let udon_scav_w = if tight_horizon {
            22_000i64
        } else if prob.fragile_roads {
            if prob.next_day_steps <= 75 { 38_000i64 } else { 62_000i64 }
        } else {
            85_000i64
        };
        let scav_modes: &[usize] = if prob.eve_of_bottleneck || prob.fragile_roads {
            &[3usize, 1usize]
        } else {
            &[0usize, 2usize, 3usize, 1usize]
        };

        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let cur = p_cell[aid];
            let mut ct = p_t[aid];
            let mut cf = p_f[aid];
            let rem = prob.day_steps - ct;
            let cur_sp = prob.cell_spot[cur as usize];
            let cur_ch = if cur_sp >= 0 { prob.spot_chain[cur_sp as usize] } else { -1 };
            let cur_is_unique_park = cur_ch >= 0
                && (cur_ch as usize) < MAX_CHAINS
                && chain_park_cnt[cur_ch as usize] == 1;
            let lock_ep = ws.preserve_route_endpoints
                && cur_sp >= 0
                && prob.grid.is_road[cur as usize] == 0;
            let mut moved_to_spot = false;

            if !lock_ep && cur_is_unique_park && rem >= 3 && cf >= 3 && p_cnt[aid] < ACT_SAFE_CAP - 16 {
                let mut cur_tk_reach = false;
                for ti in 0..prob.num_tankers {
                    if prob.t_steps(tk_cell[ti], cur) <= (prob.day_steps - tk_t[ti]) {
                        cur_tk_reach = true;
                        break;
                    }
                }
                let mut best_opt: Option<(bool, usize, usize, usize)> = None;
                let mut best_gain = 0i64;

                let scan_k = prob.num_spots.min(14);
                for rk in 0..scan_k {
                    let s1 = prob.near_spot(cur, rk);
                    if rem_stock[s1] <= 0 || agent_vis[aid].get(s1 as i32) {
                        continue;
                    }
                    let dst1 = prob.spot_cell[s1];
                    if dst1 == cur {
                        continue;
                    }
                    let ch1 = prob.spot_chain[s1];
                    let ch1_u = ch1 as usize;
                    let is_new_daily = !cov_chains.get(ch1);
                    let hyper_jam_eve_scav =
                        prob.eve_of_bottleneck && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5);
                    if hyper_jam_eve_scav && !is_new_daily {
                        continue;
                    }
                    if (prob.fragile_roads || tight_horizon) && !is_new_daily && !cur_tk_reach {
                        continue;
                    }
                    if prob.eve_of_bottleneck && !is_new_daily && prob.grid.is_road[dst1 as usize] != 0 {
                        continue;
                    }
                    let preserves_unique =
                        (ch1 == cur_ch) || (ch1_u < MAX_CHAINS && chain_park_cnt[ch1_u] == 0);

                    if preserves_unique {
                        let mut dst1_tk_reach = false;
                        for ti in 0..prob.num_tankers {
                            if prob.t_steps(tk_cell[ti], dst1) <= (prob.day_steps - tk_t[ti]) {
                                dst1_tk_reach = true;
                                break;
                            }
                        }
                        if tight_horizon && !is_new_daily && !dst1_tk_reach {
                            continue;
                        }
                        let mode_cand: &[usize] = if is_new_daily {
                            &[3usize, 1, 2, 0]
                        } else {
                            scav_modes
                        };
                        let new_ch_floor = 6.max(prob.starve_fuel_line - 3);
                        for &mm in mode_cand {
                            let ds = prob.p_steps(mm, cur, dst1);
                            let df = prob.p_fuel(mm, cur, dst1);
                            if ds <= rem
                                && (cf - df) >= 2
                                && ((cf - df) >= prob.danger_fuel_line
                                    || (is_new_daily && (cf - df) >= new_ch_floor)
                                    || (df <= 4 && (cf - df) >= 10)
                                    || dst1_tk_reach)
                            {
                                let ch_b = if is_new_daily { 16_000_000i64 } else { 0 };
                                let f_pen = if dst1_tk_reach {
                                    df as i64 * 600
                                } else {
                                    df as i64 * 4_500
                                };
                                let g = ch_b + udon_scav_w - f_pen - (ds as i64) * 30;
                                if g > best_gain {
                                    best_gain = g;
                                    best_opt = Some((false, s1, mm, 0));
                                }
                            }
                        }
                    } else if !prob.eve_of_bottleneck
                        && (!prob.fragile_roads || is_new_daily)
                        && (!tight_horizon || is_new_daily || cur_tk_reach)
                        && rem >= 4
                    {
                        let loop_modes: &[usize] =
                            if prob.fragile_roads { &[3usize, 1usize] } else { &[0usize, 2usize, 1usize] };
                        for &mm in loop_modes {
                            let ds1 = prob.p_steps(mm, cur, dst1);
                            let df1 = prob.p_fuel(mm, cur, dst1);
                            let ds2 = prob.p_steps(mm, dst1, cur);
                            let df2 = prob.p_fuel(mm, dst1, cur);
                            if ds1 >= INF_DIST || ds2 >= INF_DIST {
                                continue;
                            }
                            let ds_tot = ds1 + ds2;
                            let df_tot = df1 + df2;
                            if ds_tot <= rem
                                && (cf - df_tot) >= 2
                                && (((cf - df_tot) >= prob.danger_fuel_line && df_tot <= 8)
                                    || cur_tk_reach)
                            {
                                let ch_b = if is_new_daily { 16_000_000i64 } else { 0 };
                                let f_pen = if cur_tk_reach {
                                    df_tot as i64 * 700
                                } else {
                                    df_tot as i64 * 5_500
                                };
                                let g = ch_b + udon_scav_w - f_pen - (ds_tot as i64) * 30;
                                if g > best_gain {
                                    best_gain = g;
                                    best_opt = Some((true, s1, mm, mm));
                                }
                            }
                        }
                    }
                }

                if let Some((is_loop, s1, m1, m2)) = best_opt {
                    let dst1 = prob.spot_cell[s1];
                    let rc1 = append_patrol_moves_tracked(
                        prob,
                        aid,
                        cur,
                        dst1,
                        m1,
                        &mut ct,
                        &mut cf,
                        &mut ws.p_kind[aid],
                        &mut ws.p_val[aid],
                        &mut p_cnt[aid],
                        ACT_SAFE_CAP,
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    let final_c = if is_loop && rc1 == dst1 {
                        append_patrol_moves_tracked(
                            prob,
                            aid,
                            rc1,
                            cur,
                            m2,
                            &mut ct,
                            &mut cf,
                            &mut ws.p_kind[aid],
                            &mut ws.p_val[aid],
                            &mut p_cnt[aid],
                            ACT_SAFE_CAP,
                            &mut rem_stock,
                            &mut agent_vis,
                            &mut cov_chains,
                        )
                    } else {
                        rc1
                    };
                    if cur_ch >= 0 && (cur_ch as usize) < MAX_CHAINS {
                        chain_park_cnt[cur_ch as usize] -= 1;
                    }
                    let end_sp = prob.cell_spot[final_c as usize];
                    if end_sp >= 0 {
                        let ech = prob.spot_chain[end_sp as usize] as usize;
                        if ech < MAX_CHAINS {
                            chain_park_cnt[ech] += 1;
                        }
                    }
                    p_cell[aid] = final_c;
                    p_t[aid] = ct;
                    p_f[aid] = cf;
                    moved_to_spot = true;
                }
            } else if !lock_ep && !cur_is_unique_park && rem >= 2 && cf >= 2 && p_cnt[aid] < ACT_SAFE_CAP - 8 {
                let mut best_s: Option<usize> = None;
                let mut best_m = 1usize;
                let mut best_val = i64::MIN;
                for s in 0..prob.num_spots {
                    let ch_i = prob.spot_chain[s];
                    let ch_u = ch_i as usize;
                    let unparked_ch = ch_u < MAX_CHAINS && chain_park_cnt[ch_u] == 0;
                    let has_udon = rem_stock[s] > 0 && !agent_vis[aid].get(s as i32);
                    if !unparked_ch && !has_udon {
                        continue;
                    }
                    let dst = prob.spot_cell[s];
                    if dst == cur {
                        continue;
                    }
                    if prob.eve_of_bottleneck
                        && prob.grid.is_road[dst as usize] != 0
                        && cov_chains.get(ch_i)
                    {
                        continue;
                    }
                    let mut tanker_reachable = false;
                    for ti in 0..prob.num_tankers {
                        if prob.t_steps(tk_cell[ti], dst) <= (prob.day_steps - tk_t[ti]) {
                            tanker_reachable = true;
                            break;
                        }
                    }
                    if prob.fragile_roads
                        && !unparked_ch
                        && cov_chains.get(ch_i)
                        && (prob.next_day_steps <= 75
                            || prob.grid.is_road[dst as usize] != 0
                            || !tanker_reachable)
                    {
                        continue;
                    }
                    let is_new_daily_2 = has_udon && !cov_chains.get(ch_i);
                    let mode_cand_2: &[usize] = if is_new_daily_2 {
                        &[3usize, 1, 2, 0]
                    } else {
                        scav_modes
                    };
                    let new_ch_floor_2 = 6.max(prob.starve_fuel_line - 3);
                    for &mm in mode_cand_2 {
                        let ds = prob.p_steps(mm, cur, dst);
                        let df = prob.p_fuel(mm, cur, dst);
                        if tight_horizon && !unparked_ch && cov_chains.get(ch_i) && !tanker_reachable {
                            continue;
                        }
                        if ds <= rem
                            && (cf - df) >= 2
                            && ((cf - df) >= prob.danger_fuel_line
                                || (is_new_daily_2 && (cf - df) >= new_ch_floor_2)
                                || (df <= 2 && (cf - df) >= 8)
                                || tanker_reachable)
                        {
                            let mut val = 0i64;
                            if has_udon {
                                val += udon_scav_w;
                                if !cov_chains.get(ch_i) {
                                    val += 16_000_000;
                                }
                            }
                            if unparked_ch {
                                val += 145_000;
                                if !prob.match_chain_mask.get(ch_i) && !cov_chains.get(ch_i) {
                                    val += 220_000;
                                }
                            }
                            let f_pen = if tanker_reachable {
                                df as i64 * 600
                            } else {
                                df as i64 * 4_500
                            };
                            val -= f_pen + (ds as i64) * 40;
                            if val > best_val && val > 0 {
                                best_val = val;
                                best_s = Some(s);
                                best_m = mm;
                            }
                        }
                    }
                }
                if let Some(bs) = best_s {
                    if cur_sp >= 0 {
                        let old_ch = prob.spot_chain[cur_sp as usize] as usize;
                        if old_ch < MAX_CHAINS {
                            chain_park_cnt[old_ch] -= 1;
                        }
                    }
                    let dst = prob.spot_cell[bs];
                    let rc_c = append_patrol_moves_tracked(
                        prob,
                        aid,
                        cur,
                        dst,
                        best_m,
                        &mut ct,
                        &mut cf,
                        &mut ws.p_kind[aid],
                        &mut ws.p_val[aid],
                        &mut p_cnt[aid],
                        ACT_SAFE_CAP,
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    p_cell[aid] = rc_c;
                    p_t[aid] = ct;
                    p_f[aid] = cf;
                    let end_sp = prob.cell_spot[rc_c as usize];
                    if end_sp >= 0 {
                        let new_ch = prob.spot_chain[end_sp as usize] as usize;
                        if new_ch < MAX_CHAINS {
                            chain_park_cnt[new_ch] += 1;
                        }
                    }
                    moved_to_spot = true;
                }
            }

            let cur_after = p_cell[aid];
            let rem_after = prob.day_steps - p_t[aid];
            if (!moved_to_spot || prob.grid.is_road[cur_after as usize] != 0)
                && prob.grid.is_road[cur_after as usize] != 0
                && rem_after >= prob.grid.step_cost[cur_after as usize] as i32
                && p_f[aid] >= prob.grid.fuel_cost[cur_after as usize] as i32
                && p_cnt[aid] < ACT_SAFE_CAP
            {
                for d in 0..6 {
                    let nb = prob.grid.neigh[cur_after as usize][d];
                    if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                        let sc = prob.grid.step_cost[cur_after as usize] as i32;
                        let fc = prob.grid.fuel_cost[cur_after as usize] as i32;
                        if p_cnt[aid] == 0 && p_t[aid] == 0 && sc >= 2 {
                            record_spot_visit(
                                prob,
                                cur_after,
                                aid,
                                &mut rem_stock,
                                &mut agent_vis,
                                &mut cov_chains,
                            );
                        }
                        ws.p_kind[aid][p_cnt[aid]] = 0;
                        ws.p_val[aid][p_cnt[aid]] = d as i32;
                        p_cnt[aid] += 1;
                        p_t[aid] += sc;
                        p_f[aid] -= fc;
                        p_cell[aid] = nb;
                        record_spot_visit(
                            prob,
                            nb,
                            aid,
                            &mut rem_stock,
                            &mut agent_vis,
                            &mut cov_chains,
                        );
                        break;
                    }
                }
            }
        }

        // Exact Multi-Patrol Sequential EOD Sweep + Pre-Sweep Starvation Halfway Rescue per Tanker
        let mut eod_refueled = [false; MAX_AGENTS];
        for ti in 0..prob.num_tankers {
            let mut tc = tk_cell[ti];
            let mut tt = tk_t[ti];
            if tt >= prob.day_steps {
                continue;
            }

            // Priority Pre-Sweep Halfway Rescue for any danger-zone patrol unreachable at its parked cell
            {
                let rem_tk0 = prob.day_steps - tt;
                let mut pre_hw: Option<(usize, i32, usize)> = None;
                let mut pre_hw_gain = 0i64;
                let mut hw_cands = [0i32; MAX_SPOTS + 16];
                let mut hw_cc = 0usize;
                for s in 0..prob.num_spots {
                    hw_cands[hw_cc] = prob.spot_cell[s];
                    hw_cc += 1;
                }
                for rci in 0..prob.relay_cnt {
                    hw_cands[hw_cc] = prob.relay_cells[rci];
                    hw_cc += 1;
                }
                let hw_hungry_line = if prob.matheuristic_mode
                    && prob.current_day >= 2
                    && prob.num_tankers == 1
                    && !prob.is_last_day
                    && prob.next_day_steps <= 70
                {
                    (prob.danger_fuel_line + 14).min(44)
                } else {
                    prob.danger_fuel_line
                };
                for pi in 0..prob.num_patrols {
                    let aid = prob.patrol_ids[pi];
                    if eod_refueled[aid] || p_f[aid] >= hw_hungry_line {
                        continue;
                    }
                    let d_direct = prob.t_steps(tc, p_cell[aid]);
                    if d_direct < INF_DIST && tt + d_direct <= prob.day_steps {
                        continue;
                    }
                    let rem_p = prob.day_steps - p_t[aid];
                    if rem_p <= 0 || p_cnt[aid] >= ACT_SAFE_CAP - 8 {
                        continue;
                    }
                    for ci in 0..hw_cc {
                        let mc = hw_cands[ci];
                        if prob.grid.is_road[mc as usize] != 0 {
                            continue;
                        }
                        let dt = prob.t_steps(tc, mc);
                        if dt > rem_tk0 {
                            continue;
                        }
                        if prob.matheuristic_mode
                            && prob.num_tankers == 1
                            && !prob.is_last_day
                            && prob.next_day_steps <= 70
                            && prob.grid.w >= 24
                            && p_f[aid] >= 12
                            && prob.tanker_hub_cell >= 0
                        {
                            let d_hub = hex_cell_dist(prob.grid.w, mc, prob.tanker_hub_cell);
                            let req_ret = (d_hub - (prob.grid.w * 2) / 5).max(0) * 2;
                            if tt + dt + req_ret > prob.day_steps {
                                continue;
                            }
                        }
                        for &pm in &[1usize, 3, 0] {
                            let dp = prob.p_steps(pm, p_cell[aid], mc);
                            if dp < 0 || dp > rem_p {
                                continue;
                            }
                            let df_p = prob.p_fuel(pm, p_cell[aid], mc);
                            if df_p > p_f[aid] {
                                continue;
                            }
                            let spot_b = if prob.cell_spot[mc as usize] >= 0 { 15_000 } else { 0 };
                            let starve_b = if p_f[aid] < prob.starve_fuel_line { 120_000 } else { 0 };
                            let gain = (prob.fuel_limit - p_f[aid]) as i64 * 1_800
                                + spot_b
                                + starve_b
                                - (dt as i64) * 20
                                - (dp as i64) * 20
                                - (if pm == 0 { 150 } else { 0 });
                            if gain > pre_hw_gain {
                                pre_hw_gain = gain;
                                pre_hw = Some((aid, mc, pm));
                            }
                        }
                    }
                }
                if let Some((hw_aid, hw_mc, hw_pm)) = pre_hw {
                    let pc0 = p_cell[hw_aid];
                    let mut pt0 = p_t[hw_aid];
                    let mut pf0 = p_f[hw_aid];
                    let rc_p = append_patrol_moves_tracked(
                        prob,
                        hw_aid,
                        pc0,
                        hw_mc,
                        hw_pm,
                        &mut pt0,
                        &mut pf0,
                        &mut ws.p_kind[hw_aid],
                        &mut ws.p_val[hw_aid],
                        &mut p_cnt[hw_aid],
                        ACT_SAFE_CAP,
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    let est_meet = (pt0).max(tt + prob.t_steps(tc, hw_mc)).min(prob.day_steps);
                    let rc_tk = append_tanker_moves_until(
                        prob,
                        tc,
                        hw_mc,
                        est_meet,
                        &mut tt,
                        &mut ws.tk_kind[ti],
                        &mut ws.tk_val[ti],
                        &mut tk_cnt[ti],
                        ACT_SAFE_CAP,
                    );
                    p_cell[hw_aid] = rc_p;
                    p_t[hw_aid] = pt0;
                    p_f[hw_aid] = pf0;
                    tc = rc_tk;
                    if rc_p == hw_mc && rc_tk == hw_mc {
                        let t_meet = 1.max(pt0.max(tt));
                        if t_meet <= prob.day_steps {
                            if tt < t_meet && tk_cnt[ti] < ACT_SAFE_CAP {
                                ws.tk_kind[ti][tk_cnt[ti]] = 1;
                                ws.tk_val[ti][tk_cnt[ti]] = t_meet - tt;
                                tk_cnt[ti] += 1;
                                tt = t_meet;
                            }
                            p_f[hw_aid] = prob.fuel_limit;
                            eod_refueled[hw_aid] = true;
                        }
                    }
                }
            }

            let mut avail = [0usize; MAX_AGENTS];
            let mut avail_len = 0usize;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if !eod_refueled[aid] && (prob.fuel_limit - p_f[aid]) > 2 {
                    avail[avail_len] = aid;
                    avail_len += 1;
                }
            }

            let mut best_val = 0i64;
            let mut best_seq = [0usize; MAX_AGENTS];
            let mut best_len = 0usize;
            if tt < prob.day_steps && avail_len > 0 && avail_len <= 8 {
                let empty_seq = [0usize; MAX_AGENTS];
                dfs_eod_sweep(
                    prob,
                    tc,
                    tt,
                    &avail[..avail_len],
                    &p_cell,
                    &p_t,
                    &p_f,
                    0u8,
                    0i64,
                    &empty_seq,
                    0,
                    &mut best_val,
                    &mut best_seq,
                    &mut best_len,
                );
            }

            for k in 0..best_len {
                let aid = best_seq[k];
                if eod_refueled[aid] {
                    continue;
                }
                let target_c = p_cell[aid];
                let stop_t = p_t[aid];
                let earliest_m = stop_t.max(tt + prob.t_steps(tc, target_c)).min(prob.day_steps);
                let est_meet = if k + 1 == best_len {
                    if prob.matheuristic_mode
                        && prob.current_day >= 2
                        && prob.num_tankers == 1
                        && !prob.is_last_day
                        && prob.next_day_steps <= 72
                        && prob.tanker_hub_cell >= 0
                    {
                        let ret_s =
                            (hex_cell_dist(prob.grid.w, target_c, prob.tanker_hub_cell) - prob.grid.w / 5)
                                .max(0)
                                * 2;
                        (prob.day_steps - ret_s).max(earliest_m).min(prob.day_steps)
                    } else {
                        prob.day_steps
                    }
                } else {
                    earliest_m
                };
                let reached_tk = append_tanker_moves_until(
                    prob,
                    tc,
                    target_c,
                    est_meet,
                    &mut tt,
                    &mut ws.tk_kind[ti],
                    &mut ws.tk_val[ti],
                    &mut tk_cnt[ti],
                    ACT_SAFE_CAP,
                );
                tc = reached_tk;
                if tc == target_c {
                    let t_meet = 1.max(tt.max(stop_t));
                    if t_meet <= prob.day_steps {
                        if tt < t_meet && tk_cnt[ti] < ACT_SAFE_CAP {
                            ws.tk_kind[ti][tk_cnt[ti]] = 1;
                            ws.tk_val[ti][tk_cnt[ti]] = t_meet - tt;
                            tk_cnt[ti] += 1;
                            tt = t_meet;
                        }
                        for &aj in &avail[..avail_len] {
                            if !eod_refueled[aj] && p_cell[aj] == target_c && p_t[aj] <= t_meet {
                                eod_refueled[aj] = true;
                                p_f[aj] = prob.fuel_limit;
                            }
                        }
                    }
                }
            }

            // Halfway rendezvous fallback for any still-unrefueled danger-zone patrol
            let rem_tk = prob.day_steps - tt;
            if rem_tk > 0 {
                let mut best_hw: Option<(usize, i32, usize)> = None;
                let mut best_hw_gain = 0i64;
                let mut hw_cands = [0i32; MAX_SPOTS + 16];
                let mut hw_cc = 0usize;
                for s in 0..prob.num_spots {
                    hw_cands[hw_cc] = prob.spot_cell[s];
                    hw_cc += 1;
                }
                for rci in 0..prob.relay_cnt {
                    hw_cands[hw_cc] = prob.relay_cells[rci];
                    hw_cc += 1;
                }

                let hw_hungry_line = if prob.matheuristic_mode
                    && prob.current_day >= 2
                    && prob.num_tankers == 1
                    && !prob.is_last_day
                    && prob.next_day_steps <= 70
                {
                    (prob.danger_fuel_line + 14).min(44)
                } else {
                    prob.danger_fuel_line
                };
                for pi in 0..prob.num_patrols {
                    let aid = prob.patrol_ids[pi];
                    if eod_refueled[aid] || p_f[aid] >= hw_hungry_line {
                        continue;
                    }
                    if prob.fuel_limit - p_f[aid] <= 2 {
                        continue;
                    }
                    let rem_p = prob.day_steps - p_t[aid];
                    if rem_p <= 0 || p_cnt[aid] >= ACT_SAFE_CAP - 8 {
                        continue;
                    }
                    for ci in 0..hw_cc {
                        let mc = hw_cands[ci];
                        if prob.grid.is_road[mc as usize] != 0 {
                            continue;
                        }
                        let dt = prob.t_steps(tc, mc);
                        if dt > rem_tk {
                            continue;
                        }
                        if prob.matheuristic_mode
                            && prob.num_tankers == 1
                            && !prob.is_last_day
                            && prob.next_day_steps <= 70
                            && prob.grid.w >= 24
                            && p_f[aid] >= 12
                            && prob.tanker_hub_cell >= 0
                        {
                            let d_hub = hex_cell_dist(prob.grid.w, mc, prob.tanker_hub_cell);
                            let req_ret = (d_hub - (prob.grid.w * 2) / 5).max(0) * 2;
                            if tt + dt + req_ret > prob.day_steps {
                                continue;
                            }
                        }
                        for &pm in &[1usize, 3, 0] {
                            let dp = prob.p_steps(pm, p_cell[aid], mc);
                            if dp < 0 || dp > rem_p {
                                continue;
                            }
                            let df_p = prob.p_fuel(pm, p_cell[aid], mc);
                            if df_p > p_f[aid] {
                                continue;
                            }
                            let spot_b = if prob.cell_spot[mc as usize] >= 0 { 15_000 } else { 0 };
                            let gain = (prob.fuel_limit - p_f[aid]) as i64 * 300 + spot_b
                                - (dt as i64) * 10
                                - (dp as i64) * 10
                                - (if pm == 0 { 120 } else { 0 });
                            if gain > best_hw_gain {
                                best_hw_gain = gain;
                                best_hw = Some((aid, mc, pm));
                            }
                        }
                    }
                }

                if let Some((hw_aid, hw_mc, hw_pm)) = best_hw {
                    let pc0 = p_cell[hw_aid];
                    let mut pt0 = p_t[hw_aid];
                    let mut pf0 = p_f[hw_aid];
                    let rc_p = append_patrol_moves_tracked(
                        prob,
                        hw_aid,
                        pc0,
                        hw_mc,
                        hw_pm,
                        &mut pt0,
                        &mut pf0,
                        &mut ws.p_kind[hw_aid],
                        &mut ws.p_val[hw_aid],
                        &mut p_cnt[hw_aid],
                        ACT_SAFE_CAP,
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    let rc_tk = append_tanker_moves(
                        prob,
                        tc,
                        hw_mc,
                        &mut tt,
                        &mut ws.tk_kind[ti],
                        &mut ws.tk_val[ti],
                        &mut tk_cnt[ti],
                        ACT_SAFE_CAP,
                    );
                    p_cell[hw_aid] = rc_p;
                    p_t[hw_aid] = pt0;
                    p_f[hw_aid] = pf0;
                    tc = rc_tk;
                    if rc_p == hw_mc && rc_tk == hw_mc {
                        let t_meet = 1.max(pt0.max(tt));
                        if t_meet <= prob.day_steps {
                            if tt < t_meet && tk_cnt[ti] < ACT_SAFE_CAP {
                                ws.tk_kind[ti][tk_cnt[ti]] = 1;
                                ws.tk_val[ti][tk_cnt[ti]] = t_meet - tt;
                                tk_cnt[ti] += 1;
                                tt = t_meet;
                            }
                            p_f[hw_aid] = prob.fuel_limit;
                            eod_refueled[hw_aid] = true;
                        }
                    }
                }
            }

            // Stage idle/finished Tankers toward unrefueled hungry patrols (or hub) at EOD, then escape road
            if !prob.is_last_day && tt < prob.day_steps {
                let mut p_c_arr = [0i32; MAX_AGENTS];
                let mut p_f_arr = [0i32; MAX_AGENTS];
                for pi in 0..prob.num_patrols {
                    let paid = prob.patrol_ids[pi];
                    p_c_arr[pi] = p_cell[paid];
                    p_f_arr[pi] = p_f[paid];
                }
                let stg = pick_eod_tanker_stage_target(
                    prob,
                    tc,
                    &p_c_arr[..prob.num_patrols],
                    &p_f_arr[..prob.num_patrols],
                );
                if stg >= 0 && stg != tc {
                    let mut c_cur = tc;
                    let emerg_starve = prob.matheuristic_mode
                        && p_f_arr[..prob.num_patrols]
                            .iter()
                            .zip(p_c_arr[..prob.num_patrols].iter())
                            .any(|(&ef, &pc)| pc == stg && ef <= prob.starve_fuel_line.max(16));
                    let avoid_roads = !emerg_starve
                        && !prob.is_last_day
                        && (prob.fragile_roads || prob.eve_of_bottleneck);
                    while c_cur != stg && tk_cnt[ti] < ACT_SAFE_CAP {
                        let d = if prob.has_tanker_detour_paths()
                            && (avoid_roads || prob.p_steps(3, c_cur, stg) <= prob.t_steps(c_cur, stg))
                        {
                            prob.p_dir(3, c_cur, stg)
                        } else {
                            prob.t_dir(c_cur, stg)
                        };
                        if d < 0 {
                            break;
                        }
                        let cu = c_cur as usize;
                        let sc = prob.grid.step_cost[cu] as i32;
                        let nb = prob.grid.neigh[cu][d as usize];
                        if nb < 0 || tt + sc > prob.day_steps {
                            break;
                        }
                        if prob.grid.is_road[nb as usize] != 0 && tt + sc + 4 > prob.day_steps {
                            break;
                        }
                        ws.tk_kind[ti][tk_cnt[ti]] = 0;
                        ws.tk_val[ti][tk_cnt[ti]] = d as i32;
                        tk_cnt[ti] += 1;
                        tt += sc;
                        c_cur = nb;
                    }
                    tc = c_cur;
                }
            }

            let rem_end = prob.day_steps - tt;
            if prob.grid.is_road[tc as usize] != 0
                && rem_end >= prob.grid.step_cost[tc as usize] as i32
                && tk_cnt[ti] < ACT_SAFE_CAP
            {
                for d in 0..6 {
                    let nb = prob.grid.neigh[tc as usize][d];
                    if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                        let sc_tc = prob.grid.step_cost[tc as usize] as i32;
                        ws.tk_kind[ti][tk_cnt[ti]] = 0;
                        ws.tk_val[ti][tk_cnt[ti]] = d as i32;
                        tk_cnt[ti] += 1;
                        tc = nb;
                        tt += sc_tc;
                        break;
                    }
                }
            }
            tk_cell[ti] = tc;
            tk_t[ti] = tt;
        }
    }

    let mut cursor = 0usize;
    let max_cap = plan.kinds.len();
    for a in 0..prob.num_agents {
        plan.offsets[a] = cursor as i32;
        if prob.agent_type[a] == 0 {
            for i in 0..p_cnt[a] {
                if cursor + 1 >= max_cap {
                    break;
                }
                plan.kinds[cursor] = ws.p_kind[a][i];
                plan.vals[cursor] = ws.p_val[a][i];
                cursor += 1;
            }
            let rem = prob.day_steps - p_t[a];
            if rem > 0 && cursor < max_cap {
                plan.kinds[cursor] = 1;
                plan.vals[cursor] = rem;
                cursor += 1;
            }
        } else {
            let mut ti_match: Option<usize> = None;
            for ti in 0..prob.num_tankers {
                if prob.tanker_ids[ti] == a {
                    ti_match = Some(ti);
                    break;
                }
            }
            let mut cur_t = 0i32;
            if let Some(ti) = ti_match {
                for i in 0..tk_cnt[ti] {
                    if cursor + 1 >= max_cap {
                        break;
                    }
                    plan.kinds[cursor] = ws.tk_kind[ti][i];
                    plan.vals[cursor] = ws.tk_val[ti][i];
                    cursor += 1;
                }
                cur_t = tk_t[ti];
            }
            let rem = prob.day_steps - cur_t;
            if rem > 0 && cursor < max_cap {
                plan.kinds[cursor] = 1;
                plan.vals[cursor] = rem;
                cursor += 1;
            }
        }
    }
    plan.offsets[prob.num_agents] = cursor as i32;
    plan.total_len = cursor;

    let rescue_cnt = prob.rescue_priority_mask.popcount();
    let rescue_ub_bonus = if rescue_cnt > 0 {
        let ru = (12_000_000i64 / (rescue_cnt as i64)).clamp(2_500_000, 9_500_000);
        (rescue_cnt as i64) * ru
    } else {
        0
    };

    if ws.observe_optimistic {
        let udons: i64 = (0..prob.num_spots).map(|s| i64::from(prob.spot_stock[s] - rem_stock[s])).sum();
        let fuel: i64 = prob.patrol_ids[..prob.num_patrols].iter().map(|&a| i64::from(p_f[a])).sum();
        let base = i64::from(cov_chains.popcount_andnot(&prob.match_chain_mask)) * 600_000_000
            + i64::from(cov_chains.popcount()) * 16_000_000
            + rescue_ub_bonus;
        metrics.optimistic_probe = Some(base + if prob.is_last_day {
            udons * 100_000 + fuel
        } else {
            udons * 85_000 + fuel * 55_000 + (prob.num_patrols as i64) * 370_000
        });
    }
    if reject_floor_obj > i64::MIN / 4 {
        let udons: i64 = (0..prob.num_spots).map(|s| i64::from(prob.spot_stock[s] - rem_stock[s])).sum();
        let fuel_ub: i64 = if prob.num_tankers > 0 {
            (prob.num_patrols as i64) * (prob.fuel_limit as i64)
        } else {
            prob.patrol_ids[..prob.num_patrols].iter().map(|&a| i64::from(p_f[a])).sum()
        };
        let base = i64::from(cov_chains.popcount_andnot(&prob.match_chain_mask)) * 600_000_000
            + i64::from(cov_chains.popcount()) * 16_000_000
            + rescue_ub_bonus;
        let screen_ub = base + if prob.is_last_day {
            udons * 100_000 + fuel_ub
        } else {
            udons * 85_000
                + fuel_ub * 55_000
                + (prob.num_patrols as i64) * 370_000
                + (prob.fuel_limit as i64) * 14_000
        };
        if screen_ub < reject_floor_obj {
            metrics.valid = false;
            metrics.objective = screen_ub;
            return;
        }
    }

    let mut sim = SimEvalOut::default();
    simulate_internal_fast(
        &prob.grid,
        prob.day_steps,
        prob.fuel_limit,
        prob.num_spots,
        prob.num_agents,
        true,
        &prob.cell_spot,
        &prob.spot_chain,
        &prob.spot_stock,
        &prob.match_chain_mask,
        &prob.agent_type,
        &prob.agent_cell,
        &prob.agent_fuel,
        &prob.agent_daily_coll,
        &plan.offsets,
        &plan.kinds,
        &plan.vals,
        &mut ws.road_stays_cell,
        &mut ws.touched_roads,
        &mut ws.touched_road_cnt,
        &mut sim,
    );

    if sim.valid == 0 {
        metrics.valid = false;
        metrics.objective = i64::MIN / 2;
        return;
    }

    let mut end_fuel_sum = 0i32;
    let mut min_ef = prob.fuel_limit;
    let mut road_end_cnt = 0i32;
    let mut zero_fuel_pen = 0i32;
    let mut park_spots_cnt = 0i32;
    let mut park_chains = BitMask256::default();
    let mut park_new_chains = BitMask256::default();

    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let ef = sim.fuels[aid];
        end_fuel_sum += ef;
        if ef < min_ef {
            min_ef = ef;
        }
        if !prob.is_last_day {
            if prob.grid.is_road[sim.cells[aid] as usize] != 0 {
                road_end_cnt += 1;
            }
            let sp = prob.cell_spot[sim.cells[aid] as usize];
            if sp >= 0 && ef >= 1 {
                park_spots_cnt += 1;
                let ch = prob.spot_chain[sp as usize];
                park_chains.set(ch);
                if !prob.match_chain_mask.get(ch) && !sim.daily_chain_mask.get(ch) {
                    park_new_chains.set(ch);
                }
            }
            if ef <= 1 {
                zero_fuel_pen += 1;
            }
        }
    }
    if prob.num_patrols == 0 {
        min_ef = 0;
    }
    if !prob.is_last_day {
        for ti in 0..prob.num_tankers {
            if prob.grid.is_road[sim.cells[prob.tanker_ids[ti]] as usize] != 0 {
                road_end_cnt += 1;
            }
        }
    }

    let rescue_bonus = if rescue_cnt > 0 {
        let ru = (12_000_000i64 / (rescue_cnt as i64)).clamp(2_500_000, 9_500_000);
        let hits = ((sim.daily_chain_mask.w[0] & prob.rescue_priority_mask.w[0]).count_ones()
            + (sim.daily_chain_mask.w[1] & prob.rescue_priority_mask.w[1]).count_ones()
            + (sim.daily_chain_mask.w[2] & prob.rescue_priority_mask.w[2]).count_ones()
            + (sim.daily_chain_mask.w[3] & prob.rescue_priority_mask.w[3]).count_ones())
            as i64;
        hits * ru
    } else {
        0
    };

    if prob.is_last_day {
        let obj = (sim.new_match_chains as i64) * 600_000_000
            + (sim.daily_chains as i64) * 16_000_000
            + rescue_bonus
            + (sim.udons as i64) * 100_000
            + (end_fuel_sum as i64);
        metrics.valid = true;
        metrics.objective = obj;
        metrics.new_match_chains = sim.new_match_chains;
        metrics.daily_chains = sim.daily_chains;
        metrics.udons = sim.udons;
        metrics.park_bonus = 0;
        metrics.end_fuel_sum = end_fuel_sum;
        return;
    }

    let park_c = park_chains.popcount();
    let park_new_c = park_new_chains.popcount();
    let extra_same_chain = (park_spots_cnt - park_c).max(0);

    let tight_horizon = prob.fuel_limit < 85;
    let eff_players = (prob.players.max(1)) as f64;
    let hyper_jam_eve = prob.eve_of_bottleneck && (prob.jam_th * eff_players <= 2.5);
    let udon_w = if hyper_jam_eve {
        6_000i64
    } else if tight_horizon {
        22_000i64
    } else if prob.fragile_roads {
        if prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75 {
            18_000i64
        } else {
            82_000i64
        }
    } else {
        85_000i64
    };
    let mid_f_w = if tight_horizon {
        4_200i64
    } else if (hyper_jam_eve || prob.fragile_roads)
        && (prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75)
    {
        3_800i64
    } else {
        1_800i64
    };

    let stl = prob.starve_fuel_line as i64;
    let dl = prob.danger_fuel_line as i64;
    let sl = prob.safe_fuel_line as i64;
    let mut fuel_score = 0i64;
    let mut crit_fuel_cnt = 0i64;
    let mut p_end_cells = [0i32; MAX_AGENTS];
    let mut p_end_fuels = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let ef = sim.fuels[aid];
        p_end_cells[pi] = sim.cells[aid];
        p_end_fuels[pi] = ef;
        if ef < 6 {
            crit_fuel_cnt += 1;
        }
        let f = ef as i64;
        if f < stl {
            fuel_score += f * 55_000;
        } else if f < dl {
            fuel_score += stl * 55_000 + (f - stl) * 15_500;
        } else if f < sl {
            fuel_score += stl * 55_000 + (dl - stl) * 15_500 + (f - dl) * mid_f_w;
        } else {
            fuel_score += stl * 55_000 + (dl - stl) * 15_500 + (sl - dl) * mid_f_w + (f - sl) * 120;
        }
    }

    let mut newly_jammed = 0i64;
    let mut newly_busy = 0i64;
    for i in 0..ws.touched_road_cnt {
        let cid = ws.touched_roads[i] as usize;
        let cnt = ws.road_stays_cell[cid] as i32;
        if cnt > 0 {
            let prev_c = if prob.current_day >= 2 { prob.prev_road_stays[cid] } else { 0 };
            let flow_base = (prev_c as f64) / eff_players;
            let flow_after = ((prev_c + cnt) as f64) / eff_players;
            let self_flow = (cnt as f64) / eff_players;
            if flow_after >= prob.jam_th && flow_base < prob.jam_th {
                newly_jammed += 1;
            } else if flow_after >= prob.busy_th && flow_base < prob.busy_th {
                newly_busy += 1;
            } else if hyper_jam_eve {
                if self_flow >= prob.jam_th {
                    newly_jammed += 1;
                } else if self_flow >= prob.busy_th {
                    newly_busy += 1;
                }
            }
            if (hyper_jam_eve || (prob.fragile_roads && prob.horizon_min_steps <= 76))
                && self_flow >= prob.jam_th
            {
                newly_jammed += 1;
            }
        }
    }

    let (jam_unit, busy_unit, road_stay_unit) = if hyper_jam_eve {
        if prob.day_steps >= 76 {
            (420_000i64, 82_000i64, 1_050i64)
        } else {
            (180_000i64, 28_000i64, 450i64)
        }
    } else if prob.fragile_roads && (prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75) {
        (78_000i64, 18_000i64, 380i64)
    } else if prob.fragile_roads {
        (44_000i64, 2_200i64, 100i64)
    } else if prob.eve_of_bottleneck && prob.jam_th * eff_players >= 6.5 {
        (36_000i64, 2_200i64, 100i64)
    } else if prob.eve_of_bottleneck {
        (36_000i64, 7_500i64, 220i64)
    } else if prob.next_day_steps < 80 {
        (14_000i64, 2_200i64, 90i64)
    } else {
        (8_000i64, 1_100i64, 90i64)
    };
    let traffic_pen = newly_jammed * jam_unit
        + newly_busy * busy_unit
        + (sim.road_stays as i64) * road_stay_unit;
    let disp_pen = compute_eod_dispersion_pen(
        &prob.base_chain_dist,
        &prob.spot_cell[..prob.num_spots],
        &prob.spot_chain[..prob.num_spots],
        prob.num_spots,
        prob.grid.w,
        prob.grid.n,
        prob.num_chains,
        prob.current_day,
        prob.danger_fuel_line,
        prob.horizon_min_steps,
        prob.next_day_steps,
        &prob.match_chain_mask,
        &sim.daily_chain_mask,
        &p_end_cells[..prob.num_patrols],
        &p_end_fuels[..prob.num_patrols],
    );
    let mut tk_end_cells = [0i32; MAX_AGENTS];
    for ti in 0..prob.num_tankers {
        tk_end_cells[ti] = sim.cells[prob.tanker_ids[ti]];
    }
    let tk_patrol_pen = compute_tanker_patrol_eod_pen(
        prob.is_last_day,
        prob.grid.w,
        prob.current_day,
        prob.horizon_min_steps,
        prob.danger_fuel_line,
        &p_end_cells[..prob.num_patrols],
        &p_end_fuels[..prob.num_patrols],
        &tk_end_cells[..prob.num_tankers],
    );
    let stranded_dead = count_stranded_dead_patrols(
        prob.is_last_day,
        prob.grid.w,
        &p_end_cells[..prob.num_patrols],
        &p_end_fuels[..prob.num_patrols],
        &tk_end_cells[..prob.num_tankers],
    );
    let stranded_w = if prob.current_day >= 2 && prob.next_day_steps >= 92 {
        6_000_000i64
    } else if prob.current_day >= 2 && prob.next_day_steps > 0 && prob.next_day_steps <= 72 {
        38_000_000i64
    } else {
        19_000_000i64
    };

    let obj = (sim.new_match_chains as i64) * 600_000_000
        + (sim.daily_chains as i64) * 16_000_000
        + rescue_bonus
        + (park_new_c as i64) * 220_000
        + (park_c as i64) * 150_000
        + (extra_same_chain as i64) * 45_000
        + (sim.udons as i64) * udon_w
        + fuel_score
        + crate::polish::min_ef_bonus_capped(
            prob.is_last_day,
            prob.fuel_limit,
            prob.danger_fuel_line,
            prob.next_day_steps,
            min_ef,
        )
        - crit_fuel_cnt * 650_000
        - (zero_fuel_pen as i64) * 1_800_000
        - (road_end_cnt as i64) * 90_000
        - traffic_pen
        - disp_pen
        - tk_patrol_pen
        - stranded_dead * stranded_w;

    metrics.valid = true;
    metrics.objective = obj;
    metrics.new_match_chains = sim.new_match_chains;
    metrics.daily_chains = sim.daily_chains;
    metrics.udons = sim.udons;
    metrics.park_bonus = park_c;
    metrics.end_fuel_sum = end_fuel_sum;
}

fn rewrite_elite_tail(
    prob: &SolverProblem,
    st: &CandidateState,
    plan: &FlatPlan,
    metrics: &DecodedMetrics,
    ws: &mut DecodeWorkspace,
) -> Option<(CandidateState, FlatPlan, DecodedMetrics)> {
    let na = prob.num_agents;
    let ns = prob.num_spots;
    let tr = crate::sim::simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, ns, na, &prob.cell_spot[..prob.grid.n],
        &prob.spot_chain[..ns], &prob.spot_stock[..ns], &prob.agent_type[..na],
        &prob.agent_cell[..na], &prob.agent_fuel[..na], Some(&prob.agent_daily_coll[..na]), plan, true,
    );
    if !tr.valid {
        return None;
    }
    let mut proposed = st.clone();
    canonicalize_state(&mut proposed, metrics, prob);
    let mut changed = false;
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for t in metrics.tail_start[aid].max(0) as usize + 1..tr.trace_cells.len() {
            let cell = tr.trace_cells[t][aid];
            if cell == tr.trace_cells[t - 1][aid] {
                continue;
            }
            let len = proposed.len[aid] as usize;
            if len == u8::MAX as usize {
                break;
            }
            let spot = prob.cell_spot[cell as usize];
            if spot >= 0 && prob.spot_stock[spot as usize] > 0
                && !prob.agent_daily_coll[aid].get(spot)
                && !proposed.route[aid][..len].contains(&(spot as i16))
            {
                proposed.insert_visit(aid, len, spot as i16);
                changed = true;
            }
        }
    }
    if !changed {
        return None;
    }
    let mut next_plan = FlatPlan::default();
    let mut next_metrics = DecodedMetrics::default();
    decode_and_score(prob, &proposed, ws, &mut next_plan, &mut next_metrics);
    if next_metrics.valid && next_metrics.objective >= metrics.objective
        && next_metrics.actual_refuel == metrics.actual_refuel
    {
        canonicalize_state(&mut proposed, &next_metrics, prob);
        Some((proposed, next_plan, next_metrics))
    } else {
        None
    }
}

fn route_state_from_trace(prob: &SolverProblem, trace: &crate::sim::SimTraceResult) -> CandidateState {
    let mut state = CandidateState::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        let mut recorded = BitMask256::default();
        let mut refuels = 0;
        for t in 1..trace.trace_cells.len() {
            let cell = trace.trace_cells[t][aid];
            let spot = prob.cell_spot[cell as usize];
            let len = state.len[aid] as usize;
            if len < u8::MAX as usize && trace.agent_collected_spots[aid].get(spot) && !recorded.get(spot) {
                state.insert_visit(aid, len, spot as i16);
                recorded.set(spot);
            }
            if refuels < 2 && trace.trace_fuels[t][aid] > trace.trace_fuels[t - 1][aid] {
                let anchor = state.len[aid] as i16;
                if refuels == 0 || state.mid_refuel[aid][0] != anchor {
                    state.mid_refuel[aid][refuels] = anchor;
                    refuels += 1;
                }
            }
        }
    }
    state
}

fn solo_leg_cost(prob: &SolverProblem, from: i32, to: i32) -> i64 {
    let m = if !prob.is_last_day
        && prob.current_day >= 2
        && prob.day_steps >= 76
        && prob.eve_of_bottleneck
        && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
        && !prob.compact_apsp
    {
        2usize
    } else {
        0usize
    };
    4 * i64::from(prob.p_steps(m, from, to)) + i64::from(prob.p_fuel(m, from, to))
}

fn solo_insert_cost(
    prob: &SolverProblem, aid: usize, route: &[i16], index: usize, spot: usize,
) -> i64 {
    let from = index.checked_sub(1).map_or(prob.agent_cell[aid], |i| prob.spot_cell[route[i] as usize]);
    let through = prob.spot_cell[spot];
    let mut cost = solo_leg_cost(prob, from, through);
    if let Some(&next) = route.get(index) {
        let to = prob.spot_cell[next as usize];
        cost += solo_leg_cost(prob, through, to) - solo_leg_cost(prob, from, to);
    }
    cost
}

fn shorten_solo_route(prob: &SolverProblem, state: &mut CandidateState, aid: usize) {
    let len = state.len[aid] as usize;
    let start = prob.agent_cell[aid];
    for _ in 0..2 {
        let route = &state.route[aid][..len];
        let cell = |i: usize| prob.spot_cell[route[i] as usize];
        let mut prefix = [0i64; MAX_SPOTS];
        for i in 1..len {
            prefix[i] = prefix[i - 1] + solo_leg_cost(prob, cell(i), cell(i - 1))
                - solo_leg_cost(prob, cell(i - 1), cell(i));
        }
        let mut best = (0, 0, 0);
        for first in 0..len {
            let before = first.checked_sub(1).map_or(start, cell);
            for last in first + 1..len {
                let mut delta = prefix[last] - prefix[first]
                    + solo_leg_cost(prob, before, cell(last)) - solo_leg_cost(prob, before, cell(first));
                if last + 1 < len {
                    delta += solo_leg_cost(prob, cell(first), cell(last + 1))
                        - solo_leg_cost(prob, cell(last), cell(last + 1));
                }
                if delta < best.0 {
                    best = (delta, first, last);
                }
            }
        }
        if best.0 == 0 {
            break;
        }
        state.reverse_visits(aid, best.1, best.2);
    }
}

fn educate_patrol_route(
    prob: &SolverProblem,
    state: &mut CandidateState,
    aid: usize,
    assigned_cnt: &mut [i32; MAX_SPOTS],
) {
    let len = state.len[aid] as usize;
    if len == 0 {
        return;
    }
    // 1. Layered GTSP Branch DP (O(L * B^2)): pick globally shortest valid branch combination
    if prob.has_multi_spot_chains && len <= 24 {
        const MAX_B: usize = 6;
        let mut chain_freq = [0u8; MAX_CHAINS];
        for i in 0..len {
            let ch = prob.spot_chain[state.route[aid][i] as usize] as usize;
            if ch < MAX_CHAINS {
                chain_freq[ch] = chain_freq[ch].saturating_add(1);
            }
        }
        let mut cands = [[0i16; MAX_B]; 24];
        let mut clen = [0usize; 24];
        for i in 0..len {
            let cur_s = state.route[aid][i];
            let cur_su = cur_s as usize;
            cands[i][0] = cur_s;
            clen[i] = 1;
            let ch = prob.spot_chain[cur_su];
            let chu = ch as usize;
            if chu < MAX_CHAINS && chain_freq[chu] == 1 {
                for s_alt in 0..prob.num_spots {
                    if s_alt != cur_su
                        && prob.spot_chain[s_alt] == ch
                        && assigned_cnt[s_alt] < prob.spot_stock[s_alt]
                        && !prob.agent_daily_coll[aid].get(s_alt as i32)
                        && !state.route[aid][..len].contains(&(s_alt as i16))
                    {
                        cands[i][clen[i]] = s_alt as i16;
                        clen[i] += 1;
                        if clen[i] >= MAX_B {
                            break;
                        }
                    }
                }
            }
        }
        let inf = i64::MAX / 4;
        let mut dp = [[inf; MAX_B]; 24];
        let mut prv = [[0u8; MAX_B]; 24];
        let start = prob.agent_cell[aid];
        for b in 0..clen[0] {
            dp[0][b] = solo_leg_cost(prob, start, prob.spot_cell[cands[0][b] as usize]);
        }
        for i in 1..len {
            for b in 0..clen[i] {
                let dst = prob.spot_cell[cands[i][b] as usize];
                let mut best = inf;
                let mut best_a = 0u8;
                for a in 0..clen[i - 1] {
                    if dp[i - 1][a] < inf {
                        let v = dp[i - 1][a]
                            + solo_leg_cost(prob, prob.spot_cell[cands[i - 1][a] as usize], dst);
                        if v < best {
                            best = v;
                            best_a = a as u8;
                        }
                    }
                }
                dp[i][b] = best;
                prv[i][b] = best_a;
            }
        }
        let mut cur_b = (0..clen[len - 1])
            .min_by_key(|&b| dp[len - 1][b])
            .unwrap_or(0);
        if dp[len - 1][cur_b] < inf {
            for i in (0..len).rev() {
                let chosen_s = cands[i][cur_b];
                let old_s = state.route[aid][i];
                if chosen_s != old_s {
                    assigned_cnt[old_s as usize] -= 1;
                    assigned_cnt[chosen_s as usize] += 1;
                    state.replace_visit(aid, i, chosen_s);
                }
                cur_b = prv[i][cur_b] as usize;
            }
        }
    }
    // 2. Prefix-sum O(1)-delta Directed 2-Opt
    if len >= 3 {
        shorten_solo_route(prob, state, aid);
    }
}

fn order_short_solo_route(
    prob: &SolverProblem, state: &mut CandidateState, aid: usize, deadline: Instant,
) -> bool {
    order_short_solo_route_ext(prob, state, aid, deadline, None)
}

fn order_short_solo_route_ext(
    prob: &SolverProblem,
    state: &mut CandidateState,
    aid: usize,
    deadline: Instant,
    fixed_end: Option<usize>,
) -> bool {
    let len = state.len[aid] as usize;
    if !(3..=13).contains(&len) || Instant::now() >= deadline {
        return false;
    }
    if fixed_end.is_some_and(|e| e >= len) {
        return false;
    }
    let original = state.route[aid];
    let cells: Vec<_> = original[..len].iter().map(|&s| prob.spot_cell[s as usize]).collect();
    let mut arcs = vec![0; len * len];
    for (i, &from) in cells.iter().enumerate() {
        for (j, &to) in cells.iter().enumerate() {
            arcs[i * len + j] = solo_leg_cost(prob, from, to);
        }
    }
    let full = (1usize << len) - 1;
    let inf = i64::MAX / 4;
    let mut cost = vec![inf; (full + 1) * len];
    let mut predecessor = vec![u8::MAX; cost.len()];
    for (i, &cell) in cells.iter().enumerate() {
        cost[(1 << i) * len + i] = solo_leg_cost(prob, prob.agent_cell[aid], cell);
    }
    for mask in 1..full {
        if mask & 31 == 0 && Instant::now() >= deadline {
            return false;
        }
        let mut present = mask;
        while present != 0 {
            let last = present.trailing_zeros() as usize;
            present &= present - 1;
            let prev = cost[mask * len + last];
            if prev == inf {
                continue;
            }
            let mut remaining = full ^ mask;
            while remaining != 0 {
                let next = remaining.trailing_zeros() as usize;
                remaining &= remaining - 1;
                let index = (mask | (1 << next)) * len + next;
                let trial = prev + arcs[last * len + next];
                if trial < cost[index] {
                    cost[index] = trial;
                    predecessor[index] = last as u8;
                }
            }
        }
    }
    let mut mask = full;
    let mut last = match fixed_end {
        Some(e) => e,
        None => (0..len).min_by_key(|&i| cost[full * len + i]).unwrap(),
    };
    if cost[full * len + last] >= inf {
        return false;
    }
    let mut new_index = [0; MAX_SPOTS];
    for index in (0..len).rev() {
        state.route[aid][index] = original[last];
        new_index[last] = index;
        let previous = predecessor[mask * len + last];
        mask ^= 1 << last;
        last = previous as usize;
    }
    state.remap_anchors(aid, |i| Some(new_index[i]));
    true
}

fn redistribute_solo_visit(
    prob: &SolverProblem, state: &mut CandidateState, source: usize, inserted: usize,
) -> bool {
    let route = &state.route[source][..state.len[source] as usize];
    let mut relocation = None;
    for (index, &visit) in route.iter().enumerate() {
        if visit as usize == inserted {
            continue;
        }
        let before = index.checked_sub(1)
            .map_or(prob.agent_cell[source], |i| prob.spot_cell[route[i] as usize]);
        let cell = prob.spot_cell[visit as usize];
        let mut saving = solo_leg_cost(prob, before, cell);
        if let Some(&next) = route.get(index + 1) {
            let after = prob.spot_cell[next as usize];
            saving += solo_leg_cost(prob, cell, after) - solo_leg_cost(prob, before, after);
        }
        for &other in &prob.patrol_ids[..prob.num_patrols] {
            let other_len = state.len[other] as usize;
            let other_route = &state.route[other][..other_len];
            if other == source || other_len >= u8::MAX as usize || other_route.contains(&visit) {
                continue;
            }
            for slot in 0..=other_len {
                let added = solo_insert_cost(prob, other, other_route, slot, visit as usize);
                let candidate = (2 * added - 3 * saving, index, other, slot, visit);
                if relocation.is_none_or(|best| candidate < best) {
                    relocation = Some(candidate);
                }
            }
        }
    }
    let Some((_, index, other, slot, visit)) = relocation else { return false };
    state.remove_visit(source, index);
    state.insert_visit(other, slot, visit);
    shorten_solo_route(prob, state, other);
    true
}

fn repair_solo_coverage(
    prob: &SolverProblem,
    fallback: &CandidateState,
    stock_chains: &BitMask256,
    deadline: Instant,
    incumbent: &crate::sim::SimTraceResult,
) -> Option<(FlatPlan, crate::sim::SimTraceResult)> {
    let mut trace = incumbent.clone();
    let mut state = route_state_from_trace(prob, incumbent);
    let mut best = None;
    let mut workspace = DecodeWorkspace::new();
    let mut trial_plan = FlatPlan::default();
    let mut metrics = DecodedMetrics::default();
    let na = prob.num_agents;

    for _ in 0..3 {
        if Instant::now() >= deadline || trace.daily_chains >= stock_chains.popcount() {
            break;
        }
        let mut insertions = Vec::new();
        for (base, routes) in [&state, fallback].into_iter().enumerate() {
            for spot in 0..prob.num_spots {
                let chain = prob.spot_chain[spot];
                if prob.spot_stock[spot] <= 0 || trace.daily_chain_mask.get(chain) {
                    continue;
                }
                for &aid in &prob.patrol_ids[..prob.num_patrols] {
                    let len = routes.len[aid] as usize;
                    let route = &routes.route[aid][..len];
                    if len == u8::MAX as usize || route.contains(&(spot as i16)) {
                        continue;
                    }
                    for i in 0..=len {
                        let delta = solo_insert_cost(prob, aid, route, i, spot);
                        insertions.push((delta, base, aid, i, spot));
                    }
                }
            }
        }
        insertions.sort_unstable();
        let incumbent_key = (trace.daily_chain_mask.popcount_andnot(&prob.match_chain_mask), trace.daily_chains);
        let mut improvement = None;
        let mut best_score = i64::MIN;
        let trials = insertions.iter().take(48).map(|choice| (choice, 0))
            .chain(insertions.iter().take(32).map(|choice| (choice, 1)))
            .chain(insertions.iter().take(24).map(|choice| (choice, 3)))
            .chain(insertions.iter().take(48).map(|choice| (choice, 2)));
        for (&(_, base, aid, index, spot), repair) in trials {
            if Instant::now() >= deadline {
                break;
            }
            let mut candidate = if base == 0 { state.clone() } else { fallback.clone() };
            candidate.insert_visit(aid, index, spot as i16);
            if repair == 2 && !redistribute_solo_visit(prob, &mut candidate, aid, spot) {
                continue;
            }
            if repair == 3 && !order_short_solo_route(prob, &mut candidate, aid, deadline) {
                continue;
            }
            if repair == 1 || repair == 2 {
                if !order_short_solo_route(prob, &mut candidate, aid, deadline) {
                    shorten_solo_route(prob, &mut candidate, aid);
                }
            }
            decode_and_score(prob, &candidate, &mut workspace, &mut trial_plan, &mut metrics);
            if (!metrics.valid || (metrics.new_match_chains, metrics.daily_chains) <= incumbent_key)
                && prob.num_tankers > 0
                && Instant::now() < deadline
            {
                let clen = candidate.len[aid] as i16;
                for &rf_pos in &[(clen / 2).max(1), (clen / 3).max(1), 0] {
                    if rf_pos == candidate.mid_refuel[aid][0] || Instant::now() >= deadline {
                        continue;
                    }
                    let mut cand_rf = candidate.clone();
                    cand_rf.mid_refuel[aid][0] = rf_pos;
                    normalize_refuels(&mut cand_rf, aid);
                    decode_and_score(prob, &cand_rf, &mut workspace, &mut trial_plan, &mut metrics);
                    if metrics.valid
                        && (metrics.new_match_chains, metrics.daily_chains) > incumbent_key
                    {
                        candidate = cand_rf;
                        break;
                    }
                }
            }
            if !metrics.valid || (metrics.new_match_chains, metrics.daily_chains) <= incumbent_key {
                continue;
            }
            let trial = crate::polish::simulate_prob_trace(prob, &trial_plan);
            let strict_key = (trial.daily_chain_mask.popcount_andnot(&prob.match_chain_mask), trial.daily_chains);
            if !trial.valid || strict_key <= incumbent_key {
                continue;
            }
            let score = crate::polish::canonical_plan_score(prob, &trial);
            if score > best_score {
                canonicalize_state(&mut candidate, &metrics, prob);
                best_score = score;
                improvement = Some((trial_plan.clone(), trial, candidate));
            }
            if strict_key.1 == stock_chains.popcount() {
                break;
            }
        }
        let Some((plan, new_trace, new_state)) = improvement else { break };
        state.copy_active_from(&new_state, na);
        trace = new_trace;
        best = Some(plan);
    }
    best.map(|plan| (plan, trace))
}

fn apply_warm_seed(
    prob: &SolverProblem,
    wo: &[i32],
    ws: &[i32],
    add_mid_refuel: bool,
    st: &mut CandidateState,
) {
    for a in 0..prob.num_agents {
        if prob.agent_type[a] != 0 {
            continue;
        }
        let beg = wo[a].max(0) as usize;
        let end = wo[a + 1].max(0) as usize;
        for i in beg..end.min(ws.len()) {
            let s = ws[i];
            if s >= 0 && (s as usize) < prob.num_spots && prob.spot_stock[s as usize] > 0 {
                let idx = st.len[a] as usize;
                if idx < MAX_SPOTS {
                    st.route[a][idx] = s as i16;
                    st.len[a] += 1;
                }
            }
        }
        if prob.num_tankers > 0 && add_mid_refuel && prob.agent_fuel[a] < prob.today_refuel_line {
            st.mid_refuel[a][0] = 0;
        }
    }
    if prob.num_tankers > 0 && add_mid_refuel {
        let max_mid = (prob.num_tankers * 2).max(1);
        let mut mid_used = 0usize;
        let mut cands_p = [(i32::MAX, 0i32, 0usize); MAX_AGENTS];
        let mut cp_len = 0usize;
        for &a in &prob.patrol_ids[..prob.num_patrols] {
            if st.mid_refuel[a][0] >= 0 {
                mid_used += 1;
            } else if st.len[a] >= 2 {
                cands_p[cp_len] = (prob.agent_fuel[a], -(st.len[a] as i32), a);
                cp_len += 1;
            }
        }
        cands_p[..cp_len].sort_unstable();
        for &(_, _, a) in &cands_p[..cp_len] {
            if mid_used >= max_mid {
                break;
            }
            st.mid_refuel[a][0] = (st.len[a] / 2) as i16;
            mid_used += 1;
        }
    }
}

fn init_regret2_candidate(
    prob: &SolverProblem,
    with_refuels: bool,
    rmode: usize,
    pack_extra_udons: bool,
    balance_makespan: bool,
    st: &mut CandidateState,
) {
    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&prob.spot_stock[..prob.num_spots]);
    let mut est_t = [0i32; MAX_AGENTS];
    let mut est_f = [0i32; MAX_AGENTS];
    let mut ref_used = [0usize; MAX_AGENTS];

    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        est_f[aid] = prob.agent_fuel[aid];
        if prob.num_tankers > 0
            && (est_f[aid] < 6 || (with_refuels && est_f[aid] < prob.today_refuel_line))
        {
            st.mid_refuel[aid][0] = 0;
            ref_used[aid] = 1;
            est_f[aid] = prob.fuel_limit;
            let dt0 = prob.t_steps(prob.agent_cell[prob.tanker_ids[0]], prob.agent_cell[aid]);
            est_t[aid] =
                prob.day_steps.min(if dt0 >= INF_DIST { prob.day_steps } else { dt0 / 2 + 2 });
        }
    }

    let mut cov_chains = BitMask256::default();
    let has_spot = |st_c: &CandidateState, aid: usize, s: usize| -> bool {
        for i in 0..st_c.len[aid] as usize {
            if st_c.route[aid][i] as usize == s {
                return true;
            }
        }
        false
    };

    for _iter in 0..prob.num_chains {
        let mut best_regret = -1i64;
        let mut chosen: Option<(usize, usize, usize, i32, i32)> = None;

        for ch in 0..prob.num_chains {
            if cov_chains.get(ch as i32) {
                continue;
            }
            let is_new_match =
                !prob.match_chain_mask.get(ch as i32) || prob.rescue_priority_mask.get(ch as i32);
            let mut best1 = INF_DIST;
            let mut best2 = INF_DIST;
            let mut b1_info: Option<(usize, usize, usize, i32, i32)> = None;

            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let len = st.len[aid] as usize;
                if len >= MAX_SPOTS - 1 {
                    continue;
                }
                let mut best_p_d = INF_DIST;
                let mut best_p_slot: Option<(usize, usize, i32, i32)> = None;

                for s in 0..prob.num_spots {
                    if prob.spot_chain[s] != ch as i32 || rem_stock[s] <= 0 {
                        continue;
                    }
                    if prob.agent_daily_coll[aid].get(s as i32) || has_spot(st, aid, s) {
                        continue;
                    }
                    let sc = prob.spot_cell[s];
                    for pos in 0..=len {
                        let prev_c = if pos == 0 {
                            prob.agent_cell[aid]
                        } else {
                            prob.spot_cell[st.route[aid][pos - 1] as usize]
                        };
                        let mut ds = prob.p_steps(rmode, prev_c, sc);
                        let mut df = prob.p_fuel(rmode, prev_c, sc);
                        if ds >= INF_DIST || est_t[aid] + ds > prob.day_steps {
                            ds = prob.p_steps(0, prev_c, sc);
                            df = prob.p_fuel(0, prev_c, sc);
                        }
                        if ds >= INF_DIST {
                            continue;
                        }
                        if pos < len {
                            let nxt_c = prob.spot_cell[st.route[aid][pos] as usize];
                            let use_m =
                                if prob.p_steps(rmode, sc, nxt_c) < INF_DIST { rmode } else { 0 };
                            ds += prob.p_steps(use_m, sc, nxt_c) - prob.p_steps(use_m, prev_c, nxt_c);
                            df += prob.p_fuel(use_m, sc, nxt_c) - prob.p_fuel(use_m, prev_c, nxt_c);
                        }
                        if est_t[aid] + ds > prob.day_steps {
                            continue;
                        }
                        if df > est_f[aid]
                            && !(prob.num_tankers > 0 && with_refuels && ref_used[aid] < 2)
                        {
                            continue;
                        }
                        let slot_metric = if balance_makespan {
                            ds * 2 + est_t[aid]
                        } else {
                            ds
                        };
                        if slot_metric < best_p_d {
                            best_p_d = slot_metric;
                            best_p_slot = Some((s, pos, ds, df));
                        }
                    }
                }

                if let Some((s, pos, ds, df)) = best_p_slot {
                    if best_p_d < best1 {
                        best2 = best1;
                        best1 = best_p_d;
                        b1_info = Some((aid, s, pos, ds, df));
                    } else if best_p_d < best2 {
                        best2 = best_p_d;
                    }
                }
            }

            if let Some(info) = b1_info {
                let d2_eff = if best2 >= INF_DIST { prob.day_steps + 25 } else { best2 };
                let regret = ((d2_eff - best1).max(0) as i64) * 100 - (best1 as i64)
                    + if is_new_match { 1_000_000 } else { 0 };
                if regret > best_regret {
                    best_regret = regret;
                    chosen = Some(info);
                }
            }
        }

        if let Some((aid, s, pos, ds, df)) = chosen {
            st.insert_visit(aid, pos, s as i16);
            rem_stock[s] -= 1;
            cov_chains.set(prob.spot_chain[s]);
            est_t[aid] += ds;
            if df > est_f[aid] && prob.num_tankers > 0 && ref_used[aid] < 2 {
                st.mid_refuel[aid][ref_used[aid]] = (st.len[aid] / 2).max(1) as i16;
                ref_used[aid] += 1;
                normalize_refuels(st, aid);
                est_f[aid] = prob.fuel_limit - (df / 2).max(0);
                est_t[aid] = (est_t[aid] + 6).min(prob.day_steps);
            } else {
                est_f[aid] -= df.max(0);
            }
            if balance_makespan && st.len[aid] >= 3 && ref_used[aid] == 0 {
                let rlen = st.len[aid] as usize;
                let eval_rt = |rt: &[i16]| -> (i32, i32) {
                    let mut ts = 0i32;
                    let mut tf = 0i32;
                    let mut cur = prob.agent_cell[aid];
                    for &sp_i in rt {
                        let dst = prob.spot_cell[sp_i as usize];
                        let um = if prob.p_steps(rmode, cur, dst) < INF_DIST {
                            rmode
                        } else {
                            0
                        };
                        let ls = prob.p_steps(um, cur, dst);
                        let lf = prob.p_fuel(um, cur, dst);
                        if ls >= INF_DIST {
                            return (INF_DIST, INF_DIST);
                        }
                        ts += ls;
                        tf += lf;
                        cur = dst;
                    }
                    (ts, tf)
                };
                let (mut cur_ts, mut cur_tf) = eval_rt(&st.route[aid][..rlen]);
                if cur_ts < INF_DIST {
                    for i in 0..rlen - 1 {
                        for j in i + 1..rlen {
                            let mut cand_rt = [0i16; MAX_SPOTS];
                            cand_rt[..rlen].copy_from_slice(&st.route[aid][..rlen]);
                            cand_rt[i..=j].reverse();
                            let (nts, ntf) = eval_rt(&cand_rt[..rlen]);
                            if nts < cur_ts && ntf <= prob.agent_fuel[aid] {
                                st.route[aid][..rlen].copy_from_slice(&cand_rt[..rlen]);
                                cur_ts = nts;
                                cur_tf = ntf;
                            }
                        }
                    }
                    est_t[aid] = cur_ts;
                    est_f[aid] = (prob.agent_fuel[aid] - cur_tf).max(0);
                }
            }
        } else {
            break;
        }
    }

    if !pack_extra_udons {
        return;
    }

    for _extra in 0..prob.num_spots {
        let mut best_ins: Option<(usize, usize, usize, i32, i32)> = None;
        let mut best_cost = INF_DIST;
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let len = st.len[aid] as usize;
            if len >= MAX_SPOTS - 1 || est_t[aid] + 2 > prob.day_steps || est_f[aid] < 2 {
                continue;
            }
            for s in 0..prob.num_spots {
                if rem_stock[s] <= 0
                    || prob.agent_daily_coll[aid].get(s as i32)
                    || has_spot(st, aid, s)
                {
                    continue;
                }
                let sc = prob.spot_cell[s];
                for pos in 0..=len {
                    let prev_c = if pos == 0 {
                        prob.agent_cell[aid]
                    } else {
                        prob.spot_cell[st.route[aid][pos - 1] as usize]
                    };
                    let mut ds = prob.p_steps(0, prev_c, sc);
                    let mut df = prob.p_fuel(0, prev_c, sc);
                    if ds >= INF_DIST {
                        continue;
                    }
                    if pos < len {
                        let nxt_c = prob.spot_cell[st.route[aid][pos] as usize];
                        ds += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                        df += prob.p_fuel(0, sc, nxt_c) - prob.p_fuel(0, prev_c, nxt_c);
                    }
                    if est_t[aid] + ds <= prob.day_steps && df <= est_f[aid] {
                        let cost = ds * 4 + df.max(0);
                        if cost < best_cost {
                            best_cost = cost;
                            best_ins = Some((aid, s, pos, ds, df));
                        }
                    }
                }
            }
        }
        if let Some((aid, s, pos, ds, df)) = best_ins {
            st.insert_visit(aid, pos, s as i16);
            rem_stock[s] -= 1;
            est_t[aid] += ds;
            est_f[aid] -= df.max(0);
        } else {
            break;
        }
    }
}

fn init_island_candidate(
    prob: &SolverProblem,
    tid: usize,
    warm1_offsets: Option<&[i32]>,
    warm1_spots: Option<&[i32]>,
    warm2_offsets: Option<&[i32]>,
    warm2_spots: Option<&[i32]>,
    rng: &mut SplitMix64,
    st: &mut CandidateState,
) {
    st.len = [0; MAX_AGENTS];
    st.mid_refuel = [[-1; 2]; MAX_AGENTS];
    if prob.num_patrols == 0 || prob.num_spots == 0 {
        return;
    }

    if tid < 2 {
        if let (Some(wo), Some(ws)) = (warm1_offsets, warm1_spots) {
            apply_warm_seed(prob, wo, ws, tid == 1, st);
            return;
        }
    }
    let pack_u = (!prob.fragile_roads || (prob.horizon_min_steps > 78 && !prob.eve_of_bottleneck))
        && prob.day_steps >= 70
        && prob.fuel_limit >= 85;
    if tid == 2 {
        if let (Some(wo), Some(ws)) = (warm2_offsets, warm2_spots) {
            apply_warm_seed(prob, wo, ws, false, st);
        } else {
            init_regret2_candidate(prob, false, 0, pack_u, false, st);
        }
        return;
    }
    if tid == 3 {
        let rmode = if prob.fragile_roads && (prob.horizon_min_steps <= 76 || prob.eve_of_bottleneck)
        {
            3
        } else {
            0
        };
        init_regret2_candidate(prob, true, rmode, false, false, st);
        return;
    }
    if tid == 4 {
        init_regret2_candidate(prob, false, 0, pack_u, false, st);
        return;
    }
    if tid == 5 {
        let rmode = if prob.fragile_roads && (prob.horizon_min_steps <= 76 || prob.eve_of_bottleneck)
        {
            3
        } else {
            0
        };
        init_regret2_candidate(prob, true, rmode, false, true, st);
        return;
    }

    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&prob.spot_stock[..prob.num_spots]);
    let mut cur_cell = [0i32; MAX_AGENTS];
    let mut cur_t = [0i32; MAX_AGENTS];
    let mut cur_f = [0i32; MAX_AGENTS];
    let mut ref_used = [0usize; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        cur_cell[aid] = prob.agent_cell[aid];
        cur_f[aid] = prob.agent_fuel[aid];
        if prob.num_tankers > 0
            && (cur_f[aid] < 4 || ((tid & 1) == 1 && cur_f[aid] < prob.today_refuel_line))
        {
            st.mid_refuel[aid][ref_used[aid]] = 0;
            ref_used[aid] += 1;
            cur_f[aid] = prob.fuel_limit;
            let dt0 = prob.t_steps(prob.agent_cell[prob.tanker_ids[0]], cur_cell[aid]);
            cur_t[aid] =
                prob.day_steps.min(if dt0 >= INF_DIST { prob.day_steps } else { dt0 / 2 + 2 });
        }
    }

    let mut covered_chains = BitMask256::default();
    let mode = match tid % 4 {
        0 => 0usize,
        1 => 2usize,
        2 => 3usize,
        _ => 1usize,
    };

    for _round in 0..prob.num_spots {
        let mut any_added = false;
        let mut pi_order = [0usize; MAX_AGENTS];
        for i in 0..prob.num_patrols {
            pi_order[i] = i;
        }
        pi_order[..prob.num_patrols].sort_unstable_by_key(|&i| cur_t[prob.patrol_ids[i]]);

        for k in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi_order[k]];
            let mut cands = [(0.0f64, 0usize, 0i32, 0i32); MAX_SPOTS];
            let mut cc = 0usize;

            for s in 0..prob.num_spots {
                if rem_stock[s] <= 0 || prob.agent_daily_coll[aid].get(s as i32) {
                    continue;
                }
                let len = st.len[aid] as usize;
                let mut dup = false;
                for i in 0..len {
                    if st.route[aid][i] as usize == s {
                        dup = true;
                        break;
                    }
                }
                if dup {
                    continue;
                }

                let scell = prob.spot_cell[s];
                let mut ds = prob.p_steps(mode, cur_cell[aid], scell);
                let mut df = prob.p_fuel(mode, cur_cell[aid], scell);
                if ds >= INF_DIST || cur_t[aid] + ds > prob.day_steps {
                    continue;
                }
                if df > cur_f[aid] {
                    ds = prob.p_steps(1, cur_cell[aid], scell);
                    df = prob.p_fuel(1, cur_cell[aid], scell);
                    if ds >= INF_DIST || cur_t[aid] + ds > prob.day_steps || df > cur_f[aid] {
                        continue;
                    }
                }
                let ch = prob.spot_chain[s];
                let base_r = if !covered_chains.get(ch) {
                    if !prob.match_chain_mask.get(ch) || prob.rescue_priority_mask.get(ch) {
                        12_000.0
                    } else {
                        2_500.0
                    }
                } else {
                    10.0
                };
                let cost = (ds as f64 + 0.25 * df as f64).max(1.0);
                cands[cc] = (base_r / cost, s, ds, df);
                cc += 1;
            }
            if cc > 0 {
                cands[..cc].sort_unstable_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
                let pick = if cc > 1 && tid >= 4 { rng.rand_int(cc.min(3)) } else { 0 };
                let (_, chosen_s, ds, df) = cands[pick];
                let idx = st.len[aid] as usize;
                st.route[aid][idx] = chosen_s as i16;
                st.len[aid] += 1;
                rem_stock[chosen_s] -= 1;
                covered_chains.set(prob.spot_chain[chosen_s]);
                cur_cell[aid] = prob.spot_cell[chosen_s];
                cur_t[aid] += ds;
                cur_f[aid] -= df;
                any_added = true;
            } else if prob.num_tankers > 0
                && (tid % 2 == 1)
                && ref_used[aid] < 2
                && cur_f[aid] < prob.fuel_limit / 2
                && cur_t[aid] + 8 < prob.day_steps
            {
                st.mid_refuel[aid][ref_used[aid]] = st.len[aid] as i16;
                ref_used[aid] += 1;
                cur_f[aid] = prob.fuel_limit;
                cur_t[aid] += 6;
                any_added = true;
            }
        }
        if !any_added {
            break;
        }
    }
}

pub fn mutate_candidate(
    prob: &SolverProblem,
    src: &CandidateState,
    dst: &mut CandidateState,
    op_type: usize,
    rng: &mut SplitMix64,
) -> bool {
    dst.copy_active_from(src, prob.num_agents);
    if prob.num_patrols == 0 || prob.num_spots == 0 {
        return false;
    }

    let mut assigned_cnt = [0i32; MAX_SPOTS];
    let mut total_assigned = 0usize;
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        for i in 0..dst.len[aid] as usize {
            assigned_cnt[dst.route[aid][i] as usize] += 1;
            total_assigned += 1;
        }
    }

    let has_spot = |st: &CandidateState, aid: usize, s: usize| -> bool {
        for i in 0..st.len[aid] as usize {
            if st.route[aid][i] as usize == s {
                return true;
            }
        }
        false
    };

    if op_type == 0 {
        let mut aid = prob.patrol_ids[rng.rand_int(prob.num_patrols)];
        let len_a = dst.len[aid] as usize;
        let anchor_cell = if len_a > 0 {
            let pick_i = rng.rand_int(len_a + 1);
            if pick_i == 0 {
                prob.agent_cell[aid]
            } else {
                prob.spot_cell[dst.route[aid][pick_i - 1] as usize]
            }
        } else {
            prob.agent_cell[aid]
        };

        let mut chosen_s: Option<usize> = None;
        if rng.rand_f64() < 0.72 {
            let mut near_cands = [0usize; 8];
            let mut ncc = 0usize;
            for rk in 0..prob.num_spots {
                let s = prob.near_spot(anchor_cell, rk);
                if assigned_cnt[s] < prob.spot_stock[s]
                    && !has_spot(dst, aid, s)
                    && !prob.agent_daily_coll[aid].get(s as i32)
                {
                    near_cands[ncc] = s;
                    ncc += 1;
                    if ncc >= 6 {
                        break;
                    }
                }
            }
            if ncc > 0 {
                chosen_s = Some(near_cands[rng.rand_int(ncc)]);
            }
        }

        if chosen_s.is_none() {
            let mut cands = [0usize; MAX_SPOTS];
            let mut cc = 0usize;
            for s in 0..prob.num_spots {
                if assigned_cnt[s] < prob.spot_stock[s] {
                    cands[cc] = s;
                    cc += 1;
                }
            }
            if cc == 0 {
                return false;
            }
            let s = cands[rng.rand_int(cc)];
            if has_spot(dst, aid, s) || prob.agent_daily_coll[aid].get(s as i32) {
                let mut ok = false;
                for &cand_id in &prob.patrol_ids[..prob.num_patrols] {
                    if !has_spot(dst, cand_id, s) && !prob.agent_daily_coll[cand_id].get(s as i32) {
                        aid = cand_id;
                        ok = true;
                        break;
                    }
                }
                if !ok {
                    return false;
                }
            }
            chosen_s = Some(s);
        }

        let s = chosen_s.unwrap();
        let len = dst.len[aid] as usize;
        if len >= MAX_SPOTS - 1 {
            return false;
        }
        let mut best_pos = rng.rand_int(len + 1);
        if len > 0 && rng.rand_f64() < 0.80 {
            let sc = prob.spot_cell[s];
            let mut best_delta = INF_DIST;
            for pos in 0..=len {
                let prev_c = if pos == 0 {
                    prob.agent_cell[aid]
                } else {
                    prob.spot_cell[dst.route[aid][pos - 1] as usize]
                };
                let mut delta = prob.p_steps(0, prev_c, sc);
                if pos < len {
                    let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                    delta += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if delta < best_delta {
                    best_delta = delta;
                    best_pos = pos;
                }
            }
        }
        dst.insert_visit(aid, best_pos, s as i16);
        return true;
    }

    if op_type == 1 {
        let mut nonempty = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                nonempty[nc] = aid;
                nc += 1;
            }
        }
        if nc == 0 {
            return false;
        }
        let aid = nonempty[rng.rand_int(nc)];
        let len = dst.len[aid] as usize;
        let pos = rng.rand_int(len);
        dst.remove_visit(aid, pos);
        return true;
    }

    if op_type == 2 {
        let mut cand = [0usize; MAX_AGENTS];
        let mut cc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] >= 2 {
                cand[cc] = aid;
                cc += 1;
            }
        }
        if cc == 0 {
            return false;
        }
        let aid = cand[rng.rand_int(cc)];
        let len = dst.len[aid] as usize;
        if len >= 3 && rng.rand_f64() < 0.25 {
            let before = dst.route[aid];
            shorten_solo_route(prob, dst, aid);
            if dst.route[aid][..len] != before[..len] {
                return true;
            }
        }
        let mut i = rng.rand_int(len);
        let mut j = rng.rand_int(len);
        if i == j {
            j = (i + 1) % len;
        }
        if i > j {
            std::mem::swap(&mut i, &mut j);
        }
        if rng.rand_f64() < 0.5 {
            dst.reverse_visits(aid, i, j);
        } else {
            dst.rotate_visits(aid, i, j);
        }
        return true;
    }

    if op_type == 3 && prob.num_patrols >= 2 {
        let mut nonempty = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                nonempty[nc] = aid;
                nc += 1;
            }
        }
        if nc == 0 {
            return false;
        }
        let aid_a = nonempty[rng.rand_int(nc)];
        let pos_a = rng.rand_int(dst.len[aid_a] as usize);
        let s = dst.route[aid_a][pos_a];
        let su = s as usize;
        let mut aid_b = prob.patrol_ids[rng.rand_int(prob.num_patrols)];
        if aid_b == aid_a {
            aid_b = prob.patrol_ids[(rng.rand_int(prob.num_patrols - 1) + 1) % prob.num_patrols];
            if aid_b == aid_a {
                return false;
            }
        }
        if has_spot(dst, aid_b, su) || prob.agent_daily_coll[aid_b].get(s as i32) {
            return false;
        }
        dst.remove_visit(aid_a, pos_a);

        let lb = dst.len[aid_b] as usize;
        let mut best_pos = 0usize;
        if lb > 0 {
            let sc = prob.spot_cell[su];
            let mut best_d = INF_DIST;
            for pos in 0..=lb {
                let prev_c = if pos == 0 {
                    prob.agent_cell[aid_b]
                } else {
                    prob.spot_cell[dst.route[aid_b][pos - 1] as usize]
                };
                let mut d = prob.p_steps(0, prev_c, sc);
                if pos < lb {
                    let nxt_c = prob.spot_cell[dst.route[aid_b][pos] as usize];
                    d += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if d < best_d {
                    best_d = d;
                    best_pos = pos;
                }
            }
        }
        dst.insert_visit(aid_b, best_pos, s);
        return true;
    }

    if op_type == 4 && prob.num_patrols >= 2 {
        let mut nonempty = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                nonempty[nc] = aid;
                nc += 1;
            }
        }
        if nc < 2 {
            return false;
        }
        let idx_a = rng.rand_int(nc);
        let idx_b = (idx_a + 1 + rng.rand_int(nc - 1)) % nc;
        let aid_a = nonempty[idx_a];
        let aid_b = nonempty[idx_b];
        let pa = rng.rand_int(dst.len[aid_a] as usize);
        let pb = rng.rand_int(dst.len[aid_b] as usize);
        let sa = dst.route[aid_a][pa];
        let sb = dst.route[aid_b][pb];
        if sa == sb {
            return false;
        }
        if has_spot(dst, aid_a, sb as usize) || has_spot(dst, aid_b, sa as usize) {
            return false;
        }
        if prob.agent_daily_coll[aid_a].get(sb as i32)
            || prob.agent_daily_coll[aid_b].get(sa as i32)
        {
            return false;
        }
        if rng.rand_f64() < 0.65 {
            dst.remove_visit(aid_a, pa);
            let rla = dst.len[aid_a] as usize;
            let mut bpa = 0usize;
            let mut bda = INF_DIST;
            let sc_b = prob.spot_cell[sb as usize];
            for pos in 0..=rla {
                let prev_c = if pos == 0 {
                    prob.agent_cell[aid_a]
                } else {
                    prob.spot_cell[dst.route[aid_a][pos - 1] as usize]
                };
                let mut d = prob.p_steps(0, prev_c, sc_b);
                if pos < rla {
                    let nxt_c = prob.spot_cell[dst.route[aid_a][pos] as usize];
                    d += prob.p_steps(0, sc_b, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if d < bda {
                    bda = d;
                    bpa = pos;
                }
            }
            dst.insert_visit(aid_a, bpa, sb);

            dst.remove_visit(aid_b, pb);
            let rlb = dst.len[aid_b] as usize;
            let mut bpb = 0usize;
            let mut bdb = INF_DIST;
            let sc_a = prob.spot_cell[sa as usize];
            for pos in 0..=rlb {
                let prev_c = if pos == 0 {
                    prob.agent_cell[aid_b]
                } else {
                    prob.spot_cell[dst.route[aid_b][pos - 1] as usize]
                };
                let mut d = prob.p_steps(0, prev_c, sc_a);
                if pos < rlb {
                    let nxt_c = prob.spot_cell[dst.route[aid_b][pos] as usize];
                    d += prob.p_steps(0, sc_a, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if d < bdb {
                    bdb = d;
                    bpb = pos;
                }
            }
            dst.insert_visit(aid_b, bpb, sa);
        } else {
            dst.replace_visit(aid_a, pa, sb);
            dst.replace_visit(aid_b, pb, sa);
        }
        return true;
    }

    if op_type == 5 {
        let mut used_chains = BitMask256::default();
        let mut chain_cnt = [0i32; MAX_CHAINS];
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            for i in 0..dst.len[aid] as usize {
                let ch = prob.spot_chain[dst.route[aid][i] as usize];
                used_chains.set(ch);
                let chu = ch as usize;
                if chu < MAX_CHAINS {
                    chain_cnt[chu] += 1;
                }
            }
        }
        let mut uncov_new = [0usize; MAX_SPOTS];
        let mut uc_new = 0usize;
        let mut uncov_daily = [0usize; MAX_SPOTS];
        let mut uc_daily = 0usize;
        let mut uncov_any = [0usize; MAX_SPOTS];
        let mut uc_any = 0usize;
        for s in 0..prob.num_spots {
            if assigned_cnt[s] < prob.spot_stock[s] {
                let ch = prob.spot_chain[s];
                uncov_any[uc_any] = s;
                uc_any += 1;
                if !used_chains.get(ch) {
                    uncov_daily[uc_daily] = s;
                    uc_daily += 1;
                    if !prob.match_chain_mask.get(ch) || prob.rescue_priority_mask.get(ch) {
                        uncov_new[uc_new] = s;
                        uc_new += 1;
                    }
                }
            }
        }
        let new_s = if uc_new > 0 && (uc_daily == 0 || rng.rand_f64() < 0.75) {
            uncov_new[rng.rand_int(uc_new)]
        } else if uc_daily > 0 {
            uncov_daily[rng.rand_int(uc_daily)]
        } else if uc_any > 0 {
            uncov_any[rng.rand_int(uc_any)]
        } else {
            return false;
        };
        let mut est_t = [0i32; MAX_AGENTS];
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            est_t[aid] = approx_route_steps(prob, dst, aid);
        }
        let mut elig = [0usize; MAX_AGENTS];
        let mut ec = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if !has_spot(dst, aid, new_s) && !prob.agent_daily_coll[aid].get(new_s as i32) {
                elig[ec] = aid;
                ec += 1;
            }
        }
        if ec == 0 {
            return false;
        }

        let mut best_aid = elig[rng.rand_int(ec)];
        if rng.rand_f64() < 0.65 {
            let mut best_cost = INF_DIST;
            for &aid in &elig[..ec] {
                let mut d = prob.p_steps(0, prob.agent_cell[aid], prob.spot_cell[new_s]);
                for i in 0..dst.len[aid] as usize {
                    d = d.min(prob.p_steps(
                        0,
                        prob.spot_cell[dst.route[aid][i] as usize],
                        prob.spot_cell[new_s],
                    ));
                }
                let over = (est_t[aid] + d - prob.day_steps).max(0);
                let cost = d + over * 12;
                if cost < best_cost {
                    best_cost = cost;
                    best_aid = aid;
                }
            }
        }

        let len = dst.len[best_aid] as usize;
        let mut bpos = 0usize;
        let mut bdel = INF_DIST;
        let sc = prob.spot_cell[new_s];
        for pos in 0..=len {
            let prev_c = if pos == 0 {
                prob.agent_cell[best_aid]
            } else {
                prob.spot_cell[dst.route[best_aid][pos - 1] as usize]
            };
            let mut d = prob.p_steps(0, prev_c, sc);
            if pos < len {
                let nxt_c = prob.spot_cell[dst.route[best_aid][pos] as usize];
                d += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
            }
            if d < bdel {
                bdel = d;
                bpos = pos;
            }
        }

        let mut dup_pos = [0usize; MAX_SPOTS];
        let mut dc = 0usize;
        for i in 0..len {
            let chu = prob.spot_chain[dst.route[best_aid][i] as usize] as usize;
            if chu < MAX_CHAINS && chain_cnt[chu] >= 2 {
                dup_pos[dc] = i;
                dc += 1;
            }
        }
        let mut rel_aid_opt: Option<usize> = None;
        if dc > 0 && len > 0 && (uc_daily > 0) && rng.rand_f64() < 0.70 {
            dst.replace_visit(best_aid, dup_pos[rng.rand_int(dc)], new_s as i16);
        } else if est_t[best_aid] + bdel <= prob.day_steps + 2 && len < MAX_SPOTS - 1 {
            dst.insert_visit(best_aid, bpos, new_s as i16);
        } else if len > 0 {
            let rpos = if dc > 0 { dup_pos[rng.rand_int(dc)] } else { rng.rand_int(len) };
            let evicted_s = dst.route[best_aid][rpos] as usize;
            dst.replace_visit(best_aid, rpos, new_s as i16);
            // Ejection chain: if we evicted a unique chain spot, relocate it to another patrol!
            let ev_ch = prob.spot_chain[evicted_s] as usize;
            if uc_daily > 0 && ev_ch < MAX_CHAINS && chain_cnt[ev_ch] <= 1 && prob.num_patrols >= 2 {
                let ev_cell = prob.spot_cell[evicted_s];
                let mut best_rel: Option<(usize, usize)> = None;
                let mut best_rel_cost = INF_DIST;
                for &aid2 in &prob.patrol_ids[..prob.num_patrols] {
                    if aid2 == best_aid
                        || has_spot(dst, aid2, evicted_s)
                        || prob.agent_daily_coll[aid2].get(evicted_s as i32)
                        || (dst.len[aid2] as usize) >= MAX_SPOTS - 1
                    {
                        continue;
                    }
                    let l2 = dst.len[aid2] as usize;
                    for p2 in 0..=l2 {
                        let prev2 = if p2 == 0 {
                            prob.agent_cell[aid2]
                        } else {
                            prob.spot_cell[dst.route[aid2][p2 - 1] as usize]
                        };
                        let mut d2 = prob.p_steps(0, prev2, ev_cell);
                        if d2 >= INF_DIST {
                            continue;
                        }
                        if p2 < l2 {
                            let nxt2 = prob.spot_cell[dst.route[aid2][p2] as usize];
                            let dn = prob.p_steps(0, ev_cell, nxt2);
                            let do_ = prob.p_steps(0, prev2, nxt2);
                            if dn >= INF_DIST || do_ >= INF_DIST {
                                continue;
                            }
                            d2 += dn - do_;
                        }
                        let over2 = (est_t[aid2] + d2 - prob.day_steps).max(0);
                        let c2 = d2 + over2 * 14;
                        if c2 < best_rel_cost {
                            best_rel_cost = c2;
                            best_rel = Some((aid2, p2));
                        }
                    }
                }
                if let Some((aid2, p2)) = best_rel {
                    dst.insert_visit(aid2, p2, evicted_s as i16);
                    rel_aid_opt = Some(aid2);
                }
            }
        } else if len < MAX_SPOTS - 1 {
            dst.insert_visit(best_aid, 0, new_s as i16);
        } else {
            return false;
        }
        if prob.num_tankers > 0 {
            let mut chk_aids = [best_aid, 0];
            let chk_cnt = if let Some(a2) = rel_aid_opt {
                chk_aids[1] = a2;
                2
            } else {
                1
            };
            for &chk_aid in &chk_aids[..chk_cnt] {
                let l_chk = dst.len[chk_aid] as usize;
                if l_chk >= 2 && dst.mid_refuel[chk_aid][0] < 0 {
                    let mut ef_need = 0i32;
                    let mut cur_c = prob.agent_cell[chk_aid];
                    for idx in 0..l_chk {
                        let sc_i = prob.spot_cell[dst.route[chk_aid][idx] as usize];
                        ef_need = ef_need.saturating_add(prob.p_fuel(0, cur_c, sc_i));
                        cur_c = sc_i;
                    }
                    if ef_need > prob.agent_fuel[chk_aid] {
                        dst.mid_refuel[chk_aid][0] = ((l_chk / 2) as i16).max(1);
                        normalize_refuels(dst, chk_aid);
                    }
                }
            }
        }
        return true;
    }

    if op_type == 6 && prob.num_patrols >= 2 {
        let aid_a = prob.patrol_ids[rng.rand_int(prob.num_patrols)];
        let mut aid_b =
            prob.patrol_ids[(rng.rand_int(prob.num_patrols - 1) + 1) % prob.num_patrols];
        if aid_a == aid_b {
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                if aid != aid_a {
                    aid_b = aid;
                    break;
                }
            }
        }
        let la = dst.len[aid_a] as usize;
        let lb = dst.len[aid_b] as usize;
        let pa = rng.rand_int(la + 1);
        let pb = rng.rand_int(lb + 1);
        let mut tmp_a = [0i16; MAX_SPOTS];
        let mut tmp_b = [0i16; MAX_SPOTS];
        let mut na = pa;
        let mut nb = pb;
        tmp_a[..pa].copy_from_slice(&dst.route[aid_a][..pa]);
        for i in pb..lb {
            let s = dst.route[aid_b][i];
            if !tmp_a[..na].contains(&s) && !prob.agent_daily_coll[aid_a].get(s as i32) {
                if na == u8::MAX as usize {
                    return false;
                }
                tmp_a[na] = s;
                na += 1;
            }
        }
        tmp_b[..pb].copy_from_slice(&dst.route[aid_b][..pb]);
        for i in pa..la {
            let s = dst.route[aid_a][i];
            if !tmp_b[..nb].contains(&s) && !prob.agent_daily_coll[aid_b].get(s as i32) {
                if nb == u8::MAX as usize {
                    return false;
                }
                tmp_b[nb] = s;
                nb += 1;
            }
        }
        dst.len[aid_a] = na as u8;
        dst.route[aid_a][..na].copy_from_slice(&tmp_a[..na]);
        dst.len[aid_b] = nb as u8;
        dst.route[aid_b][..nb].copy_from_slice(&tmp_b[..nb]);
        dst.remap_anchors(aid_a, |i| (i < pa).then_some(i));
        dst.remap_anchors(aid_b, |i| (i < pb).then_some(i));
        return true;
    }

    if op_type == 7 && prob.num_tankers > 0 {
        let mut pri = [0usize; MAX_AGENTS];
        let mut pc = 0usize;
        for &ca in &prob.patrol_ids[..prob.num_patrols] {
            if prob.agent_fuel[ca] < prob.today_refuel_line || dst.len[ca] >= 3 {
                pri[pc] = ca;
                pc += 1;
            }
        }
        let aid = if pc > 0 && rng.rand_f64() < 0.45 {
            pri[rng.rand_int(pc)]
        } else {
            prob.patrol_ids[rng.rand_int(prob.num_patrols)]
        };
        let len = dst.len[aid] as usize;
        let slot = if dst.mid_refuel[aid][0] >= 0 && len >= 2 && rng.rand_f64() < 0.45 {
            1
        } else {
            0
        };
        if dst.mid_refuel[aid][slot] >= 0 && rng.rand_f64() < 0.40 {
            dst.mid_refuel[aid][slot] = -1;
        } else {
            dst.mid_refuel[aid][slot] = rng.rand_int(len + 1) as i16;
        }
        normalize_refuels(dst, aid);

        if dst.mid_refuel[aid][0] >= 0
            && (dst.len[aid] as usize) < MAX_SPOTS - 1
            && (prob.agent_fuel[aid] < prob.today_refuel_line || rng.rand_f64() < 0.70)
        {
            let mut used_ch = BitMask256::default();
            for &pa in &prob.patrol_ids[..prob.num_patrols] {
                for i in 0..dst.len[pa] as usize {
                    used_ch.set(prob.spot_chain[dst.route[pa][i] as usize]);
                }
            }
            let max_burst = if prob.agent_fuel[aid] < prob.today_refuel_line { 4 } else { 2 };
            let mut est_steps = approx_route_steps(prob, dst, aid);
            for _ in 0..max_burst {
                let alen = dst.len[aid] as usize;
                if alen >= MAX_SPOTS - 1 {
                    break;
                }
                let mut bval = -1.0f64;
                let mut bs: Option<usize> = None;
                let mut bp = 0usize;
                let mut bdel = 0i32;
                for s in 0..prob.num_spots {
                    let ch = prob.spot_chain[s];
                    if assigned_cnt[s] >= prob.spot_stock[s] || used_ch.get(ch) {
                        continue;
                    }
                    if has_spot(dst, aid, s) || prob.agent_daily_coll[aid].get(s as i32) {
                        continue;
                    }
                    let prize =
                        if !prob.match_chain_mask.get(ch) || prob.rescue_priority_mask.get(ch) {
                            12_000.0
                        } else {
                            3_500.0
                        };
                    let sc = prob.spot_cell[s];
                    for pos in 0..=alen {
                        let prev_c = if pos == 0 {
                            prob.agent_cell[aid]
                        } else {
                            prob.spot_cell[dst.route[aid][pos - 1] as usize]
                        };
                        let mut d = prob.p_steps(0, prev_c, sc);
                        if d >= INF_DIST {
                            continue;
                        }
                        if pos < alen {
                            let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                            d += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                        }
                        if est_steps + d > prob.day_steps + 4 {
                            continue;
                        }
                        let v = prize / (d as f64).max(1.0);
                        if v > bval {
                            bval = v;
                            bs = Some(s);
                            bp = pos;
                            bdel = d;
                        }
                    }
                }
                if let Some(s_ins) = bs {
                    dst.insert_visit(aid, bp, s_ins as i16);
                    assigned_cnt[s_ins] += 1;
                    used_ch.set(prob.spot_chain[s_ins]);
                    est_steps += bdel;
                } else {
                    break;
                }
            }
        }
        return true;
    }

    if op_type == 9 {
        // Op 9: Cross-Patrol GTSP Same-Chain Branch Transfer + Freed-Budget Insertion
        if !prob.has_multi_spot_chains {
            return false;
        }
        let has_alt_branch_any = |st: &CandidateState, src_aid: usize, s_old: usize| -> bool {
            let ch = prob.spot_chain[s_old];
            for s_alt in 0..prob.num_spots {
                if s_alt != s_old
                    && prob.spot_chain[s_alt] == ch
                    && assigned_cnt[s_alt] < prob.spot_stock[s_alt]
                {
                    for &ab in &prob.patrol_ids[..prob.num_patrols] {
                        if !has_spot(st, ab, s_alt)
                            && !prob.agent_daily_coll[ab].get(s_alt as i32)
                            && (ab == src_aid || (st.len[ab] as usize) < MAX_SPOTS - 1)
                        {
                            return true;
                        }
                    }
                }
            }
            false
        };

        let mut elig_cnt = 0usize;
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let len = dst.len[aid] as usize;
            for pos in 0..len {
                let s_old = dst.route[aid][pos] as usize;
                if has_alt_branch_any(dst, aid, s_old) {
                    elig_cnt += 1;
                }
            }
        }
        if elig_cnt == 0 {
            return false;
        }

        let pick = rng.rand_int(elig_cnt);
        let mut chosen_aid = 0usize;
        let mut chosen_pos = 0usize;
        let mut cur_idx = 0usize;
        'find_elig: for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let len = dst.len[aid] as usize;
            for pos in 0..len {
                let s_old = dst.route[aid][pos] as usize;
                if has_alt_branch_any(dst, aid, s_old) {
                    if cur_idx == pick {
                        chosen_aid = aid;
                        chosen_pos = pos;
                        break 'find_elig;
                    }
                    cur_idx += 1;
                }
            }
        }

        let s_old = dst.route[chosen_aid][chosen_pos] as usize;
        let ch = prob.spot_chain[s_old];
        dst.remove_visit(chosen_aid, chosen_pos);
        assigned_cnt[s_old] -= 1;

        let allow_cross = prob.num_patrols >= 2 && rng.rand_f64() < 0.70;
        let mut best_choice: Option<(usize, usize, usize)> = None;
        let mut best_cost = (i32::MAX, i32::MAX);

        for &aid_b in &prob.patrol_ids[..prob.num_patrols] {
            if !allow_cross && aid_b != chosen_aid {
                continue;
            }
            let rem_len = dst.len[aid_b] as usize;
            if rem_len >= MAX_SPOTS - 1 {
                continue;
            }
            let cur_est_b = approx_route_steps(prob, dst, aid_b);
            let leg_m = if prob.agent_fuel[aid_b] < prob.today_refuel_line && dst.mid_refuel[aid_b][0] < 0 {
                1usize
            } else {
                0usize
            };
            for s_alt in 0..prob.num_spots {
                if s_alt == s_old
                    || prob.spot_chain[s_alt] != ch
                    || assigned_cnt[s_alt] >= prob.spot_stock[s_alt]
                    || has_spot(dst, aid_b, s_alt)
                    || prob.agent_daily_coll[aid_b].get(s_alt as i32)
                {
                    continue;
                }
                let sc = prob.spot_cell[s_alt];
                for ins_pos in 0..=rem_len {
                    let prev = if ins_pos == 0 {
                        prob.agent_cell[aid_b]
                    } else {
                        prob.spot_cell[dst.route[aid_b][ins_pos - 1] as usize]
                    };
                    let ds1 = prob.p_steps(leg_m, prev, sc);
                    let df1 = prob.p_fuel(leg_m, prev, sc);
                    if ds1 >= INF_DIST {
                        continue;
                    }
                    let (d_step, d_fuel) = if ins_pos < rem_len {
                        let nxt = prob.spot_cell[dst.route[aid_b][ins_pos] as usize];
                        let ds2 = prob.p_steps(leg_m, sc, nxt);
                        let df2 = prob.p_fuel(leg_m, sc, nxt);
                        let ds_old = prob.p_steps(leg_m, prev, nxt);
                        let df_old = prob.p_fuel(leg_m, prev, nxt);
                        if ds2 >= INF_DIST || ds_old >= INF_DIST {
                            continue;
                        }
                        (ds1 + ds2 - ds_old, df1 + df2 - df_old)
                    } else {
                        (ds1, df1)
                    };
                    let over_b = (cur_est_b + d_step - prob.day_steps).max(0);
                    let cost = (d_step + over_b * 12, d_fuel);
                    if cost < best_cost {
                        best_cost = cost;
                        best_choice = Some((aid_b, s_alt, ins_pos));
                    }
                }
            }
        }

        let Some((best_aid_b, best_alt, best_pos)) = best_choice else {
            return false;
        };
        dst.insert_visit(best_aid_b, best_pos, best_alt as i16);
        assigned_cnt[best_alt] += 1;

        // If cross-patrol transfer freed step budget on chosen_aid, try inserting an uncovered chain!
        if best_aid_b != chosen_aid && (dst.len[chosen_aid] as usize) < MAX_SPOTS - 1 {
            let mut cov_now = BitMask256::default();
            for &pa in &prob.patrol_ids[..prob.num_patrols] {
                for i in 0..dst.len[pa] as usize {
                    cov_now.set(prob.spot_chain[dst.route[pa][i] as usize]);
                }
            }
            let est_a = approx_route_steps(prob, dst, chosen_aid);
            let a_len = dst.len[chosen_aid] as usize;
            let mut best_u: Option<(usize, usize)> = None;
            let mut best_u_d = INF_DIST;
            for su in 0..prob.num_spots {
                let chu = prob.spot_chain[su];
                if cov_now.get(chu)
                    || assigned_cnt[su] >= prob.spot_stock[su]
                    || has_spot(dst, chosen_aid, su)
                    || prob.agent_daily_coll[chosen_aid].get(su as i32)
                {
                    continue;
                }
                let scu = prob.spot_cell[su];
                for pos in 0..=a_len {
                    let prev = if pos == 0 {
                        prob.agent_cell[chosen_aid]
                    } else {
                        prob.spot_cell[dst.route[chosen_aid][pos - 1] as usize]
                    };
                    let mut d = prob.p_steps(0, prev, scu);
                    if d >= INF_DIST {
                        continue;
                    }
                    if pos < a_len {
                        let nxt = prob.spot_cell[dst.route[chosen_aid][pos] as usize];
                        d += prob.p_steps(0, scu, nxt) - prob.p_steps(0, prev, nxt);
                    }
                    if est_a + d <= prob.day_steps + 2 && d < best_u_d {
                        best_u_d = d;
                        best_u = Some((su, pos));
                    }
                }
            }
            if let Some((su, pos)) = best_u {
                dst.insert_visit(chosen_aid, pos, su as i16);
            }
        }
        return true;
    }

    if op_type != 8 {
        return false;
    }

    // Op 8: Uncovered-Anchor Spatial (Shaw) Ruin + Fuel/Refuel-Aware Regret-2 GTSP Repair
    let mut ch_cnt = [0i32; MAX_CHAINS];
    let mut pre_cov = BitMask256::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for i in 0..dst.len[aid] as usize {
            let spu = dst.route[aid][i] as usize;
            let chu = prob.spot_chain[spu] as usize;
            pre_cov.set(chu as i32);
            if chu < MAX_CHAINS {
                ch_cnt[chu] += 1;
            }
        }
    }
    let mut anchor_cell = -1i32;
    if rng.rand_f64() < 0.60 {
        let mut uncov_s = [0usize; MAX_SPOTS];
        let mut usc = 0usize;
        for s in 0..prob.num_spots {
            if assigned_cnt[s] < prob.spot_stock[s] && !pre_cov.get(prob.spot_chain[s]) {
                uncov_s[usc] = s;
                usc += 1;
            }
        }
        if usc > 0 {
            anchor_cell = prob.spot_cell[uncov_s[rng.rand_int(usc)]];
        }
    }

    let k_rm = total_assigned.min(2 + rng.rand_int(5));
    for _ in 0..k_rm {
        if anchor_cell >= 0 && rng.rand_f64() < 0.75 {
            let mut b_rm: Option<(usize, usize)> = None;
            let mut b_dist = INF_DIST;
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                for i in 0..dst.len[aid] as usize {
                    let spu = dst.route[aid][i] as usize;
                    let chu = prob.spot_chain[spu] as usize;
                    let mut d = prob.p_steps(0, anchor_cell, prob.spot_cell[spu]);
                    if chu < MAX_CHAINS && ch_cnt[chu] >= 2 {
                        d -= 8;
                    }
                    d += rng.rand_int(5) as i32;
                    if d < b_dist {
                        b_dist = d;
                        b_rm = Some((aid, i));
                    }
                }
            }
            if let Some((aid, pos)) = b_rm {
                let rm_s = dst.route[aid][pos] as usize;
                assigned_cnt[rm_s] -= 1;
                let chu = prob.spot_chain[rm_s] as usize;
                if chu < MAX_CHAINS {
                    ch_cnt[chu] -= 1;
                }
                dst.remove_visit(aid, pos);
                continue;
            }
        }
        let mut ne = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                ne[nc] = aid;
                nc += 1;
            }
        }
        if nc == 0 {
            break;
        }
        let aid = ne[rng.rand_int(nc)];
        let len = dst.len[aid] as usize;
        let mut dpos = [0usize; MAX_SPOTS];
        let mut dc = 0usize;
        for i in 0..len {
            let chu = prob.spot_chain[dst.route[aid][i] as usize] as usize;
            if chu < MAX_CHAINS && ch_cnt[chu] >= 2 {
                dpos[dc] = i;
                dc += 1;
            }
        }
        let pos = if dc > 0 && rng.rand_f64() < 0.50 {
            dpos[rng.rand_int(dc)]
        } else {
            rng.rand_int(len)
        };
        let rm_s = dst.route[aid][pos] as usize;
        assigned_cnt[rm_s] -= 1;
        let chu = prob.spot_chain[rm_s] as usize;
        if chu < MAX_CHAINS {
            ch_cnt[chu] -= 1;
        }
        dst.remove_visit(aid, pos);
    }

    let mut est_t = [0i32; MAX_AGENTS];
    let mut est_f = [0i32; MAX_AGENTS];
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        est_t[aid] = approx_route_steps(prob, dst, aid);
        if dst.mid_refuel[aid][0] >= 0 && prob.num_tankers > 0 {
            est_f[aid] = prob.fuel_limit;
        } else {
            let mut burn = 0i32;
            let mut prev = prob.agent_cell[aid];
            for i in 0..dst.len[aid] as usize {
                let sc = prob.spot_cell[dst.route[aid][i] as usize];
                let bf = prob.p_fuel(1, prev, sc);
                if bf < INF_DIST {
                    burn += bf;
                }
                prev = sc;
            }
            est_f[aid] = (prob.agent_fuel[aid] - burn).max(0);
        }
    }

    let mut cov_ch = BitMask256::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for i in 0..dst.len[aid] as usize {
            cov_ch.set(prob.spot_chain[dst.route[aid][i] as usize]);
        }
    }
    let use_regret = rng.rand_f64() < 0.65;
    for _ in 0..=k_rm + 2 {
        let mut best_score = -1.0f64;
        let mut b_aid: Option<usize> = None;
        let mut b_s = 0usize;
        let mut b_pos = 0usize;
        let mut b_d = 0i32;
        let mut b_df = 0i32;

        if use_regret {
            let mut best_regret = i32::MIN;
            for ch in 0..prob.num_chains {
                if cov_ch.get(ch as i32) {
                    continue;
                }
                let mut best1 = INF_DIST;
                let mut best2 = INF_DIST;
                let mut c1: Option<(usize, usize, usize, i32, i32)> = None;
                let mut best1_aid = usize::MAX;
                for s in 0..prob.num_spots {
                    if prob.spot_chain[s] != ch as i32 || assigned_cnt[s] >= prob.spot_stock[s] {
                        continue;
                    }
                    let sc = prob.spot_cell[s];
                    for &aid in &prob.patrol_ids[..prob.num_patrols] {
                        if has_spot(dst, aid, s)
                            || prob.agent_daily_coll[aid].get(s as i32)
                            || dst.len[aid] as usize >= MAX_SPOTS - 1
                        {
                            continue;
                        }
                        let len = dst.len[aid] as usize;
                        let mut aid_best = INF_DIST;
                        let mut aid_cand: Option<(usize, i32, i32)> = None;
                        for pos in 0..=len {
                            let prev_c = if pos == 0 {
                                prob.agent_cell[aid]
                            } else {
                                prob.spot_cell[dst.route[aid][pos - 1] as usize]
                            };
                            let m_use = if est_f[aid] < 16 { 1 } else { 0 };
                            let mut d = prob.p_steps(m_use, prev_c, sc);
                            let mut df = prob.p_fuel(m_use, prev_c, sc);
                            if d >= INF_DIST {
                                continue;
                            }
                            if pos < len {
                                let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                                d += prob.p_steps(m_use, sc, nxt_c)
                                    - prob.p_steps(m_use, prev_c, nxt_c);
                                df += prob.p_fuel(m_use, sc, nxt_c)
                                    - prob.p_fuel(m_use, prev_c, nxt_c);
                            }
                            if df > est_f[aid] && prob.num_tankers == 0 {
                                continue;
                            }
                            let ref_pen = if df > est_f[aid] { 8 } else { 0 };
                            let over = (est_t[aid] + d + ref_pen - prob.day_steps).max(0);
                            if over > 6 {
                                continue;
                            }
                            let eff_c = d + ref_pen + over * 14;
                            if eff_c < aid_best {
                                aid_best = eff_c;
                                aid_cand = Some((pos, d, df.max(0)));
                            }
                        }
                        if let Some((pos, d, df)) = aid_cand {
                            if aid_best < best1 {
                                if best1_aid != aid {
                                    best2 = best1;
                                }
                                best1 = aid_best;
                                best1_aid = aid;
                                c1 = Some((aid, s, pos, d, df));
                            } else if aid != best1_aid && aid_best < best2 {
                                best2 = aid_best;
                            }
                        }
                    }
                }
                if let Some((aid, s, pos, d, df)) = c1 {
                    let new_b = if !prob.match_chain_mask.get(ch as i32)
                        || prob.rescue_priority_mask.get(ch as i32)
                    {
                        500
                    } else {
                        0
                    };
                    let reg = (best2.min(180) - best1) * 4 - best1 + new_b + rng.rand_int(5) as i32;
                    if reg > best_regret {
                        best_regret = reg;
                        b_aid = Some(aid);
                        b_s = s;
                        b_pos = pos;
                        b_d = d;
                        b_df = df;
                    }
                }
            }
        }

        if b_aid.is_none() {
            for s in 0..prob.num_spots {
                if assigned_cnt[s] >= prob.spot_stock[s] {
                    continue;
                }
                let ch = prob.spot_chain[s];
                let prize = if !cov_ch.get(ch) {
                    if !prob.match_chain_mask.get(ch) || prob.rescue_priority_mask.get(ch) {
                        40_000.0
                    } else {
                        8_000.0
                    }
                } else {
                    14.0
                };
                let sc = prob.spot_cell[s];
                for &aid in &prob.patrol_ids[..prob.num_patrols] {
                    if has_spot(dst, aid, s)
                        || prob.agent_daily_coll[aid].get(s as i32)
                        || dst.len[aid] as usize >= MAX_SPOTS - 1
                    {
                        continue;
                    }
                    let len = dst.len[aid] as usize;
                    let m_use = if est_f[aid] < 16 { 1 } else { 0 };
                    for pos in 0..=len {
                        let prev_c = if pos == 0 {
                            prob.agent_cell[aid]
                        } else {
                            prob.spot_cell[dst.route[aid][pos - 1] as usize]
                        };
                        let mut d = prob.p_steps(m_use, prev_c, sc);
                        let mut df = prob.p_fuel(m_use, prev_c, sc);
                        if d >= INF_DIST {
                            continue;
                        }
                        if pos < len {
                            let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                            d += prob.p_steps(m_use, sc, nxt_c)
                                - prob.p_steps(m_use, prev_c, nxt_c);
                            df += prob.p_fuel(m_use, sc, nxt_c)
                                - prob.p_fuel(m_use, prev_c, nxt_c);
                        }
                        if df > est_f[aid] && prob.num_tankers == 0 {
                            continue;
                        }
                        let over = (est_t[aid] + d - prob.day_steps).max(0);
                        if over > 8 {
                            continue;
                        }
                        let val = prize / ((d + over * 12) as f64 + rng.rand_f64() * 0.5).max(1.0);
                        if val > best_score {
                            best_score = val;
                            b_aid = Some(aid);
                            b_s = s;
                            b_pos = pos;
                            b_d = d;
                            b_df = df.max(0);
                        }
                    }
                }
            }
        }

        if let Some(aid) = b_aid {
            dst.insert_visit(aid, b_pos, b_s as i16);
            est_t[aid] += b_d;
            if b_df > est_f[aid] && prob.num_tankers > 0 {
                if dst.mid_refuel[aid][0] < 0 {
                    dst.mid_refuel[aid][0] = 0;
                    normalize_refuels(dst, aid);
                }
                est_f[aid] = (prob.fuel_limit - b_df).max(0);
            } else {
                est_f[aid] = (est_f[aid] - b_df).max(0);
            }
            assigned_cnt[b_s] += 1;
            cov_ch.set(prob.spot_chain[b_s]);
        } else {
            break;
        }
    }
    true
}

pub(crate) fn pack_state_tours(
    num_agents: usize,
    st: &CandidateState,
) -> ([i32; MAX_AGENTS + 1], Vec<i32>) {
    let na = num_agents.min(MAX_AGENTS);
    let mut offs = [0i32; MAX_AGENTS + 1];
    let mut flat = Vec::new();
    for a in 0..na {
        offs[a] = flat.len() as i32;
        let len = st.len[a] as usize;
        for i in 0..len {
            flat.push(st.route[a][i] as i32);
        }
    }
    offs[na] = flat.len() as i32;
    (offs, flat)
}

pub(crate) fn solve_day_core_det(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    max_iters_per_island: u64,
    cap_ms: Option<f64>,
    seed: u64,
    threads: usize,
) -> FlatPlan {
    let nt = threads.max(1);
    solve_day_core_det_islands(
        prob,
        warm1,
        warm2,
        max_iters_per_island,
        cap_ms,
        seed,
        nt,
        nt,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_day_core_det_islands(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    max_iters_per_island: u64,
    cap_ms: Option<f64>,
    seed: u64,
    num_islands: usize,
    threads: usize,
) -> FlatPlan {
    solve_day_core_det_with_shadow_islands(
        prob,
        warm1,
        warm2,
        max_iters_per_island,
        cap_ms,
        seed,
        num_islands,
        threads,
        experiment_enabled("HEXUDON_SHADOW_REJECT"),
    )
}

#[cfg(test)]
fn solve_day_core_det_with_shadow(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    max_iters_per_island: u64,
    cap_ms: Option<f64>,
    seed: u64,
    threads: usize,
    observe_optimistic: bool,
) -> FlatPlan {
    let nt = threads.max(1);
    solve_day_core_det_with_shadow_islands(
        prob,
        warm1,
        warm2,
        max_iters_per_island,
        cap_ms,
        seed,
        nt,
        nt,
        observe_optimistic,
    )
}

#[allow(clippy::too_many_arguments)]
fn solve_day_core_det_with_shadow_islands(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    max_iters_per_island: u64,
    cap_ms: Option<f64>,
    seed: u64,
    num_islands: usize,
    threads: usize,
    observe_optimistic: bool,
) -> FlatPlan {
    let ni = num_islands.max(1);
    let worker_threads = threads.clamp(1, ni);
    let warm1_off_opt = warm1.map(|(o, _)| o);
    let warm1_spots_opt = warm1.map(|(_, s)| s);
    let warm2_off_opt = warm2.map(|(o, _)| o);
    let warm2_spots_opt = warm2.map(|(_, s)| s);
    let deadline_opt =
        cap_ms.map(|ms| Instant::now() + Duration::from_micros((ms.max(1.0) * 1000.0) as u64));

    let mut base_ws = Box::new(DecodeWorkspace::new());
    base_ws.observe_optimistic = observe_optimistic;
    let empty_st = CandidateState::default();
    let mut best_plan = FlatPlan::default();
    let mut best_m = DecodedMetrics::default();
    decode_and_score(prob, &empty_st, &mut base_ws, &mut best_plan, &mut best_m);
    if deadline_opt.is_some_and(|dl| Instant::now() >= dl) {
        return best_plan;
    }
    let mut best_key = if best_m.valid {
        (best_m.objective, i64::MAX)
    } else {
        (i64::MIN / 2, i64::MAX)
    };

    let eval_island = |tid: usize,
                       isl_deadline: Option<Instant>,
                       ws: &mut DecodeWorkspace|
     -> (i64, Option<FlatPlan>) {
        if isl_deadline.is_some_and(|dl| Instant::now() >= dl) {
            return (i64::MIN / 2, None);
        }
        let mut rng =
            SplitMix64::new(seed ^ ((tid as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
        let mut cur_st = Box::new(CandidateState::default());
        init_island_candidate(
            prob,
            tid,
            warm1_off_opt,
            warm1_spots_opt,
            warm2_off_opt,
            warm2_spots_opt,
            &mut rng,
            &mut cur_st,
        );
        if isl_deadline.is_some_and(|dl| Instant::now() >= dl) {
            return (i64::MIN / 2, None);
        }
        let mut cur_plan = Box::new(FlatPlan::default());
        let mut cand_plan = Box::new(FlatPlan::default());
        let mut best_isl_plan = Box::new(FlatPlan::default());
        let mut cur_m = DecodedMetrics::default();
        let mut cand_m = DecodedMetrics::default();
        decode_and_score(prob, &cur_st, ws, &mut cur_plan, &mut cur_m);
        let mut best_isl_obj = if cur_m.valid {
            best_isl_plan.offsets = cur_plan.offsets;
            best_isl_plan.total_len = cur_plan.total_len;
            let tl = cur_plan.total_len;
            best_isl_plan.kinds[..tl].copy_from_slice(&cur_plan.kinds[..tl]);
            best_isl_plan.vals[..tl].copy_from_slice(&cur_plan.vals[..tl]);
            canonicalize_state(&mut cur_st, &cur_m, prob);
            cur_m.objective
        } else {
            i64::MIN / 2
        };

        let t_start = match tid % 4 {
            0 => 4_500_000.0,
            1 => 600_000.0,
            2 => 160_000.0,
            _ => 35_000.0,
        };
        let t_end = 600.0f64;
        let ratio = t_end / t_start;
        let mut weights = [
            2.4,
            1.0,
            1.6,
            if prob.num_patrols >= 2 { 1.6 } else { 0.0 },
            if prob.num_patrols >= 2 { 1.6 } else { 0.0 },
            2.8,
            if prob.num_patrols >= 2 { 1.1 } else { 0.0 },
            if prob.num_tankers > 0 { 1.8 } else { 0.0 },
            2.4,
            if prob.has_multi_spot_chains { 2.2 } else { 0.0 },
        ];
        let mut cand_st = Box::new(CandidateState::default());
        let mut temp = t_start;
        let mut shadow = ShadowRejectStats::default();
        let denom = max_iters_per_island.max(1) as f64;

        for iter in 0..max_iters_per_island {
            if (iter & 3) == 0 && isl_deadline.is_some_and(|dl| Instant::now() >= dl) {
                break;
            }
            if (iter & 63) == 0 {
                let frac = (iter as f64 / denom).min(1.0);
                temp = t_start * ratio.powf(frac);
            }
            let wsum: f64 = weights.iter().sum();
            let mut pick = rng.rand_f64() * wsum;
            let mut op = 8usize;
            for (k, &w) in weights.iter().enumerate() {
                if w <= 0.0 {
                    continue;
                }
                pick -= w;
                if pick <= 0.0 {
                    op = k;
                    break;
                }
            }
            if !mutate_candidate(prob, &cur_st, &mut cand_st, op, &mut rng) {
                continue;
            }
            decode_and_score(prob, &cand_st, ws, &mut cand_plan, &mut cand_m);
            if !cand_m.valid {
                continue;
            }
            if ws.archive_tail_visits
                && cand_m.objective > best_isl_obj
                && isl_deadline.is_none_or(|dl| Instant::now() < dl)
            {
                if let Some((next_st, next_plan, next_m)) =
                    rewrite_elite_tail(prob, &cand_st, &cand_plan, &cand_m, ws)
                {
                    *cand_st = next_st;
                    *cand_plan = next_plan;
                    cand_m = next_m;
                }
            }
            let record = cand_m.objective > best_isl_obj;
            if record {
                best_isl_obj = cand_m.objective;
                best_isl_plan.offsets = cand_plan.offsets;
                best_isl_plan.total_len = cand_plan.total_len;
                let tl = cand_plan.total_len;
                best_isl_plan.kinds[..tl].copy_from_slice(&cand_plan.kinds[..tl]);
                best_isl_plan.vals[..tl].copy_from_slice(&cand_plan.vals[..tl]);
            }
            let delta = cand_m.objective - cur_m.objective;
            let accept =
                delta >= 0 || (temp > 1.0 && rng.rand_f64() < ((delta as f64) / temp).exp());
            shadow.observe(&cand_m, cur_m.objective, temp, accept, record);
            if accept {
                if cand_m.objective > cur_m.objective {
                    weights[op] = (weights[op] * 0.98 + 0.15).min(10.0);
                } else {
                    weights[op] = (weights[op] * 0.995 + 0.005).max(0.2);
                }
                canonicalize_state(&mut cand_st, &cand_m, prob);
                std::mem::swap(&mut cur_st, &mut cand_st);
                cur_m = cand_m;
            } else {
                weights[op] = (weights[op] * 0.997).max(0.2);
            }
        }
        shadow.log("deterministic", tid);
        if best_isl_obj > i64::MIN / 4 {
            (best_isl_obj, Some(*best_isl_plan))
        } else {
            (i64::MIN / 2, None)
        }
    };

    let mut slot_outs: Vec<(i64, Option<FlatPlan>)> = (0..ni).map(|_| (i64::MIN / 2, None)).collect();
    if worker_threads == 1 {
        for (tid, out_slot) in slot_outs.iter_mut().enumerate() {
            let isl_dl = deadline_opt.map(|dl| {
                let now = Instant::now();
                if now >= dl {
                    dl
                } else {
                    let rem_isl = (ni - tid).max(1) as f64;
                    let slice = dl.saturating_duration_since(now).as_secs_f64() / rem_isl;
                    (now + Duration::from_secs_f64(slice)).min(dl)
                }
            });
            if isl_dl.is_some_and(|dl| Instant::now() >= dl) {
                break;
            }
            *out_slot = eval_island(tid, isl_dl, &mut base_ws);
        }
    } else {
        let num_waves = ni.div_ceil(worker_threads).max(1);
        for (w_idx, out_chunk) in slot_outs.chunks_mut(worker_threads).enumerate() {
            let wave_dl = deadline_opt.map(|dl| {
                let now = Instant::now();
                if now >= dl {
                    dl
                } else {
                    let rem_w = (num_waves - w_idx).max(1) as f64;
                    let slice = dl.saturating_duration_since(now).as_secs_f64() / rem_w;
                    (now + Duration::from_secs_f64(slice)).min(dl)
                }
            });
            if wave_dl.is_some_and(|dl| Instant::now() >= dl) {
                break;
            }
            let base_tid = w_idx * worker_threads;
            let eval_ref = &eval_island;
            thread::scope(|scope| {
                for (off, out_slot) in out_chunk.iter_mut().enumerate() {
                    let tid = base_tid + off;
                    scope.spawn(move || {
                        let mut ws = Box::new(DecodeWorkspace::new());
                        ws.observe_optimistic = observe_optimistic;
                        *out_slot = eval_ref(tid, wave_dl, &mut ws);
                    });
                }
            });
        }
    }

    for (tid, (obj, plan_opt)) in slot_outs.into_iter().enumerate() {
        if let Some(pl) = plan_opt {
            let key = (obj, -(tid as i64));
            if key > best_key {
                best_key = key;
                best_plan = pl;
            }
        }
    }
    best_plan
}

pub(crate) fn solve_day_core(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    rem_ms: f64,
    seed: u64,
    threads: usize,
) -> (FlatPlan, DecodedMetrics, CandidateState, u64) {
    solve_day_core_with_init(prob, warm1, warm2, None, 1.0, rem_ms, seed, threads)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_day_core_with_init(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    init_state: Option<&CandidateState>,
    temp_scale: f64,
    rem_ms: f64,
    seed: u64,
    threads: usize,
) -> (FlatPlan, DecodedMetrics, CandidateState, u64) {
    let (plan, metrics, state, iters, _islands, _es) = solve_day_core_ext(
        prob,
        warm1,
        warm2,
        init_state,
        temp_scale,
        rem_ms,
        seed,
        threads,
        None,
    );
    (plan, metrics, state, iters)
}

#[derive(Clone, Copy, Debug)]
enum EarlyStopPolicy {
    Tier1 {
        chain_ceiling: i32,
    },
    Tier2Wave1 {
        chain_ceiling: i32,
        udon_ceiling: i32,
    },
    Tier2Wave2 {
        chain_ceiling: i32,
    },
}

#[allow(clippy::too_many_arguments)]
fn solve_day_core_ext(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    init_state: Option<&CandidateState>,
    temp_scale: f64,
    rem_ms: f64,
    seed: u64,
    threads: usize,
    early_stop: Option<EarlyStopPolicy>,
) -> (FlatPlan, DecodedMetrics, CandidateState, u64, Vec<FlatPlan>, bool) {
    let t_core = Instant::now();
    let eff_ms = rem_ms.max(1.0);
    let deadline = t_core + Duration::from_micros((eff_ms * 972.0) as u64);
    let (es_enabled, es_ceil, es_min_elapsed_us, es_plateau_us, es_udon_ceil) = match early_stop {
        None => (false, 0, 0, 0, None),
        Some(EarlyStopPolicy::Tier1 { chain_ceiling }) => (
            true,
            chain_ceiling,
            ((eff_ms * 0.25).clamp(100.0, 1_400.0) * 1000.0) as u64,
            ((eff_ms * 0.15).clamp(70.0, 750.0) * 1000.0) as u64,
            None,
        ),
        Some(EarlyStopPolicy::Tier2Wave1 {
            chain_ceiling,
            udon_ceiling,
        }) => (
            true,
            chain_ceiling,
            ((eff_ms * 0.35).clamp(1_400.0, 5_500.0) * 1000.0) as u64,
            ((eff_ms * 0.18).clamp(900.0, 2_200.0) * 1000.0) as u64,
            Some(udon_ceiling),
        ),
        Some(EarlyStopPolicy::Tier2Wave2 { chain_ceiling }) => (
            true,
            chain_ceiling,
            ((eff_ms * 0.25).clamp(600.0, 1_500.0) * 1000.0) as u64,
            ((eff_ms * 0.20).clamp(500.0, 1_200.0) * 1000.0) as u64,
            None,
        ),
    };

    struct SharedBest {
        plan: FlatPlan,
        metrics: DecodedMetrics,
        state: CandidateState,
        sig_obj: i64,
        sig_chains: i32,
        sig_udons: i32,
        elites: Vec<(u64, u64, Box<CandidateState>, DecodedMetrics)>,
    }

    let push_elite = |elites: &mut Vec<(u64, u64, Box<CandidateState>, DecodedMetrics)>,
                      st: &CandidateState,
                      m: DecodedMetrics,
                      na: usize| {
        let sig = st.route_signature(na);
        if let Some(pos) = elites.iter().position(|x| x.0 == sig) {
            if m.objective > elites[pos].3.objective {
                elites[pos].2.copy_active_from(st, na);
                elites[pos].3 = m;
                elites.sort_unstable_by(|a, b| b.3.objective.cmp(&a.3.objective));
            }
            return;
        }
        let bsig = st.basin_signature(na);
        let mut same_basin_cnt = 0usize;
        let mut worst_same_pos: Option<usize> = None;
        for (idx, item) in elites.iter().enumerate() {
            if item.1 == bsig {
                same_basin_cnt += 1;
                worst_same_pos = Some(idx);
            }
        }
        if same_basin_cnt >= 2 {
            if let Some(wp) = worst_same_pos {
                if m.objective > elites[wp].3.objective {
                    elites[wp].0 = sig;
                    elites[wp].1 = bsig;
                    elites[wp].2.copy_active_from(st, na);
                    elites[wp].3 = m;
                    elites.sort_unstable_by(|a, b| b.3.objective.cmp(&a.3.objective));
                }
            }
            return;
        }
        if elites.len() < 16 {
            let mut c_st = Box::new(CandidateState::default());
            c_st.copy_active_from(st, na);
            elites.push((sig, bsig, c_st, m));
            elites.sort_unstable_by(|a, b| b.3.objective.cmp(&a.3.objective));
        } else if m.objective > elites[15].3.objective {
            elites[15].0 = sig;
            elites[15].1 = bsig;
            elites[15].2.copy_active_from(st, na);
            elites[15].3 = m;
            elites.sort_unstable_by(|a, b| b.3.objective.cmp(&a.3.objective));
        }
    };

    let global_best_obj = AtomicI64::new(i64::MIN / 2);
    let best_daily_chains = AtomicI64::new(0);
    let best_udons = AtomicI64::new(0);
    let last_improve_us = AtomicU64::new(0);
    let early_stop_flag = AtomicBool::new(false);
    let total_iters = AtomicU64::new(0);
    let island_plans: Mutex<Vec<FlatPlan>> = Mutex::new(Vec::with_capacity(threads.max(1)));
    let shared_best = Mutex::new(SharedBest {
        plan: FlatPlan::default(),
        metrics: DecodedMetrics::default(),
        state: CandidateState::default(),
        sig_obj: i64::MIN / 2,
        sig_chains: 0,
        sig_udons: 0,
        elites: Vec::with_capacity(16),
    });

    {
        let mut ws = Box::new(DecodeWorkspace::new());
        let empty_st = CandidateState::default();
        let mut tmp_p = FlatPlan::default();
        let mut tmp_m = DecodedMetrics::default();
        decode_and_score(prob, &empty_st, &mut ws, &mut tmp_p, &mut tmp_m);
        if tmp_m.valid {
            global_best_obj.store(tmp_m.objective, AtomicOrd::Relaxed);
            best_daily_chains.store(tmp_m.daily_chains as i64, AtomicOrd::Relaxed);
            best_udons.store(tmp_m.udons as i64, AtomicOrd::Relaxed);
            let mut sb = shared_best.lock().unwrap();
            sb.plan = tmp_p;
            sb.metrics = tmp_m;
            sb.state = empty_st.clone();
            sb.sig_obj = tmp_m.objective;
            sb.sig_chains = tmp_m.daily_chains;
            sb.sig_udons = tmp_m.udons;
            push_elite(&mut sb.elites, &empty_st, tmp_m, prob.num_agents);
        }
        if let Some(st0) = init_state {
            let mut init_p = FlatPlan::default();
            let mut init_m = DecodedMetrics::default();
            decode_and_score(prob, st0, &mut ws, &mut init_p, &mut init_m);
            if init_m.valid {
                let mut sb = shared_best.lock().unwrap();
                push_elite(&mut sb.elites, st0, init_m, prob.num_agents);
                if init_m.objective > global_best_obj.load(AtomicOrd::Relaxed) {
                    global_best_obj.store(init_m.objective, AtomicOrd::Relaxed);
                    best_daily_chains.store(init_m.daily_chains as i64, AtomicOrd::Relaxed);
                    best_udons.store(init_m.udons as i64, AtomicOrd::Relaxed);
                    sb.plan = init_p;
                    sb.metrics = init_m;
                    sb.state.copy_active_from(st0, prob.num_agents);
                    sb.sig_obj = init_m.objective;
                    sb.sig_chains = init_m.daily_chains;
                    sb.sig_udons = init_m.udons;
                }
            }
        }
    }

    let warm1_off_opt = warm1.map(|(o, _)| o);
    let warm1_spots_opt = warm1.map(|(_, s)| s);
    let warm2_off_opt = warm2.map(|(o, _)| o);
    let warm2_spots_opt = warm2.map(|(_, s)| s);

    thread::scope(|scope| {
        for tid in 0..threads.max(1) {
            let prob_ref = prob;
            let obj_ref = &global_best_obj;
            let chains_ref = &best_daily_chains;
            let udons_ref = &best_udons;
            let imp_us_ref = &last_improve_us;
            let es_flag_ref = &early_stop_flag;
            let best_ref = &shared_best;
            let iters_ref = &total_iters;
            let islands_ref = &island_plans;
            scope.spawn(move || {
                let mut rng =
                    SplitMix64::new(seed ^ ((tid as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
                let mut ws = Box::new(DecodeWorkspace::new());
                ws.archive_tail_visits = true;
                let mut cur_st = Box::new(CandidateState::default());
                if let Some(st0) = init_state {
                    if temp_scale <= 0.20
                        || (tid >= 6 && (tid % 4 == 0 || (temp_scale < 0.8 && tid % 2 == 0)))
                    {
                        cur_st.copy_active_from(st0, prob_ref.num_agents);
                    } else {
                        init_island_candidate(
                            prob_ref,
                            tid,
                            warm1_off_opt,
                            warm1_spots_opt,
                            warm2_off_opt,
                            warm2_spots_opt,
                            &mut rng,
                            &mut cur_st,
                        );
                    }
                } else {
                    init_island_candidate(
                        prob_ref,
                        tid,
                        warm1_off_opt,
                        warm1_spots_opt,
                        warm2_off_opt,
                        warm2_spots_opt,
                        &mut rng,
                        &mut cur_st,
                    );
                }

                let mut cur_plan = Box::new(FlatPlan::default());
                let mut cand_plan = Box::new(FlatPlan::default());
                let mut island_best_plan = Box::new(FlatPlan::default());
                let mut has_island_best = false;
                let mut cur_m = DecodedMetrics::default();
                let mut cand_m = DecodedMetrics::default();

                decode_and_score(prob_ref, &cur_st, &mut ws, &mut cur_plan, &mut cur_m);
                let mut island_best_obj = if cur_m.valid {
                    island_best_plan.copy_active_from(&cur_plan);
                    has_island_best = true;
                    canonicalize_state(&mut cur_st, &cur_m, prob_ref);
                    cur_m.objective
                } else {
                    i64::MIN / 2
                };

                if cur_m.valid {
                    let mut sb = best_ref.lock().unwrap();
                    push_elite(&mut sb.elites, &cur_st, cur_m, prob_ref.num_agents);
                    if cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                        obj_ref.store(cur_m.objective, AtomicOrd::Relaxed);
                        chains_ref.store(cur_m.daily_chains as i64, AtomicOrd::Relaxed);
                        udons_ref.store(cur_m.udons as i64, AtomicOrd::Relaxed);
                        if cur_m.daily_chains > sb.sig_chains
                            || cur_m.udons > sb.sig_udons
                            || cur_m.objective.saturating_sub(sb.sig_obj) >= 20_000
                        {
                            sb.sig_chains = cur_m.daily_chains;
                            sb.sig_udons = cur_m.udons;
                            sb.sig_obj = cur_m.objective;
                            imp_us_ref
                                .store(t_core.elapsed().as_micros() as u64, AtomicOrd::Relaxed);
                        }
                        sb.plan.copy_active_from(&cur_plan);
                        sb.metrics = cur_m;
                        sb.state.copy_active_from(&cur_st, prob_ref.num_agents);
                    }
                }

                let base_temp = match tid % 4 {
                    0 => 4_500_000.0,
                    1 => 850_000.0,
                    2 => 200_000.0,
                    _ => 42_000.0,
                };
                let t_end_temp = 600.0f64;
                let t_start_temp = (base_temp * temp_scale).max(t_end_temp * 2.0);
                let temp_ratio = t_end_temp / t_start_temp;
                let mut weights = [
                    2.4,
                    1.0,
                    1.6,
                    if prob_ref.num_patrols >= 2 { 1.6 } else { 0.0 },
                    if prob_ref.num_patrols >= 2 { 1.6 } else { 0.0 },
                    2.8,
                    if prob_ref.num_patrols >= 2 { 1.1 } else { 0.0 },
                    if prob_ref.num_tankers > 0 { 1.8 } else { 0.0 },
                    2.5,
                    if prob_ref.has_multi_spot_chains { 2.2 } else { 0.0 },
                ];
                let mut local_iters = 0u64;
                let mut stag_iters = 0u64;
                let mut reheat_mult = 1.0f64;
                let mut temp = t_start_temp;
                let mut cand_st = Box::new(CandidateState::default());
                let mut shadow = ShadowRejectStats::default();

                loop {
                    if (local_iters & 7) == 0
                        && (es_flag_ref.load(AtomicOrd::Relaxed) || Instant::now() >= deadline)
                    {
                        break;
                    }
                    if (local_iters & 63) == 0 {
                        let now_el = t_core.elapsed();
                        if es_enabled
                            && chains_ref.load(AtomicOrd::Relaxed) >= es_ceil as i64
                        {
                            let now_us = now_el.as_micros() as u64;
                            let stall_us =
                                now_us.saturating_sub(imp_us_ref.load(AtomicOrd::Relaxed));
                            let fast_saturated = es_udon_ceil.is_some_and(|uc| {
                                uc > 0 && udons_ref.load(AtomicOrd::Relaxed) >= uc as i64
                            }) && now_us >= 400_000
                                && stall_us >= 250_000;
                            let converged =
                                now_us >= es_min_elapsed_us && stall_us >= es_plateau_us;
                            if fast_saturated || converged {
                                es_flag_ref.store(true, AtomicOrd::Relaxed);
                                break;
                            }
                        }
                        let frac = (now_el.as_secs_f64() * 1000.0 / eff_ms).min(1.0);
                        reheat_mult = (reheat_mult * 0.96).max(1.0);
                        temp = (t_start_temp * temp_ratio.powf(frac) * reheat_mult)
                            .min(t_start_temp);
                    }
                    local_iters += 1;
                    stag_iters += 1;

                    // Stagnation-triggered diverse archive migration + independent odd-thread re-init
                    if stag_iters >= 36_000 {
                        stag_iters = 0;
                        reheat_mult = 6.0;
                        if (tid & 1) == 1 {
                            init_island_candidate(
                                prob_ref,
                                tid.wrapping_add((local_iters as usize >> 12) & 7),
                                warm1_off_opt,
                                warm1_spots_opt,
                                warm2_off_opt,
                                warm2_spots_opt,
                                &mut rng,
                                &mut cand_st,
                            );
                            decode_and_score(
                                prob_ref,
                                &cand_st,
                                &mut ws,
                                &mut cand_plan,
                                &mut cand_m,
                            );
                            if cand_m.valid {
                                canonicalize_state(&mut cand_st, &cand_m, prob_ref);
                                std::mem::swap(&mut cur_st, &mut cand_st);
                                cur_m = cand_m;
                            }
                        } else {
                            let pulled = {
                                let sb = best_ref.lock().unwrap();
                                if !sb.elites.is_empty() {
                                    let pick_e = rng.rand_int(sb.elites.len());
                                    cur_st.copy_active_from(
                                        &sb.elites[pick_e].2,
                                        prob_ref.num_agents,
                                    );
                                    cur_m = sb.elites[pick_e].3;
                                    true
                                } else {
                                    false
                                }
                            };
                            if pulled
                                && mutate_candidate(prob_ref, &cur_st, &mut cand_st, 8, &mut rng)
                            {
                                decode_and_score(
                                    prob_ref,
                                    &cand_st,
                                    &mut ws,
                                    &mut cand_plan,
                                    &mut cand_m,
                                );
                                if cand_m.valid {
                                    canonicalize_state(&mut cand_st, &cand_m, prob_ref);
                                    std::mem::swap(&mut cur_st, &mut cand_st);
                                    cur_m = cand_m;
                                }
                            }
                        }
                    }

                    let wsum: f64 = weights.iter().sum();
                    let mut pick = rng.rand_f64() * wsum;
                    let mut op = 8usize;
                    for (k, &w) in weights.iter().enumerate() {
                        if w <= 0.0 {
                            continue;
                        }
                        pick -= w;
                        if pick <= 0.0 {
                            op = k;
                            break;
                        }
                    }

                    if !mutate_candidate(prob_ref, &cur_st, &mut cand_st, op, &mut rng) {
                        continue;
                    }
                    let reject_floor = if cur_m.valid {
                        let sa_floor = if temp > 1.0 {
                            cur_m.objective.saturating_sub((14.0 * temp) as i64)
                        } else {
                            cur_m.objective
                        };
                        sa_floor.min(island_best_obj)
                    } else {
                        i64::MIN
                    };
                    decode_and_score_screened(
                        prob_ref,
                        &cand_st,
                        &mut ws,
                        &mut cand_plan,
                        &mut cand_m,
                        reject_floor,
                    );
                    if !cand_m.valid {
                        continue;
                    }

                    if cand_m.objective > island_best_obj && Instant::now() < deadline {
                        let mut edu_st = (*cand_st).clone();
                        let mut local_assigned = [0i32; MAX_SPOTS];
                        for &p_id in &prob_ref.patrol_ids[..prob_ref.num_patrols] {
                            for idx in 0..edu_st.len[p_id] as usize {
                                local_assigned[edu_st.route[p_id][idx] as usize] += 1;
                            }
                        }
                        let mut edu_changed = false;
                        for &p_id in &prob_ref.patrol_ids[..prob_ref.num_patrols] {
                            let l0 = edu_st.len[p_id] as usize;
                            let r0 = edu_st.route[p_id];
                            educate_patrol_route(prob_ref, &mut edu_st, p_id, &mut local_assigned);
                            if edu_st.route[p_id][..l0] != r0[..l0] {
                                edu_changed = true;
                            }
                        }
                        if edu_changed {
                            let mut edu_plan = FlatPlan::default();
                            let mut edu_m = DecodedMetrics::default();
                            decode_and_score(prob_ref, &edu_st, &mut ws, &mut edu_plan, &mut edu_m);
                            if edu_m.valid && edu_m.objective > cand_m.objective {
                                *cand_st = edu_st;
                                *cand_plan = edu_plan;
                                cand_m = edu_m;
                            }
                        }
                        if ws.archive_tail_visits && Instant::now() < deadline {
                            if let Some((next_st, next_plan, next_m)) = rewrite_elite_tail(
                                prob_ref, &cand_st, &cand_plan, &cand_m, &mut ws,
                            ) {
                                *cand_st = next_st;
                                *cand_plan = next_plan;
                                cand_m = next_m;
                            }
                        }
                    }
                    let record = cand_m.objective > island_best_obj;
                    if record {
                        island_best_obj = cand_m.objective;
                        island_best_plan.copy_active_from(&cand_plan);
                        has_island_best = true;
                        stag_iters = 0;
                        if let Ok(mut sb) = best_ref.try_lock() {
                            push_elite(&mut sb.elites, &cand_st, cand_m, prob_ref.num_agents);
                        }
                    }

                    let delta = cand_m.objective - cur_m.objective;
                    let mut accept = delta >= 0;
                    if !accept && temp > 1.0 {
                        let prob_acc = ((delta as f64) / temp).exp();
                        if rng.rand_f64() < prob_acc {
                            accept = true;
                        }
                    }
                    shadow.observe(&cand_m, cur_m.objective, temp, accept, record);

                    if accept {
                        if cand_m.objective > cur_m.objective {
                            weights[op] = (weights[op] * 0.98 + 0.15).min(10.0);
                        } else {
                            weights[op] = (weights[op] * 0.995 + 0.005).max(0.2);
                        }
                        canonicalize_state(&mut cand_st, &cand_m, prob_ref);
                        std::mem::swap(&mut cur_st, &mut cand_st);
                        cur_m = cand_m;

                        if cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                            let mut sb = best_ref.lock().unwrap();
                            push_elite(&mut sb.elites, &cur_st, cur_m, prob_ref.num_agents);
                            if cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                                obj_ref.store(cur_m.objective, AtomicOrd::Relaxed);
                                chains_ref.store(cur_m.daily_chains as i64, AtomicOrd::Relaxed);
                                udons_ref.store(cur_m.udons as i64, AtomicOrd::Relaxed);
                                if cur_m.daily_chains > sb.sig_chains
                                    || cur_m.udons > sb.sig_udons
                                    || cur_m.objective.saturating_sub(sb.sig_obj) >= 20_000
                                {
                                    sb.sig_chains = cur_m.daily_chains;
                                    sb.sig_udons = cur_m.udons;
                                    sb.sig_obj = cur_m.objective;
                                    imp_us_ref.store(
                                        t_core.elapsed().as_micros() as u64,
                                        AtomicOrd::Relaxed,
                                    );
                                }
                                sb.plan.copy_active_from(&cand_plan);
                                sb.metrics = cur_m;
                                sb.state.copy_active_from(&cur_st, prob_ref.num_agents);
                                weights[op] = (weights[op] + 0.5).min(10.0);
                            }
                        }
                    } else {
                        weights[op] = (weights[op] * 0.997).max(0.2);
                    }
                }
                shadow.log("wall-time", tid);
                if has_island_best {
                    islands_ref.lock().unwrap().push(*island_best_plan);
                }
                iters_ref.fetch_add(local_iters, AtomicOrd::Relaxed);
            });
        }
    });

    let sb = shared_best.into_inner().unwrap();
    let harvested = island_plans.into_inner().unwrap();
    (
        sb.plan,
        sb.metrics,
        sb.state,
        total_iters.load(AtomicOrd::Relaxed),
        harvested,
        early_stop_flag.load(AtomicOrd::Relaxed),
    )
}

pub(crate) fn pack_warm_tours(
    num_agents: usize,
    tours: &[Vec<i32>],
) -> ([i32; MAX_AGENTS + 1], Vec<i32>) {
    let na = num_agents.min(MAX_AGENTS);
    let mut offs = [0i32; MAX_AGENTS + 1];
    let mut flat = Vec::new();
    for a in 0..na {
        offs[a] = flat.len() as i32;
        if let Some(t) = tours.get(a) {
            flat.extend_from_slice(t);
        }
    }
    offs[na] = flat.len() as i32;
    (offs, flat)
}

#[derive(Clone, Debug)]
pub struct DaySolveSummary {
    pub plan: FlatPlan,
    pub new_match_chains: i32,
    pub daily_chains: i32,
    pub udons: i32,
    pub iterations: u64,
    pub canonical_score: i64,
}

#[derive(Clone, Copy)]
pub struct MatheuristicOptions<'a> {
    pub crowd_hist: Option<&'a crate::repr::CrowdStateHistory>,
    pub parsed_others: &'a [crate::wire::OpponentTeamObs],
    pub commander: Option<&'a crate::cluster::ClusterCommander>,
    pub match_epoch: u32,
    pub enable_gpu_mc: bool,
    pub enable_early_stop: bool,
    pub coverage_columns: bool,
    pub previous_spot_tours: Option<&'a [Vec<i32>]>,
    pub deadline: Option<Instant>,
}

impl<'a> Default for MatheuristicOptions<'a> {
    fn default() -> Self {
        Self {
            crowd_hist: None,
            parsed_others: &[],
            commander: None,
            match_epoch: 0,
            enable_gpu_mc: true,
            enable_early_stop: false,
            coverage_columns: false,
            previous_spot_tours: None,
            deadline: None,
        }
    }
}

fn build_endgame_archetypes(
    cfg: &crate::wire::MatchConfig,
    prob: &SolverProblem,
    repr: &crate::repr::DayRepresentation,
) -> Vec<crate::cluster::EndgameArchetype> {
    let mut spot_order: Vec<(i64, u16)> = Vec::with_capacity(prob.num_spots);
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] > 0 {
            let sc = prob.spot_cell[s];
            if sc >= 0 && (sc as usize) < prob.grid.n && prob.grid.is_pond[sc as usize] == 0 {
                spot_order.push((repr.potential.spot_bridge_potential[s], sc as u16));
            }
        }
    }
    spot_order.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut out: Vec<crate::cluster::EndgameArchetype> = Vec::with_capacity(16);
    let mut seen_cells: Vec<u16> = Vec::with_capacity(16);
    let half_fuel = (cfg.fuel_limit / 2) as i16;
    let full_fuel = cfg.fuel_limit as i16;

    for &(_, cell_u16) in &spot_order {
        if out.len() >= 10 {
            break;
        }
        if !seen_cells.contains(&cell_u16) {
            seen_cells.push(cell_u16);
            out.push(crate::cluster::EndgameArchetype {
                archetype_id: out.len() as u16,
                end_cell: cell_u16,
                end_fuel: half_fuel,
            });
        }
    }

    for &rc in &repr.potential.bridge_relays[..repr.potential.bridge_relay_cnt] {
        if out.len() >= 16 {
            break;
        }
        if rc >= 0 && (rc as usize) < prob.grid.n && cfg.terrain[rc as usize] == 0 {
            let cu = rc as u16;
            if !seen_cells.contains(&cu) {
                seen_cells.push(cu);
                out.push(crate::cluster::EndgameArchetype {
                    archetype_id: out.len() as u16,
                    end_cell: cu,
                    end_fuel: full_fuel,
                });
            }
        }
    }

    for &rc in &prob.relay_cells[..prob.relay_cnt] {
        if out.len() >= 16 {
            break;
        }
        if rc >= 0 && (rc as usize) < prob.grid.n && cfg.terrain[rc as usize] == 0 {
            let cu = rc as u16;
            if !seen_cells.contains(&cu) {
                seen_cells.push(cu);
                out.push(crate::cluster::EndgameArchetype {
                    archetype_id: out.len() as u16,
                    end_cell: cu,
                    end_fuel: full_fuel,
                });
            }
        }
    }

    for &(_, cell_u16) in &spot_order {
        if out.len() >= 16 {
            break;
        }
        if !seen_cells.contains(&cell_u16) {
            seen_cells.push(cell_u16);
            out.push(crate::cluster::EndgameArchetype {
                archetype_id: out.len() as u16,
                end_cell: cell_u16,
                end_fuel: half_fuel,
            });
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
pub fn solve_day_full(
    cfg: &crate::wire::MatchConfig,
    road_state: &[i32],
    prev_road_stays: Option<&[i32]>,
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    agent_cells: &[i32],
    agent_fuels: &[i32],
    current_day_1idx: i32,
    time_budget_ms: f64,
    seed: u64,
    num_threads: usize,
) -> DaySolveSummary {
    solve_day_matheuristic(
        cfg,
        road_state,
        prev_road_stays,
        spot_stocks,
        match_collected_chains,
        agent_types,
        agent_cells,
        agent_fuels,
        current_day_1idx,
        time_budget_ms,
        seed,
        num_threads,
        MatheuristicOptions::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn solve_day_matheuristic(
    cfg: &crate::wire::MatchConfig,
    road_state: &[i32],
    prev_road_stays: Option<&[i32]>,
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    agent_cells: &[i32],
    agent_fuels: &[i32],
    current_day_1idx: i32,
    time_budget_ms: f64,
    seed: u64,
    num_threads: usize,
    opts: MatheuristicOptions<'_>,
) -> DaySolveSummary {
    let t_start = Instant::now();
    let budget = Duration::try_from_secs_f64(time_budget_ms.max(0.0) / 1_000.0).unwrap_or_default();
    let local_deadline = t_start.checked_add(budget).unwrap_or(t_start);
    let deadline = opts.deadline.map_or(local_deadline, |outer| outer.min(local_deadline));
    let remaining_ms = || deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
    let trace_phases = experiment_enabled("HEXUDON_PHASE_TRACE");
    let phase = |name: &str, chains: Option<i32>| {
        if trace_phases {
            eprintln!("[solver-phase] day={current_day_1idx} phase={name} elapsed_ms={:.3} remaining_ms={:.3} chains={:?}",
                t_start.elapsed().as_secs_f64() * 1_000.0, remaining_ms(), chains);
        }
    };
    let total_days = cfg.day_steps.len().max(1) as i32;
    let day_idx = (current_day_1idx - 1).clamp(0, total_days - 1) as usize;
    let ds = cfg.day_steps.get(day_idx).copied().unwrap_or(0);
    let emergency_wait = crate::wire::make_emergency_wait_plan(cfg.num_agents, ds);

    let summarize_available = |plans: &[&FlatPlan]| {
        let g = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, road_state));
        let mut best = None;
        for plan in std::iter::once(&emergency_wait).chain(plans.iter().copied()) {
            let tr = crate::sim::simulate_day_trace(
                &g, ds.max(0), cfg.fuel_limit, cfg.num_spots, cfg.num_agents,
                &cfg.cell_spot, &cfg.spot_chain, spot_stocks, agent_types,
                agent_cells, agent_fuels, None, plan, true,
            );
            let sc = crate::polish::score_config_plan(
                cfg, prev_road_stays, match_collected_chains, agent_types, current_day_1idx, &tr,
            );
            if best.as_ref().is_none_or(|b: &DaySolveSummary| tr.valid && sc > b.canonical_score) {
                best = Some(DaySolveSummary {
                    plan: plan.clone(),
                    new_match_chains: tr.daily_chain_mask.popcount_andnot(match_collected_chains),
                    daily_chains: tr.daily_chains,
                    udons: tr.udons,
                    iterations: 0,
                    canonical_score: sc,
                });
            }
        }
        let summary = best.unwrap();
        phase("seed-fallback", Some(summary.daily_chains));
        summary
    };
    if ds <= 0 || cfg.num_agents == 0 || remaining_ms() < 1.0 {
        return summarize_available(&[]);
    }

    // 1. Parallel Tactical Seeds (Blitz + Balanced + Eco)
    let mut s_blitz_opt = None;
    let mut s_bal_opt = None;
    let mut s_eco_opt = None;
    if cfg!(test) || num_threads == 1 {
        s_blitz_opt = Some(crate::seeder::seed_day_fast(
            cfg, road_state, spot_stocks, match_collected_chains,
            agent_types, agent_cells, agent_fuels, current_day_1idx,
            crate::seeder::TacticalStyle::Blitz,
        ));
        if remaining_ms() < 4.0 {
            return summarize_available(&[&s_blitz_opt.as_ref().unwrap().plan]);
        }
        s_bal_opt = Some(crate::seeder::seed_day_fast(
            cfg, road_state, spot_stocks, match_collected_chains,
            agent_types, agent_cells, agent_fuels, current_day_1idx,
            crate::seeder::TacticalStyle::Balanced,
        ));
        if remaining_ms() >= 35.0 {
            s_eco_opt = Some(crate::seeder::seed_day_fast(
                cfg, road_state, spot_stocks, match_collected_chains,
                agent_types, agent_cells, agent_fuels, current_day_1idx,
                crate::seeder::TacticalStyle::Eco,
            ));
        }
    } else {
        thread::scope(|scope| {
            let b1 = &mut s_blitz_opt;
            let b2 = &mut s_bal_opt;
            let b3 = &mut s_eco_opt;
            scope.spawn(move || {
                *b1 = Some(crate::seeder::seed_day_fast(
                    cfg, road_state, spot_stocks, match_collected_chains,
                    agent_types, agent_cells, agent_fuels, current_day_1idx,
                    crate::seeder::TacticalStyle::Blitz,
                ));
            });
            scope.spawn(move || {
                *b2 = Some(crate::seeder::seed_day_fast(
                    cfg, road_state, spot_stocks, match_collected_chains,
                    agent_types, agent_cells, agent_fuels, current_day_1idx,
                    crate::seeder::TacticalStyle::Balanced,
                ));
            });
            scope.spawn(move || {
                *b3 = Some(crate::seeder::seed_day_fast(
                    cfg, road_state, spot_stocks, match_collected_chains,
                    agent_types, agent_cells, agent_fuels, current_day_1idx,
                    crate::seeder::TacticalStyle::Eco,
                ));
            });
        });
    }
    let seed_blitz = s_blitz_opt.unwrap();
    let seed_bal = s_bal_opt.unwrap();
    phase("seeds", None);
    let mut seed_plans = vec![&seed_blitz.plan, &seed_bal.plan];
    seed_plans.extend(s_eco_opt.as_ref().map(|eco| &eco.plan));
    if remaining_ms() < 8.0 {
        return summarize_available(&seed_plans);
    }
    let warm1 = pack_warm_tours(cfg.num_agents, &seed_blitz.spot_tours);
    let warm2 = pack_warm_tours(cfg.num_agents, &seed_bal.spot_tours);

    // 2. Build 3-Tensor DayRepresentation + GPU/AVX2 Crowd MC + 16-Thread APSP
    let hw = thread::available_parallelism().map(|p| p.get()).unwrap_or(4);
    let mut threads = if num_threads > 0 {
        num_threads
    } else {
        hw.min(16)
    };
    if time_budget_ms < 15.0 {
        threads = threads.min(4);
    }
    let apsp_threads = threads.min(16);

    let mut prob = SolverProblem::from_config(
        cfg,
        road_state,
        prev_road_stays,
        spot_stocks,
        match_collected_chains,
        agent_types,
        agent_cells,
        agent_fuels,
        current_day_1idx,
        0,
    );
    prob.matheuristic_mode = true;

    let compact_apsp = cfg.num_cells >= 512 && apsp_threads <= 2 && remaining_ms() < 300.0;
    let use_repr = !compact_apsp && remaining_ms() >= 45.0;
    let mut repr_opt = if use_repr {
        Some(crate::repr::DayRepresentation::build(
            cfg,
            road_state,
            prev_road_stays,
            spot_stocks,
            match_collected_chains,
            agent_types,
            agent_cells,
            current_day_1idx,
            opts.crowd_hist,
        ))
    } else {
        None
    };

    if let Some(ref mut repr) = repr_opt {
        if opts.enable_gpu_mc && cfg.players >= 6 && remaining_ms() >= 80.0 {
            let mc = crate::gpu_mc::run_crowd_monte_carlo(
                cfg,
                &prob.grid,
                opts.parsed_others,
                repr.crowd.m_eff,
                ds,
                seed ^ 0xA5A5_2026,
                cfg!(test),
                10.0,
            );
            repr.crowd.apply_mc_summary(cfg, &mc);
        }

        if !prob.is_last_day && cfg.players >= 6 {
            for c in 0..prob.grid.n {
                if prob.grid.is_road[c] != 0 {
                    // Gentle tie-break among equal-step paths; never boycott 1-step smooth roads
                    // when 9..19 rival teams share the denominator anyway.
                    let r_pen = (repr.crowd.marginal_road_risk[c] / 120).min(900);
                    prob.road_pen[c] = prob.road_pen[c].max(r_pen);
                }
            }
        }

        for s in 0..prob.num_spots {
            if prob.spot_stock[s] > 0 {
                let sc = prob.spot_cell[s] as usize;
                if sc < prob.grid.n {
                    let sb = 140
                        + ((repr.potential.spot_bridge_potential[s].max(0) as u64) / 4_000)
                            .min(280);
                    prob.spot_bonus[sc] = prob.spot_bonus[sc].max(sb);
                }
            }
        }
    }

    phase("representation", None);

    // Give the worker a head start while the local machine prepares APSP.
    if let (Some(cmd), Some(repr)) = (opts.commander, repr_opt.as_deref()) {
        let worker_ms = (remaining_ms() * 0.82) as u32;
        if worker_ms >= 20 {
            let archetypes = build_endgame_archetypes(cfg, &prob, repr);
            cmd.broadcast_day(
                opts.match_epoch, current_day_1idx, worker_ms, road_state, spot_stocks,
                match_collected_chains, agent_cells, agent_fuels, &repr.crowd.scenarios, &archetypes,
            );
        }
    }

    let search_deadline = deadline.checked_sub(Duration::from_millis(4)).unwrap_or(deadline);
    if !prob.precompute_apsp_until(apsp_threads, Some(search_deadline), compact_apsp) || remaining_ms() < 8.0 {
        return summarize_available(&seed_plans);
    }
    phase(if compact_apsp { "compact-apsp" } else { "apsp" }, None);

    let mut prev_pendulum_st: Option<CandidateState> = None;
    let warm2 = if let Some(previous) = opts.previous_spot_tours.filter(|_| prob.players == 1) {
        let mut tours = previous.to_vec();
        let mut tmp_st = CandidateState::default();
        for (aid, route) in tours.iter_mut().enumerate().take(prob.num_agents) {
            if prob.agent_type[aid] != 0 || route.is_empty() {
                continue;
            }
            if let Some((&first, &last)) = route.first().zip(route.last()) {
                let start = prob.agent_cell[aid];
                if prob.p_steps(0, start, prob.spot_cell[last as usize])
                    < prob.p_steps(0, start, prob.spot_cell[first as usize])
                {
                    route.reverse();
                }
            }
            let rlen = route.len().min(MAX_SPOTS);
            tmp_st.len[aid] = rlen as u8;
            for i in 0..rlen {
                tmp_st.route[aid][i] = route[i] as i16;
            }
            if !order_short_solo_route(&prob, &mut tmp_st, aid, search_deadline) && rlen >= 3 {
                shorten_solo_route(&prob, &mut tmp_st, aid);
            }
            route.truncate(rlen);
            for i in 0..rlen {
                route[i] = tmp_st.route[aid][i] as i32;
            }
        }
        prev_pendulum_st = Some(tmp_st);
        pack_warm_tours(prob.num_agents, &tours)
    } else {
        warm2
    };

    let mut pool = crate::pool::RoutePool::new(prob.num_patrols);
    if repr_opt.is_some() {
        pool.insert_from_flat_plan(
            &prob,
            repr_opt.as_deref(),
            &seed_blitz.plan,
            crate::pool::SOURCE_SEEDER,
        );
        pool.insert_from_flat_plan(
            &prob,
            repr_opt.as_deref(),
            &seed_bal.plan,
            crate::pool::SOURCE_SEEDER,
        );
    }

    let mut active_chain_mask = BitMask256::default();
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] > 0 {
            active_chain_mask.set(prob.spot_chain[s]);
        }
    }
    let active_chain_ceiling = active_chain_mask.popcount();

    let solo_fixes = SoloFlankFixes::from_env(prob.matheuristic_mode && prob.players == 1);
    let use_solo_lookahead = (!cfg!(test) || solo_fixes.outlier_park || solo_fixes.hk_jam_guard)
        && prob.players == 1
        && !prob.is_last_day
        && time_budget_ms >= 350.0
        && (prob.next_day_steps <= 76
            || (prob.day_steps >= 72 && prob.fragile_roads && prob.horizon_min_steps <= 76));
    let lookahead_reserve_ms = if use_solo_lookahead {
        if prob.next_day_steps <= 70 {
            (time_budget_ms * 0.165).clamp(90.0, 340.0)
        } else {
            (time_budget_ms * 0.115).clamp(60.0, 260.0)
        }
    } else {
        0.0
    };
    let post_reserve_ms = (time_budget_ms * 0.048).clamp(12.0, 800.0);
    let coverage_columns = opts.coverage_columns && prob.players == 1 && repr_opt.is_some();
    let tight_solo_bottleneck = prob.players == 1 && prob.day_steps <= 70 && repr_opt.is_some();
    let ultra_tight_solo_vrp =
        tight_solo_bottleneck && prob.day_steps <= 68 && prob.num_patrols >= 3 && prob.num_chains >= 24;
    let repair_reserve_ms = if prob.players == 1 && time_budget_ms >= 170.0 {
        if ultra_tight_solo_vrp {
            if use_solo_lookahead {
                (time_budget_ms * 0.16).clamp(16.0, 280.0)
            } else {
                (time_budget_ms * 0.21).clamp(16.0, 380.0)
            }
        } else {
            (time_budget_ms * 0.13).clamp(12.0, 120.0)
        }
    } else {
        0.0
    };
    let stitch_reserve_ms = if prob.num_patrols > 0 && time_budget_ms >= 50.0 {
        let fraction = if coverage_columns {
            0.15
        } else if ultra_tight_solo_vrp {
            0.055
        } else if tight_solo_bottleneck {
            0.085
        } else {
            0.032
        };
        (time_budget_ms * fraction).clamp(10.0, 500.0)
    } else {
        0.0
    };
    let available = (remaining_ms() - 4.0).max(0.0);
    let reserved = (post_reserve_ms + stitch_reserve_ms + lookahead_reserve_ms + repair_reserve_ms).min(available * 0.54);
    let rem_pre_polish = available - reserved;
    if rem_pre_polish < 2.0 {
        return summarize_available(&seed_plans);
    }
    let beam_ms = if prob.num_patrols > 0 && rem_pre_polish >= 60.0 {
        let fraction = if coverage_columns {
            0.38
        } else if ultra_tight_solo_vrp {
            0.065
        } else if tight_solo_bottleneck {
            0.16
        } else {
            0.085
        };
        (rem_pre_polish * fraction).clamp(12.0, 1_800.0)
    } else {
        0.0
    };
    let sa_budget_ms = (rem_pre_polish - beam_ms).max(2.0);
    let need_deep_rescue = prob.day_steps <= 75
        && (prob.players > 1
            || prob.fuel_limit < 90
            || (prob.jam_th * (prob.players.max(1) as f64)) <= 4.5);
    let w1_frac = if ultra_tight_solo_vrp {
        0.42
    } else if tight_solo_bottleneck && prob.num_patrols >= 3 && prob.num_chains >= 24 {
        0.54
    } else if tight_solo_bottleneck && prob.num_patrols >= 3 {
        0.68
    } else if need_deep_rescue {
        0.74
    } else {
        0.90
    };
    let w1_ms = (sa_budget_ms * w1_frac).max(2.0);

    let total_avail_stock: i32 = (0..prob.num_spots)
        .fold(0i32, |acc, s| acc.saturating_add(prob.spot_stock[s].max(0)));
    let udon_ceiling: i32 =
        total_avail_stock.min((prob.num_patrols as i32).saturating_mul(prob.day_steps.max(0)));
    let generous_live_clock = time_budget_ms > 4_500.0 && udon_ceiling > 0;

    let es_opt = if opts.enable_early_stop {
        if generous_live_clock {
            Some(EarlyStopPolicy::Tier2Wave1 {
                chain_ceiling: active_chain_ceiling,
                udon_ceiling,
            })
        } else {
            Some(EarlyStopPolicy::Tier1 {
                chain_ceiling: active_chain_ceiling,
            })
        }
    } else {
        None
    };

    // 3. Primary Wave 1 Island ALNS/SA (harvesting ALL SA islands into RoutePool)
    let (w1_plan, mut w1_metrics, w1_st, mut total_iters, w1_islands, w1_early_stopped) =
        solve_day_core_ext(
            &prob,
            Some((&warm1.0, &warm1.1)),
            Some((&warm2.0, &warm2.1)),
            None,
            1.0,
            w1_ms,
            seed,
            threads,
            es_opt,
        );
    phase("wave1", Some(w1_metrics.daily_chains));
    let hard_early_stop =
        w1_early_stopped && (!generous_live_clock || w1_metrics.udons >= udon_ceiling);
    if trace_phases {
        eprintln!(
            "[solver-early-stop] day={current_day_1idx} tier={} budget_ms={time_budget_ms:.1} w1_es={w1_early_stopped} hard_es={hard_early_stop} w1_udons={} udon_ceil={udon_ceiling}",
            if generous_live_clock { 2 } else { 1 },
            w1_metrics.udons
        );
    }

    let mut raw_plans: Vec<FlatPlan> = Vec::with_capacity(28);
    raw_plans.push(seed_blitz.plan);
    raw_plans.push(seed_bal.plan);
    if let Some(se0) = s_eco_opt {
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &se0.plan, crate::pool::SOURCE_SEEDER);
        }
        raw_plans.push(se0.plan);
    }
    if let Some(ref pend_st) = prev_pendulum_st {
        let mut ws_p = DecodeWorkspace::new();
        let mut pl_p = FlatPlan::default();
        let mut mt_p = DecodedMetrics::default();
        decode_and_score(&prob, pend_st, &mut ws_p, &mut pl_p, &mut mt_p);
        if mt_p.valid {
            if repr_opt.is_some() {
                pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &pl_p, crate::pool::SOURCE_SEEDER);
            }
            raw_plans.push(pl_p.clone());
        }
        if prob.num_tankers > 0 {
            let mut pend_rf = pend_st.clone();
            let mut added_rf = false;
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                let k = pend_rf.len[aid] as usize;
                if k == 0 {
                    continue;
                }
                let mut rem_f = prob.agent_fuel[aid];
                let mut prev_c = prob.agent_cell[aid];
                let mut slot = 0usize;
                for i in 0..k {
                    let sc = prob.spot_cell[pend_rf.route[aid][i] as usize];
                    let lf = prob.p_fuel(0, prev_c, sc).max(0);
                    if rem_f < lf + 2 && slot < 2 {
                        pend_rf.mid_refuel[aid][slot] = i as i16;
                        slot += 1;
                        rem_f = prob.fuel_limit;
                        added_rf = true;
                    }
                    rem_f -= lf;
                    prev_c = sc;
                }
                normalize_refuels(&mut pend_rf, aid);
            }
            if added_rf {
                decode_and_score(&prob, &pend_rf, &mut ws_p, &mut pl_p, &mut mt_p);
                if mt_p.valid {
                    if repr_opt.is_some() {
                        pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &pl_p, crate::pool::SOURCE_SEEDER);
                    }
                    raw_plans.push(pl_p);
                }
            }
        }
    }
    if w1_metrics.valid {
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &w1_plan, crate::pool::SOURCE_ALNS);
        }
        raw_plans.push(w1_plan.clone());
    }
    for (ii, ip) in w1_islands.iter().enumerate() {
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), ip, crate::pool::SOURCE_ALNS);
        }
        if ii < 6 {
            raw_plans.push(ip.clone());
        }
    }

    // 3a. Exact Held-Karp Bitmask-TSP Partition VRP Packer — ONLY triggered when Wave 1 missed chains!
    let mut ref_w1_plan = w1_plan.clone();
    let mut hk_best_full_st: Option<CandidateState> = None;
    let rem_for_rescue = (remaining_ms()
        - post_reserve_ms
        - stitch_reserve_ms
        - lookahead_reserve_ms
        - repair_reserve_ms
        - beam_ms)
        .max(0.0);
    if w1_metrics.daily_chains < active_chain_ceiling
        && prob.num_patrols >= 2
        && active_chain_ceiling > 0
        && rem_for_rescue >= 30.0
    {
        let eff_hk_ms = if ultra_tight_solo_vrp {
            (rem_for_rescue * 0.80).clamp(120.0, 560.0).min(rem_for_rescue)
        } else if prob.day_steps <= 68 {
            (rem_for_rescue * 0.56).clamp(90.0, 320.0).min(rem_for_rescue)
        } else {
            (rem_for_rescue * 0.48).clamp(35.0, 280.0).min(rem_for_rescue)
        };
        let init_opt = if w1_metrics.valid { Some(&w1_st) } else { None };
        let hk_plans = crate::hk_vrp::run_held_karp_vrp_pack_ex(
            &prob,
            init_opt,
            prev_pendulum_st.as_ref(),
            eff_hk_ms,
            None,
            seed ^ 0x484B_2026,
            threads,
            Some(&mut hk_best_full_st),
        );
        let mut best_hk_chains = w1_metrics.daily_chains;
        for hp in hk_plans {
            if repr_opt.is_some() {
                pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &hp, crate::pool::SOURCE_ALNS);
            }
            let tr_h = crate::sim::simulate_day_trace(
                &prob.grid,
                prob.day_steps,
                prob.fuel_limit,
                prob.num_spots,
                prob.num_agents,
                &prob.cell_spot[..prob.grid.n],
                &prob.spot_chain[..prob.num_spots],
                &prob.spot_stock[..prob.num_spots],
                &prob.agent_type[..prob.num_agents],
                &prob.agent_cell[..prob.num_agents],
                &prob.agent_fuel[..prob.num_agents],
                Some(&prob.agent_daily_coll[..prob.num_agents]),
                &hp,
                false,
            );
            if tr_h.valid && tr_h.daily_chains > best_hk_chains {
                best_hk_chains = tr_h.daily_chains;
                w1_metrics.daily_chains = tr_h.daily_chains;
                w1_metrics.valid = true;
                ref_w1_plan = hp.clone();
            }
            raw_plans.push(hp);
        }
        if repr_opt.is_some() {
            if let Some(ref full_st) = hk_best_full_st {
                let mut ws_hf = DecodeWorkspace::new();
                let mut pl_hf = FlatPlan::default();
                let mut mt_hf = DecodedMetrics::default();
                decode_and_score(&prob, full_st, &mut ws_hf, &mut pl_hf, &mut mt_hf);
                if mt_hf.valid {
                    pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &pl_hf, crate::pool::SOURCE_ALNS);
                }
            }
        }
        phase("hk-vrp", Some(w1_metrics.daily_chains));
    }

    // 3b. 16-Thread Chokudai Beam Column Generation over MacroParetoGraph
    let beam_ms = beam_ms.min((remaining_ms() - post_reserve_ms - stitch_reserve_ms - lookahead_reserve_ms).max(0.0));
    if beam_ms >= 8.0 && prob.num_patrols > 0 {
        if let Some(ref repr) = repr_opt {
            let eff_beam_ms = if hard_early_stop
                || (ultra_tight_solo_vrp && w1_metrics.daily_chains >= active_chain_ceiling && !use_solo_lookahead)
            {
                beam_ms.min(25.0)
            } else {
                beam_ms
            };
            let bw = if eff_beam_ms >= 200.0 {
                192
            } else if eff_beam_ms >= 70.0 {
                96
            } else if eff_beam_ms >= 25.0 {
                48
            } else {
                24
            };
            let bdepth = (prob.day_steps as usize / 4).clamp(12, 18);
            let mut missed_hint = active_chain_mask;
            if w1_metrics.valid {
                let tr_m = crate::sim::simulate_day_trace(
                    &prob.grid,
                    prob.day_steps,
                    prob.fuel_limit,
                    prob.num_spots,
                    prob.num_agents,
                    &prob.cell_spot[..prob.grid.n],
                    &prob.spot_chain[..prob.num_spots],
                    &prob.spot_stock[..prob.num_spots],
                    &prob.agent_type[..prob.num_agents],
                    &prob.agent_cell[..prob.num_agents],
                    &prob.agent_fuel[..prob.num_agents],
                    Some(&prob.agent_daily_coll[..prob.num_agents]),
                    &ref_w1_plan,
                    false,
                );
                for k in 0..4 {
                    missed_hint.w[k] &= !tr_m.daily_chain_mask.w[k];
                }
            }
            let dual_bonus = compute_chain_scarcity_bonus(&prob, &pool, &missed_hint);
            let beam_cols = crate::beam::ChokudaiBeamEngine::search_patrol_columns_with_duals(
                &prob,
                repr,
                &crate::beam::BeamConfig {
                    max_width: bw,
                    max_depth: bdepth,
                    time_budget_ms: eff_beam_ms,
                    seed: seed ^ 0xB3A4_2026,
                    source_tag: crate::pool::SOURCE_BEAM_LOCAL,
                    missed_chains_hint: missed_hint,
                },
                Some(&dual_bonus),
            );
            for col in beam_cols {
                pool.insert(col);
            }
        }
    }

    // 4. Wave 2: Chain Rescue (when below ceiling) OR Exploitation Refinement (when not early-stopped)
    let rem_before_post = remaining_ms() - post_reserve_ms - stitch_reserve_ms - lookahead_reserve_ms - repair_reserve_ms;

    if w1_metrics.daily_chains < active_chain_ceiling && rem_before_post >= 35.0 {
        let mut rescue_mask = *match_collected_chains;
        let mut w1_missed_mask = BitMask256::default();
        if w1_metrics.valid {
            let tr_w1 = crate::sim::simulate_day_trace(
                &prob.grid,
                prob.day_steps,
                prob.fuel_limit,
                prob.num_spots,
                prob.num_agents,
                &prob.cell_spot[..prob.grid.n],
                &prob.spot_chain[..prob.num_spots],
                &prob.spot_stock[..prob.num_spots],
                &prob.agent_type[..prob.num_agents],
                &prob.agent_cell[..prob.num_agents],
                &prob.agent_fuel[..prob.num_agents],
                Some(&prob.agent_daily_coll[..prob.num_agents]),
                &ref_w1_plan,
                false,
            );
            rescue_mask = tr_w1.daily_chain_mask;
            for k in 0..4 {
                w1_missed_mask.w[k] = active_chain_mask.w[k] & !tr_w1.daily_chain_mask.w[k];
            }
            if match_collected_chains.popcount() > 0 {
                // Keep 0-bits on both uncollected match chains AND chains missed by Wave 1 today
                for k in 0..4 {
                    rescue_mask.w[k] &= match_collected_chains.w[k];
                }
            }
        }
        let seed_eco = crate::seeder::seed_day_fast(
            cfg,
            road_state,
            spot_stocks,
            &rescue_mask,
            agent_types,
            agent_cells,
            agent_fuels,
            current_day_1idx,
            crate::seeder::TacticalStyle::Eco,
        );
        let seed_blitz_r = crate::seeder::seed_day_fast(
            cfg,
            road_state,
            spot_stocks,
            &rescue_mask,
            agent_types,
            agent_cells,
            agent_fuels,
            current_day_1idx,
            crate::seeder::TacticalStyle::Blitz,
        );
        let warm_eco = pack_warm_tours(cfg.num_agents, &seed_eco.spot_tours);
        let warm_blitz_r = pack_warm_tours(cfg.num_agents, &seed_blitz_r.spot_tours);
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(
                &prob,
                repr_opt.as_deref(),
                &seed_eco.plan,
                crate::pool::SOURCE_SEEDER,
            );
            pool.insert_from_flat_plan(
                &prob,
                repr_opt.as_deref(),
                &seed_blitz_r.plan,
                crate::pool::SOURCE_SEEDER,
            );
        }
        raw_plans.push(seed_eco.plan);
        raw_plans.push(seed_blitz_r.plan);

        let forced_col_reserve_ms = if repr_opt.is_some() {
            (time_budget_ms * 0.045).clamp(14.0, 95.0)
        } else {
            0.0
        };
        let w2_ms = remaining_ms()
            - post_reserve_ms
            - stitch_reserve_ms
            - lookahead_reserve_ms
            - repair_reserve_ms
            - forced_col_reserve_ms;
        if w2_ms >= 10.0 {
            prob.rescue_priority_mask = w1_missed_mask;
            let w1_state_opt = if w1_metrics.valid { Some(&w1_st) } else { None };
            // Keep true `prob.match_chain_mask` intact! `prob.rescue_priority_mask`
            // awards up to +12M (< +16M per daily_chain) inside `decode_and_score`,
            // pivoting 1-for-1 swaps onto `w1_missed_mask` without ever dropping
            // total `daily_chains` by 2..3 chains (the old +600M collapse bug)!
            let (w2_plan, w2_metrics, _w2_st, w2_iters, w2_islands, _) = solve_day_core_ext(
                &prob,
                Some((&warm_eco.0, &warm_eco.1)),
                Some((&warm_blitz_r.0, &warm_blitz_r.1)),
                w1_state_opt,
                1.0,
                w2_ms,
                seed ^ 0x5DEECE66Du64,
                threads,
                es_opt,
            );
            prob.rescue_priority_mask = BitMask256::default();
            total_iters += w2_iters;
            if w2_metrics.valid {
                if repr_opt.is_some() {
                    pool.insert_from_flat_plan(
                        &prob,
                        repr_opt.as_deref(),
                        &w2_plan,
                        crate::pool::SOURCE_ALNS,
                    );
                }
                raw_plans.push(w2_plan);
            }
            for (ii, ip) in w2_islands.iter().enumerate() {
                if repr_opt.is_some() {
                    pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), ip, crate::pool::SOURCE_ALNS);
                }
                if ii < 4 {
                    raw_plans.push(ip.clone());
                }
            }
        }
    } else if !hard_early_stop
        && !(ultra_tight_solo_vrp && w1_metrics.daily_chains >= active_chain_ceiling && !use_solo_lookahead)
        && w1_metrics.valid
        && rem_before_post >= 45.0
    {
        let w1_tours = pack_state_tours(cfg.num_agents, &w1_st);
        let forced_col_reserve_ms = if repr_opt.is_some() {
            (time_budget_ms * 0.045).clamp(14.0, 95.0)
        } else {
            0.0
        };
        let raw_w2_ms = remaining_ms()
            - post_reserve_ms
            - stitch_reserve_ms
            - lookahead_reserve_ms
            - repair_reserve_ms
            - forced_col_reserve_ms;
        let (w2_ms, w2_es) = if w1_early_stopped {
            (
                raw_w2_ms.min((time_budget_ms * 0.30).clamp(800.0, 6_500.0)),
                Some(EarlyStopPolicy::Tier2Wave2 {
                    chain_ceiling: active_chain_ceiling,
                }),
            )
        } else {
            (raw_w2_ms, None)
        };
        if w2_ms >= 15.0 {
            let (w2_plan, w2_metrics, _w2_st, w2_iters, w2_islands, _) = solve_day_core_ext(
                &prob,
                Some((&w1_tours.0, &w1_tours.1)),
                Some((&warm1.0, &warm1.1)),
                Some(&w1_st),
                0.08,
                w2_ms,
                seed ^ 0x5DEECE66Du64,
                threads,
                w2_es,
            );
            total_iters += w2_iters;
            phase("wave2-exploit", w2_metrics.valid.then_some(w2_metrics.daily_chains));
            if w2_metrics.valid {
                if repr_opt.is_some() {
                    pool.insert_from_flat_plan(
                        &prob,
                        repr_opt.as_deref(),
                        &w2_plan,
                        crate::pool::SOURCE_ALNS,
                    );
                }
                raw_plans.push(w2_plan);
            }
            if repr_opt.is_some() {
                for ip in &w2_islands {
                    pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), ip, crate::pool::SOURCE_ALNS);
                }
            }
        }
    }

    // 4b. Remote PC 2 Drain + Forced Uncovered-Chain Columns + AVX2 ExactSetPackingStitcher
    let mut oracle_scores: Vec<(u16, i64)> = Vec::new();
    if let Some(cmd) = opts.commander {
        cmd.drain_day_results(opts.match_epoch, current_day_1idx, &mut pool, &mut oracle_scores);
    }
    let has_remote_oracle = !oracle_scores.is_empty();
    if oracle_scores.is_empty() && use_solo_lookahead && prob.next_day_steps <= 76 {
        for s in 0..prob.num_spots {
            if prob.spot_stock[s] > 0 {
                let sc = prob.spot_cell[s];
                let d_hub = prob.p_steps(0, prob.tanker_hub_cell, sc);
                if d_hub > 0 && d_hub < INF_DIST {
                    oracle_scores.push((sc as u16, ((d_hub as i64) * 22_000).min(950_000)));
                }
            }
        }
    }
    let mut best_raw_chains = -1i32;
    let mut best_raw_mask = BitMask256::default();
    if prob.num_patrols > 0 && remaining_ms() >= 15.0 {
        for rp in &raw_plans {
            let tr_rp = crate::sim::simulate_day_trace(
                &prob.grid,
                prob.day_steps,
                prob.fuel_limit,
                prob.num_spots,
                prob.num_agents,
                &prob.cell_spot[..prob.grid.n],
                &prob.spot_chain[..prob.num_spots],
                &prob.spot_stock[..prob.num_spots],
                &prob.agent_type[..prob.num_agents],
                &prob.agent_cell[..prob.num_agents],
                &prob.agent_fuel[..prob.num_agents],
                Some(&prob.agent_daily_coll[..prob.num_agents]),
                rp,
                false,
            );
            if tr_rp.daily_chains > best_raw_chains {
                best_raw_chains = tr_rp.daily_chains;
                best_raw_mask = tr_rp.daily_chain_mask;
            }
        }
        let column_reserve_ms = post_reserve_ms + stitch_reserve_ms + lookahead_reserve_ms + repair_reserve_ms + 4.0;
        let raw_col_deadline = deadline.checked_sub(Duration::from_secs_f64(column_reserve_ms / 1000.0))
            .unwrap_or(t_start);
        let column_deadline = if ultra_tight_solo_vrp {
            raw_col_deadline.min(Instant::now() + Duration::from_millis(45))
        } else {
            raw_col_deadline
        };
        let skip_forced_cols = hard_early_stop
            || (ultra_tight_solo_vrp && best_raw_chains >= active_chain_ceiling && !use_solo_lookahead);
        if !skip_forced_cols && Instant::now() < column_deadline {
            let mut target_chains = BitMask256::default();
            for ch in 0..prob.num_chains.min(MAX_CHAINS) {
                let has_stock = (0..prob.num_spots)
                    .any(|s| prob.spot_chain[s] == ch as i32 && prob.spot_stock[s] > 0);
                if !has_stock {
                    continue;
                }
                let mut shard_cov = 0usize;
                for p in 0..prob.num_patrols {
                    if pool.columns_for(p).iter().any(|c| c.chain_mask.get(ch as i32)) {
                        shard_cov += 1;
                    }
                }
                let need_diversity = repr_opt.is_some() && shard_cov < 2.min(prob.num_patrols);
                if !best_raw_mask.get(ch as i32) || need_diversity {
                    target_chains.set(ch as i32);
                }
            }

            if target_chains.popcount() > 0 {
                let insert_window = column_deadline.saturating_duration_since(Instant::now()) / 4;
                let forced_cols = crate::beam::ChokudaiBeamEngine::seed_uncovered_chain_columns_until(
                    &prob,
                    repr_opt.as_deref(),
                    &target_chains,
                    crate::pool::SOURCE_BEAM_LOCAL,
                    Some(column_deadline - insert_window),
                );
                for col in forced_cols {
                    if Instant::now() >= column_deadline {
                        break;
                    }
                    pool.insert(col);
                }
                phase("forced-columns", Some(best_raw_chains));
            }
        }
    }

    let rem_for_stitch = remaining_ms() - post_reserve_ms * 0.5 - lookahead_reserve_ms;
    phase("before-stitch", Some(best_raw_chains));
    if prob.num_patrols > 0
        && pool.total_columns() > 0
        && rem_for_stitch >= 8.0 && stitch_reserve_ms > 0.0
    {
        let stitch_ms = if hard_early_stop {
            stitch_reserve_ms.min(rem_for_stitch).clamp(8.0, 24.0)
        } else {
            stitch_reserve_ms
                .min(rem_for_stitch.max(8.0))
                .clamp(8.0, 500.0)
        };
        let oracle_opt = if oracle_scores.is_empty() {
            None
        } else {
            Some(oracle_scores.as_slice())
        };
        if let Some(stitched) = crate::pool::ExactSetPackingStitcher::stitch_best(
            &prob,
            repr_opt.as_deref(),
            &pool,
            oracle_opt,
            stitch_ms,
        ) {
            if prob.is_last_day
                || has_remote_oracle
                || stitched.daily_chains >= best_raw_chains - 1
            {
                raw_plans.push(stitched.plan);
                for ap in stitched.alt_plans {
                    raw_plans.push(ap);
                }
            }
        }
    }

    // 5. Closed-Loop Post-Polish + Stage 2 Free-Fuel Boost
    let mut rem_polish_ms = remaining_ms() - lookahead_reserve_ms - repair_reserve_ms - 4.0;
    if hard_early_stop {
        rem_polish_ms = rem_polish_ms.min(post_reserve_ms.max(40.0));
    } else if w1_early_stopped {
        rem_polish_ms = rem_polish_ms.min((post_reserve_ms * 2.0).max(1_800.0));
    }
    let (polished, polished_pool) = if rem_polish_ms >= 4.0 {
        let (best_p, pool_p) = crate::polish::polish_and_boost_day_with_pool(
            &prob,
            &raw_plans,
            rem_polish_ms,
            seed ^ 0x9E37_79B9_7F4A_7C15u64,
            threads,
        );
        (Some(best_p), pool_p)
    } else {
        (None, Vec::new())
    };

    // 6. Strict validation, canonical ranking, & Solo 2-Day Rolling-Horizon EOD Lookahead
    let mut best_plan = emergency_wait.clone();
    let mut best_trace = crate::sim::simulate_day_trace(
        &prob.grid,
        prob.day_steps,
        prob.fuel_limit,
        prob.num_spots,
        prob.num_agents,
        &prob.cell_spot[..prob.grid.n],
        &prob.spot_chain[..prob.num_spots],
        &prob.spot_stock[..prob.num_spots],
        &prob.agent_type[..prob.num_agents],
        &prob.agent_cell[..prob.num_agents],
        &prob.agent_fuel[..prob.num_agents],
        Some(&prob.agent_daily_coll[..prob.num_agents]),
        &best_plan,
        true,
    );
    let mut best_score = crate::polish::canonical_plan_score(&prob, &best_trace);

    let mut extra_pol_cands: Vec<FlatPlan> = Vec::new();
    if use_solo_lookahead && remaining_ms() >= 50.0 {
        for base_p in polished.iter().chain(polished_pool.iter().take(3)) {
            if remaining_ms() < 35.0 {
                break;
            }
            for sw in crate::polish::upgrade_tanker_sweep_and_chase(&prob, base_p) {
                if !prob.is_last_day {
                    if let Some(dec_sw) = crate::polish::decongest_roads_for_tomorrow(&prob, &sw) {
                        extra_pol_cands.push(dec_sw);
                    }
                }
                if let Some(scav) = crate::polish::scavenge_patrol_tails(&prob, &sw) {
                    extra_pol_cands.push(scav);
                }
                extra_pol_cands.push(sw);
            }
        }
    }

    let use_crowd_rollout = !use_solo_lookahead
        && !prob.is_last_day
        && prob.players > 1
        && !experiment_enabled("HEXUDON_DISABLE_CROWD_ROLLOUT");
    let mut valid_cands: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> = Vec::new();
    for cand in polished.iter()
        .chain(extra_pol_cands.iter())
        .chain(polished_pool.iter())
        .chain(raw_plans.iter())
    {
        let tr = crate::sim::simulate_day_trace(
            &prob.grid,
            prob.day_steps,
            prob.fuel_limit,
            prob.num_spots,
            prob.num_agents,
            &prob.cell_spot[..prob.grid.n],
            &prob.spot_chain[..prob.num_spots],
            &prob.spot_stock[..prob.num_spots],
            &prob.agent_type[..prob.num_agents],
            &prob.agent_cell[..prob.num_agents],
            &prob.agent_fuel[..prob.num_agents],
            Some(&prob.agent_daily_coll[..prob.num_agents]),
            cand,
            true,
        );
        if tr.valid {
            let sc = crate::polish::canonical_plan_score(&prob, &tr);
            if sc > best_score {
                best_score = sc;
                best_trace = tr.clone();
                best_plan = cand.clone();
            }
            if use_solo_lookahead || use_crowd_rollout {
                valid_cands.push((sc, cand.clone(), tr));
            }
        }
    }

    if repair_reserve_ms > 0.0 && best_trace.daily_chains < active_chain_ceiling {
        let repair_end = deadline.checked_sub(Duration::from_secs_f64((lookahead_reserve_ms + 4.0) / 1000.0))
            .unwrap_or(t_start);
        if Instant::now() < repair_end {
            if let Some((plan, trace)) =
                repair_solo_coverage(&prob, &w1_st, &active_chain_mask, repair_end, &best_trace)
            {
                let mut rep_cands = vec![(plan, trace)];
                if Instant::now() < repair_end {
                    let base_rp = rep_cands[0].0.clone();
                    for sw in crate::polish::upgrade_tanker_sweep_and_chase(&prob, &base_rp) {
                        if !prob.is_last_day {
                            if let Some(dec_s) = crate::polish::decongest_roads_for_tomorrow(&prob, &sw) {
                                let tr_d = crate::polish::simulate_prob_trace(&prob, &dec_s);
                                if tr_d.valid {
                                    rep_cands.push((dec_s, tr_d));
                                }
                            }
                        }
                        if let Some(scav) = crate::polish::scavenge_patrol_tails(&prob, &sw) {
                            let tr_sc = crate::polish::simulate_prob_trace(&prob, &scav);
                            if tr_sc.valid {
                                rep_cands.push((scav, tr_sc));
                            }
                        }
                        let tr_sw = crate::polish::simulate_prob_trace(&prob, &sw);
                        if tr_sw.valid {
                            rep_cands.push((sw, tr_sw));
                        }
                    }
                }
                for (rp, rt) in rep_cands {
                    let sc_r = crate::polish::canonical_plan_score(&prob, &rt);
                    if use_solo_lookahead {
                        valid_cands.push((sc_r, rp.clone(), rt.clone()));
                    }
                    if sc_r > best_score {
                        best_score = sc_r;
                        best_plan = rp;
                        best_trace = rt;
                    }
                }
            }
        }
        // Convert any remaining idle milliseconds before `repair_end` on tight bottleneck days
        // into a focused second Held-Karp VRP rescue pass seeded from the current incumbent!
        if best_trace.daily_chains < active_chain_ceiling
            && prob.num_patrols >= 2
            && Instant::now() < repair_end
        {
            let rem_hk2_ms = repair_end.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
            if rem_hk2_ms >= 28.0 {
                let inc_st = route_state_from_trace(&prob, &best_trace);
                let alt_full_ref = hk_best_full_st.as_ref().or(prev_pendulum_st.as_ref());
                let hk2_plans = crate::hk_vrp::run_held_karp_vrp_pack_ex(
                    &prob,
                    Some(&inc_st),
                    alt_full_ref,
                    (rem_hk2_ms - 14.0).max(20.0),
                    None,
                    seed ^ 0x484B_5245_5343u64,
                    threads,
                    None,
                );
                for hp in hk2_plans {
                    let mut variants = vec![hp.clone()];
                    if Instant::now() < search_deadline {
                        for sw in crate::polish::upgrade_tanker_sweep_and_chase(&prob, &hp) {
                            if !prob.is_last_day {
                                if let Some(dec_s) = crate::polish::decongest_roads_for_tomorrow(&prob, &sw) {
                                    variants.push(dec_s);
                                }
                            }
                            if let Some(scav) = crate::polish::scavenge_patrol_tails(&prob, &sw) {
                                variants.push(scav);
                            }
                            variants.push(sw);
                        }
                    }
                    for vp in variants {
                        let tr2 = crate::polish::simulate_prob_trace(&prob, &vp);
                        if tr2.valid {
                            let sc2 = crate::polish::canonical_plan_score(&prob, &tr2);
                            if use_solo_lookahead {
                                valid_cands.push((sc2, vp.clone(), tr2.clone()));
                            }
                            if sc2 > best_score {
                                best_score = sc2;
                                best_plan = vp;
                                best_trace = tr2;
                            }
                        }
                    }
                }
            }
        }
        phase("solo-repair", Some(best_trace.daily_chains));
    }

    if use_solo_lookahead && valid_cands.len() >= 1 && Instant::now() < search_deadline {
        let current_new = best_trace.daily_chain_mask.popcount_andnot(match_collected_chains);
        let current_daily = best_trace.daily_chains;
        valid_cands.sort_unstable_by_key(|(score, _, _)| std::cmp::Reverse(*score));

        let outlier_spots = if prob.matheuristic_mode
            && solo_fixes.outlier_park
            && !prob.is_last_day
            && prob.next_day_steps > 0
            && prob.next_day_steps <= solo_fixes.tight_reserve_cap()
        {
            find_outlier_spots(&prob)
        } else {
            Vec::new()
        };

        // Generate Endpoint-Anchored Open-TSP EOD Variants into a dedicated priority queue so they are
        // ALWAYS evaluated in lookahead (never buried behind 14 interior-ending clones)!
        let mut ep_cands: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> = Vec::new();
        let d2_steps_ep = cfg
            .day_steps
            .get(current_day_1idx as usize + 1)
            .copied()
            .unwrap_or(999);
        if (prob.next_day_steps <= 76 || (prob.horizon_min_steps <= 70 && d2_steps_ep <= 72))
            && current_daily >= (active_chain_ceiling - 3).max(1)
            && remaining_ms() >= 40.0
        {
            let mut base_states = vec![route_state_from_trace(&prob, &best_trace)];
            if w1_metrics.valid
                && w1_metrics.daily_chains == current_daily
                && w1_st.basin_signature(prob.num_agents) != base_states[0].basin_signature(prob.num_agents)
            {
                base_states.push(w1_st.clone());
            }
            for (_, _, tr_alt) in valid_cands.iter().skip(1).take(6) {
                if base_states.len() >= 3 {
                    break;
                }
                if tr_alt.daily_chains == current_daily {
                    let st_alt = route_state_from_trace(&prob, tr_alt);
                    let sig_alt = st_alt.basin_signature(prob.num_agents);
                    if base_states.iter().all(|b| b.basin_signature(prob.num_agents) != sig_alt) {
                        base_states.push(st_alt);
                    }
                }
            }
            let mut ws_ep = DecodeWorkspace::new();
            ws_ep.preserve_route_endpoints = true;
            let mut pl_ep = FlatPlan::default();
            let mut mt_ep = DecodedMetrics::default();
            let ep_ms = if prob.next_day_steps <= 72 {
                (remaining_ms() * 0.24).clamp(35.0, 135.0)
            } else {
                (remaining_ms() * 0.18).clamp(28.0, 95.0)
            } as u64;
            let ep_deadline = (Instant::now() + Duration::from_millis(ep_ms)).min(search_deadline);
            let gw = prob.grid.w.max(1);
            let gh = (prob.grid.n as i32 / gw).max(1);
            let center_cell = (gh / 2) * gw + (gw / 2);
            if solo_fixes.outlier_park {
                let orig_best_trace = best_trace.clone();
                push_outlier_endpoint_cands(
                    &prob,
                    solo_fixes,
                    &base_states[0],
                    &orig_best_trace,
                    &outlier_spots,
                    match_collected_chains,
                    current_daily,
                    current_new,
                    ep_deadline,
                    search_deadline,
                    &mut ws_ep,
                    &mut pl_ep,
                    &mut mt_ep,
                    &mut best_score,
                    &mut best_plan,
                    &mut best_trace,
                    &mut ep_cands,
                );
            }
            for base_st in &base_states {
                if Instant::now() >= ep_deadline {
                    break;
                }
                let mut ep_pair = [(usize::MAX, usize::MAX); MAX_AGENTS];
                let mut ep_opts = [[usize::MAX; 5]; MAX_AGENTS];
                let mut ep_opt_len = [0usize; MAX_AGENTS];
                let mut ep_cached_rt = [[[0i16; MAX_SPOTS]; 5]; MAX_AGENTS];
                let mut ep_cached_rf = [[[-1i16; 2]; 5]; MAX_AGENTS];
                let mut ep_cached_ok = [[false; 5]; MAX_AGENTS];
                for &aid in &prob.patrol_ids[..prob.num_patrols] {
                    let len = base_st.len[aid] as usize;
                    if !(3..=13).contains(&len) {
                        continue;
                    }
                    // Pick original feasible endpoint + cluster diameter endpoints + directional corner extremes (`<= 5` spots/patrol)
                    let mut ep0 = 0usize;
                    let mut best_iso = i32::MIN;
                    let mut min_xy = (i32::MAX, 0usize);
                    let mut max_xy = (i32::MIN, 0usize);
                    let mut min_yx = (i32::MAX, 0usize);
                    let mut max_yx = (i32::MIN, 0usize);
                    for i in 0..len {
                        let sp = base_st.route[aid][i] as usize;
                        let sc_i = prob.spot_cell[sp];
                        let sx = sc_i % gw;
                        let sy = sc_i / gw;
                        if sx + sy < min_xy.0 {
                            min_xy = (sx + sy, i);
                        }
                        if sx + sy > max_xy.0 {
                            max_xy = (sx + sy, i);
                        }
                        if sx - sy < min_yx.0 {
                            min_yx = (sx - sy, i);
                        }
                        if sx - sy > max_yx.0 {
                            max_yx = (sx - sy, i);
                        }
                        let ch = prob.spot_chain[sp].max(0) as usize;
                        let mut iso = 255i32;
                        for &other in &prob.patrol_ids[..prob.num_patrols] {
                            if other != aid {
                                let oc = best_trace.end_cells[other].max(0) as usize;
                                let d = prob
                                    .base_chain_dist
                                    .get(oc * prob.num_chains + ch)
                                    .copied()
                                    .unwrap_or(255) as i32;
                                if d < iso {
                                    iso = d;
                                }
                            }
                        }
                        let rad = hex_cell_dist(gw, center_cell, sc_i);
                        let score_i = iso * 3 + rad * 2;
                        if score_i > best_iso {
                            best_iso = score_i;
                            ep0 = i;
                        }
                    }
                    let c0 = prob.spot_cell[base_st.route[aid][ep0] as usize];
                    let mut ep1 = ep0;
                    let mut best_span = -1i32;
                    for j in 0..len {
                        let cj = prob.spot_cell[base_st.route[aid][j] as usize];
                        let spn = prob.p_steps(0, c0, cj);
                        if spn < INF_DIST && spn > best_span {
                            best_span = spn;
                            ep1 = j;
                        }
                    }
                    ep_pair[aid] = (ep0, ep1);
                    let mut cand_indices = [usize::MAX; MAX_SPOTS];
                    let mut cand_cnt = 0usize;
                    for cand_idx in [len - 1, ep0, ep1, min_xy.1, max_xy.1, min_yx.1, max_yx.1] {
                        if cand_idx < len && cand_cnt < 5 && !cand_indices[..cand_cnt].contains(&cand_idx) {
                            cand_indices[cand_cnt] = cand_idx;
                            cand_cnt += 1;
                        }
                    }
                    for cand_idx in (0..len).rev() {
                        if cand_cnt >= 5 {
                            break;
                        }
                        if !cand_indices[..cand_cnt].contains(&cand_idx) {
                            cand_indices[cand_cnt] = cand_idx;
                            cand_cnt += 1;
                        }
                    }
                    for &cand_idx in &cand_indices[..cand_cnt] {
                        let slot = ep_opt_len[aid];
                        ep_opts[aid][slot] = cand_idx;
                        ep_opt_len[aid] += 1;
                        if cand_idx + 1 == len {
                            ep_cached_rt[aid][slot] = base_st.route[aid];
                            ep_cached_rf[aid][slot] = base_st.mid_refuel[aid];
                            ep_cached_ok[aid][slot] = true;
                        } else if Instant::now() < ep_deadline {
                            let mut tmp_st = base_st.clone();
                            if order_short_solo_route_ext(
                                &prob,
                                &mut tmp_st,
                                aid,
                                ep_deadline,
                                Some(cand_idx),
                            ) {
                                ep_cached_rt[aid][slot] = tmp_st.route[aid];
                                ep_cached_rf[aid][slot] = tmp_st.mid_refuel[aid];
                                ep_cached_ok[aid][slot] = true;
                            }
                        }
                    }
                }

                // Rank up to 5^np (`<= 625`) cluster-extreme endpoint combinations (`< 0.12ms`!)
                // by exact EOD dispersion + strict 4-quadrant & plain-step corner coverage!
                let np_ep = prob.num_patrols.min(6);
                let tight_tomorrow = prob.next_day_steps <= solo_fixes.tight_flank_cap();
                let endpoint_flank_map = (np_ep >= 4 && gw >= 24 && gh >= 24 && tight_tomorrow)
                    .then(|| {
                        SoloSpotFlankMap::build(
                            gw, gh, prob.num_spots, &prob.spot_cell, &prob.spot_stock, solo_fixes,
                        )
                    });
                let use_quad_grid = np_ep <= 4 && tight_tomorrow;
                let mut total_combos = 1usize;
                let mut radices = [1usize; 6];
                for pi in 0..np_ep {
                    let aid = prob.patrol_ids[pi];
                    let r = if use_quad_grid {
                        ep_opt_len[aid].max(1)
                    } else {
                        ep_opt_len[aid].clamp(1, 2)
                    };
                    radices[pi] = r;
                    total_combos *= r;
                }
                let mut mask_list: Vec<(i64, [usize; 6])> = Vec::with_capacity(total_combos);
                let full_f = [prob.fuel_limit; MAX_AGENTS];
                for combo in 0..total_combos {
                    if Instant::now() >= ep_deadline {
                        break;
                    }
                    let mut rem_c = combo;
                    let mut picks = [usize::MAX; 6];
                    let mut pc_try = [0i32; MAX_AGENTS];
                    for pi in 0..np_ep {
                        let aid = prob.patrol_ids[pi];
                        let len = base_st.len[aid] as usize;
                        let slot = rem_c % radices[pi];
                        rem_c /= radices[pi];
                        let pick = if slot < ep_opt_len[aid] {
                            ep_opts[aid][slot]
                        } else {
                            usize::MAX
                        };
                        picks[pi] = pick;
                        pc_try[pi] = if pick < len {
                            prob.spot_cell[base_st.route[aid][pick] as usize]
                        } else {
                            best_trace.end_cells[aid]
                        };
                    }
                    let mut dpen = compute_eod_dispersion_pen(
                        &prob.base_chain_dist,
                        &prob.spot_cell[..prob.num_spots],
                        &prob.spot_chain[..prob.num_spots],
                        prob.num_spots,
                        gw,
                        prob.grid.n,
                        prob.num_chains,
                        prob.current_day.max(2),
                        prob.danger_fuel_line,
                        prob.horizon_min_steps,
                        prob.next_day_steps,
                        match_collected_chains,
                        &best_trace.daily_chain_mask,
                        &pc_try[..np_ep],
                        &full_f[..np_ep],
                    );
                    if let Some(spots) = &endpoint_flank_map {
                        let patrols = eval_patrol_flank_state(
                            gw, gh, prob.grid.n, prob.num_spots, &prob.spot_cell, &prob.spot_stock,
                            &pc_try[..np_ep], solo_fixes,
                            |pc, sc| hex_cell_dist(gw, pc, sc) * 2,
                        );
                        dpen += endpoint_flank_rank_penalty(spots, &patrols, solo_fixes);
                    }
                    mask_list.push((dpen, picks));
                }
                mask_list.sort_unstable();
                mask_list.truncate(10);

                let mut base_pc = [0i32; MAX_AGENTS];
                for pi in 0..np_ep {
                    base_pc[pi] = best_trace.end_cells[prob.patrol_ids[pi]];
                }
                let base_ep_dpen = compute_eod_dispersion_pen(
                    &prob.base_chain_dist,
                    &prob.spot_cell[..prob.num_spots],
                    &prob.spot_chain[..prob.num_spots],
                    prob.num_spots,
                    gw,
                    prob.grid.n,
                    prob.num_chains,
                    prob.current_day.max(2),
                    prob.danger_fuel_line,
                    prob.horizon_min_steps,
                    prob.next_day_steps,
                    match_collected_chains,
                    &best_trace.daily_chain_mask,
                    &base_pc[..np_ep],
                    &full_f[..np_ep],
                );
                let total_modes = mask_list.len() + prob.num_patrols * 2;
                for vmode in 0..total_modes {
                    if Instant::now() >= ep_deadline || Instant::now() >= search_deadline {
                        break;
                    }
                    let mut cand_st = base_st.clone();
                    let mut changed = false;
                    if vmode < mask_list.len() {
                        let picks = mask_list[vmode].1;
                        let mut valid_combo = true;
                        for pi in 0..np_ep {
                            let aid = prob.patrol_ids[pi];
                            let len_a = base_st.len[aid] as usize;
                            let target_e = picks[pi];
                            if let Some(slot) = ep_opts[aid][..ep_opt_len[aid]]
                                .iter()
                                .position(|&x| x == target_e)
                            {
                                if ep_cached_ok[aid][slot] {
                                    cand_st.route[aid] = ep_cached_rt[aid][slot];
                                    cand_st.mid_refuel[aid] = ep_cached_rf[aid][slot];
                                    if len_a > 0 {
                                        let tgt_c = prob.spot_cell[cand_st.route[aid][len_a - 1] as usize];
                                        if cand_st.route[aid][..len_a] != base_st.route[aid][..len_a]
                                            || best_trace.end_cells[aid] != tgt_c
                                        {
                                            changed = true;
                                        }
                                    }
                                } else {
                                    valid_combo = false;
                                }
                            }
                        }
                        if !valid_combo {
                            continue;
                        }
                    } else {
                        let rem_v = vmode - mask_list.len();
                        let pi = rem_v / 2;
                        let side = rem_v & 1;
                        let aid = prob.patrol_ids[pi];
                        let len_a = base_st.len[aid] as usize;
                        let (e0, e1) = ep_pair[aid];
                        let target_e = if side == 0 { e0 } else { e1 };
                        if let Some(slot) = ep_opts[aid][..ep_opt_len[aid]]
                            .iter()
                            .position(|&x| x == target_e)
                        {
                            if ep_cached_ok[aid][slot] && len_a > 0 {
                                cand_st.route[aid] = ep_cached_rt[aid][slot];
                                cand_st.mid_refuel[aid] = ep_cached_rf[aid][slot];
                                let tgt_c = prob.spot_cell[cand_st.route[aid][len_a - 1] as usize];
                                if cand_st.route[aid][..len_a] != base_st.route[aid][..len_a]
                                    || best_trace.end_cells[aid] != tgt_c
                                {
                                    changed = true;
                                }
                            }
                        }
                    }
                    if !changed {
                        continue;
                    }
                    let unrescued_st = cand_st.clone();
                    decode_and_score(&prob, &cand_st, &mut ws_ep, &mut pl_ep, &mut mt_ep);
                    let first_reached = mt_ep.reached_len;
                    if (!mt_ep.valid || mt_ep.daily_chains < current_daily) && prob.num_tankers > 0 {
                        let mut rescued = false;
                        for &aid in &prob.patrol_ids[..prob.num_patrols] {
                            if mt_ep.reached_len[aid] < cand_st.len[aid] && cand_st.len[aid] >= 2 {
                                cand_st.mid_refuel[aid][0] = (cand_st.len[aid] / 2).max(1) as i16;
                                normalize_refuels(&mut cand_st, aid);
                                rescued = true;
                            }
                        }
                        if rescued {
                            decode_and_score(&prob, &cand_st, &mut ws_ep, &mut pl_ep, &mut mt_ep);
                        }
                    }
                    if (!mt_ep.valid || mt_ep.daily_chains < current_daily) && vmode < mask_list.len() {
                        // Partial-patrol fallback using uncorrupted `first_reached`: revert only truncated patrols!
                        cand_st = unrescued_st;
                        let mut reverted_any = false;
                        let mut kept_any = false;
                        let mut rev_pc = [0i32; MAX_AGENTS];
                        for pi in 0..np_ep {
                            let aid = prob.patrol_ids[pi];
                            let len_a = cand_st.len[aid] as usize;
                            if first_reached[aid] < cand_st.len[aid] {
                                cand_st.route[aid] = base_st.route[aid];
                                cand_st.mid_refuel[aid] = base_st.mid_refuel[aid];
                                reverted_any = true;
                            } else if len_a > 0 {
                                let tgt_c = prob.spot_cell[cand_st.route[aid][len_a - 1] as usize];
                                if cand_st.route[aid][..len_a] != base_st.route[aid][..len_a]
                                    || best_trace.end_cells[aid] != tgt_c
                                {
                                    kept_any = true;
                                }
                            }
                            rev_pc[pi] = if len_a > 0 {
                                prob.spot_cell[cand_st.route[aid][len_a - 1] as usize]
                            } else {
                                best_trace.end_cells[aid]
                            };
                        }
                        if reverted_any && kept_any {
                            let rev_dpen = compute_eod_dispersion_pen(
                                &prob.base_chain_dist,
                                &prob.spot_cell[..prob.num_spots],
                                &prob.spot_chain[..prob.num_spots],
                                prob.num_spots,
                                gw,
                                prob.grid.n,
                                prob.num_chains,
                                prob.current_day.max(2),
                                prob.danger_fuel_line,
                                prob.horizon_min_steps,
                                prob.next_day_steps,
                                match_collected_chains,
                                &best_trace.daily_chain_mask,
                                &rev_pc[..np_ep],
                                &full_f[..np_ep],
                            );
                            if rev_dpen <= base_ep_dpen + 380_000 {
                                decode_and_score(&prob, &cand_st, &mut ws_ep, &mut pl_ep, &mut mt_ep);
                            }
                        }
                    }
                    if !mt_ep.valid || mt_ep.daily_chains < current_daily {
                        continue;
                    }
                    let mut best_ep_item: Option<(i64, i64, FlatPlan, crate::sim::SimTraceResult)> = None;
                    let mut best_fuel_ep_item: Option<(i32, i64, FlatPlan, crate::sim::SimTraceResult)> = None;
                    let mut check_plans = vec![pl_ep.clone()];
                    let sw_list = crate::polish::upgrade_tanker_sweep_and_chase(&prob, &pl_ep);
                    if !prob.is_last_day {
                        let dec_src = sw_list.first().unwrap_or(&pl_ep);
                        if let Some(dec_s) = crate::polish::decongest_roads_for_tomorrow(&prob, dec_src) {
                            check_plans.push(dec_s);
                        }
                    }
                    for sw in sw_list {
                        check_plans.push(sw);
                    }
                    for cp in check_plans {
                        let tr_ep = crate::polish::simulate_prob_trace(&prob, &cp);
                        if tr_ep.valid
                            && tr_ep.daily_chains == current_daily
                            && tr_ep.daily_chain_mask.popcount_andnot(match_collected_chains) == current_new
                        {
                            let sc_ep = crate::polish::canonical_plan_score(&prob, &tr_ep);
                            if sc_ep > best_score {
                                best_score = sc_ep;
                                best_trace = tr_ep.clone();
                                best_plan = cp.clone();
                            }
                            let hub_pen_ep = if prob.num_tankers == 1
                                && prob.next_day_steps <= 72
                                && prob.tanker_hub_cell >= 0
                            {
                                let tc_ep = tr_ep.end_cells[prob.tanker_ids[0]].max(0);
                                (hex_cell_dist(gw, tc_ep, prob.tanker_hub_cell) - gw / 4).max(0) as i64 * 180_000
                            } else {
                                0
                            };
                            let ep_rank_sc = sc_ep - hub_pen_ep;
                            let sum_pf: i32 = prob.patrol_ids[..prob.num_patrols]
                                .iter()
                                .map(|&a| tr_ep.end_fuels[a])
                                .sum();
                            if best_fuel_ep_item
                                .as_ref()
                                .is_none_or(|b| (sum_pf, ep_rank_sc) > (b.0, b.1))
                            {
                                best_fuel_ep_item = Some((sum_pf, ep_rank_sc, cp.clone(), tr_ep.clone()));
                            }
                            if best_ep_item.as_ref().is_none_or(|b| ep_rank_sc > b.0) {
                                best_ep_item = Some((ep_rank_sc, sc_ep, cp, tr_ep));
                            }
                        }
                    }
                    if let Some((_, sc_item, cp_item, tr_item)) = best_ep_item {
                        let base_pf: i32 = prob.patrol_ids[..prob.num_patrols]
                            .iter()
                            .map(|&a| tr_item.end_fuels[a])
                            .sum();
                        ep_cands.push((sc_item, cp_item, tr_item));
                        if let Some((f_pf, f_sc, f_cp, f_tr)) = best_fuel_ep_item {
                            let tk_border_stranded = prob.num_tankers == 1 && {
                                let tc_e = f_tr.end_cells[prob.tanker_ids[0]].max(0);
                                let tx = tc_e % gw;
                                let ty = tc_e / gw;
                                tx <= 2
                                    || tx >= gw - 3
                                    || ty <= 2
                                    || ty >= gh - 3
                                    || hex_cell_dist(gw, tc_e, center_cell) >= (gw * 2) / 5
                            };
                            let min_f_gain = if prob.next_day_steps <= 70 { 18 } else { 35 };
                            if f_pf >= base_pf + min_f_gain && !(tk_border_stranded && base_pf >= 255) {
                                ep_cands.push((f_sc, f_cp, f_tr));
                            }
                        }
                    }
                }
            }
            let max_ep_keep = if prob.next_day_steps <= 72 { 6 } else { 4 };
            ep_cands.sort_unstable_by_key(|(sc, _, _)| std::cmp::Reverse(*sc));
            let mut dedup_ep: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> =
                Vec::with_capacity(max_ep_keep + 2);
            let mut ep_sectors: Vec<[i32; MAX_AGENTS]> = Vec::with_capacity(max_ep_keep + 2);
            let gw_ep = cfg.width.max(1);
            let mut leftover_ep: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> = Vec::new();
            for item in ep_cands {
                let mut sec = [-1i32; MAX_AGENTS];
                for pi in 0..prob.num_patrols {
                    let ec = item.2.end_cells[prob.patrol_ids[pi]].max(0);
                    sec[pi] = ((ec / gw_ep) / 4) * 16 + ((ec % gw_ep) / 4);
                }
                sec[..prob.num_patrols].sort_unstable();
                if dedup_ep.len() < max_ep_keep && !ep_sectors.contains(&sec) {
                    ep_sectors.push(sec);
                    dedup_ep.push(item);
                } else if !outlier_spots.is_empty() {
                    leftover_ep.push(item);
                } else if dedup_ep.len() >= max_ep_keep {
                    break;
                }
            }
            for &s_out in &outlier_spots {
                let out_c = prob.spot_cell[s_out];
                let covered_in_dedup = dedup_ep.iter().any(|(_, _, tr)| {
                    prob.patrol_ids[..prob.num_patrols]
                        .iter()
                        .any(|&p| tr.end_cells[p] >= 0 && hex_cell_dist(gw_ep, tr.end_cells[p], out_c) <= 6)
                });
                if !covered_in_dedup {
                    if let Some(pos) = leftover_ep.iter().position(|(_, _, tr)| {
                        prob.patrol_ids[..prob.num_patrols]
                            .iter()
                            .any(|&p| tr.end_cells[p] >= 0 && hex_cell_dist(gw_ep, tr.end_cells[p], out_c) <= 6)
                    }) {
                        dedup_ep.push(leftover_ep.remove(pos));
                    }
                }
            }
            ep_cands = dedup_ep;
        }
        let mut ordered_cands: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> =
            Vec::with_capacity(valid_cands.len() + ep_cands.len());
        let head_n = valid_cands.len().min(4);
        ordered_cands.extend(valid_cands.drain(..head_n));
        ordered_cands.extend(ep_cands);
        ordered_cands.extend(valid_cands);

        let na = cfg.num_agents;
        let use_hk_probe = prob.num_patrols >= 2 && prob.next_day_steps <= 76;
        let mut next_prob_opt = use_hk_probe.then(|| {
            let mut np_prob = SolverProblem::from_config(
                cfg,
                road_state,
                None,
                spot_stocks,
                match_collected_chains,
                agent_types,
                agent_cells,
                agent_fuels,
                current_day_1idx + 1,
                0,
            );
            np_prob.matheuristic_mode = true;
            np_prob
        });
        let mut forecast_grid: Option<(Vec<i32>, Box<GridInfo>)> = None;
        let mut forecast = |trace: &crate::sim::SimTraceResult, tag: u64, until: Instant| {
            let next_stocks = spot_stocks;
            let mut traffic = vec![0; cfg.num_cells];
            let mut persistent_jams = 0i32;
            let mut today_road_cells = 0i32;
            let mut jams_next = 0i32;
            let mut busy_next = 0i32;
            let eff_pl = (prob.players.max(1)) as f64;
            for (cell, status) in traffic.iter_mut().enumerate() {
                if cfg.is_road[cell] != 0 {
                    let previous = prev_road_stays.and_then(|stays| stays.get(cell)).copied().unwrap_or(0);
                    let cur_s = trace.stays.get(cell).copied().unwrap_or(0);
                    if cur_s > 0 {
                        today_road_cells += 1;
                    }
                    if (cur_s as f64) / eff_pl >= prob.jam_th {
                        persistent_jams += 1;
                    }
                    let flow = ((previous + cur_s) as f64) / eff_pl;
                    let st_v = if flow < prob.busy_th { 0 } else if flow < prob.jam_th { 1 } else { 2 };
                    if st_v == 2 {
                        jams_next += 1;
                    } else if st_v == 1 {
                        busy_next += 1;
                    }
                    *status = st_v;
                }
            }
            let mut pc_end = [0i32; MAX_AGENTS];
            let mut pf_end = [0i32; MAX_AGENTS];
            let mut starve_pen = 0i32;
            let mut low_tom_cnt = 0i32;
            let mut sum_pf_end = 0i32;
            let tom_auto_line = ((prob.next_day_steps * 62) / 100).clamp(32, 42);
            for (pi, &a) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
                pc_end[pi] = trace.end_cells[a];
                pf_end[pi] = trace.end_fuels[a];
                sum_pf_end += pf_end[pi];
                let mut min_td = 999i32;
                for ti in 0..prob.num_tankers {
                    let td = hex_cell_dist(cfg.width, trace.end_cells[a], trace.end_cells[prob.tanker_ids[ti]]);
                    if td < min_td {
                        min_td = td;
                    }
                }
                if pf_end[pi] < tom_auto_line && min_td > 3 {
                    low_tom_cnt += 1;
                }
                if pf_end[pi] < 28 && min_td >= 7 {
                    starve_pen += (28 - pf_end[pi]) * 3 + if pf_end[pi] <= 18 { 18 } else { 0 };
                } else if pf_end[pi] <= 12 && min_td >= 14 {
                    starve_pen += 25;
                }
                if pf_end[pi] < 32 && min_td >= 12 {
                    starve_pen += (32 - pf_end[pi]) * 2 + (min_td - 11) * 2;
                }
                if pf_end[pi] < 14 && (min_td > 5 || prob.next_day_steps <= 76) {
                    // Never immobilize a patrol at < 14 fuel entering a tight day or far from the Tanker!
                    starve_pen += (14 - pf_end[pi]) * 3;
                }
                if pf_end[pi] < 24 && (min_td > 5 || prob.next_day_steps <= 76) {
                    starve_pen += (24 - pf_end[pi]) / 2;
                }
                let eff_dl = if prob.num_tankers == 1 && prob.next_day_steps <= 70 {
                    prob.danger_fuel_line.max(36)
                } else {
                    prob.danger_fuel_line
                };
                if pf_end[pi] < eff_dl && min_td > 6 {
                    starve_pen += (eff_dl - pf_end[pi]) / 3;
                    if pf_end[pi] < 22 {
                        starve_pen += (22 - pf_end[pi]) / 2;
                    }
                    let tk_eta = (min_td * 3) / 2;
                    let auto_s = pf_end[pi] + pf_end[pi] / 2;
                    if tk_eta > auto_s {
                        starve_pen += (tk_eta - auto_s) * 2;
                    }
                }
                if prob.num_tankers == 1 && prob.next_day_steps <= 68 && pf_end[pi] < 52 && min_td > 15 {
                    starve_pen += (min_td - 15) * 2 + (52 - pf_end[pi]) / 3;
                }
            }
            if prob.num_tankers == 1 && prob.next_day_steps <= 70 && low_tom_cnt >= 2 {
                starve_pen += (low_tom_cnt - 1) * 12 + if low_tom_cnt >= 3 { 10 } else { 0 };
            }
            let disp_pen = compute_eod_dispersion_pen(
                &prob.base_chain_dist,
                &prob.spot_cell[..prob.num_spots],
                &prob.spot_chain[..prob.num_spots],
                prob.num_spots,
                cfg.width,
                prob.grid.n,
                prob.num_chains,
                prob.current_day.max(2),
                prob.danger_fuel_line,
                prob.horizon_min_steps,
                prob.next_day_steps,
                match_collected_chains,
                &trace.daily_chain_mask,
                &pc_end[..prob.num_patrols],
                &pf_end[..prob.num_patrols],
            );
            let mut tk_end_look = [0i32; MAX_AGENTS];
            for ti in 0..prob.num_tankers {
                tk_end_look[ti] = trace.end_cells[prob.tanker_ids[ti]];
            }
            let tk_eod_pen = compute_tanker_patrol_eod_pen(
                prob.is_last_day,
                cfg.width,
                prob.current_day.max(2),
                prob.horizon_min_steps,
                prob.danger_fuel_line,
                &pc_end[..prob.num_patrols],
                &pf_end[..prob.num_patrols],
                &tk_end_look[..prob.num_tankers],
            );
            let mut next_chains = *match_collected_chains;
            next_chains.bitor_assign(&trace.daily_chain_mask);
            if forecast_grid.as_ref().is_none_or(|(road, _)| *road != traffic) {
                forecast_grid = Some((
                    traffic.clone(), Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &traffic)),
                ));
            }
            let (_, grid) = forecast_grid.as_ref().unwrap();
            let mut best: Option<((i32, i32), BitMask256)> = None;
            let try_both_styles = !use_hk_probe
                || until.saturating_duration_since(Instant::now()) >= Duration::from_millis(110);
            let styles: &[crate::seeder::TacticalStyle] = if try_both_styles {
                &[crate::seeder::TacticalStyle::Blitz, crate::seeder::TacticalStyle::Balanced]
            } else {
                &[crate::seeder::TacticalStyle::Blitz]
            };
            for &style in styles {
                if Instant::now() >= until {
                    break;
                }
                let preview = crate::seeder::seed_day_fast(
                    cfg, &traffic, next_stocks, &next_chains, agent_types,
                    &trace.end_cells[..na], &trace.end_fuels[..na], current_day_1idx + 1, style,
                );
                let next = crate::sim::simulate_day_trace(
                    grid, prob.next_day_steps, cfg.fuel_limit, cfg.num_spots, na,
                    &cfg.cell_spot, &cfg.spot_chain, next_stocks, agent_types,
                    &trace.end_cells[..na], &trace.end_fuels[..na], None, &preview.plan, true,
                );
                if next.valid {
                    let key = (
                        next.daily_chain_mask.popcount_andnot(&next_chains),
                        next.daily_chains,
                    );
                    if best.as_ref().is_none_or(|(old, _)| key > *old) {
                        best = Some((key, next.daily_chain_mask));
                    }
                    if next.daily_chains >= active_chain_ceiling {
                        break;
                    }
                }
            }
            let ((new_c, daily_c), next_mask) = best?;
            let (mut hk_feas, mut hk_neg_ov) = (0i32, -999i32);
            let mut apsp_ready = false;
            if let Some(ref mut next_prob) = next_prob_opt {
                if Instant::now() + Duration::from_millis(5) < until {
                    next_prob.grid = (**grid).clone();
                    let cn = cfg.num_cells.min(trace.stays.len());
                    next_prob.prev_road_stays[..cn].copy_from_slice(&trace.stays[..cn]);
                    next_prob.spot_stock[..cfg.num_spots].copy_from_slice(next_stocks);
                    next_prob.match_chain_mask = next_chains;
                    next_prob.agent_cell[..na].copy_from_slice(&trace.end_cells[..na]);
                    next_prob.agent_fuel[..na].copy_from_slice(&trace.end_fuels[..na]);
                    next_prob.road_pen[..cfg.num_cells].fill(0);
                    next_prob.spot_bonus[..cfg.num_cells].fill(0);
                    if let Some(rows_built) = next_prob.precompute_sources_apsp_until(Some(until)) {
                        if trace_phases {
                            eprintln!("[solo-lookahead-paths] day={current_day_1idx} tag={tag} rows_built={rows_built}");
                        }
                        apsp_ready = true;
                        let today_st = route_state_from_trace(&prob, trace);
                        let rem_u = until.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
                        let hk_ms = if prob.next_day_steps <= 76 {
                            (rem_u * 0.25).clamp(7.5, 15.0)
                        } else {
                            (rem_u * 0.18).clamp(4.0, 7.0)
                        };
                        let (fc, nov) = crate::hk_vrp::eval_next_day_hk_feasibility(
                            next_prob,
                            Some(&today_st),
                            hk_ms,
                            seed ^ 0x4C4F_4F4B,
                            threads.min(8),
                        );
                        hk_feas = fc;
                        hk_neg_ov = nov;
                    }
                }
            }
            let d2_steps = cfg
                .day_steps
                .get(current_day_1idx as usize + 1)
                .copied()
                .unwrap_or(999);
            let double_bottleneck = d2_steps <= 72 && !prob.is_last_day;
            if prob.next_day_steps > 76 {
                // Easy tomorrow (`>= 77s`): preserve roads (heal busy roads & avoid persistent jams)
                // AND keep 4-quadrant pendulum balance for upcoming bottleneck days (`d2_steps <= 72`)!
                let heal_disp = if double_bottleneck {
                    (disp_pen / 120_000).min(42) as i32
                } else {
                    0
                };
                let heal_tk_pen = if double_bottleneck && prob.num_tankers == 1 && prob.tanker_hub_cell >= 0 {
                    let tk_c = trace.end_cells[prob.tanker_ids[0]].max(0);
                    (hex_cell_dist(cfg.width, tk_c, prob.tanker_hub_cell) - (cfg.width * 3) / 10).max(0) * 3
                } else {
                    0
                };
                let heal_sc = if double_bottleneck {
                    daily_c.min(active_chain_ceiling - 2) * 8
                        + daily_c * 2
                        - persistent_jams * 12
                        - today_road_cells * 3
                        - jams_next * 5
                        - busy_next / 2
                        - starve_pen
                        - heal_disp
                        - heal_tk_pen
                } else {
                    daily_c * 8 - persistent_jams * 9 - jams_next * 5 - busy_next / 2 - starve_pen
                };
                let clean_ceil = i32::from(
                    daily_c >= active_chain_ceiling
                        && persistent_jams == 0
                        && starve_pen <= 6
                        && (!double_bottleneck || today_road_cells <= 12),
                );
                if trace_phases {
                    eprintln!(
                        "[solo-lookahead-heal] day={current_day_1idx} tag={tag} seed_c={daily_c} rd0={today_road_cells} jam1={jams_next} busy1={busy_next} pj={persistent_jams} hsc={heal_sc}"
                    );
                }
                return Some((
                    (
                        new_c,
                        clean_ceil,
                        heal_sc,
                        -persistent_jams,
                        -today_road_cells,
                        -jams_next,
                        -(busy_next / 3),
                        daily_c - starve_pen,
                    ),
                    next_mask,
                ));
            }
            let hk_jam_net = solo_lookahead_hk_jam_score(
                prob.matheuristic_mode,
                solo_fixes,
                current_day_1idx,
                prob.day_steps,
                prob.next_day_steps,
                d2_steps,
                double_bottleneck,
                active_chain_ceiling,
                daily_c,
                hk_feas,
                hk_neg_ov,
                jams_next,
                persistent_jams,
                today_road_cells,
                busy_next,
            );
            let disp_bkt = (disp_pen / 85_000).min(96) as i32;
            let tk_pen_bkt = (tk_eod_pen / 90_000).min(28) as i32;
            let hub_tk_pen = if prob.num_tankers == 1
                && prob.next_day_steps <= solo_fixes.tight_flank_cap()
                && prob.tanker_hub_cell >= 0
            {
                let tk_c = trace.end_cells[prob.tanker_ids[0]].max(0);
                let mut ref_hub = prob.tanker_hub_cell;
                if prob.matheuristic_mode && current_day_1idx >= 2 {
                    let mut hungry_cnt = 0usize;
                    let mut sole_pc = -1i32;
                    let mut others_rich = true;
                    for pi in 0..prob.num_patrols {
                        if pf_end[pi] < 52 {
                            hungry_cnt += 1;
                            sole_pc = pc_end[pi];
                        } else if pf_end[pi] < 58 {
                            others_rich = false;
                        }
                    }
                    if hungry_cnt == 1 && others_rich && sole_pc >= 0 {
                        ref_hub = sole_pc;
                    }
                }
                let d_ref = hex_cell_dist(cfg.width, tk_c, prob.tanker_hub_cell)
                    .min(hex_cell_dist(cfg.width, tk_c, ref_hub));
                (d_ref - cfg.width / 5).max(0) * 4
            } else {
                0
            };
            let flank_pen = if prob.num_patrols >= 4
                && cfg.width >= 24
                && cfg.height >= 24
                && prob.next_day_steps <= solo_fixes.tight_flank_cap()
            {
                compute_solo_lookahead_flank_pen(
                    cfg.width,
                    cfg.height,
                    prob.grid.n,
                    cfg.num_spots,
                    &cfg.spot_cell,
                    next_stocks,
                    &pc_end[..prob.num_patrols],
                    apsp_ready.then_some(next_prob_opt.as_deref()).flatten(),
                    solo_fixes,
                )
            } else {
                0
            };
            let reserve_pen = if (prob.next_day_steps <= solo_fixes.tight_reserve_cap() || double_bottleneck)
                && prob.num_tankers == 1
                && prob.num_patrols >= 4
            {
                (305 - sum_pf_end).max(0) / 6
            } else {
                0
            };
            let look_score = hk_jam_net
                - starve_pen
                - reserve_pen
                - disp_bkt
                - tk_pen_bkt
                - hub_tk_pen
                - flank_pen;
            let max_clean_jams = if current_day_1idx == 1 { 2 } else { 20 };
            let max_clean_hub = if current_day_1idx == 1 || hk_neg_ov == 0 {
                28
            } else {
                12
            };
            let clean_ceil = i32::from(
                hk_feas >= active_chain_ceiling
                    && jams_next <= max_clean_jams
                    && persistent_jams <= 4
                    && flank_pen <= 16
                    && hub_tk_pen <= max_clean_hub
                    && starve_pen <= 12,
            );
            if trace_phases {
                eprintln!(
                    "[solo-lookahead] day={current_day_1idx} tag={tag} cells={:?} fuels={:?} seed_c={daily_c} hk_feas={hk_feas} nov={hk_neg_ov} rd0={today_road_cells} jam1={jams_next} pj={persistent_jams} lsc={look_score}",
                    &trace.end_cells[..na],
                    &trace.end_fuels[..na],
                );
            }
            Some(((new_c, clean_ceil, look_score, hk_feas, hk_neg_ov, -jams_next, -persistent_jams, -(busy_next / 4)), next_mask))
        };
        let reserve_terminal_window =
            solo_reserve_terminal_window(prob.fragile_roads, prob.next_day_steps)
                || !outlier_spots.is_empty();
        let first_window = if reserve_terminal_window
            && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(300)
        {
            search_deadline.checked_sub(Duration::from_millis(165)).unwrap_or(search_deadline)
        } else if reserve_terminal_window
            && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(180)
        {
            search_deadline.checked_sub(Duration::from_millis(115)).unwrap_or(search_deadline)
        } else if reserve_terminal_window
            && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(120)
        {
            search_deadline.checked_sub(Duration::from_millis(75)).unwrap_or(search_deadline)
        } else if reserve_terminal_window
            && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(75)
        {
            search_deadline.checked_sub(Duration::from_millis(45)).unwrap_or(search_deadline)
        } else {
            search_deadline
        };
        let max_evals = if prob.day_steps >= 76 { 20usize } else { 12usize };
        let mut seen = std::collections::HashSet::new();
        let mut chosen = None;
        let gw_dedup = cfg.width.max(1);
        for (mut score, mut plan, mut trace) in ordered_cands {
            if Instant::now() >= first_window || seen.len() >= max_evals {
                break;
            }
            if trace.daily_chains != current_daily
                || trace.daily_chain_mask.popcount_andnot(match_collected_chains) != current_new
            {
                continue;
            }
            let mut coarse_p = [-1i32; MAX_AGENTS];
            let mut min_pf_bkt = 99i32;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let ec = trace.end_cells[aid].max(0);
                coarse_p[pi] = ((ec / gw_dedup) / 2) * 32 + ((ec % gw_dedup) / 2);
                min_pf_bkt = min_pf_bkt.min(trace.end_fuels[aid] / 16);
            }
            if !seen.insert((trace.daily_chain_mask.w, coarse_p, min_pf_bkt)) {
                continue;
            }
            if prob.fragile_roads && !prob.is_last_day {
                if let Some(dec_p) = crate::polish::decongest_roads_for_tomorrow(&prob, &plan) {
                    let dec_tr = crate::polish::simulate_prob_trace(&prob, &dec_p);
                    if dec_tr.valid && dec_tr.daily_chain_mask == trace.daily_chain_mask {
                        let dec_sc = crate::polish::canonical_plan_score(&prob, &dec_tr);
                        if dec_sc >= score {
                            score = dec_sc;
                            plan = dec_p;
                            trace = dec_tr;
                        }
                    }
                }
            }
            let cand_until = (Instant::now() + Duration::from_millis(42)).min(search_deadline);
            if let Some((predicted, next_mask)) = forecast(&trace, seen.len() as u64, cand_until) {
                let key = (predicted, score);
                if chosen.as_ref().is_none_or(|(old, _, _, _): &(((i32, i32, i32, i32, i32, i32, i32, i32), i64), _, _, _)| key > *old) {
                    chosen = Some((key, plan, trace, next_mask));
                }
            }
        }
        if let Some((mut key, mut plan, mut trace, mut next_mask)) = chosen {
            let allow_terminal_moves = solo_allow_terminal_post_loop(
                prob.fragile_roads,
                prob.next_day_steps,
                key.0.1,
                solo_fixes,
            ) || !outlier_spots.is_empty();
            if allow_terminal_moves && Instant::now() < search_deadline {
                // Up to 3 greedy composition rounds so multiple patrols simultaneously pre-position
                // onto tomorrow's missing/peripheral corner sectors!
                for round in 0..3usize {
                    if key.0.1 >= 1 || Instant::now() >= search_deadline {
                        break;
                    }
                    let missing = BitMask256 {
                        w: std::array::from_fn(|i| active_chain_mask.w[i] & !next_mask.w[i]),
                    };
                    let mut round_improved = false;
                    for (ti, trial) in crate::polish::solo_terminal_variants(&prob, &plan, &trace, &missing)
                        .into_iter()
                        .enumerate()
                    {
                        if Instant::now() >= search_deadline {
                            break;
                        }
                        let verified = crate::polish::simulate_prob_trace(&prob, &trial);
                        if verified.valid
                            && verified.daily_chains >= trace.daily_chains
                            && verified.daily_chain_mask.popcount_andnot(match_collected_chains) >= current_new
                        {
                            let score = crate::polish::canonical_plan_score(&prob, &verified);
                            let tag_id = 100 + (round as u64) * 50 + ti as u64;
                            let cand_until = (Instant::now() + Duration::from_millis(42)).min(search_deadline);
                            if let Some((predicted, cand_mask)) = forecast(&verified, tag_id, cand_until) {
                                let trial_key = (predicted, score);
                                if trial_key > key {
                                    key = trial_key;
                                    plan = trial;
                                    trace = verified;
                                    next_mask = cand_mask;
                                    round_improved = true;
                                }
                            }
                        }
                    }
                    if !round_improved {
                        break;
                    }
                }
            }
            best_score = key.1;
            best_plan = plan;
            best_trace = trace;
        }
    } else if use_crowd_rollout && !valid_cands.is_empty() {
        apply_crowd_fast_rollout_stage(
            cfg,
            &prob,
            repr_opt.as_deref(),
            spot_stocks,
            match_collected_chains,
            agent_types,
            current_day_1idx,
            &valid_cands,
            deadline,
            search_deadline,
            threads,
            trace_phases,
            &mut best_score,
            &mut best_plan,
            &mut best_trace,
        );
    }

    if let Some(cmd) = opts.commander {
        if !prob.is_last_day {
            let mut next_chains = *match_collected_chains;
            next_chains.bitor_assign(&best_trace.daily_chain_mask);
            cmd.broadcast_prewarm(
                opts.match_epoch,
                current_day_1idx + 1,
                road_state,
                &next_chains,
                &best_trace.end_cells[..cfg.num_agents],
                &best_trace.end_fuels[..cfg.num_agents],
            );
        }
    }

    phase("selected", Some(best_trace.daily_chains));
    DaySolveSummary {
        plan: best_plan,
        new_match_chains: best_trace
            .daily_chain_mask
            .popcount_andnot(match_collected_chains),
        daily_chains: best_trace.daily_chains,
        udons: best_trace.udons,
        iterations: total_iters,
        canonical_score: best_score,
    }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn apply_crowd_fast_rollout_stage(
    cfg: &crate::wire::MatchConfig,
    prob: &SolverProblem,
    repr: Option<&crate::repr::DayRepresentation>,
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    current_day_1idx: i32,
    valid_cands: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    deadline: Instant,
    search_deadline: Instant,
    threads: usize,
    trace_phases: bool,
    best_score: &mut i64,
    best_plan: &mut FlatPlan,
    best_trace: &mut crate::sim::SimTraceResult,
) {
    let t_cr = Instant::now();
    let picked_idx = select_crowd_fast_rollout(
        cfg,
        prob,
        repr,
        spot_stocks,
        agent_types,
        current_day_1idx,
        valid_cands,
        search_deadline,
        threads,
    );
    let cr_us = t_cr.elapsed().as_micros() as u64;
    let overrun_ms = Instant::now()
        .saturating_duration_since(deadline)
        .as_secs_f64()
        * 1000.0;
    if let Some(idx) = picked_idx {
        let (sc_p, ref pl_p, ref tr_p) = valid_cands[idx];
        let best_new = best_trace
            .daily_chain_mask
            .popcount_andnot(match_collected_chains);
        let cand_new = tr_p
            .daily_chain_mask
            .popcount_andnot(match_collected_chains);
        if tr_p.valid
            && (cand_new, tr_p.daily_chains) >= (best_new, best_trace.daily_chains)
            && sc_p >= best_score.saturating_sub(35_000_000)
        {
            *best_score = sc_p;
            *best_plan = pl_p.clone();
            *best_trace = tr_p.clone();
        }
    }
    if trace_phases {
        record_and_log_crowd_rollout_stats(
            current_day_1idx,
            valid_cands.len(),
            picked_idx,
            cr_us,
            overrun_ms,
        );
    }
}

fn classify_two_day_crowd_traffic(
    cfg: &crate::wire::MatchConfig,
    day_d_minus_1_total: &[f64],
    day_d_own: &[i32],
    day_d_opp_est: &[f64],
) -> Vec<i32> {
    let teams = (cfg.players.max(1)) as f64;
    let mut out = vec![0i32; cfg.num_cells];
    for (c, status) in out.iter_mut().enumerate() {
        if cfg.is_road.get(c).copied().unwrap_or(0) != 0 {
            let d_prev = day_d_minus_1_total.get(c).copied().unwrap_or(0.0).max(0.0);
            let d_own = day_d_own.get(c).copied().unwrap_or(0).max(0) as f64;
            let d_opp = day_d_opp_est.get(c).copied().unwrap_or(0.0).max(0.0);
            let avg = (d_prev + d_own + d_opp) / teams;
            *status = if avg < cfg.busy {
                0
            } else if avg < cfg.jammed {
                1
            } else {
                2
            };
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn select_crowd_fast_rollout(
    cfg: &crate::wire::MatchConfig,
    prob: &SolverProblem,
    repr: Option<&crate::repr::DayRepresentation>,
    spot_stocks: &[i32],
    agent_types: &[i32],
    current_day_1idx: i32,
    cands: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    deadline: Instant,
    threads: usize,
) -> Option<usize> {
    let _ = threads;
    if Instant::now() >= deadline || prob.is_last_day || cands.is_empty() {
        return None;
    }
    let next_day_1idx = current_day_1idx + 1;
    if next_day_1idx < 1
        || (next_day_1idx as usize) > cfg.day_steps.len()
        || cfg.num_agents == 0
    {
        return None;
    }
    let next_ds = cfg.day_steps[next_day_1idx as usize - 1];
    let na = cfg.num_agents.min(MAX_AGENTS).min(agent_types.len());
    if next_ds <= 0 || na == 0 {
        return None;
    }

    let best_idx = cands
        .iter()
        .enumerate()
        .filter(|(_, (_, _, tr))| tr.valid)
        .max_by_key(|&(idx, &(sc, _, _))| (sc, std::cmp::Reverse(idx)))
        .map(|(idx, _)| idx)?;
    let (best_sc, _, ref best_tr) = cands[best_idx];
    let mut covered_after_today = prob.match_chain_mask;
    covered_after_today.bitor_assign(&best_tr.daily_chain_mask);
    if prob.grid.n < 400
        && current_day_1idx >= 2
        && prob.num_chains > 0
        && covered_after_today.popcount() as usize >= prob.num_chains
    {
        return None;
    }
    let best_chain_key = (
        best_tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask),
        best_tr.daily_chains,
    );
    let min_allowed_sc = best_sc.saturating_sub(35_000_000);

    let mut top_tier: Vec<(usize, i64)> = cands
        .iter()
        .enumerate()
        .filter_map(|(idx, (sc, _, tr))| {
            if !tr.valid || *sc < min_allowed_sc {
                return None;
            }
            let k = (
                tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask),
                tr.daily_chains,
            );
            (k == best_chain_key).then_some((idx, *sc))
        })
        .collect();
    if top_tier.len() < 2 {
        return None;
    }
    top_tier.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut selected: Vec<usize> = Vec::with_capacity(2);
    let mut seen_states: Vec<([i32; MAX_AGENTS], [i32; MAX_AGENTS])> = Vec::with_capacity(2);
    for &(idx, _) in &top_tier {
        let tr = &cands[idx].2;
        let mut ec = [0i32; MAX_AGENTS];
        let mut ef_q = [0i32; MAX_AGENTS];
        for a in 0..na {
            ec[a] = tr.end_cells[a];
            ef_q[a] = tr.end_fuels[a] >> 2;
        }
        if !seen_states.contains(&(ec, ef_q)) {
            seen_states.push((ec, ef_q));
            selected.push(idx);
            if selected.len() >= 2 {
                break;
            }
        }
    }
    debug_assert_eq!(selected.first().copied(), Some(best_idx));
    if selected.len() < 2 {
        return None;
    }

    let n_cells = cfg.num_cells;
    let mut day_d_minus_1_total = vec![0.0f64; n_cells];
    let mut day_d_opp_est = vec![0.0f64; n_cells];
    for c in 0..n_cells {
        if cfg.is_road.get(c).copied().unwrap_or(0) == 0 {
            continue;
        }
        let opp_est = repr
            .and_then(|r| r.crowd.expected_rival_stays.get(c))
            .copied()
            .unwrap_or(0.0)
            .max(0.0) as f64;
        day_d_opp_est[c] = opp_est;
        if current_day_1idx >= 2 {
            let own_prev = prob.prev_road_stays.get(c).copied().unwrap_or(0).max(0) as f64;
            day_d_minus_1_total[c] = own_prev + opp_est;
        }
    }
    let next_stocks = if spot_stocks.len() >= cfg.num_spots {
        &spot_stocks[..cfg.num_spots]
    } else {
        &cfg.spot_stock[..cfg.num_spots]
    };

    let mut best_pick: Option<((i64, i64, std::cmp::Reverse<usize>), usize)> = None;
    for &orig_idx in &selected {
        if Instant::now() >= deadline {
            return None;
        }
        let (today_score, _, ref tr) = cands[orig_idx];
        let next_traffic = classify_two_day_crowd_traffic(
            cfg,
            &day_d_minus_1_total,
            &tr.stays,
            &day_d_opp_est,
        );
        let mut next_chains = prob.match_chain_mask;
        next_chains.bitor_assign(&tr.daily_chain_mask);
        let preview = crate::seeder::seed_day_fast(
            cfg,
            &next_traffic,
            next_stocks,
            &next_chains,
            &agent_types[..na],
            &tr.end_cells[..na],
            &tr.end_fuels[..na],
            next_day_1idx,
            crate::seeder::TacticalStyle::Blitz,
        );
        if Instant::now() >= deadline {
            return None;
        }
        let next_grid = Box::new(GridInfo::new(
            cfg.width,
            cfg.height,
            &cfg.terrain,
            &next_traffic,
        ));
        let next_tr = crate::sim::simulate_day_trace(
            &next_grid,
            next_ds,
            cfg.fuel_limit,
            cfg.num_spots,
            na,
            &cfg.cell_spot,
            &cfg.spot_chain,
            next_stocks,
            &agent_types[..na],
            &tr.end_cells[..na],
            &tr.end_fuels[..na],
            None,
            &preview.plan,
            true,
        );
        if !next_tr.valid || Instant::now() >= deadline {
            return None;
        }
        let next_score = crate::polish::score_config_plan(
            cfg,
            Some(&tr.stays),
            &next_chains,
            &agent_types[..na],
            next_day_1idx,
            &next_tr,
        );
        let combined = today_score.saturating_add((next_score as f64 * 0.85) as i64);
        let rank_key = (combined, today_score, std::cmp::Reverse(orig_idx));
        if best_pick.as_ref().is_none_or(|(old_k, _)| rank_key > *old_k) {
            best_pick = Some((rank_key, orig_idx));
        }
    }

    best_pick.map(|(_, idx)| idx)
}

fn record_and_log_crowd_rollout_stats(
    day_1idx: i32,
    pool_len: usize,
    picked_idx: Option<usize>,
    dur_us: u64,
    overrun_ms: f64,
) {
    static CROWD_ROLLOUT_SAMPLES: Mutex<Vec<(u64, bool)>> = Mutex::new(Vec::new());
    if let Ok(mut guard) = CROWD_ROLLOUT_SAMPLES.lock() {
        guard.push((dur_us, picked_idx.is_some()));
        let calls = guard.len();
        let completed = guard.iter().filter(|&&(_, ok)| ok).count();
        let mut durs: Vec<u64> = guard.iter().map(|&(u, _)| u).collect();
        durs.sort_unstable();
        let p95_idx = ((calls * 95).saturating_sub(1)) / 100;
        let p99_idx = ((calls * 99).saturating_sub(1)) / 100;
        let p95_ms = durs.get(p95_idx).copied().unwrap_or(dur_us) as f64 / 1000.0;
        let p99_ms = durs.get(p99_idx).copied().unwrap_or(dur_us) as f64 / 1000.0;
        eprintln!(
            "[crowd-rollout] day={day_1idx} pool={pool_len} picked={picked_idx:?} calls={calls} completed={completed} dur_ms={:.3} p95_ms={:.3} p99_ms={:.3} overrun_ms={:.3}",
            dur_us as f64 / 1000.0,
            p95_ms,
            p99_ms,
            overrun_ms
        );
    }
}

#[cfg(test)]
pub(crate) struct ScopedEnvVar {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

#[cfg(test)]
impl ScopedEnvVar {
    pub(crate) fn set(key: &'static str, val: &str) -> Self {
        let prev = std::env::var_os(key);
        std::env::set_var(key, val);
        Self { key, prev }
    }

    pub(crate) fn remove(key: &'static str) -> Self {
        let prev = std::env::var_os(key);
        std::env::remove_var(key);
        Self { key, prev }
    }
}

#[cfg(test)]
impl Drop for ScopedEnvVar {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sota_zero_budget_keeps_the_valid_wait_plan() {
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(include_str!(
            "../../official/jp/maps/sample_16.json"
        )).unwrap()).unwrap();
        let roads = vec![0; cfg.num_cells];
        let roles = vec![0; cfg.num_agents];
        let fuel = vec![cfg.fuel_limit; cfg.num_agents];
        let summary = solve_day_matheuristic(
            &cfg, &roads, None, &cfg.spot_stock, &BitMask256::default(), &roles,
            &cfg.agent_starts, &fuel, 1, 0.0, 1, 1, MatheuristicOptions::default(),
        );
        assert_eq!(summary.iterations, 0);
        assert!(summary.plan.kinds[..summary.plan.total_len].iter().all(|&kind| kind == 1));
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &roads);
        assert!(crate::sim::simulate_day_trace(
            &grid, cfg.day_steps[0], cfg.fuel_limit, cfg.num_spots, cfg.num_agents,
            &cfg.cell_spot, &cfg.spot_chain, &cfg.spot_stock, &roles, &cfg.agent_starts,
            &fuel, None, &summary.plan, true,
        ).valid);
    }

    #[test]
    fn test_sota_compact_path_tables_keep_fast_and_minimum_fuel_paths() {
        let full = road_corridor(7, Some(3), 8, 12);
        let mut compact = road_corridor(7, Some(3), 8, 12);
        assert!(compact.precompute_apsp_until(1, None, true));
        assert_eq!(compact.apsp_steps.len() * 2, full.apsp_steps.len());
        for from in 0..8 {
            for to in 0..8 {
                for mode in 0..4 {
                    let reference = mode & 1;
                    assert_eq!(compact.p_steps(mode, from, to), full.p_steps(reference, from, to));
                    assert_eq!(compact.p_fuel(mode, from, to), full.p_fuel(reference, from, to));
                    assert_eq!(compact.p_dir(mode, from, to), full.p_dir(reference, from, to));
                }
                assert_eq!(compact.t_steps(from, to), full.t_steps(from, to));
                assert_eq!(compact.t_dir(from, to), full.t_dir(from, to));
            }
        }
    }

    fn road_corridor(steps: i32, tanker: Option<i32>, fuel: i32, limit: i32) -> Box<SolverProblem> {
        corridor_with_target(steps + 1, steps, steps, tanker, fuel, limit)
    }

    #[test]
    fn solo_repair_inserts_a_missing_chain_and_respects_an_expired_window() {
        let prob = road_corridor(4, None, 20, 20);
        let wait = crate::wire::make_emergency_wait_plan(1, 4);
        let trace = crate::polish::simulate_prob_trace(&prob, &wait);
        assert!(trace.valid && trace.daily_chains == 0);
        let mut stock_chains = BitMask256::default();
        stock_chains.set(0);
        let state = CandidateState::default();
        assert!(repair_solo_coverage(&prob, &state, &stock_chains, Instant::now(), &trace).is_none());
        let (_, repaired) = repair_solo_coverage(
            &prob, &state, &stock_chains, Instant::now() + Duration::from_secs(1), &trace,
        ).unwrap();
        assert!(repaired.valid && repaired.daily_chain_mask.get(0));
    }

    #[test]
    fn solo_route_reversal_shortens_the_route_and_tracks_its_rendezvous() {
        let prob = SolverProblem::from_slices(
            8, 1, 15, 30, 3, 3, 1, 1, 1,
            &[3; 8], &[0; 8], &[-1, -1, 0, 2, -1, -1, 1, -1], &[2, 6, 3],
            &[0, 1, 2], &[1, 1, 1], BitMask256::default(), &[0], &[0], &[30],
            &[BitMask256::default()], &[], None, 10.0, 40.0, 1, 1,
        );
        let mut state = CandidateState::default();
        state.len[0] = 3;
        state.route[0][..3].copy_from_slice(&[0, 1, 2]);
        state.mid_refuel[0][0] = 2;
        let mut exact = state.clone();
        assert!(order_short_solo_route(&prob, &mut exact, 0, Instant::now() + Duration::from_secs(1)));
        assert_eq!(exact.route[0][..3], [0, 2, 1]);
        assert_eq!(exact.mid_refuel[0][0], 3);
        shorten_solo_route(&prob, &mut state, 0);
        assert_eq!(state.route[0][..3], [0, 2, 1]);
        assert_eq!(state.mid_refuel[0][0], 3);
    }

    fn corridor_with_target(width: i32, target: i32, steps: i32, tanker: Option<i32>, fuel: i32, limit: i32) -> Box<SolverProblem> {
        let n = width as usize;
        let mut cell_spot = vec![-1; n];
        cell_spot[target as usize] = 0;
        let na = if tanker.is_some() { 2 } else { 1 };
        SolverProblem::from_slices(
            width, 1, steps, limit, 1, 1, na, 1, 1,
            &vec![3; n], &vec![0; n], &cell_spot, &[target], &[0], &[1],
            BitMask256::default(), &[0, 1][..na], &[0, tanker.unwrap_or(0)][..na],
            &[fuel, limit][..na], &[BitMask256::default(); 2][..na], &[], None, 10.0, 40.0, 1, 1,
        )
    }

    #[test]
    fn test_sota_intercept_reaches_spot_beyond_initial_fuel() {
        let prob = road_corridor(7, Some(3), 8, 12);
        let mut st = CandidateState::default();
        st.len[0] = 1;
        st.mid_refuel[0][0] = 1;
        let mut plan = FlatPlan::default();
        let mut metrics = DecodedMetrics::default();
        decode_and_score(&prob, &st, &mut DecodeWorkspace::new(), &mut plan, &mut metrics);
        assert!(metrics.valid);
        assert_eq!(metrics.actual_refuel[0][0], 1, "the requested leg must be completed in the refuel wave");
        let tr = crate::sim::simulate_day_trace(
            &prob.grid, 7, 12, 1, 2, &prob.cell_spot[..8], &[0], &[1], &[0, 1],
            &[0, 3], &[8, 12], None, &plan, true,
        );
        assert!(tr.valid);
        assert_eq!(tr.trace_cells[3][..2], [3, 3]);
        assert_eq!(tr.trace_fuels[3][0], 12);
        assert_eq!(tr.end_cells[0], 7);
        assert_eq!(tr.end_fuels[0], 4);
        assert_eq!(tr.udons, 1);
    }

    #[test]
    fn test_sota_intercept_does_not_truncate_at_128_moves() {
        for (steps, tanker, meet_t) in [(140, 258, Some(129)), (255, 259, Some(130)), (140, 259, None)] {
            let prob = corridor_with_target(260, 140, steps, Some(tanker), 258, 260);
            let mut st = CandidateState::default();
            st.len[0] = 1;
            st.mid_refuel[0][0] = 1;
            let mut plan = FlatPlan::default();
            let mut metrics = DecodedMetrics::default();
            decode_and_score(&prob, &st, &mut DecodeWorkspace::new(), &mut plan, &mut metrics);
            let tr = crate::sim::simulate_day_trace(
                &prob.grid, steps, 260, 1, 2, &prob.cell_spot[..260], &[0], &[1],
                &[0, 1], &[0, tanker], &[258, 260], None, &plan, true,
            );
            assert!(metrics.valid && tr.valid);
            if let Some(mt) = meet_t {
                assert_eq!(tr.trace_cells[mt][..2], [129, 129]);
                assert_eq!(tr.trace_fuels[mt][0], 260);
                assert_eq!((tr.end_cells[0], tr.end_fuels[0], tr.udons), (140, 238, 1));
            } else {
                assert_eq!(metrics.actual_refuel[0][0], -1);
                assert_eq!(tr.udons, 0);
            }
        }
    }

    #[test]
    fn regret2_insertions_keep_the_original_refuel_spot() {
        // The new chain at cell 5 requires a refuel. A nearer stop is inserted before it.
        let mut matched = BitMask256::default();
        matched.set(1);
        let mut prob = SolverProblem::from_slices(
            9, 1, 30, 20, 2, 2, 2, 1, 1,
            &[3; 9], &[0; 9], &[-1, -1, 1, -1, -1, 0, -1, -1, -1],
            &[5, 2], &[0, 1], &[1, 1], matched, &[0, 1], &[0, 0], &[8, 20],
            &[BitMask256::default(); 2], &[], None, 10.0, 40.0, 1, 1,
        );
        prob.today_refuel_line = 0;
        let mut state = CandidateState::default();
        init_regret2_candidate(&prob, true, 0, false, false, &mut state);
        assert_eq!(state.route[0][..state.len[0] as usize], [1, 0]);
        assert_eq!(state.mid_refuel[0], [2, -1]);
    }

    #[test]
    fn compact_tanker_move_uses_the_dedicated_tanker_path() {
        let mut prob = SolverProblem::from_slices(
            5, 3, 30, 30, 0, 0, 2, 1, 1,
            &[0, 3, 3, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[0; 15], &[-1; 15], &[], &[], &[], BitMask256::default(),
            &[0, 1], &[0, 0], &[25, 30], &[BitMask256::default(); 2],
            &[], None, 10.0, 40.0, 1, 1,
        );
        prob.fragile_roads = true;
        prob.is_last_day = false;
        assert!(prob.precompute_apsp_until(1, None, true));
        assert_ne!(prob.p_dir(1, 0, 4), prob.t_dir(0, 4));
        let mut kinds = [0; 30];
        let mut vals = [0; 30];
        let mut time = 0;
        let mut count = 0;
        assert_eq!(
            append_tanker_moves_until(
                &prob, 0, 4, 30, &mut time, &mut kinds, &mut vals, &mut count, 30,
            ),
            4
        );
        assert_eq!(vals[0], i32::from(prob.t_dir(0, 4)));
        assert_eq!(time, prob.t_steps(0, 4));
    }

    #[test]
    fn test_sota_route_edits_keep_each_anchored_visit() {
        let mut st = CandidateState::default();
        st.route[0][..4].copy_from_slice(&[0, 1, 2, 3]);
        st.len[0] = 4;
        st.mid_refuel[0] = [2, 4];
        st.insert_visit(0, 1, 4);
        assert_eq!(st.mid_refuel[0], [3, 5]);
        st.reverse_visits(0, 1, 4);
        assert_eq!(st.mid_refuel[0], [2, 4]);
        assert_eq!(st.route[0][..5], [0, 3, 2, 1, 4]);
        st.rotate_visits(0, 1, 4);
        assert_eq!(st.mid_refuel[0], [3, 5]);
        st.mid_refuel[0][0] = 0;
        st.replace_visit(0, 4, 5);
        assert_eq!(st.mid_refuel[0], [0, -1]);
    }

    #[test]
    fn test_sota_archive_keeps_a_tail_visit_that_redecodes() {
        let prob = road_corridor(7, None, 20, 20);
        let st = CandidateState::default();
        let mut plan = FlatPlan::default();
        let mut metrics = DecodedMetrics::default();
        let mut ws = DecodeWorkspace::new();
        decode_and_score(&prob, &st, &mut ws, &mut plan, &mut metrics);
        assert_eq!(metrics.udons, 1);
        let (updated, _, result) = rewrite_elite_tail(&prob, &st, &plan, &metrics, &mut ws).unwrap();
        assert_eq!(updated.len[0], 1);
        assert_eq!(updated.route[0][0], 0);
        assert!(result.valid && result.objective >= metrics.objective);
    }

    #[test]
    fn test_sota_removing_visit_clears_its_refuel_anchor() {
        let mut prob = road_corridor(7, Some(3), 8, 12);
        prob.num_spots = 2;
        prob.spot_cell[1] = 6;
        prob.cell_spot[6] = 1;
        prob.spot_stock[1] = 1;
        let mut src = CandidateState::default();
        src.len[0] = 2;
        src.route[0][..2].copy_from_slice(&[0, 1]);
        src.mid_refuel[0] = [1, -1];
        let mut dst = CandidateState::default();
        let mut seen = [false; 2];
        for seed in 0..16 {
            assert!(mutate_candidate(&prob, &src, &mut dst, 1, &mut SplitMix64::new(seed)));
            assert_eq!(dst.len[0], 1);
            let retained = dst.route[0][0] as usize;
            seen[retained] = true;
            assert_eq!(dst.mid_refuel[0], [if retained == 0 { 1 } else { -1 }, -1]);
        }
        assert_eq!(seen, [true, true]);
    }

    #[test]
    fn test_sota_unavailable_operator_does_not_insert_a_visit() {
        let prob = road_corridor(7, None, 20, 20);
        let src = CandidateState::default();
        let mut dst = CandidateState::default();
        for op in [2, 3, 4, 6, 7] {
            assert!(!mutate_candidate(&prob, &src, &mut dst, op, &mut SplitMix64::new(1)), "operator {op}");
            assert_eq!(dst.len[0], 0);
        }
    }

    #[test]
    fn test_sota_shadow_estimate_can_miss_an_automatic_refuel() {
        let mut prob = road_corridor(7, Some(0), 0, 12);
        prob.day_steps = 1;
        let mut ws = DecodeWorkspace::new();
        ws.observe_optimistic = true;
        let mut plan = FlatPlan::default();
        let mut metrics = DecodedMetrics::default();
        decode_and_score(&prob, &CandidateState::default(), &mut ws, &mut plan, &mut metrics);
        assert!(metrics.valid);
        assert_eq!(metrics.end_fuel_sum, 12);
        assert_eq!(metrics.optimistic_probe, Some(0));
        let mut stats = ShadowRejectStats::default();
        stats.observe(&metrics, 12, 0.0, true, true);
        assert_eq!((stats.underestimates, stats.accepted, stats.records), (1, 1, 1));
    }

    #[test]
    fn test_sota_shadow_preserves_a_fixed_seed_search() {
        let prob = road_corridor(7, Some(3), 8, 12);
        let warm = ([0, 1, 1], [0]);
        for seed in [2026, 2027, 2028] {
            let run = |observe| solve_day_core_det_with_shadow(
                &prob, Some((&warm.0, &warm.1)), None, 512, None, seed, 1, observe,
            );
            let plain = run(false);
            let shadow = run(true);
            assert_eq!(plain.offsets, shadow.offsets);
            assert_eq!(plain.total_len, shadow.total_len);
            let len = plain.total_len;
            assert_eq!(plain.kinds[..len], shadow.kinds[..len]);
            assert_eq!(plain.vals[..len], shadow.vals[..len]);
        }
    }

    #[test]
    fn test_sota_midday_scheduler_services_near_request_before_far_one() {
        let prob = SolverProblem::from_slices(
            6, 1, 6, 30, 2, 2, 3, 1, 1,
            &[3; 6], &[0; 6], &[-1, 1, -1, -1, -1, 0], &[5, 1], &[0, 1], &[1, 1],
            BitMask256::default(), &[0, 0, 1], &[5, 0, 0], &[1, 2, 30],
            &[BitMask256::default(); 3], &[], None, 10.0, 40.0, 1, 1,
        );
        let mut st = CandidateState::default();
        st.len[..2].fill(1);
        st.route[1][0] = 1;
        st.mid_refuel[..2].fill([1, -1]);
        let mut ws = DecodeWorkspace::new();
        ws.coordinate_midday = true;
        let mut plan = FlatPlan::default();
        let mut metrics = DecodedMetrics::default();
        decode_and_score(&prob, &st, &mut ws, &mut plan, &mut metrics);
        assert!(metrics.valid);
        assert_eq!([metrics.actual_refuel[0][0], metrics.actual_refuel[1][0]], [1, 1]);
        let tr = crate::sim::simulate_day_trace(
            &prob.grid, 6, 30, 2, 3, &prob.cell_spot[..6], &[0, 1], &[1, 1],
            &[0, 0, 1], &[5, 0, 0], &[1, 2, 30], None, &plan, true,
        );
        assert!(tr.valid);
        assert_eq!(tr.trace_fuels[1][1], 30);
        assert_eq!(tr.trace_fuels[5][0], 30);
    }

    #[test]
    fn test_decode_workspace_is_heap_backed_under_512_bytes() {
        assert!(
            std::mem::size_of::<DecodeWorkspace>() < 512,
            "DecodeWorkspace stack size {} >= 512",
            std::mem::size_of::<DecodeWorkspace>()
        );
        let ws = DecodeWorkspace::new();
        assert_eq!(ws.p_kind.len(), MAX_AGENTS);
        assert_eq!(ws.p_kind[0].len(), MAX_ACT_PER_AGENT);
    }

    #[test]
    fn test_solve_day_core_on_mock_contest_q01_255_steps_strict_valid() {
        let mock_s = std::fs::read_to_string(
            crate::wire::test_repo_root().join(".bench/vn/mock_contest_maps.json"),
        )
        .unwrap();
        let mock_j = crate::json::parse_json(&mock_s).unwrap();
        let q01 = &mock_j.get("maps").unwrap().as_arr().unwrap()[0];
        let cfg = crate::wire::parse_match_config(q01.get("config").unwrap()).unwrap();

        let max_ds = cfg.day_steps.iter().copied().max().unwrap();
        assert_eq!(max_ds, 255);

        let na = cfg.num_agents;
        let mut agent_type = vec![0i32; na];
        if na >= 2 {
            agent_type[na - 1] = 1; // last agent tanker
        }
        let agent_fuel = vec![cfg.fuel_limit; na];
        let road_state = vec![0i32; cfg.num_cells];
        let daily_coll = vec![BitMask256::default(); na];

        let prob = SolverProblem::from_slices(
            cfg.width,
            cfg.height,
            max_ds,
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_chains,
            na,
            1,
            cfg.day_steps.len() as i32,
            &cfg.terrain,
            &road_state,
            &cfg.cell_spot,
            &cfg.spot_cell,
            &cfg.spot_chain,
            &cfg.spot_stock,
            BitMask256::default(),
            &agent_type,
            &cfg.agent_starts,
            &agent_fuel,
            &daily_coll,
            &cfg.day_steps[1..],
            None,
            cfg.busy,
            cfg.jammed,
            cfg.players,
            2,
        );

        let (plan, metrics, _st, _iters) = solve_day_core(&prob, None, None, 25.0, 42, 4);
        assert!(metrics.valid);
        assert!(metrics.daily_chains > 0);

        let trace1 = crate::sim::simulate_day_trace(
            &prob.grid,
            max_ds,
            cfg.fuel_limit,
            cfg.num_spots,
            na,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &agent_type,
            &cfg.agent_starts,
            &agent_fuel,
            None,
            &plan,
            true,
        );
        assert!(trace1.valid, "strict trace failed err={}", trace1.error_code);
        assert_eq!(trace1.udons, metrics.udons);
        assert_eq!(trace1.daily_chains, metrics.daily_chains);

        let wire = crate::wire::encode_wire_plan(na, &plan);
        let dec = crate::wire::decode_wire_plan(&prob.grid, &cfg.agent_starts, &wire).unwrap();
        let trace2 = crate::sim::simulate_day_trace(
            &prob.grid,
            max_ds,
            cfg.fuel_limit,
            cfg.num_spots,
            na,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &agent_type,
            &cfg.agent_starts,
            &agent_fuel,
            None,
            &dec,
            true,
        );
        assert!(trace2.valid);
        assert_eq!(trace2.udons, trace1.udons);
        assert_eq!(trace2.daily_chains, trace1.daily_chains);
        assert_eq!(trace2.end_cells, trace1.end_cells);
        assert_eq!(trace2.end_fuels, trace1.end_fuels);
        assert_eq!(trace2.stays, trace1.stays);
    }

    #[test]
    fn test_op9_gtsp_swaps_to_closer_branch_of_same_chain() {
        let terrain = [0i32; 256];
        let road_state = [0i32; 256];
        let mut cell_spot = [-1i32; 256];
        cell_spot[240] = 0; // far branch of chain 0 (row 15, col 0)
        cell_spot[2] = 1; // near branch of chain 0 (row 0, col 2)
        let spot_cell = [240i32, 2i32];
        let spot_chain = [0i32, 0i32];
        let spot_stock = [4i32, 4i32];
        let agent_type = [0i32];
        let agent_cell = [1i32]; // right next to cell 2!
        let agent_fuel = [50i32];
        let daily_coll = [BitMask256::default()];

        let prob = SolverProblem::from_slices(
            16,
            16,
            30, // 30 steps: cell 240 takes all 30 steps (15 fuel), cell 2 takes 2 steps (1 fuel)!
            50,
            2,
            1,
            1,
            1,
            1,
            &terrain,
            &road_state,
            &cell_spot,
            &spot_cell,
            &spot_chain,
            &spot_stock,
            BitMask256::default(),
            &agent_type,
            &agent_cell,
            &agent_fuel,
            &daily_coll,
            &[],
            None,
            4.0,
            8.0,
            2,
            1,
        );
        assert!(prob.has_multi_spot_chains);

        // Verify 1-spot-per-chain map disables has_multi_spot_chains and Op 9 returns false
        let mut cell_spot_1 = [-1i32; 256];
        cell_spot_1[2] = 0;
        let prob_1spot = SolverProblem::from_slices(
            16,
            16,
            30,
            50,
            1,
            1,
            1,
            1,
            1,
            &terrain,
            &road_state,
            &cell_spot_1,
            &[2i32],
            &[0i32],
            &[4i32],
            BitMask256::default(),
            &agent_type,
            &agent_cell,
            &agent_fuel,
            &daily_coll,
            &[],
            None,
            4.0,
            8.0,
            2,
            1,
        );
        assert!(!prob_1spot.has_multi_spot_chains);
        let mut s1 = CandidateState::default();
        s1.len[0] = 1;
        s1.route[0][0] = 0;
        let mut d1 = CandidateState::default();
        assert!(!mutate_candidate(
            &prob_1spot,
            &s1,
            &mut d1,
            9,
            &mut SplitMix64::new(1)
        ));

        let mut src = CandidateState::default();
        src.len[0] = 1;
        src.route[0][0] = 0;

        let mut dst = CandidateState::default();
        let mut rng = SplitMix64::new(2026);
        let ok = mutate_candidate(&prob, &src, &mut dst, 9, &mut rng);
        assert!(ok, "Op 9 GTSP swap should succeed");
        assert_eq!(dst.len[0], 1);
        assert_eq!(dst.route[0][0], 1, "Op 9 must swap far spot 0 to closer branch spot 1");

        let mut ws = Box::new(DecodeWorkspace::new());
        let mut plan_src = FlatPlan::default();
        let mut m_src = DecodedMetrics::default();
        decode_and_score(&prob, &src, &mut ws, &mut plan_src, &mut m_src);

        let mut plan_dst = FlatPlan::default();
        let mut m_dst = DecodedMetrics::default();
        decode_and_score(&prob, &dst, &mut ws, &mut plan_dst, &mut m_dst);

        assert!(m_dst.valid);
        assert!(
            m_dst.objective > m_src.objective,
            "dst objective {} must exceed src objective {}",
            m_dst.objective,
            m_src.objective
        );
    }

    #[test]
    fn test_mock_contest_q01_255_steps_526_fuel_no_overflow_and_full_chains() {
        let mock_s = std::fs::read_to_string(
            crate::wire::test_repo_root().join(".bench/vn/mock_contest_maps.json"),
        )
        .unwrap();
        let mock_j = crate::json::parse_json(&mock_s).unwrap();
        let maps = mock_j.get("maps").unwrap().as_arr().unwrap();

        let find_cfg = |target_name: &str| -> crate::wire::MatchConfig {
            for m in maps {
                if m.get("name").and_then(|v| v.as_str()) == Some(target_name) {
                    return crate::wire::parse_match_config(m.get("config").unwrap()).unwrap();
                }
            }
            panic!("map {} not found", target_name);
        };

        let cfg_q01 = find_cfg("Q01");
        let cfg_q18 = find_cfg("Q18");

        // Verify abundant fuel on Q01 -> 0 tankers
        let mut cfg_q01_rich = cfg_q01.clone();
        let q01_sum_steps: i32 = cfg_q01.day_steps.iter().sum();
        assert_eq!(q01_sum_steps, 1716);
        cfg_q01_rich.fuel_limit = 2 * q01_sum_steps;
        let roles_rich = crate::roles::allocate_fleet_roles(&cfg_q01_rich, 120.0);
        assert_eq!(roles_rich.iter().sum::<i32>(), 0);

        // Actual Q01 (fuel=468 < 2*1716) -> 1 tanker; Q18 (fuel=68 < 2*905) -> 1 tanker
        let roles_q01 = crate::roles::allocate_fleet_roles(&cfg_q01, 120.0);
        assert_eq!(roles_q01.iter().sum::<i32>(), 1, "Q01 must assign 1 tanker");
        let roles_q18 = crate::roles::allocate_fleet_roles(&cfg_q18, 120.0);
        assert_eq!(roles_q18.iter().sum::<i32>(), 1, "Q18 must assign 1 tanker");

        // Test Q01 on its 255-step day (day 8, 1-indexed) and Q18 on its 206-step day (day 4, 1-indexed)
        for (label, cfg, roles, day_1idx, expected_steps) in [
            ("Q01", &cfg_q01, &roles_q01, 8i32, 255i32),
            ("Q18", &cfg_q18, &roles_q18, 4i32, 206i32),
        ] {
            let ds = cfg.day_steps[(day_1idx - 1) as usize];
            assert_eq!(ds, expected_steps);
            let road_state = vec![0i32; cfg.num_cells];
            let agent_fuels = vec![cfg.fuel_limit; cfg.num_agents];
            let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &road_state));

            let mut seed_out = None;
            let mut seed_ms = f64::MAX;
            for _ in 0..8 {
                let t_seed = Instant::now();
                let out = crate::seeder::seed_day_fast(
                    cfg,
                    &road_state,
                    &cfg.spot_stock,
                    &BitMask256::default(),
                    roles,
                    &cfg.agent_starts,
                    &agent_fuels,
                    day_1idx,
                    crate::seeder::TacticalStyle::Blitz,
                );
                let ms = t_seed.elapsed().as_secs_f64() * 1000.0;
                if ms < seed_ms {
                    seed_ms = ms;
                }
                seed_out = Some(out);
                if seed_ms < 15.0 {
                    break;
                }
            }
            let seed_out = seed_out.unwrap();
            assert!(
                seed_ms < 15.0,
                "{}: seed_day_fast took {:.2}ms >= 15.0ms",
                label,
                seed_ms
            );

            let seed_trace = crate::sim::simulate_day_trace(
                &grid,
                ds,
                cfg.fuel_limit,
                cfg.num_spots,
                cfg.num_agents,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                roles,
                &cfg.agent_starts,
                &agent_fuels,
                None,
                &seed_out.plan,
                true,
            );
            assert!(
                seed_trace.valid,
                "{}: seed_day_fast strict trace invalid err={}",
                label, seed_trace.error_code
            );
            assert!(
                seed_trace.daily_chains >= 15,
                "{}: seed_day_fast daily_chains={} < 15",
                label,
                seed_trace.daily_chains
            );

            let full = solve_day_full(
                cfg,
                &road_state,
                None,
                &cfg.spot_stock,
                &BitMask256::default(),
                roles,
                &cfg.agent_starts,
                &agent_fuels,
                day_1idx,
                250.0,
                2026,
                4,
            );
            let full_trace = crate::sim::simulate_day_trace(
                &grid,
                ds,
                cfg.fuel_limit,
                cfg.num_spots,
                cfg.num_agents,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                roles,
                &cfg.agent_starts,
                &agent_fuels,
                None,
                &full.plan,
                true,
            );
            assert!(
                full_trace.valid,
                "{}: solve_day_full strict trace invalid err={}",
                label, full_trace.error_code
            );
            assert!(
                full_trace.daily_chains >= 15,
                "{}: solve_day_full daily_chains={} < 15",
                label,
                full_trace.daily_chains
            );
            assert_eq!(full.daily_chains, full_trace.daily_chains);
            assert_eq!(full.udons, full_trace.udons);
        }
    }

    #[test]
    fn test_solve_day_matheuristic_early_stop_and_2pc_cluster_integration() {
        let prac_s = std::fs::read_to_string(
            crate::wire::test_repo_root().join(".bench/vn/practice_maps.json"),
        )
        .unwrap();
        let prac_j = crate::json::parse_json(&prac_s).unwrap();
        let q2 = &prac_j.get("maps").unwrap().as_arr().unwrap()[1]; // Q2: 32 chains, fast ceiling hit
        let cfg = crate::wire::parse_match_config(q2.get("config").unwrap()).unwrap();
        let roles = crate::roles::allocate_fleet_roles(&cfg, 80.0);
        let rs = vec![0i32; cfg.num_cells];
        let fuels = vec![cfg.fuel_limit; cfg.num_agents];

        // 1. Verify Adaptive Early-Stop stops well before a 1500ms budget once 32/32 ceiling plateaus
        let t0 = Instant::now();
        let res_es = solve_day_matheuristic(
            &cfg,
            &rs,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &roles,
            &cfg.agent_starts,
            &fuels,
            1,
            1500.0,
            2026,
            4,
            MatheuristicOptions {
                enable_early_stop: true,
                ..MatheuristicOptions::default()
            },
        );
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(res_es.daily_chains, cfg.num_chains as i32);
        let max_ms = if cfg!(debug_assertions) { 2500.0 } else { 1100.0 };
        assert!(
            elapsed_ms < max_ms,
            "Adaptive Early-Stop must save response time on ceiling hit (took {:.1}ms / 1500ms, max {:.1}ms)",
            elapsed_ms,
            max_ms
        );

        // 2. Verify 2-PC loopback Commander + Worker integration inside solve_day_matheuristic
        let cmd = crate::cluster::ClusterCommander::bind("127.0.0.1:0").unwrap();
        let worker = crate::cluster::spawn_worker_background(cmd.local_addr(), 2);
        let tw = Instant::now();
        while cmd.connected_workers() == 0 && tw.elapsed() < Duration::from_millis(300) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let q2_raw = crate::json::to_json_string(q2.get("config").unwrap());
        cmd.broadcast_match_init(99, &q2_raw, &roles);

        let res_2pc = solve_day_matheuristic(
            &cfg,
            &rs,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &roles,
            &cfg.agent_starts,
            &fuels,
            1,
            if cfg!(debug_assertions) { 2500.0 } else { 900.0 },
            2026,
            4,
            MatheuristicOptions {
                commander: Some(&cmd),
                match_epoch: 99,
                enable_gpu_mc: true,
                enable_early_stop: false,
                ..MatheuristicOptions::default()
            },
        );
        worker.stop();
        cmd.shutdown();

        let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);
        let tr = crate::sim::simulate_day_trace(
            &g,
            cfg.day_steps[0],
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_agents,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &roles,
            &cfg.agent_starts,
            &fuels,
            None,
            &res_2pc.plan,
            true,
        );
        assert!(tr.valid, "2-PC matheuristic strict trace failed err={}", tr.error_code);
        assert!(res_2pc.iterations > 0, "2-PC integration must exercise the search, even in a debug build");
        assert_eq!(tr.daily_chains, cfg.num_chains as i32);
    }

    #[test]
    fn test_educate_patrol_route_layered_branch_dp_and_2opt() {
        // 1x10 smooth road corridor: patrol starts at 0.
        // Chain 0 has spots at cell 9 (bad) and cell 2 (near).
        // Chain 1 has spot at cell 6. Chain 2 has spot at cell 4.
        // Initial suboptimal route: [spot 0 (cell 9), spot 2 (cell 6), spot 3 (cell 4)]
        // Educate must switch Chain 0 branch from cell 9 -> cell 2 AND 2-opt reorder to [cell 2, cell 4, cell 6]!
        let prob = SolverProblem::from_slices(
            10,
            1,
            30,
            40,
            4,
            3,
            1,
            1,
            1,
            &[3; 10],
            &[0; 10],
            &[-1, -1, 1, -1, 3, -1, 2, -1, -1, 0],
            &[9, 2, 6, 4],
            &[0, 0, 1, 2],
            &[1, 1, 1, 1],
            BitMask256::default(),
            &[0],
            &[0],
            &[40],
            &[BitMask256::default()],
            &[],
            None,
            10.0,
            40.0,
            1,
            1,
        );
        let mut st = CandidateState::default();
        st.len[0] = 3;
        st.route[0][..3].copy_from_slice(&[0, 2, 3]);
        let mut assigned_cnt = [0i32; MAX_SPOTS];
        assigned_cnt[0] = 1;
        assigned_cnt[2] = 1;
        assigned_cnt[3] = 1;
        educate_patrol_route(&prob, &mut st, 0, &mut assigned_cnt);
        assert_eq!(&st.route[0][..3], &[1, 3, 2]);
        assert_eq!(assigned_cnt[0], 0);
        assert_eq!(assigned_cnt[1], 1);
    }

    #[test]
    fn test_optimistic_screen_soundness_and_soft_tanker_staging() {
        let cfg = crate::wire::parse_match_config(
            &crate::json::parse_json(include_str!("../../official/jp/maps/sample_16.json")).unwrap(),
        )
        .unwrap();
        let roads = vec![0; cfg.num_cells];
        let mut roles = vec![0; cfg.num_agents];
        if cfg.num_agents >= 2 {
            roles[1] = 1;
        }
        let mut fuels = vec![95; cfg.num_agents];
        fuels[0] = 38;
        let prob = SolverProblem::from_config(
            &cfg,
            &roads,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &roles,
            &cfg.agent_starts,
            &fuels,
            1,
            1,
        );
        // Verify soft tanker staging targets a patrol at danger_fuel_line (< soft_line) instead of hub
        let soft_line = prob.safe_fuel_line.min((prob.fuel_limit * 75) / 100);
        if prob.num_patrols >= 2 && prob.num_tankers >= 1 && prob.danger_fuel_line < soft_line {
            let p_cells = [prob.agent_cell[prob.patrol_ids[0]], prob.agent_cell[prob.patrol_ids[1]]];
            let p_fuels = [prob.danger_fuel_line, prob.fuel_limit];
            let tc = prob.agent_cell[prob.tanker_ids[0]];
            if tc != p_cells[0] && prob.t_steps(tc, p_cells[0]) < INF_DIST {
                let stg = pick_eod_tanker_stage_target(&prob, tc, &p_cells, &p_fuels);
                assert_eq!(stg, p_cells[0]);
            }
        }
        // Verify screened upper bound never falsely rejects any candidate at its exact objective
        let mut ws = DecodeWorkspace::new();
        let mut st = CandidateState::default();
        let mut cand = CandidateState::default();
        let mut rng = SplitMix64::new(0x2026_0421);
        init_regret2_candidate(&prob, false, 0, true, false, &mut st);
        let mut plan = FlatPlan::default();
        let mut m_full = DecodedMetrics::default();
        let mut m_scr = DecodedMetrics::default();
        for k in 0..32 {
            if mutate_candidate(&prob, &st, &mut cand, k % 9, &mut rng) {
                decode_and_score(&prob, &cand, &mut ws, &mut plan, &mut m_full);
                if m_full.valid {
                    decode_and_score_screened(
                        &prob,
                        &cand,
                        &mut ws,
                        &mut plan,
                        &mut m_scr,
                        m_full.objective,
                    );
                    assert!(
                        m_scr.valid && m_scr.objective == m_full.objective,
                        "screened decode falsely rejected valid candidate with obj={}",
                        m_full.objective
                    );
                }
            }
        }
    }

    #[test]
    fn test_compute_chain_scarcity_bonus_and_regret2_priority() {
        let mut match_mask = BitMask256::default();
        match_mask.set(1);
        let prob = SolverProblem::from_slices(
            5, 1, 10, 20, 4, 4, 2, 1, 2,
            &[0; 5], &[0; 5],
            &[0, -1, 1, 2, 3],
            &[0, 2, 3, 4],
            &[0, 1, 2, 3],
            &[1, 1, 1, 1],
            match_mask,
            &[0, 0], &[1, 3], &[20, 20],
            &[BitMask256::default(); 2],
            &[10], None, 4.0, 8.0, 1, 1,
        );
        let mut pool = crate::pool::RoutePool::new(prob.num_patrols);
        let mut c_tight = crate::pool::PatrolColumn {
            patrol_slot: 0,
            spot_mask: BitMask256::default(),
            chain_mask: BitMask256::default(),
            udon_count: 1,
            steps_used: 9,
            end_cell: 3,
            end_fuel: 15,
            need_refuel_count: 0,
            req_cell: -1,
            req_earliest_t: 0,
            req_latest_t: 0,
            road_risk_cost: 0,
            continuation_val: 0,
            acts_kind: vec![1],
            acts_val: vec![10],
            route_hash: 0,
            source_tag: crate::pool::SOURCE_ALNS,
        };
        c_tight.spot_mask.set(2);
        c_tight.chain_mask.set(2);
        c_tight.chain_mask.set(3);
        assert!(pool.insert(c_tight.clone()));

        let mut c_other = c_tight;
        c_other.patrol_slot = 1;
        c_other.spot_mask = BitMask256::default();
        c_other.spot_mask.set(3);
        c_other.chain_mask = BitMask256::default();
        c_other.chain_mask.set(3);
        assert!(pool.insert(c_other));

        let mut missed = BitMask256::default();
        missed.set(0);
        missed.set(1);
        let bonus = compute_chain_scarcity_bonus(&prob, &pool, &missed);
        assert_eq!(bonus[0], 20_000_000, "uncollected missed chain gets 20M");
        assert_eq!(bonus[1], 8_000_000, "match-collected missed chain gets 8M");
        assert_eq!(bonus[2], 3_500_000, "single-shard >=88% steps chain gets 3.5M");
        assert_eq!(bonus[3], 0, "multi-shard covered chain gets 0");
    }

    #[test]
    fn test_crowd_rollout_never_replaces_higher_verified_new_chains() {
        let cells = vec!["0"; 16 * 4].join(",");
        let raw = format!(r#"{{"problem":{{"width":16,"height":4,"players":2,
            "cells":[{cells}],"agentStarts":[0],"daySteps":[20,10],
            "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
            "spots":[{{"x":1,"y":0,"brand":0,"stocks":3}},
                     {{"x":2,"y":0,"brand":1,"stocks":3}},
                     {{"x":14,"y":0,"brand":2,"stocks":3}},
                     {{"x":15,"y":0,"brand":3,"stocks":3}}]}}}}"#);
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
        let roads = vec![0i32; cfg.num_cells];
        let roles = [0i32];
        let starts = [0i32];
        let fuels = [40i32];
        let match_mask = BitMask256::default();
        let prob = SolverProblem::from_config(
            &cfg,
            &roads,
            None,
            &cfg.spot_stock,
            &match_mask,
            &roles,
            &starts,
            &fuels,
            1,
            1,
        );
        let wait_plan = crate::wire::make_emergency_wait_plan(1, 20);

        let mut tr0 = crate::sim::SimTraceResult::default();
        tr0.valid = true;
        tr0.daily_chains = 2;
        tr0.udons = 2;
        tr0.daily_chain_mask.set(0);
        tr0.daily_chain_mask.set(1);
        tr0.end_cells[0] = 0;
        tr0.end_fuels[0] = 8;
        tr0.stays = vec![0i32; cfg.num_cells];
        let sc0 = crate::polish::canonical_plan_score(&prob, &tr0);

        let mut tr1 = crate::sim::SimTraceResult::default();
        tr1.valid = true;
        tr1.daily_chains = 1;
        tr1.udons = 1;
        tr1.daily_chain_mask.set(0);
        tr1.end_cells[0] = 13;
        tr1.end_fuels[0] = 40;
        tr1.stays = vec![0i32; cfg.num_cells];
        let sc1 = crate::polish::canonical_plan_score(&prob, &tr1);

        let mut tr0_alt = tr0.clone();
        tr0_alt.end_cells[0] = 13;
        tr0_alt.end_fuels[0] = 24;
        let sc0_alt = crate::polish::canonical_plan_score(&prob, &tr0_alt);

        let deadline = Instant::now() + Duration::from_secs(1);
        // Single candidate in top_tier ((2, 2)) vs lower chain tr1 ((1, 1)): returns None (keeps tr0, never picks tr1).
        let cands_single = vec![(sc0, wait_plan.clone(), tr0.clone()), (sc1, wait_plan.clone(), tr1.clone())];
        assert_eq!(
            select_crowd_fast_rollout(
                &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_single, deadline, 1,
            ),
            None
        );

        // Two distinct end-states in top_tier ((2, 2)) + lower chain tr1 ((1, 1)): rollout picks among (2, 2) only!
        let cands = vec![
            (sc0, wait_plan.clone(), tr0.clone()),
            (sc0_alt, wait_plan.clone(), tr0_alt.clone()),
            (sc1, wait_plan.clone(), tr1.clone()),
        ];
        let picked = select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands, deadline, 1,
        );
        assert_eq!(picked, Some(1));

        let cands_rev = vec![
            (sc1, wait_plan.clone(), tr1.clone()),
            (sc0, wait_plan.clone(), tr0.clone()),
            (sc0_alt, wait_plan.clone(), tr0_alt.clone()),
        ];
        let picked_rev = select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_rev, deadline, 1,
        );
        assert_eq!(picked_rev, Some(2));

        let mut match_mask_ch1 = BitMask256::default();
        match_mask_ch1.set(1);
        let prob_ch1 = SolverProblem::from_config(
            &cfg, &roads, None, &cfg.spot_stock, &match_mask_ch1, &roles, &starts, &fuels, 1, 1,
        );
        let sc0_ch1 = crate::polish::canonical_plan_score(&prob_ch1, &tr0);
        let sc0_alt_ch1 = crate::polish::canonical_plan_score(&prob_ch1, &tr0_alt);
        let sc1_ch1 = crate::polish::canonical_plan_score(&prob_ch1, &tr1);
        let cands_daily = vec![
            (sc0_ch1, wait_plan.clone(), tr0),
            (sc0_alt_ch1, wait_plan.clone(), tr0_alt),
            (sc1_ch1, wait_plan.clone(), tr1.clone()),
        ];
        assert_eq!(
            select_crowd_fast_rollout(
                &cfg, &prob_ch1, None, &cfg.spot_stock, &roles, 1, &cands_daily, deadline, 1,
            ),
            Some(1)
        );

        let mut tr_tie_weak = crate::sim::SimTraceResult::default();
        tr_tie_weak.valid = true;
        tr_tie_weak.daily_chains = 1;
        tr_tie_weak.udons = 2;
        tr_tie_weak.daily_chain_mask.set(0);
        tr_tie_weak.end_cells[0] = 0;
        tr_tie_weak.end_fuels[0] = 8;
        tr_tie_weak.stays = vec![0i32; cfg.num_cells];
        let sc_tie_weak = crate::polish::canonical_plan_score(&prob, &tr_tie_weak);
        let cands_tie = vec![(sc_tie_weak, wait_plan.clone(), tr_tie_weak), (sc1, wait_plan, tr1)];
        assert_eq!(
            select_crowd_fast_rollout(
                &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_tie, deadline, 1,
            ),
            Some(1)
        );
    }

    #[test]
    fn test_crowd_traffic_two_day_team_average_thresholds() {
        let raw = r#"{"problem":{"width":4,"height":1,"players":2,
            "cells":[1,1,1,0],"agentStarts":[0],"daySteps":[20,20,20],
            "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
            "spots":[{"x":3,"y":0,"brand":0,"stocks":2}]}}"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
        assert_eq!(cfg.players, 2);
        assert_eq!(cfg.busy, 1.0);
        assert_eq!(cfg.jammed, 2.0);

        let d_minus_1 = [0.0, 1.0, 2.0, 2.0];
        let d_own = [1, 1, 2, 2];
        let d_opp = [0.0, 0.0, 0.0, 0.0];
        assert_eq!(
            classify_two_day_crowd_traffic(&cfg, &d_minus_1, &d_own, &d_opp),
            vec![0, 1, 2, 0]
        );

        let d_own_split = [0, 0, 1, 2];
        let d_opp_split = [1.0, 1.0, 1.0, 0.0];
        assert_eq!(
            classify_two_day_crowd_traffic(&cfg, &d_minus_1, &d_own_split, &d_opp_split),
            vec![0, 1, 2, 0]
        );
    }

    #[test]
    fn test_crowd_rollout_expired_deadline_returns_none() {
        let cells = vec!["0"; 8 * 4].join(",");
        let raw = format!(r#"{{"problem":{{"width":8,"height":4,"players":2,
            "cells":[{cells}],"agentStarts":[0],"daySteps":[20,20],
            "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
            "spots":[{{"x":2,"y":0,"brand":0,"stocks":2}},
                     {{"x":6,"y":0,"brand":1,"stocks":2}}]}}}}"#);
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
        let roads = vec![0i32; cfg.num_cells];
        let roles = [0i32];
        let starts = [0i32];
        let fuels = [40i32];
        let match_mask = BitMask256::default();
        let prob = SolverProblem::from_config(
            &cfg,
            &roads,
            None,
            &cfg.spot_stock,
            &match_mask,
            &roles,
            &starts,
            &fuels,
            1,
            1,
        );
        let wait_plan = crate::wire::make_emergency_wait_plan(1, 20);
        let mut tr0 = crate::sim::SimTraceResult::default();
        tr0.valid = true;
        tr0.daily_chains = 1;
        tr0.daily_chain_mask.set(0);
        tr0.end_cells[0] = 2;
        tr0.end_fuels[0] = 36;
        tr0.stays = vec![0i32; cfg.num_cells];

        let mut tr1 = tr0.clone();
        tr1.end_cells[0] = 6;
        tr1.end_fuels[0] = 24;

        let cands = vec![(100, wait_plan.clone(), tr0), (95, wait_plan, tr1)];
        let expired = Instant::now() - Duration::from_millis(1);
        let t0 = Instant::now();
        let picked = select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands, expired, 1,
        );
        assert_eq!(picked, None);
        assert!(t0.elapsed() < Duration::from_millis(5));
    }

    #[test]
    fn test_crowd_rollout_blocks_fuel_starved_candidate_and_single_state() {
        let cells = vec!["0"; 16 * 4].join(",");
        let raw = format!(r#"{{"problem":{{"width":16,"height":4,"players":2,
            "cells":[{cells}],"agentStarts":[0],"daySteps":[20,10],
            "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
            "spots":[{{"x":1,"y":0,"brand":0,"stocks":3}},
                     {{"x":2,"y":0,"brand":1,"stocks":3}},
                     {{"x":14,"y":0,"brand":2,"stocks":3}},
                     {{"x":15,"y":0,"brand":3,"stocks":3}}]}}}}"#);
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
        let roads = vec![0i32; cfg.num_cells];
        let roles = [0i32];
        let starts = [0i32];
        let fuels = [40i32];
        let mut match_mask = BitMask256::default();
        match_mask.set(0);
        match_mask.set(1);
        let prob = SolverProblem::from_config(
            &cfg,
            &roads,
            None,
            &cfg.spot_stock,
            &match_mask,
            &roles,
            &starts,
            &fuels,
            1,
            1,
        );
        let wait_plan = crate::wire::make_emergency_wait_plan(1, 20);
        let deadline = Instant::now() + Duration::from_secs(1);

        let mut tr_a = crate::sim::SimTraceResult::default();
        tr_a.valid = true;
        tr_a.daily_chains = 1;
        tr_a.udons = 1;
        tr_a.daily_chain_mask.set(0);
        tr_a.end_cells[0] = 0;
        tr_a.end_fuels[0] = 40;
        tr_a.stays = vec![0i32; cfg.num_cells];
        let sc_a = crate::polish::canonical_plan_score(&prob, &tr_a);

        let mut tr_b_extra_chain = crate::sim::SimTraceResult::default();
        tr_b_extra_chain.valid = true;
        tr_b_extra_chain.daily_chains = 2;
        tr_b_extra_chain.udons = 2;
        tr_b_extra_chain.daily_chain_mask.set(0);
        tr_b_extra_chain.daily_chain_mask.set(1);
        tr_b_extra_chain.end_cells[0] = 13;
        tr_b_extra_chain.end_fuels[0] = 1;
        tr_b_extra_chain.stays = vec![0i32; cfg.num_cells];
        let sc_b_extra = sc_a - 145_000_000;

        let cands_extra = vec![
            (sc_a, wait_plan.clone(), tr_a.clone()),
            (sc_b_extra, wait_plan.clone(), tr_b_extra_chain.clone()),
        ];
        let picked_extra = select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_extra, deadline, 1,
        );
        assert_eq!(
            picked_extra, None,
            "fuel-starved extra-daily-chain candidate B must never bypass best_score incumbent A, got {picked_extra:?}"
        );
        let mut best_sc_stage = sc_a;
        let mut best_pl_stage = wait_plan.clone();
        let mut best_tr_stage = tr_a.clone();
        apply_crowd_fast_rollout_stage(
            &cfg,
            &prob,
            None,
            &cfg.spot_stock,
            &match_mask,
            &roles,
            1,
            &cands_extra,
            deadline,
            deadline,
            1,
            false,
            &mut best_sc_stage,
            &mut best_pl_stage,
            &mut best_tr_stage,
        );
        assert_eq!(best_sc_stage, sc_a);
        assert_eq!(best_tr_stage.daily_chains, 1);

        let mut tr_a2 = tr_a.clone();
        tr_a2.end_cells[0] = 2;
        tr_a2.end_fuels[0] = 32;
        let sc_a2 = crate::polish::canonical_plan_score(&prob, &tr_a2);
        let cands_three = vec![
            (sc_a, wait_plan.clone(), tr_a.clone()),
            (sc_a2, wait_plan.clone(), tr_a2),
            (sc_b_extra, wait_plan.clone(), tr_b_extra_chain),
        ];
        let picked_three = select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_three, deadline, 1,
        );
        assert!(
            matches!(picked_three, Some(0) | Some(1)),
            "rollout must choose strictly among healthy top_tier A/A2, got {picked_three:?}"
        );

        let mut tr_b_same = crate::sim::SimTraceResult::default();
        tr_b_same.valid = true;
        tr_b_same.daily_chains = 1;
        tr_b_same.udons = 1;
        tr_b_same.daily_chain_mask.set(0);
        tr_b_same.end_cells[0] = 13;
        tr_b_same.end_fuels[0] = 36;
        tr_b_same.stays = vec![0i32; cfg.num_cells];
        let sc_b_same = sc_a - 145_000_000;

        let cands_same = vec![
            (sc_a, wait_plan.clone(), tr_a.clone()),
            (sc_b_same, wait_plan.clone(), tr_b_same),
        ];
        let picked_same = select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_same, deadline, 1,
        );
        assert!(
            picked_same != Some(1),
            "candidate degraded by >35M relative to best_sc must be rejected before rollout, got {picked_same:?}"
        );

        let mut tr_same_state = tr_a.clone();
        tr_same_state.udons = 2;
        tr_same_state.end_fuels[0] = 41;
        let sc_same_state = sc_a - 50_000;
        let cands_single_state = vec![
            (sc_a, wait_plan.clone(), tr_a),
            (sc_same_state, wait_plan, tr_same_state),
        ];
        let picked_single = select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_single_state, deadline, 1,
        );
        assert_eq!(
            picked_single, None,
            "single distinct end-state in top_tier must return None without running rollout"
        );
    }

    #[test]
    fn test_crowd_rollout_skips_small_grid_post_full_chain_coverage() {
        let cells = vec!["0"; 8 * 4].join(",");
        let raw = format!(r#"{{"problem":{{"width":8,"height":4,"players":2,
            "cells":[{cells}],"agentStarts":[0],"daySteps":[20,20,4],
            "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
            "spots":[{{"x":1,"y":0,"brand":0,"stocks":3}},
                     {{"x":6,"y":0,"brand":1,"stocks":3}}]}}}}"#);
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
        assert_eq!(cfg.num_cells, 32);
        let roads = vec![0i32; cfg.num_cells];
        let roles = [0i32];
        let starts = [0i32];
        let fuels = [40i32];
        let wait_plan = crate::wire::make_emergency_wait_plan(1, 20);
        let deadline = Instant::now() + Duration::from_secs(1);

        let mut tr0 = crate::sim::SimTraceResult::default();
        tr0.valid = true;
        tr0.daily_chains = 1;
        tr0.udons = 1;
        tr0.daily_chain_mask.set(0);
        tr0.end_cells[0] = 1;
        tr0.end_fuels[0] = 40;
        tr0.stays = vec![0i32; cfg.num_cells];

        let mut tr1 = tr0.clone();
        tr1.end_cells[0] = 5;
        tr1.end_fuels[0] = 32;

        let mut mask_ch1 = BitMask256::default();
        mask_ch1.set(1);
        let prob_d2_full = SolverProblem::from_config(
            &cfg, &roads, None, &cfg.spot_stock, &mask_ch1, &roles, &starts, &fuels, 2, 1,
        );
        assert_eq!(prob_d2_full.grid.n, 32);
        assert_eq!(prob_d2_full.num_chains, 2);
        let sc0_d2_full = crate::polish::canonical_plan_score(&prob_d2_full, &tr0);
        let sc1_d2_full = crate::polish::canonical_plan_score(&prob_d2_full, &tr1);
        let cands_d2_full = vec![
            (sc0_d2_full, wait_plan.clone(), tr0.clone()),
            (sc1_d2_full, wait_plan.clone(), tr1.clone()),
        ];
        assert_eq!(
            select_crowd_fast_rollout(
                &cfg, &prob_d2_full, None, &cfg.spot_stock, &roles, 2, &cands_d2_full, deadline, 1,
            ),
            None,
            "small grid (<400) on day >= 2 with all match chains covered must skip greedy rollout"
        );

        let prob_d1_full = SolverProblem::from_config(
            &cfg, &roads, None, &cfg.spot_stock, &mask_ch1, &roles, &starts, &fuels, 1, 1,
        );
        let sc0_d1_full = crate::polish::canonical_plan_score(&prob_d1_full, &tr0);
        let sc1_d1_full = crate::polish::canonical_plan_score(&prob_d1_full, &tr1);
        let cands_d1_full = vec![
            (sc0_d1_full, wait_plan.clone(), tr0.clone()),
            (sc1_d1_full, wait_plan.clone(), tr1.clone()),
        ];
        assert!(
            select_crowd_fast_rollout(
                &cfg, &prob_d1_full, None, &cfg.spot_stock, &roles, 1, &cands_d1_full, deadline, 1,
            )
            .is_some(),
            "day 1 small grid rollout must still execute normally"
        );

        let empty_mask = BitMask256::default();
        let prob_d2_open = SolverProblem::from_config(
            &cfg, &roads, None, &cfg.spot_stock, &empty_mask, &roles, &starts, &fuels, 2, 1,
        );
        let sc0_d2_open = crate::polish::canonical_plan_score(&prob_d2_open, &tr0);
        let sc1_d2_open = crate::polish::canonical_plan_score(&prob_d2_open, &tr1);
        let cands_d2_open = vec![
            (sc0_d2_open, wait_plan.clone(), tr0),
            (sc1_d2_open, wait_plan, tr1),
        ];
        assert_eq!(
            select_crowd_fast_rollout(
                &cfg, &prob_d2_open, None, &cfg.spot_stock, &roles, 2, &cands_d2_open, deadline, 1,
            ),
            Some(1),
            "day 2 small grid rollout must still execute when uncollected chains remain"
        );
    }

    #[test]
    fn test_solo_flank_even_grid_col_split_counts_x16_in_se() {
        let gw = 32;
        let gh = 32;
        let cell_976 = 30 * gw + 16; // (16, 30) on 32x32
        assert_eq!(flank_spot_quadrant(gw, gh, 16, 30, false), None);
        assert_eq!(flank_patrol_quadrant(gw, gh, 16, 30, false), None);
        assert_eq!(flank_spot_quadrant(gw, gh, 16, 30, true), Some(3));
        assert_eq!(flank_patrol_quadrant(gw, gh, 16, 30, true), Some(3));
        assert_eq!(flank_spot_quadrant(31, 31, 15, 25, true), None);

        let spots = [
            2 * gw + 4,
            2 * gw + 28,
            28 * gw + 4,
            22 * gw + 20,
            24 * gw + 22,
            26 * gw + 24,
            28 * gw + 20,
            cell_976,
        ];
        let stocks = [1; 8];
        let patrols = [2 * gw + 4, 2 * gw + 28, 28 * gw + 4, cell_976];
        let pen_legacy = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            spots.len(),
            &spots,
            &stocks,
            &patrols,
            None,
            SoloFlankFixes::default(),
        );
        let pen_fixed = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            spots.len(),
            &spots,
            &stocks,
            &patrols,
            None,
            SoloFlankFixes {
                col_split: true,
                ..SoloFlankFixes::default()
            },
        );
        assert!(pen_legacy >= 32, "legacy drops x=16 patrol and charges SE abandonment");
        assert_eq!(pen_fixed, 0, "col_split counts cell 976=(16,30) in SE quadrant q=3");
    }

    #[test]
    fn test_solo_flank_corner_span_skips_ns_east_concentration_penalty() {
        let gw = 32;
        let gh = 32;
        let mut spots = Vec::with_capacity(25);
        for i in 0..10 {
            spots.push((2 + i) * gw + 4);
            spots.push((18 + i) * gw + 4);
        }
        spots.push(3 * gw + 30);
        spots.push(21 * gw + 24);
        spots.push(23 * gw + 26);
        spots.push(25 * gw + 28);
        spots.push(27 * gw + 31);
        let stocks = vec![1; spots.len()];
        let patrols = [6 * gw + 4, 23 * gw + 4, 3 * gw + 30, 27 * gw + 31];

        let legacy = SoloFlankFixes::default();
        let wide = SoloFlankFixes { corner_span: true, ..legacy };
        let shortlist_state = eval_patrol_flank_state(
            gw, gh, (gw * gh) as usize, spots.len(), &spots, &stocks, &patrols, wide,
            |pc, sc| hex_cell_dist(gw, pc, sc) * 2,
        );
        let legacy_map = SoloSpotFlankMap::build(gw, gh, spots.len(), &spots, &stocks, legacy);
        let wide_map = SoloSpotFlankMap::build(gw, gh, spots.len(), &spots, &stocks, wide);
        assert_eq!(
            endpoint_flank_rank_penalty(&legacy_map, &shortlist_state, legacy)
                - endpoint_flank_rank_penalty(&wide_map, &shortlist_state, wide),
            1_200_000,
        );

        let pen_legacy = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            spots.len(),
            &spots,
            &stocks,
            &patrols,
            None,
            SoloFlankFixes::default(),
        );
        let pen_fixed = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            spots.len(),
            &spots,
            &stocks,
            &patrols,
            None,
            SoloFlankFixes {
                corner_span: true,
                ..SoloFlankFixes::default()
            },
        );
        assert_eq!(pen_legacy - pen_fixed, 28, "y_span=24>20 must not pay +28 east_p>=2 penalty");

        let mut compact_spots = spots.clone();
        compact_spots[20] = 20 * gw + 30;
        let pen_compact = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            compact_spots.len(),
            &compact_spots,
            &stocks,
            &patrols,
            None,
            SoloFlankFixes {
                corner_span: true,
                ..SoloFlankFixes::default()
            },
        );
        assert!(pen_compact >= 28, "compact single-corner east cluster must keep east_p>=2 penalty");
    }

    #[test]
    fn compact_paths_reuse_unchanged_sources_and_refresh_changed_costs() {
        let terrain = [0, 3, 3, 0, 0, 0, 0, 0];
        let road_state = [0; 8];
        let make_problem = || SolverProblem::from_slices(
            4, 2, 66, 100, 1, 1, 2, 3, 10,
            &terrain, &road_state, &[-1, -1, -1, 0, -1, -1, -1, -1],
            &[3], &[0], &[1], BitMask256::default(), &[0, 1], &[0, 4],
            &[100, 100], &[BitMask256::default(); 2], &[90],
            None, 1.0, 2.0, 1, 0,
        );
        let mut reused = make_problem();
        assert_eq!(reused.precompute_sources_apsp_until(None), Some(3));
        reused.agent_cell[1] = 5;
        reused.agent_fuel[0] = 47;
        reused.road_pen.fill(0);
        assert_eq!(
            reused.precompute_sources_apsp_until(None),
            Some(1),
            "an unchanged road profile only needs the newly requested source",
        );
        let mut cold = make_problem();
        cold.agent_cell[1] = 5;
        assert_eq!(cold.precompute_sources_apsp_until(None), Some(3));
        let assert_current_rows_match = |left: &SolverProblem, right: &SolverProblem| {
            for src in [0, 3, 5] {
                for dst in 0..8 {
                    for mode in 0..2 {
                        assert_eq!(left.p_steps(mode, src, dst), right.p_steps(mode, src, dst));
                        assert_eq!(left.p_fuel(mode, src, dst), right.p_fuel(mode, src, dst));
                        assert_eq!(left.p_dir(mode, src, dst), right.p_dir(mode, src, dst));
                    }
                    assert_eq!(left.t_steps(src, dst), right.t_steps(src, dst));
                    assert_eq!(left.t_dir(src, dst), right.t_dir(src, dst));
                }
            }
        };
        assert_current_rows_match(&reused, &cold);
        let jammed = [0, 2, 0, 0, 0, 0, 0, 0];
        for problem in [&mut reused, &mut cold] {
            problem.grid = GridInfo::new(4, 2, &terrain, &jammed);
            problem.road_pen.fill(0);
        }
        assert_eq!(reused.precompute_sources_apsp_until(None), Some(3));
        assert_eq!(cold.precompute_sources_apsp_until(None), Some(3));
        assert_current_rows_match(&reused, &cold);

        reused.prev_road_stays[2] = 5;
        reused.road_pen.fill(0);
        assert_eq!(reused.precompute_sources_apsp_until(None), Some(3));
        let mut changed_cost = make_problem();
        changed_cost.agent_cell[1] = 5;
        changed_cost.grid = GridInfo::new(4, 2, &terrain, &jammed);
        changed_cost.prev_road_stays[2] = 5;
        assert_eq!(changed_cost.precompute_sources_apsp_until(None), Some(3));
        assert_current_rows_match(&reused, &changed_cost);
    }

    #[test]
    fn test_solo_flank_sparse_corner_quadrant_penalizes_28_steps_and_pond_apsp() {
        let gw = 32;
        let gh = 32;
        let ne_spot = 3 * gw + 30;
        let near_patrol = 3 * gw + 16;
        assert_eq!(hex_cell_dist(gw, near_patrol, ne_spot) * 2, 28);
        let spots = [ne_spot];
        let stocks = [1];
        let patrols = [near_patrol, 8 * gw + 4, 24 * gw + 4, 26 * gw + 22];

        let pen_legacy = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            1,
            &spots,
            &stocks,
            &patrols,
            None,
            SoloFlankFixes::default(),
        );
        let pen_fixed = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            1,
            &spots,
            &stocks,
            &patrols,
            None,
            SoloFlankFixes {
                col_split: true,
                corner_span: true,
                ..SoloFlankFixes::default()
            },
        );
        assert_eq!(pen_legacy, 0, "legacy q_th=32 misses sparse corner spot 28 steps away");
        assert_eq!(pen_fixed, 8, "q_th=22 penalizes sparse corner spot at 28 steps by 28 - 20 = 8");

        let pond_patrol = 3 * gw + 22;
        assert_eq!(hex_cell_dist(gw, pond_patrol, ne_spot) * 2, 16);
        let mut terrain = vec![0i32; (gw * gh) as usize];
        for py in 0..10 {
            terrain[(py * gw + 26) as usize] = 2;
        }
        let road_state = vec![0i32; (gw * gh) as usize];
        let mut cell_spot = vec![-1i32; (gw * gh) as usize];
        cell_spot[ne_spot as usize] = 0;
        let agent_cells = [pond_patrol, 8 * gw + 4, 24 * gw + 4, 26 * gw + 22, 16 * gw + 16];
        let mut np = SolverProblem::from_slices(
            gw,
            gh,
            70,
            100,
            1,
            1,
            5,
            2,
            10,
            &terrain,
            &road_state,
            &cell_spot,
            &spots,
            &[0],
            &stocks,
            BitMask256::default(),
            &[0, 0, 0, 0, 1],
            &agent_cells,
            &[100; 5],
            &[BitMask256::default(); 5],
            &[85],
            None,
            1.0,
            2.0,
            1,
            0,
        );
        assert!(np.precompute_sources_apsp_until(None).is_some());
        assert!(np.p_steps(0, pond_patrol, ne_spot) >= 26);
        let pen_apsp = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            1,
            &spots,
            &stocks,
            &agent_cells[..4],
            Some(&np),
            SoloFlankFixes {
                col_split: true,
                corner_span: true,
                ..SoloFlankFixes::default()
            },
        );
        assert!(pen_apsp >= 6, "pond-detour APSP step distance must incur positive flank_pen");
    }

    #[test]
    fn test_hk_jam_guard_tight_tomorrow_outranks_noisy_lower_chain_jam_spike() {
        let _off_combo = ScopedEnvVar::set("HEXUDON_VN_COMBO", "0");
        {
            let _off = ScopedEnvVar::set("HEXUDON_CAND_HK_JAM_GUARD", "0");
            let fixes_off = SoloFlankFixes::from_env(true);
            let off_a = solo_lookahead_hk_jam_score(
                true, fixes_off, 7, 65, 64, 110, false, 32, 25, 29, -44, 21, 17, 73, 70,
            );
            let off_b = solo_lookahead_hk_jam_score(
                true, fixes_off, 7, 65, 64, 110, false, 32, 26, 28, -23, 31, 17, 62, 70,
            );
            assert!(
                off_a - 15 < off_b,
                "baseline without hk_jam_guard inverts A and B under 15-pt aux offset"
            );
        }
        let _guard = ScopedEnvVar::set("HEXUDON_CAND_HK_JAM_GUARD", "1");
        let fixes_on = SoloFlankFixes::from_env(true);
        let net_a = solo_lookahead_hk_jam_score(
            true, fixes_on, 7, 65, 64, 110, false, 32, 25, 29, -44, 21, 17, 73, 70,
        );
        let net_b = solo_lookahead_hk_jam_score(
            true, fixes_on, 7, 65, 64, 110, false, 32, 26, 28, -23, 31, 17, 62, 70,
        );
        assert!(net_a > net_b);
        assert!(
            net_a - 15 > net_b,
            "under hk_jam_guard on next_day_steps=64, (hk_feas=29, nov=-44, jams_next=21) must strictly outrank (hk_feas=28, nov=-23, jams_next=31) even with aux penalty: net_a={net_a}, net_b={net_b}"
        );
        let non_mh_a = solo_lookahead_hk_jam_score(
            false, fixes_on, 7, 65, 64, 110, false, 32, 25, 29, -44, 21, 17, 73, 70,
        );
        let non_mh_b = solo_lookahead_hk_jam_score(
            false, fixes_on, 7, 65, 64, 110, false, 32, 26, 28, -23, 31, 17, 62, 70,
        );
        assert!(non_mh_a - 15 < non_mh_b, "matheuristic_mode=false must guard hk_jam_guard");
    }

    #[test]
    fn test_outlier_park_matheuristic_anchors_cross_patrol_eod_near_outlier() {
        let mut spots_json = String::new();
        let spot_coords = [(21, 0), (23, 0), (26, 2), (27, 2), (28, 2), (29, 2), (46, 0)];
        for (i, &(x, y)) in spot_coords.iter().enumerate() {
            if i > 0 {
                spots_json.push(',');
            }
            let pos = y * 47 + x;
            spots_json.push_str(&format!(r#"{{"pos": {pos}, "brand": {i}, "stocks": 1}}"#));
        }
        let mut row0 = vec!["0"; 47];
        for cell in &mut row0[24..=45] {
            *cell = "2";
        }
        let mut row1 = vec!["3"; 47];
        row1[46] = "2";
        let mut row2 = vec!["2"; 47];
        for cell in &mut row2[26..=30] {
            *cell = "0";
        }
        for cell in &mut row2[31..=46] {
            *cell = "1";
        }
        let mut row3 = vec!["3"; 47];
        for cell in &mut row3[26..=46] {
            *cell = "2";
        }
        let raw = format!(
            r#"{{
              "daySeconds": [30.0, 30.0, 30.0],
              "daySteps": [80, 90, 65],
              "fuelLimits": 100,
              "players": 1,
              "busyThreshold": 1.0,
              "jammedThreshold": 2.0,
              "agents": [46, 120, 122, 123],
              "spots": [{spots_json}],
              "map": {{
                "width": 47,
                "height": 4,
                "cells": [[{}], [{}], [{}], [{}]]
              }}
            }}"#,
            row0.join(","),
            row1.join(","),
            row2.join(","),
            row3.join(","),
        );
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
        let mut roads = vec![0i32; cfg.num_cells];
        let mut prev_stays = vec![0i32; cfg.num_cells];
        for c in 0..cfg.num_cells {
            if cfg.is_road[c] != 0 {
                roads[c] = 2;
                prev_stays[c] = 12;
            }
        }
        let roles = vec![0, 0, 0, 1];
        let agent_cells = [46, 120, 122, 123];
        let fuels = [85, 32, 32, 100];

        let mut prob = SolverProblem::from_config(
            &cfg,
            &roads,
            Some(&prev_stays),
            &cfg.spot_stock,
            &BitMask256::default(),
            &roles,
            &agent_cells,
            &fuels,
            2,
            1,
        );
        assert!(
            find_outlier_spots(&prob).is_empty(),
            "find_outlier_spots must require prob.matheuristic_mode"
        );
        prob.matheuristic_mode = true;
        let mut unguarded_st = CandidateState::default();
        unguarded_st.len[0] = 3;
        unguarded_st.route[0][..3].copy_from_slice(&[6, 1, 0]);
        unguarded_st.len[1] = 2;
        unguarded_st.route[1][..2].copy_from_slice(&[2, 3]);
        unguarded_st.len[2] = 2;
        unguarded_st.route[2][..2].copy_from_slice(&[4, 5]);
        let mut ws0 = DecodeWorkspace::new();
        ws0.preserve_route_endpoints = true;
        let mut pl0 = FlatPlan::default();
        let mut mt0 = DecodedMetrics::default();
        decode_and_score(&prob, &unguarded_st, &mut ws0, &mut pl0, &mut mt0);
        let tr0 = crate::polish::simulate_prob_trace(&prob, &pl0);
        assert!(tr0.valid && tr0.daily_chains == 7);
        assert!((0..3).all(|a| hex_cell_dist(cfg.width, tr0.end_cells[a], 46) > 6));

        let outliers = find_outlier_spots(&prob);
        assert_eq!(outliers, vec![6], "cell 46 (spot 6) must be identified as the unique outlier spot");

        let _off_combo = ScopedEnvVar::set("HEXUDON_VN_COMBO", "0");
        {
            let _off = ScopedEnvVar::set("HEXUDON_CAND_OUTLIER_PARK", "0");
            let mut ep_off = Vec::new();
            let mut bs = crate::polish::canonical_plan_score(&prob, &tr0);
            let mut bp = pl0.clone();
            let mut bt = tr0.clone();
            push_outlier_endpoint_cands(
                &prob,
                SoloFlankFixes::from_env(prob.matheuristic_mode),
                &unguarded_st,
                &tr0,
                &outliers,
                &BitMask256::default(),
                7,
                7,
                Instant::now() + Duration::from_secs(1),
                Instant::now() + Duration::from_secs(1),
                &mut ws0,
                &mut pl0,
                &mut mt0,
                &mut bs,
                &mut bp,
                &mut bt,
                &mut ep_off,
            );
            assert!(ep_off.is_empty(), "Part A must be gated behind outlier_park");
        }

        let _guard = ScopedEnvVar::set("HEXUDON_CAND_OUTLIER_PARK", "1");
        let mut ep_on = Vec::new();
        let mut bs = crate::polish::canonical_plan_score(&prob, &tr0);
        let mut bp = pl0.clone();
        let mut bt = tr0.clone();
        push_outlier_endpoint_cands(
            &prob,
            SoloFlankFixes::from_env(prob.matheuristic_mode),
            &unguarded_st,
            &tr0,
            &outliers,
            &BitMask256::default(),
            7,
            7,
            Instant::now() + Duration::from_secs(1),
            Instant::now() + Duration::from_secs(1),
            &mut ws0,
            &mut pl0,
            &mut mt0,
            &mut bs,
            &mut bp,
            &mut bt,
            &mut ep_on,
        );
        assert!(
            ep_on.iter().any(|(_, _, tr)| {
                tr.valid
                    && tr.daily_chains == 7
                    && (0..3).any(|a| hex_cell_dist(cfg.width, tr.end_cells[a], 46) <= 2)
            }),
            "Part A cross-patrol outlier endpoint reassignment must construct a valid 7-chain plan anchored within hd <= 2 of cell 46"
        );

        prob.next_day_steps = 73;
        let mut ep_73_no_q4 = Vec::new();
        push_outlier_endpoint_cands(
            &prob,
            SoloFlankFixes {
                outlier_park: true,
                q4_tight76: false,
                ..SoloFlankFixes::default()
            },
            &unguarded_st,
            &tr0,
            &outliers,
            &BitMask256::default(),
            7,
            7,
            Instant::now() + Duration::from_secs(1),
            Instant::now() + Duration::from_secs(1),
            &mut ws0,
            &mut pl0,
            &mut mt0,
            &mut bs,
            &mut bp,
            &mut bt,
            &mut ep_73_no_q4,
        );
        assert!(ep_73_no_q4.is_empty(), "without q4_tight76, next_day_steps=73 must stay gated off");

        let mut ep_73_q4 = Vec::new();
        push_outlier_endpoint_cands(
            &prob,
            SoloFlankFixes {
                outlier_park: true,
                q4_tight76: true,
                ..SoloFlankFixes::default()
            },
            &unguarded_st,
            &tr0,
            &outliers,
            &BitMask256::default(),
            7,
            7,
            Instant::now() + Duration::from_secs(1),
            Instant::now() + Duration::from_secs(1),
            &mut ws0,
            &mut pl0,
            &mut mt0,
            &mut bs,
            &mut bp,
            &mut bt,
            &mut ep_73_q4,
        );
        assert!(
            !ep_73_q4.is_empty(),
            "with q4_tight76 active, next_day_steps=73 (<= 74) must trigger push_outlier_endpoint_cands"
        );
        prob.next_day_steps = 65;

        let summary = solve_day_matheuristic(
            &cfg,
            &roads,
            Some(&prev_stays),
            &cfg.spot_stock,
            &BitMask256::default(),
            &roles,
            &agent_cells,
            &fuels,
            2,
            800.0,
            2026,
            1,
            MatheuristicOptions::default(),
        );
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &roads);
        let tr = crate::sim::simulate_day_trace(
            &grid,
            cfg.day_steps[1],
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_agents,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &roles,
            &agent_cells,
            &fuels,
            None,
            &summary.plan,
            true,
        );
        assert!(tr.valid, "strict trace must remain valid (err={})", tr.error_code);
        assert_eq!(tr.daily_chains, 7, "must preserve all 7 chains today");
        let outlier_cell = 46;
        let min_hd = (0..3)
            .map(|a| hex_cell_dist(cfg.width, tr.end_cells[a], outlier_cell))
            .min()
            .unwrap();
        assert!(
            min_hd <= 2,
            "outlier_park must anchor a patrol within hd <= 2 of outlier spot cell 46 (end_cells={:?}, min_hd={min_hd})",
            &tr.end_cells[..4]
        );
    }

    #[test]
    fn test_vn_combo_production_defaults_and_ablation_overrides() {
        let _u1 = ScopedEnvVar::remove("HEXUDON_VN_COMBO");
        let _u2 = ScopedEnvVar::remove("HEXUDON_DISABLE_VN_COMBO");
        let _u3 = ScopedEnvVar::remove("HEXUDON_FIX_SOLO_ALL");
        let _u4 = ScopedEnvVar::remove("HEXUDON_FIX_COL_SPLIT");
        let _u5 = ScopedEnvVar::remove("HEXUDON_FIX_Q4_TIGHT76");
        let _u6 = ScopedEnvVar::remove("HEXUDON_FIX_CORNER_SPAN");
        let _u7 = ScopedEnvVar::remove("HEXUDON_CAND_OUTLIER_PARK");
        let _u8 = ScopedEnvVar::remove("HEXUDON_CAND_HK_JAM_GUARD");
        let _u9 = ScopedEnvVar::remove("HEXUDON_DISABLE_CROWD_ROLLOUT");

        // Production default (`is_test_build = false`): VN_COMBO enabled with col_split = false!
        assert_eq!(SoloFlankFixes::resolve(false, false), SoloFlankFixes::default());
        let prod = SoloFlankFixes::resolve(true, false);
        assert_eq!(
            prod,
            SoloFlankFixes {
                col_split: false,
                q4_tight76: true,
                corner_span: true,
                outlier_park: true,
                hk_jam_guard: true,
            }
        );
        assert_eq!(prod.tight_flank_cap(), 76);
        assert_eq!(prod.tight_reserve_cap(), 74);
        assert!(!experiment_enabled("HEXUDON_DISABLE_CROWD_ROLLOUT"));

        // Clean ablation switches (`HEXUDON_DISABLE_VN_COMBO=1`, `=0` per-flag, `HEXUDON_DISABLE_CROWD_ROLLOUT=1`)
        {
            let _dis = ScopedEnvVar::set("HEXUDON_DISABLE_VN_COMBO", "1");
            assert_eq!(SoloFlankFixes::resolve(true, false), SoloFlankFixes::default());
        }
        {
            let _off_out = ScopedEnvVar::set("HEXUDON_CAND_OUTLIER_PARK", "0");
            let partial = SoloFlankFixes::resolve(true, false);
            assert!(!partial.outlier_park);
            assert!(partial.q4_tight76 && partial.corner_span && partial.hk_jam_guard && !partial.col_split);
        }
        {
            let _cs = ScopedEnvVar::set("HEXUDON_FIX_COL_SPLIT", "1");
            assert!(SoloFlankFixes::resolve(true, false).col_split);
        }
        {
            let _dis_cr = ScopedEnvVar::set("HEXUDON_DISABLE_CROWD_ROLLOUT", "1");
            assert!(experiment_enabled("HEXUDON_DISABLE_CROWD_ROLLOUT"));
        }

        // Synergy check: 32x32 grid with NE outlier (30, 3) and SE cluster up to (31, 27) (24-row span):
        // anchoring (30, 3) while keeping another patrol at (31, 27) must incur flank_pen == 0!
        let gw = 32;
        let gh = 32;
        let mut spots = Vec::with_capacity(25);
        for i in 0..10 {
            spots.push((2 + i) * gw + 4);
            spots.push((18 + i) * gw + 4);
        }
        spots.push(3 * gw + 30);
        spots.push(21 * gw + 24);
        spots.push(23 * gw + 26);
        spots.push(25 * gw + 28);
        spots.push(27 * gw + 31);
        let stocks = vec![1; spots.len()];
        let anchored_patrols = [6 * gw + 4, 23 * gw + 4, 3 * gw + 30, 27 * gw + 31];
        let fpen = compute_solo_lookahead_flank_pen(
            gw,
            gh,
            (gw * gh) as usize,
            spots.len(),
            &spots,
            &stocks,
            &anchored_patrols,
            None,
            prod,
        );
        assert_eq!(fpen, 0, "production VN_COMBO default must give flank_pen == 0 when NE (30,3) and SE (31,27) are both anchored");
        let smap = SoloSpotFlankMap::build(gw, gh, spots.len(), &spots, &stocks, prod);
        let spen = crate::polish::compute_solo_stage_flank_pen(
            &smap,
            gw,
            gh,
            (gw * gh) as usize,
            spots.len(),
            &spots,
            &stocks,
            &anchored_patrols,
            prod,
        );
        assert_eq!(spen, 0, "polish stage flank pen must also be 0 for NE (30,3) + SE (31,27) under production default");
    }

    #[test]
    fn test_solve_day_core_det_islands_single_thread_matches_four_thread_islands() {
        let prob = road_corridor(7, Some(3), 8, 12);
        let warm = ([0, 1, 1], [0]);
        let p_1t_4isl = solve_day_core_det_islands(
            &prob,
            Some((&warm.0, &warm.1)),
            None,
            64,
            None,
            2026,
            4,
            1,
        );
        let p_4t_4isl = solve_day_core_det_islands(
            &prob,
            Some((&warm.0, &warm.1)),
            None,
            64,
            None,
            2026,
            4,
            4,
        );
        assert_eq!(p_1t_4isl.offsets, p_4t_4isl.offsets);
        assert_eq!(p_1t_4isl.total_len, p_4t_4isl.total_len);
        let tl = p_1t_4isl.total_len;
        assert_eq!(p_1t_4isl.kinds[..tl], p_4t_4isl.kinds[..tl]);
        assert_eq!(p_1t_4isl.vals[..tl], p_4t_4isl.vals[..tl]);
    }

    #[test]
    fn test_apsp_cache_bit_exact_key_isolation_and_hub_fallback() {
        let w = 8i32;
        let h = 8i32;
        let n = (w * h) as usize;
        let mut terrain = vec![0i32; n];
        for r in [9usize, 10, 11, 20, 28] {
            terrain[r] = 3;
        }
        terrain[19] = 1;
        terrain[36] = 2;

        let spot_cell = vec![2i32, 53];
        let spot_chain = vec![0i32, 1];
        let spot_stock = vec![2i32, 1];
        let mut cell_spot = vec![-1i32; n];
        cell_spot[spot_cell[0] as usize] = 0;
        cell_spot[spot_cell[1] as usize] = 1;

        let mut road_state = vec![0i32; n];
        road_state[10] = 1;
        let mut prev_stays = vec![0i32; n];
        prev_stays[11] = 20;

        let make_prob = |rs: &[i32],
                         prs: &[i32],
                         stk: &[i32],
                         sc: &[i32],
                         cs: &[i32],
                         types: &[i32],
                         cells: &[i32],
                         fuels: &[i32],
                         chains: BitMask256,
                         day: i32,
                         math_mode: bool| {
            let mut p = SolverProblem::from_slices(
                w,
                h,
                70,
                100,
                sc.len(),
                2,
                types.len(),
                day,
                4,
                &terrain,
                rs,
                cs,
                sc,
                &spot_chain,
                stk,
                chains,
                types,
                cells,
                fuels,
                &[BitMask256::default(); 2],
                &[64, 70],
                Some(prs),
                1.0,
                3.0,
                4,
                0,
            );
            p.matheuristic_mode = math_mode;
            p
        };

        let cache = ApspCache::new();
        for compact in [false, true] {
            let mut p_ref = make_prob(
                &road_state,
                &prev_stays,
                &spot_stock,
                &spot_cell,
                &cell_spot,
                &[0, 1],
                &[1, 60],
                &[90, 90],
                BitMask256::default(),
                2,
                true,
            );
            assert!(p_ref.precompute_apsp_until(1, None, compact));

            let mut p_c1 = make_prob(
                &road_state,
                &prev_stays,
                &spot_stock,
                &spot_cell,
                &cell_spot,
                &[0, 1],
                &[1, 60],
                &[90, 90],
                BitMask256::default(),
                2,
                true,
            );
            assert!(p_c1.precompute_apsp_cached_until(1, None, compact, &cache));

            assert_eq!(p_c1.compact_apsp, p_ref.compact_apsp);
            assert_eq!(*p_c1.apsp_steps, *p_ref.apsp_steps);
            assert_eq!(*p_c1.apsp_fuel, *p_ref.apsp_fuel);
            assert_eq!(*p_c1.apsp_dir, *p_ref.apsp_dir);
            assert_eq!(*p_c1.tk_steps, *p_ref.tk_steps);
            assert_eq!(*p_c1.tk_dir, *p_ref.tk_dir);
            assert_eq!(*p_c1.nearest_spots, *p_ref.nearest_spots);
            assert_eq!(p_c1.tanker_hub_cell, p_ref.tanker_hub_cell);
            assert_eq!(p_c1.relay_cnt, p_ref.relay_cnt);
            assert_eq!(p_c1.relay_cells, p_ref.relay_cells);
        }
        assert_eq!(cache.len_ready(), 2);

        // Cache hit when only role/cell/fuel/match_chains differ
        let mut mask_diff = BitMask256::default();
        mask_diff.set(0);
        let mut p_same = make_prob(
            &road_state,
            &prev_stays,
            &spot_stock,
            &spot_cell,
            &cell_spot,
            &[1, 0],
            &[15, 40],
            &[40, 20],
            mask_diff,
            2,
            true,
        );
        let mut p_orig = make_prob(
            &road_state,
            &prev_stays,
            &spot_stock,
            &spot_cell,
            &cell_spot,
            &[0, 1],
            &[1, 60],
            &[90, 90],
            BitMask256::default(),
            2,
            true,
        );
        assert!(p_orig.precompute_apsp_cached_until(1, None, true, &cache));
        assert!(p_same.precompute_apsp_cached_until(1, None, true, &cache));
        assert_eq!(cache.len_ready(), 2);
        assert!(Arc::ptr_eq(&p_orig.apsp_steps, &p_same.apsp_steps));

        // Cache misses when road_state, prev_stays, spot_stock, spot_cell, or relay_grid_mode change
        let mut rs_var = road_state.clone();
        rs_var[20] = 2;
        let mut p_rs = make_prob(
            &rs_var, &prev_stays, &spot_stock, &spot_cell, &cell_spot, &[0, 1], &[1, 60], &[90, 90],
            BitMask256::default(), 2, true,
        );
        assert!(p_rs.precompute_apsp_cached_until(1, None, true, &cache));
        assert_eq!(cache.len_ready(), 3);
        assert!(!Arc::ptr_eq(&p_orig.apsp_steps, &p_rs.apsp_steps));

        let mut prs_var = prev_stays.clone();
        prs_var[28] = 25;
        let mut p_prs = make_prob(
            &road_state, &prs_var, &spot_stock, &spot_cell, &cell_spot, &[0, 1], &[1, 60], &[90, 90],
            BitMask256::default(), 2, true,
        );
        assert!(p_prs.precompute_apsp_cached_until(1, None, true, &cache));
        assert_eq!(cache.len_ready(), 4);

        let mut p_stk = make_prob(
            &road_state, &prev_stays, &[0, 1], &spot_cell, &cell_spot, &[0, 1], &[1, 60], &[90, 90],
            BitMask256::default(), 2, true,
        );
        assert!(p_stk.precompute_apsp_cached_until(1, None, true, &cache));
        assert_eq!(cache.len_ready(), 5);

        let sc_var = vec![3i32, 53];
        let mut cs_var = vec![-1i32; n];
        cs_var[3] = 0;
        cs_var[53] = 1;
        let mut p_sc = make_prob(
            &road_state, &prev_stays, &spot_stock, &sc_var, &cs_var, &[0, 1], &[1, 60], &[90, 90],
            BitMask256::default(), 2, true,
        );
        assert!(p_sc.precompute_apsp_cached_until(1, None, true, &cache));
        assert_eq!(cache.len_ready(), 6);

        let mut p_relay = make_prob(
            &road_state, &prev_stays, &spot_stock, &spot_cell, &cell_spot, &[0, 1], &[1, 60], &[90, 90],
            BitMask256::default(), 2, false,
        );
        assert!(p_relay.precompute_apsp_cached_until(1, None, true, &cache));
        assert_eq!(cache.len_ready(), 7);
        assert_ne!(p_relay.relay_cells, p_orig.relay_cells);

        // Degenerate all-road map: hub fallback depends on agent_cell[patrol_ids[0]] even on cache hit
        let deg_cache = ApspCache::new();
        let all_road = vec![3i32; n];
        let mut deg_cs = vec![-1i32; n];
        deg_cs[10] = 0;
        let mut d_a = SolverProblem::from_slices(
            w, h, 40, 80, 1, 1, 2, 1, 2, &all_road, &vec![0; n], &deg_cs, &[10], &[0], &[1],
            BitMask256::default(), &[0, 1], &[5, 55], &[80, 80], &[BitMask256::default(); 2], &[40],
            None, 10.0, 20.0, 1, 0,
        );
        let mut d_b = SolverProblem::from_slices(
            w, h, 40, 80, 1, 1, 2, 1, 2, &all_road, &vec![0; n], &deg_cs, &[10], &[0], &[1],
            BitMask256::default(), &[1, 0], &[5, 55], &[80, 80], &[BitMask256::default(); 2], &[40],
            None, 10.0, 20.0, 1, 0,
        );
        assert!(d_a.precompute_apsp_cached_until(1, None, true, &deg_cache));
        assert!(d_b.precompute_apsp_cached_until(1, None, true, &deg_cache));
        assert_eq!(deg_cache.len_ready(), 1);
        assert!(Arc::ptr_eq(&d_a.apsp_steps, &d_b.apsp_steps));
        assert_eq!(d_a.tanker_hub_cell, 5);
        assert_eq!(d_b.tanker_hub_cell, 55);
    }

    #[test]
    fn test_apsp_cache_concurrent_dedup_and_abort_recovery() {
        let p0 = road_corridor(7, Some(3), 8, 12);
        let key = ApspCacheKey {
            w: p0.grid.w,
            h: p0.grid.h,
            step_cost: p0.grid.step_cost[..p0.grid.n].to_vec(),
            fuel_cost: p0.grid.fuel_cost[..p0.grid.n].to_vec(),
            is_pond: p0.grid.is_pond[..p0.grid.n].to_vec(),
            is_road: p0.grid.is_road[..p0.grid.n].to_vec(),
            spot_cell: p0.spot_cell[..p0.num_spots].to_vec(),
            road_pen: p0.road_pen[..p0.grid.n].to_vec(),
            tk_road_pen: p0.road_pen[..p0.grid.n].to_vec(),
            spot_bonus: p0.spot_bonus[..p0.grid.n].to_vec(),
            compact: true,
            relay_grid_mode: false,
        };

        // 4 concurrent callers must run compute() only once and share one Arc
        let cache = ApspCache::new();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let barrier = std::sync::Barrier::new(4);
        let res_arcs: std::sync::Mutex<Vec<Arc<CachedApsp>>> = std::sync::Mutex::new(Vec::new());
        thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    barrier.wait();
                    let entry = cache
                        .get_or_compute(key.clone(), Some(Instant::now() + Duration::from_secs(2)), || {
                            calls.fetch_add(1, AtomicOrd::SeqCst);
                            thread::sleep(Duration::from_millis(15));
                            p0.compute_apsp_tables(&p0.road_pen, 1, None, true)
                        })
                        .expect("concurrent cache compute must succeed");
                    res_arcs.lock().unwrap().push(entry);
                });
            }
        });
        assert_eq!(calls.load(AtomicOrd::SeqCst), 1);
        let arcs = res_arcs.into_inner().unwrap();
        assert_eq!(arcs.len(), 4);
        for a in &arcs[1..] {
            assert!(Arc::ptr_eq(&arcs[0], a));
        }

        // Leader abort on expired deadline must clear InFlight so waiter recomputes cleanly
        let cache2 = ApspCache::new();
        let calls2 = std::sync::atomic::AtomicUsize::new(0);
        let entered = std::sync::Mutex::new(false);
        let entered_cv = std::sync::Condvar::new();
        thread::scope(|s| {
            s.spawn(|| {
                let r1 = cache2.get_or_compute(key.clone(), None, || {
                    calls2.fetch_add(1, AtomicOrd::SeqCst);
                    {
                        let mut g = entered.lock().unwrap();
                        *g = true;
                        entered_cv.notify_all();
                    }
                    thread::sleep(Duration::from_millis(20));
                    None
                });
                assert!(r1.is_none());
            });
            s.spawn(|| {
                let mut g = entered.lock().unwrap();
                while !*g {
                    g = entered_cv.wait(g).unwrap();
                }
                drop(g);
                let r2 = cache2
                    .get_or_compute(key.clone(), Some(Instant::now() + Duration::from_secs(2)), || {
                        calls2.fetch_add(1, AtomicOrd::SeqCst);
                        p0.compute_apsp_tables(&p0.road_pen, 1, None, true)
                    })
                    .expect("waiter must recover and compute after aborted leader");
                assert!(r2.compact_apsp);
            });
        });
        assert_eq!(calls2.load(AtomicOrd::SeqCst), 2);
        assert_eq!(cache2.len_ready(), 1);
    }

    #[test]
    fn test_solver_problem_from_config_reuses_static_base_chain_dist_exactly() {
        let cfg = crate::wire::parse_match_config(
            &crate::json::parse_json(include_str!("../../official/jp/maps/sample_16.json"))
                .unwrap(),
        )
        .unwrap();
        let mut roads = vec![0; cfg.num_cells];
        for (c, &is_r) in cfg.is_road.iter().enumerate() {
            if is_r != 0 && c % 3 == 0 {
                roads[c] = 2;
            }
        }
        let fuels = vec![cfg.fuel_limit; cfg.num_agents];
        let roles = vec![0; cfg.num_agents];
        let mut daily_coll = vec![BitMask256::default(); cfg.num_agents];
        let prob_cfg = SolverProblem::from_config(
            &cfg,
            &roads,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &roles,
            &cfg.agent_starts,
            &fuels,
            1,
            0,
        );
        let prob_raw = SolverProblem::from_slices(
            cfg.width,
            cfg.height,
            cfg.day_steps[0],
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_chains,
            cfg.num_agents,
            1,
            cfg.day_steps.len() as i32,
            &cfg.terrain,
            &roads,
            &cfg.cell_spot,
            &cfg.spot_cell,
            &cfg.spot_chain,
            &cfg.spot_stock,
            BitMask256::default(),
            &roles,
            &cfg.agent_starts,
            &fuels,
            &mut daily_coll,
            &cfg.day_steps[1..],
            None,
            cfg.busy,
            cfg.jammed,
            cfg.players,
            0,
        );
        assert_eq!(prob_cfg.base_chain_dist, prob_raw.base_chain_dist);

        // Verify matching-dimension cfg.base_chain_dist is reused verbatim instead of recomputed
        let mut cfg_sentinel = cfg.clone();
        cfg_sentinel.base_chain_dist = vec![42u8; cfg.num_cells * cfg.num_chains];
        let prob_sentinel = SolverProblem::from_config(
            &cfg_sentinel,
            &roads,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &roles,
            &cfg.agent_starts,
            &fuels,
            1,
            0,
        );
        assert_eq!(prob_sentinel.base_chain_dist, cfg_sentinel.base_chain_dist);
    }

    #[test]
    fn test_evaluate_state_fast_caps_surplus_min_end_fuel() {
        let mut cell_spot = [-1i32; 12];
        cell_spot[1] = 0;
        cell_spot[10] = 1;
        let prob = SolverProblem::from_slices(
            12,
            1,
            40,
            208,
            2,
            1,
            1,
            1,
            2,
            &[0; 12],
            &[0; 12],
            &cell_spot,
            &[1, 10],
            &[0, 0],
            &[1, 1],
            BitMask256::default(),
            &[0],
            &[0],
            &[208],
            &[BitMask256::default()],
            &[147],
            None,
            2.0,
            4.0,
            2,
            1,
        );
        assert_eq!(prob.danger_fuel_line, 66);

        let mut st_1udon = CandidateState::default();
        st_1udon.len[0] = 1;
        st_1udon.route[0][0] = 0;

        let mut st_2udon = CandidateState::default();
        st_2udon.len[0] = 2;
        st_2udon.route[0][0] = 0;
        st_2udon.route[0][1] = 1;

        let mut ws = Box::new(DecodeWorkspace::new());
        ws.preserve_route_endpoints = true;
        let mut plan_1 = FlatPlan::default();
        let mut m_1 = DecodedMetrics::default();
        decode_and_score(&prob, &st_1udon, &mut ws, &mut plan_1, &mut m_1);

        let mut plan_2 = FlatPlan::default();
        let mut m_2 = DecodedMetrics::default();
        decode_and_score(&prob, &st_2udon, &mut ws, &mut plan_2, &mut m_2);

        assert!(m_1.valid && m_2.valid);
        assert_eq!((m_1.daily_chains, m_1.udons, m_1.end_fuel_sum), (1, 1, 207));
        assert_eq!((m_2.daily_chains, m_2.udons, m_2.end_fuel_sum), (1, 2, 198));

        let expected_delta = 85_000i64 - 9 * 120
            + (crate::polish::min_ef_bonus_capped(
                false,
                208,
                prob.danger_fuel_line,
                147,
                198,
            ) - crate::polish::min_ef_bonus_capped(
                false,
                208,
                prob.danger_fuel_line,
                147,
                207,
            ));
        assert_eq!(m_2.objective - m_1.objective, expected_delta);

        if crate::polish::ENABLE_SHARED_MIN_EF_CAP {
            assert!(
                m_2.objective > m_1.objective,
                "capped surplus min_ef must let +1 udon beat conserving 9 surplus fuel ({} > {})",
                m_2.objective,
                m_1.objective
            );
        } else {
            assert!(
                m_2.objective < m_1.objective,
                "uncapped min_ef * 14_000 must outweigh +1 udon when saving 9 fuel ({} < {})",
                m_2.objective,
                m_1.objective
            );
        }
    }

    #[test]
    fn test_two_tier_early_stop_preserves_tight_budget_and_unlocks_generous_exploitation() {
        let make_cfg = |stock: i32| -> crate::wire::MatchConfig {
            let terrain = vec![0i32; 4];
            let is_road = vec![0u8; 4];
            let spot_cell = vec![2i32];
            let spot_chain = vec![0i32];
            let spot_stock = vec![stock];
            let mut cell_spot = vec![-1i32; 4];
            cell_spot[2] = 0;
            crate::wire::MatchConfig {
                width: 4,
                height: 1,
                num_cells: 4,
                terrain: terrain.clone(),
                is_road,
                spots: vec![crate::wire::SpotDef {
                    spot_id: 0,
                    pos: 2,
                    brand: 0,
                    dense_chain: 0,
                    stocks: stock,
                }],
                num_spots: 1,
                num_chains: 1,
                chain_ids_sorted: vec![0],
                cell_spot,
                spot_cell: spot_cell.clone(),
                spot_chain: spot_chain.clone(),
                spot_stock,
                num_agents: 1,
                agent_starts: vec![0],
                day_steps: vec![6, 6],
                day_seconds: vec![10.0, 10.0],
                fuel_limit: 60,
                players: 2,
                busy: 2.0,
                jammed: 4.0,
                starts_at: 0.0,
                base_chain_dist: crate::grid::build_base_chain_dist(
                    4,
                    1,
                    &terrain,
                    1,
                    1,
                    &spot_cell,
                    &spot_chain,
                ),
            }
        };

        let rs = vec![0i32; 4];
        let roles = vec![0i32];
        let fuels = vec![60i32];
        let empty_mask = BitMask256::default();

        // 1. Zero-stock (udon_ceiling == 0) uses Tier-1 fast stop even on a > 4500ms budget
        let cfg_zero = make_cfg(0);
        let t_zero = Instant::now();
        let res_zero = solve_day_matheuristic(
            &cfg_zero,
            &rs,
            None,
            &cfg_zero.spot_stock,
            &empty_mask,
            &roles,
            &cfg_zero.agent_starts,
            &fuels,
            1,
            4_800.0,
            42,
            2,
            MatheuristicOptions {
                enable_early_stop: true,
                ..MatheuristicOptions::default()
            },
        );
        let ms_zero = t_zero.elapsed().as_secs_f64() * 1000.0;
        assert_eq!((res_zero.daily_chains, res_zero.udons), (0, 0));
        assert!(
            ms_zero < 3_000.0,
            "zero-stock Tier-1 fast stop took {:.1}ms / 4800ms",
            ms_zero
        );

        // 2. Tight budget (<= 4500ms) preserves Tier-1 fast stop
        let cfg_stock = make_cfg(10);
        let t_tight = Instant::now();
        let res_tight = solve_day_matheuristic(
            &cfg_stock,
            &rs,
            None,
            &cfg_stock.spot_stock,
            &empty_mask,
            &roles,
            &cfg_stock.agent_starts,
            &fuels,
            1,
            600.0,
            42,
            2,
            MatheuristicOptions {
                enable_early_stop: true,
                ..MatheuristicOptions::default()
            },
        );
        let ms_tight = t_tight.elapsed().as_secs_f64() * 1000.0;
        assert_eq!((res_tight.daily_chains, res_tight.udons), (1, 1));
        let tight_cap = if cfg!(debug_assertions) { 1_200.0 } else { 550.0 };
        assert!(
            ms_tight < tight_cap,
            "tight-budget Tier-1 fast stop took {:.1}ms (cap {:.1}ms)",
            ms_tight,
            tight_cap
        );

        // 3. Direct Tier-2 Wave-1 policy check: udon saturation fast-stops at ~400ms,
        // while unsaturated udons require Tier-2 convergence floor (>= 1750ms at 5000ms budget)
        let prob = SolverProblem::from_config(
            &cfg_stock,
            &rs,
            None,
            &cfg_stock.spot_stock,
            &empty_mask,
            &roles,
            &cfg_stock.agent_starts,
            &fuels,
            1,
            1,
        );
        let t_sat = Instant::now();
        let (_, m_sat, _, _, _, es_sat) = solve_day_core_ext(
            &prob,
            None,
            None,
            None,
            1.0,
            5_000.0,
            42,
            2,
            Some(EarlyStopPolicy::Tier2Wave1 {
                chain_ceiling: 1,
                udon_ceiling: 1,
            }),
        );
        let ms_sat = t_sat.elapsed().as_secs_f64() * 1000.0;
        assert!(es_sat);
        assert_eq!((m_sat.daily_chains, m_sat.udons), (1, 1));
        assert!(
            ms_sat < 1_300.0,
            "saturated Tier-2 Wave 1 must fast-stop near 400ms, took {:.1}ms",
            ms_sat
        );

        let t_unsat = Instant::now();
        let (_, m_unsat, _, _, _, es_unsat) = solve_day_core_ext(
            &prob,
            None,
            None,
            None,
            1.0,
            5_000.0,
            42,
            2,
            Some(EarlyStopPolicy::Tier2Wave1 {
                chain_ceiling: 1,
                udon_ceiling: 6,
            }),
        );
        let ms_unsat = t_unsat.elapsed().as_secs_f64() * 1000.0;
        assert!(es_unsat);
        assert_eq!((m_unsat.daily_chains, m_unsat.udons), (1, 1));
        assert!(
            ms_unsat >= 1_700.0 && ms_unsat < 3_500.0,
            "unsaturated Tier-2 Wave 1 must wait for Tier-2 convergence (took {:.1}ms)",
            ms_unsat
        );

        // 4. End-to-end generous budget (> 4500ms) with udons < udon_ceiling (1 < 6)
        // unlocks Wave 2 exploitation (min 1400ms Wave 1 + min 600ms Wave 2) yet still converges early
        let t_gen = Instant::now();
        let res_gen = solve_day_matheuristic(
            &cfg_stock,
            &rs,
            None,
            &cfg_stock.spot_stock,
            &empty_mask,
            &roles,
            &cfg_stock.agent_starts,
            &fuels,
            1,
            4_600.0,
            42,
            2,
            MatheuristicOptions {
                enable_early_stop: true,
                ..MatheuristicOptions::default()
            },
        );
        let ms_gen = t_gen.elapsed().as_secs_f64() * 1000.0;
        assert_eq!((res_gen.daily_chains, res_gen.udons), (1, 1));
        let grid = GridInfo::new(cfg_stock.width, cfg_stock.height, &cfg_stock.terrain, &rs);
        let tr_gen = crate::sim::simulate_day_trace(
            &grid,
            cfg_stock.day_steps[0],
            cfg_stock.fuel_limit,
            cfg_stock.num_spots,
            cfg_stock.num_agents,
            &cfg_stock.cell_spot,
            &cfg_stock.spot_chain,
            &cfg_stock.spot_stock,
            &roles,
            &cfg_stock.agent_starts,
            &fuels,
            None,
            &res_gen.plan,
            true,
        );
        assert!(tr_gen.valid, "generous Tier-2 plan must be strict valid (err={})", tr_gen.error_code);
        assert!(
            ms_gen >= 1_900.0 && ms_gen < 4_400.0,
            "generous Tier-2 with udons < ceiling must unlock Wave 2 exploitation yet finish before budget (took {:.1}ms / 4600ms)",
            ms_gen
        );
    }
}
