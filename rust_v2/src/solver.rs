use std::cmp::Ordering;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering as AtomicOrd};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{
    compute_sssp_mode, BitMask256, GridInfo, SplitMix64, ACT_SAFE_CAP, INF_DIST,
    MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS, MAX_CHAINS, MAX_FRONT, MAX_SPOTS,
};
use crate::sim::{simulate_internal_fast, FlatPlan, SimEvalOut};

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
    pub eve_of_bottleneck: bool,
    pub fragile_roads: bool,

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
    pub tanker_hub_cell: i32,
    pub relay_cells: [i32; 16],
    pub relay_cnt: usize,

    pub apsp_steps: Vec<i32>,
    pub apsp_fuel: Vec<i32>,
    pub apsp_dir: Vec<i8>,
    pub tk_steps: Vec<i32>,
    pub tk_dir: Vec<i8>,
    pub nearest_spots: Vec<u16>,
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
        let n = (width * height) as usize;
        let rem_days = (total_days - current_day).max(0) as usize;
        let next_ds = if rem_days > 0 {
            future_day_steps.first().copied().unwrap_or(75)
        } else {
            0
        };
        let mut future_sum = 0i32;
        for i in 0..rem_days {
            future_sum += future_day_steps.get(i).copied().unwrap_or(day_steps);
        }

        let is_last = current_day >= total_days;
        let eff_players = players.max(1);
        let eff_busy = if busy_threshold > 0.0 { busy_threshold } else { 4.0 };
        let eff_jam = if jam_threshold > eff_busy {
            jam_threshold
        } else {
            eff_busy * 2.0
        };
        let fragile_roads = !is_last
            && (eff_busy * (eff_players as f64) <= 2.5)
            && (eff_jam * (eff_players as f64) > 2.5);
        let eve_cap = if eff_jam * (eff_players as f64) <= 2.5 {
            82
        } else {
            75
        };
        let eve_bottleneck =
            !is_last && (eff_busy * (eff_players as f64) <= 6.5) && (next_ds <= eve_cap);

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
            eve_of_bottleneck: eve_bottleneck,
            fragile_roads,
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
            tanker_hub_cell: 0,
            relay_cells: [0; 16],
            relay_cnt: 0,
            apsp_steps: Vec::new(),
            apsp_fuel: Vec::new(),
            apsp_dir: Vec::new(),
            tk_steps: Vec::new(),
            tk_dir: Vec::new(),
            nearest_spots: Vec::new(),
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
            prob.danger_fuel_line = fuel_limit.min(((next_ds * 45) / 100).max(6));
            prob.starve_fuel_line =
                prob.danger_fuel_line.min(20.min(((next_ds * 24) / 100).max(6)));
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
        Self::from_slices(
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
        )
    }

    #[inline(always)]
    pub fn p_steps(&self, m: usize, u: i32, v: i32) -> i32 {
        let n = self.grid.n;
        self.apsp_steps[((u as usize) * 4 + m) * n + v as usize]
    }
    #[inline(always)]
    pub fn p_fuel(&self, m: usize, u: i32, v: i32) -> i32 {
        let n = self.grid.n;
        self.apsp_fuel[((u as usize) * 4 + m) * n + v as usize]
    }
    #[inline(always)]
    pub fn p_dir(&self, m: usize, u: i32, v: i32) -> i8 {
        let n = self.grid.n;
        self.apsp_dir[((u as usize) * 4 + m) * n + v as usize]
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
        let n = self.grid.n;
        let nn = n * n;

        // Precompute proactive 2-day sliding-window road-jam penalties & stocked-spot tie-break bonuses
        if !self.is_last_day {
            let urgency: f64 = if self.next_day_steps <= 75 {
                1.35
            } else if self.next_day_steps <= 88 {
                1.10
            } else {
                0.90
            };
            let eff_players = (self.players.max(1)) as f64;
            let high_jam_sens = self.fragile_roads || (self.jam_th * eff_players <= 2.5);
            for c in 0..n {
                if self.grid.is_road[c] != 0 {
                    let sc_c = self.grid.step_cost[c] as i32;
                    let prev_c = if self.current_day >= 2 { self.prev_road_stays[c] } else { 0 };
                    let proj_flow = (prev_c + sc_c) as f64 / eff_players;
                    if proj_flow >= self.jam_th {
                        let base_pen = if high_jam_sens {
                            if sc_c >= 2 { 10_500.0 } else { 7_200.0 }
                        } else if sc_c >= 2 {
                            7_500.0
                        } else {
                            4_500.0
                        };
                        self.road_pen[c] = self.road_pen[c].max((base_pen * urgency).round() as u64);
                    } else if proj_flow >= self.busy_th {
                        let base_busy = if high_jam_sens { 2_800.0 } else { 1_400.0 };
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

        self.apsp_steps = vec![INF_DIST; 4 * nn];
        self.apsp_fuel = vec![INF_DIST; 4 * nn];
        self.apsp_dir = vec![-1; 4 * nn];
        self.tk_steps = vec![INF_DIST; nn];
        self.tk_dir = vec![-1; nn];

        let mode_map = [0, 1, 3, 4];
        let zero_sb: Box<[u64; MAX_CELLS]> = vec![0u64; MAX_CELLS]
            .into_boxed_slice()
            .try_into()
            .unwrap();
        let nt = if n >= 192 && n_threads > 1 { n_threads.min(8) } else { 1 };
        if nt <= 1 {
            let mut dummy_fuel = vec![0i32; n];
            for s in 0..n {
                for (m, &mk) in mode_map.iter().enumerate() {
                    let off = (s * 4 + m) * n;
                    compute_sssp_mode(
                        &self.grid,
                        s,
                        mk,
                        &self.road_pen,
                        &self.spot_bonus,
                        &mut self.apsp_steps[off..off + n],
                        &mut self.apsp_fuel[off..off + n],
                        &mut self.apsp_dir[off..off + n],
                    );
                }
                let toff = s * n;
                compute_sssp_mode(
                    &self.grid,
                    s,
                    2,
                    &self.road_pen,
                    &zero_sb,
                    &mut self.tk_steps[toff..toff + n],
                    &mut dummy_fuel[..],
                    &mut self.tk_dir[toff..toff + n],
                );
            }
        } else {
            let chunk_s = (n + nt - 1) / nt;
            let grid_ref = &self.grid;
            let rpen_ref = &self.road_pen;
            let sbon_ref = &self.spot_bonus;
            let zsb_ref: &[u64; MAX_CELLS] = &zero_sb;
            thread::scope(|scope| {
                for (ci, ((((sc, fc), dc), tk_sc), tk_dc)) in self
                    .apsp_steps
                    .chunks_mut(chunk_s * 4 * n)
                    .zip(self.apsp_fuel.chunks_mut(chunk_s * 4 * n))
                    .zip(self.apsp_dir.chunks_mut(chunk_s * 4 * n))
                    .zip(self.tk_steps.chunks_mut(chunk_s * n))
                    .zip(self.tk_dir.chunks_mut(chunk_s * n))
                    .enumerate()
                {
                    let s_base = ci * chunk_s;
                    let rows = tk_sc.len() / n;
                    scope.spawn(move || {
                        let mut dummy_fuel = vec![0i32; n];
                        for r in 0..rows {
                            let s = s_base + r;
                            for (m, &mk) in mode_map.iter().enumerate() {
                                let off = (r * 4 + m) * n;
                                compute_sssp_mode(
                                    grid_ref,
                                    s,
                                    mk,
                                    rpen_ref,
                                    sbon_ref,
                                    &mut sc[off..off + n],
                                    &mut fc[off..off + n],
                                    &mut dc[off..off + n],
                                );
                            }
                            let toff = r * n;
                            compute_sssp_mode(
                                grid_ref,
                                s,
                                2,
                                rpen_ref,
                                zsb_ref,
                                &mut tk_sc[toff..toff + n],
                                &mut dummy_fuel[..],
                                &mut tk_dc[toff..toff + n],
                            );
                        }
                    });
                }
            });
        }

        // Precompute sorted nearest spots per cell for fast spatial SA insertion
        let ns = self.num_spots;
        self.nearest_spots = vec![0u16; n * ns.max(1)];
        if ns > 0 {
            let mut order_buf = [0u16; MAX_SPOTS];
            for c in 0..n {
                for s in 0..ns {
                    order_buf[s] = s as u16;
                }
                order_buf[..ns]
                    .sort_unstable_by_key(|&si| self.p_steps(0, c as i32, self.spot_cell[si as usize]));
                let base = c * ns;
                self.nearest_spots[base..base + ns].copy_from_slice(&order_buf[..ns]);
            }
        }

        let mut best_sum = i64::MAX;
        let mut best_c = if self.num_patrols > 0 {
            self.agent_cell[self.patrol_ids[0]]
        } else {
            0
        };
        for c in 0..n {
            if self.grid.is_pond[c] != 0 || self.grid.is_road[c] != 0 {
                continue;
            }
            let mut sdist = 0i64;
            for s in 0..self.num_spots {
                let d = self.t_steps(c as i32, self.spot_cell[s]);
                sdist += if d >= INF_DIST { 10000 } else { d as i64 };
            }
            if sdist < best_sum {
                best_sum = sdist;
                best_c = c as i32;
            }
        }
        self.tanker_hub_cell = best_c;

        self.relay_cnt = 0;
        let n_i = n as i32;
        for k in 0..16i32 {
            if self.relay_cnt >= 16 {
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
                        && !self.relay_cells[..self.relay_cnt].contains(&c1)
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
                            && !self.relay_cells[..self.relay_cnt].contains(&c2)
                        {
                            found = c2;
                            break;
                        }
                    }
                }
            }
            if found >= 0 {
                self.relay_cells[self.relay_cnt] = found;
                self.relay_cnt += 1;
            }
        }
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
        }
    }
}

impl Default for DecodeWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

fn run_pareto_chain(
    prob: &SolverProblem,
    ws: &mut DecodeWorkspace,
    start_cell: i32,
    start_t: i32,
    start_fuel: i32,
    stops: &[i16],
    out_modes: &mut [i8],
    before_refuel: bool,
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

        for m in 0..4 {
            let ds = prob.p_steps(m, prev_cell, dst_cell);
            let df = prob.p_fuel(m, prev_cell, dst_cell);
            if ds >= INF_DIST || df >= INF_DIST {
                continue;
            }
            let mut dom = false;
            for k in 0..mc {
                if dss[k] <= ds && dfs[k] <= df {
                    dom = true;
                    break;
                }
            }
            if !dom {
                let mut nw = 0usize;
                for k in 0..mc {
                    if !(ds <= dss[k] && df <= dfs[k]) {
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
                    };
                    rcount += 1;
                }
            }
        }
        if rcount == 0 {
            break;
        }

        raw[..rcount].sort_unstable_by(|a, b| match a.t.cmp(&b.t) {
            Ordering::Equal => b.fuel.cmp(&a.fuel),
            ord => ord,
        });
        let mut best_f = -1i32;
        let mut out_n = 0usize;
        for i in 0..rcount {
            if raw[i].fuel as i32 > best_f {
                best_f = raw[i].fuel as i32;
                if out_n < MAX_FRONT {
                    ws.pareto_front[seg + 1][out_n] = raw[i];
                    out_n += 1;
                }
            }
        }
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
            -(pt.t as i64) * 1_000 + (pt.fuel as i64)
        } else if prob.is_last_day {
            // Leave step slack on last day so Stage 4 greedy scavenger can grab extra Udons!
            let rem_s = (prob.day_steps - pt.t as i32) as i64;
            rem_s * 2_500 + (pt.fuel as i64) * 400
        } else {
            let ef = pt.fuel as i64;
            let mid_f_w = if prob.fuel_limit < 85 { 4_200i64 } else { 1_800i64 };
            let fv = if ef < stl {
                ef * 28_000
            } else if ef < dl {
                stl * 28_000 + (ef - stl) * 15_500
            } else if ef < sl {
                stl * 28_000 + (dl - stl) * 15_500 + (ef - dl) * mid_f_w
            } else {
                stl * 28_000 + (dl - stl) * 15_500 + (sl - dl) * mid_f_w + (ef - sl) * 120
            };
            let rem_s = (prob.day_steps - pt.t as i32) as i64;
            let park_slack = rem_s.min(13);
            let extra_slack = (rem_s - 13).max(0);
            fv + park_slack * 7_000 + extra_slack * 220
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
    let mut cur = start_cell;
    while cur != target_cell && *count < max_len {
        let d = prob.t_dir(cur, target_cell);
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
    let mut cur = start_cell;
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
    }
    cur
}

#[derive(Clone, Copy)]
struct RefuelReq {
    orig_id: usize,
    target_idx: usize,
    seg_len: usize,
    meet_cell: i32,
    patrol_arr_t: i32,
    seg_modes: [i8; MAX_SPOTS],
}

impl Default for RefuelReq {
    fn default() -> Self {
        Self {
            orig_id: 0,
            target_idx: 0,
            seg_len: 0,
            meet_cell: 0,
            patrol_arr_t: 0,
            seg_modes: [0; MAX_SPOTS],
        }
    }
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
    if seq_len > 0 {
        let mut eff_val = cur_val;
        if prob.grid.is_road[cur_c as usize] != 0 && cur_t >= prob.day_steps {
            eff_val -= 2_500;
        }
        if eff_val > *best_val {
            *best_val = eff_val;
            *best_len = seq_len;
            best_seq[..seq_len].copy_from_slice(&seq[..seq_len]);
        }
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

        let mut gain = 0i64;
        let mut co_mask = 0u8;
        for j in 0..avail.len() {
            if (vis_mask & (1u8 << j)) == 0 {
                let aj = avail[j];
                if p_cell[aj] == end_c && p_t[aj] <= t_meet {
                    let deficit = (prob.fuel_limit - p_f[aj]).max(0) as i64;
                    let mult = if p_f[aj] < prob.starve_fuel_line {
                        420
                    } else if p_f[aj] < prob.danger_fuel_line {
                        320
                    } else {
                        95
                    };
                    gain += deficit * mult + if p_f[aj] == 0 { 8_000 } else { 0 };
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
        dfs_eod_sweep(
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
            best_val,
            best_seq,
            best_len,
        );
    }
}

pub fn decode_and_score(
    prob: &SolverProblem,
    st: &CandidateState,
    ws: &mut DecodeWorkspace,
    plan: &mut FlatPlan,
    metrics: &mut DecodedMetrics,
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
                let mut reached = 0usize;
                let mut modes = [0i8; MAX_SPOTS];
                if seg_len > 0 {
                    let (et, _ef, rc) = run_pareto_chain(
                        prob,
                        ws,
                        p_cell[aid],
                        p_t[aid],
                        p_f[aid],
                        &st.route[aid][start_idx..ru],
                        &mut modes,
                        true,
                    );
                    end_t = et;
                    reached = rc;
                    if reached == 0 && (wave == 1 || p_f[aid] >= prob.danger_fuel_line) {
                        continue;
                    }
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
                reqs[req_cnt].seg_len = actual_seg;
                reqs[req_cnt].meet_cell = mc;
                reqs[req_cnt].patrol_arr_t = end_t;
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

            for oi in 0..req_cnt {
                let rq = &reqs[order[oi]];
                let aid = rq.orig_id;
                let mut best_ti: Option<usize> = None;
                let mut best_mc = rq.meet_cell;
                let mut best_meet_t = INF_DIST;
                let mut best_score = INF_DIST;
                let mut best_slack = INF_DIST;

                if rq.seg_len > 0 {
                    for ti in 0..prob.num_tankers {
                        let d = prob.t_steps(tk_cell[ti], rq.meet_cell);
                        if d >= INF_DIST {
                            continue;
                        }
                        let arr_tk = tk_t[ti] + d;
                        let t_meet = 1.max(arr_tk.max(rq.patrol_arr_t));
                        if t_meet > prob.day_steps {
                            continue;
                        }
                        let slack = (arr_tk - rq.patrol_arr_t).abs();
                        if t_meet < best_meet_t || (t_meet == best_meet_t && slack < best_slack) {
                            best_meet_t = t_meet;
                            best_slack = slack;
                            best_ti = Some(ti);
                        }
                    }
                } else {
                    let first_spot_cell = if st.len[aid] > 0 {
                        prob.spot_cell[st.route[aid][0] as usize]
                    } else {
                        -1
                    };
                    let mut cand_cells = [0i32; 2 + MAX_SPOTS + 16];
                    for ti in 0..prob.num_tankers {
                        let mut cc = 0usize;
                        cand_cells[cc] = p_cell[aid];
                        cc += 1;
                        cand_cells[cc] = tk_cell[ti];
                        cc += 1;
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
                            if prob.p_fuel(1, p_cell[aid], mc) > p_f[aid] {
                                continue;
                            }
                            let ps = prob.p_steps(1, p_cell[aid], mc);
                            let ts = prob.t_steps(tk_cell[ti], mc);
                            if ps >= INF_DIST || ts >= INF_DIST {
                                continue;
                            }
                            let arr_p = p_t[aid] + ps;
                            let arr_tk = tk_t[ti] + ts;
                            let t_meet = 1.max(arr_p.max(arr_tk));
                            if t_meet > prob.day_steps {
                                continue;
                            }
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
                            }
                        }
                    }
                }

                if let Some(ti) = best_ti {
                    let cur_tk = tk_cell[ti];
                    let mut ct_tk = tk_t[ti];
                    let reached_tk = append_tanker_moves(
                        prob,
                        cur_tk,
                        best_mc,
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

                    let mut cur = p_cell[aid];
                    let mut ct = p_t[aid];
                    let mut cf = p_f[aid];
                    let start_idx = p_idx[aid];
                    if rq.seg_len == 0 {
                        if best_mc != cur {
                            cur = append_patrol_moves_tracked(
                                prob,
                                aid,
                                cur,
                                best_mc,
                                1,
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
                        for i in 0..rq.seg_len {
                            let dst = prob.spot_cell[st.route[aid][start_idx + i] as usize];
                            cur = append_patrol_moves_tracked(
                                prob,
                                aid,
                                cur,
                                dst,
                                rq.seg_modes[i] as usize,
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
                    }
                    if ct < best_meet_t && best_meet_t <= prob.day_steps && p_cnt[aid] < ACT_SAFE_CAP {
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
                    if cur == reached_tk {
                        p_f[aid] = prob.fuel_limit;
                        p_idx[aid] = rq.target_idx;
                        metrics.actual_refuel[aid][wave] = rq.target_idx as i16;
                        if wave == 0 {
                            wave0_ok[aid] = true;
                        }
                    } else {
                        p_f[aid] = cf;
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
            let mut moved_to_spot = false;

            if cur_is_unique_park && rem >= 3 && cf >= 3 && p_cnt[aid] < ACT_SAFE_CAP - 16 {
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
                        for &mm in scav_modes {
                            let ds = prob.p_steps(mm, cur, dst1);
                            let df = prob.p_fuel(mm, cur, dst1);
                            if ds <= rem
                                && (cf - df) >= 2
                                && ((cf - df) >= prob.danger_fuel_line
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
            } else if !cur_is_unique_park && rem >= 2 && cf >= 2 && p_cnt[aid] < ACT_SAFE_CAP - 8 {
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
                    for &mm in scav_modes {
                        let ds = prob.p_steps(mm, cur, dst);
                        let df = prob.p_fuel(mm, cur, dst);
                        if tight_horizon && !unparked_ch && cov_chains.get(ch_i) && !tanker_reachable {
                            continue;
                        }
                        if ds <= rem
                            && (cf - df) >= 2
                            && ((cf - df) >= prob.danger_fuel_line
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

        // Exact Multi-Patrol Sequential EOD Sweep + Halfway Rescue per Tanker
        let mut eod_refueled = [false; MAX_AGENTS];
        for ti in 0..prob.num_tankers {
            let mut tc = tk_cell[ti];
            let mut tt = tk_t[ti];
            if tt >= prob.day_steps {
                continue;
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
            if avail_len > 0 && avail_len <= 8 {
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
                let reached_tk = append_tanker_moves(
                    prob,
                    tc,
                    target_c,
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

            // Halfway rendezvous fallback for any still-unrefueled starving patrol
            let rem_tk = prob.day_steps - tt;
            let mut did_hw = false;
            if rem_tk > 0 {
                let mut best_hw: Option<(usize, i32)> = None;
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

                for pi in 0..prob.num_patrols {
                    let aid = prob.patrol_ids[pi];
                    if eod_refueled[aid] || p_f[aid] >= prob.danger_fuel_line {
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
                        let dp = prob.p_steps(1, p_cell[aid], mc);
                        if dp > rem_p {
                            continue;
                        }
                        let df_p = prob.p_fuel(1, p_cell[aid], mc);
                        if df_p > p_f[aid] {
                            continue;
                        }
                        let spot_b = if prob.cell_spot[mc as usize] >= 0 { 15_000 } else { 0 };
                        let gain = (prob.fuel_limit - p_f[aid]) as i64 * 300 + spot_b
                            - (dt as i64) * 10
                            - (dp as i64) * 10;
                        if gain > best_hw_gain {
                            best_hw_gain = gain;
                            best_hw = Some((aid, mc));
                        }
                    }
                }

                if let Some((hw_aid, hw_mc)) = best_hw {
                    let pc0 = p_cell[hw_aid];
                    let mut pt0 = p_t[hw_aid];
                    let mut pf0 = p_f[hw_aid];
                    let rc_p = append_patrol_moves_tracked(
                        prob,
                        hw_aid,
                        pc0,
                        hw_mc,
                        1,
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
                            did_hw = true;
                        }
                    }
                }
            }

            // Escape road at EOD if spare step remains, else drift toward hub if completely idle at EOD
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
            } else if best_len == 0 && !did_hw && prob.tanker_hub_cell >= 0 && tc != prob.tanker_hub_cell {
                let mut c_cur = tc;
                while c_cur != prob.tanker_hub_cell && tk_cnt[ti] < ACT_SAFE_CAP {
                    let d = prob.t_dir(c_cur, prob.tanker_hub_cell);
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
            if ef == 0 {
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

    if prob.is_last_day {
        let obj = (sim.new_match_chains as i64) * 600_000_000
            + (sim.daily_chains as i64) * 16_000_000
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
    let udon_w = if tight_horizon {
        22_000i64
    } else if hyper_jam_eve {
        34_000i64
    } else if prob.fragile_roads {
        if prob.next_day_steps <= 75 {
            30_000i64
        } else {
            82_000i64
        }
    } else {
        85_000i64
    };
    let mid_f_w = if tight_horizon {
        4_200i64
    } else if (hyper_jam_eve || prob.fragile_roads) && prob.next_day_steps <= 75 {
        3_800i64
    } else {
        1_800i64
    };

    let stl = prob.starve_fuel_line as i64;
    let dl = prob.danger_fuel_line as i64;
    let sl = prob.safe_fuel_line as i64;
    let mut fuel_score = 0i64;
    for pi in 0..prob.num_patrols {
        let f = sim.fuels[prob.patrol_ids[pi]] as i64;
        if f < stl {
            fuel_score += f * 28_000;
        } else if f < dl {
            fuel_score += stl * 28_000 + (f - stl) * 15_500;
        } else if f < sl {
            fuel_score += stl * 28_000 + (dl - stl) * 15_500 + (f - dl) * mid_f_w;
        } else {
            fuel_score += stl * 28_000 + (dl - stl) * 15_500 + (sl - dl) * mid_f_w + (f - sl) * 120;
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
            if flow_after >= prob.jam_th && flow_base < prob.jam_th {
                newly_jammed += 1;
            } else if flow_after >= prob.busy_th && flow_base < prob.busy_th {
                newly_busy += 1;
            }
        }
    }

    let (jam_unit, busy_unit, road_stay_unit) = if hyper_jam_eve {
        (68_000i64, 16_500i64, 380i64)
    } else if prob.fragile_roads && prob.next_day_steps <= 75 {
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

    let obj = (sim.new_match_chains as i64) * 600_000_000
        + (sim.daily_chains as i64) * 16_000_000
        + (park_new_c as i64) * 220_000
        + (park_c as i64) * 150_000
        + (extra_same_chain as i64) * 45_000
        + (sim.udons as i64) * udon_w
        + fuel_score
        + (min_ef as i64) * 1_500
        - (zero_fuel_pen as i64) * 150_000
        - (road_end_cnt as i64) * 90_000
        - traffic_pen;

    metrics.valid = true;
    metrics.objective = obj;
    metrics.new_match_chains = sim.new_match_chains;
    metrics.daily_chains = sim.daily_chains;
    metrics.udons = sim.udons;
    metrics.park_bonus = park_c;
    metrics.end_fuel_sum = end_fuel_sum;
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
        if prob.num_tankers > 0 && add_mid_refuel {
            if prob.agent_fuel[a] < prob.danger_fuel_line {
                st.mid_refuel[a][0] = 0;
            } else if st.len[a] >= 2 {
                st.mid_refuel[a][0] = (st.len[a] / 2) as i16;
            }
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
            && (est_f[aid] < 6 || (with_refuels && est_f[aid] < prob.danger_fuel_line))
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
            let is_new_match = !prob.match_chain_mask.get(ch as i32);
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
            let len = st.len[aid] as usize;
            for i in (pos + 1..=len).rev() {
                st.route[aid][i] = st.route[aid][i - 1];
            }
            st.route[aid][pos] = s as i16;
            st.len[aid] += 1;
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
            let len = st.len[aid] as usize;
            for i in (pos + 1..=len).rev() {
                st.route[aid][i] = st.route[aid][i - 1];
            }
            st.route[aid][pos] = s as i16;
            st.len[aid] += 1;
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
    let pack_u = (!prob.fragile_roads || prob.next_day_steps > 78)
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
        let rmode = if prob.fragile_roads && prob.next_day_steps <= 75 { 3 } else { 0 };
        init_regret2_candidate(prob, true, rmode, false, false, st);
        return;
    }
    if tid == 4 {
        init_regret2_candidate(prob, false, 0, pack_u, false, st);
        return;
    }
    if tid == 5 {
        let rmode = if prob.fragile_roads && prob.next_day_steps <= 75 { 3 } else { 0 };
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
            && (cur_f[aid] < 4 || ((tid & 1) == 1 && cur_f[aid] < prob.danger_fuel_line))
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
                    if !prob.match_chain_mask.get(ch) {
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
    *dst = src.clone();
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

    if op_type == 0 || (total_assigned == 0 && op_type != 7 && op_type != 9) {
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
        for i in (best_pos + 1..=len).rev() {
            dst.route[aid][i] = dst.route[aid][i - 1];
        }
        dst.route[aid][best_pos] = s as i16;
        dst.len[aid] += 1;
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
        for i in pos..len - 1 {
            dst.route[aid][i] = dst.route[aid][i + 1];
        }
        dst.len[aid] -= 1;
        normalize_refuels(dst, aid);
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
        let mut i = rng.rand_int(len);
        let mut j = rng.rand_int(len);
        if i == j {
            j = (i + 1) % len;
        }
        if i > j {
            std::mem::swap(&mut i, &mut j);
        }
        if rng.rand_f64() < 0.5 {
            dst.route[aid][i..=j].reverse();
        } else {
            let val = dst.route[aid][i];
            for k in i..j {
                dst.route[aid][k] = dst.route[aid][k + 1];
            }
            dst.route[aid][j] = val;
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
        let la = dst.len[aid_a] as usize;
        for i in pos_a..la - 1 {
            dst.route[aid_a][i] = dst.route[aid_a][i + 1];
        }
        dst.len[aid_a] -= 1;
        normalize_refuels(dst, aid_a);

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
        for i in (best_pos + 1..=lb).rev() {
            dst.route[aid_b][i] = dst.route[aid_b][i - 1];
        }
        dst.route[aid_b][best_pos] = s;
        dst.len[aid_b] += 1;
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
            let la = dst.len[aid_a] as usize;
            for i in pa..la - 1 {
                dst.route[aid_a][i] = dst.route[aid_a][i + 1];
            }
            let rla = la - 1;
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
            for i in (bpa + 1..=rla).rev() {
                dst.route[aid_a][i] = dst.route[aid_a][i - 1];
            }
            dst.route[aid_a][bpa] = sb;

            let lb = dst.len[aid_b] as usize;
            for i in pb..lb - 1 {
                dst.route[aid_b][i] = dst.route[aid_b][i + 1];
            }
            let rlb = lb - 1;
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
            for i in (bpb + 1..=rlb).rev() {
                dst.route[aid_b][i] = dst.route[aid_b][i - 1];
            }
            dst.route[aid_b][bpb] = sa;
        } else {
            dst.route[aid_a][pa] = sb;
            dst.route[aid_b][pb] = sa;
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
                    if !prob.match_chain_mask.get(ch) {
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
        if dc > 0 && len > 0 && (uc_daily > 0) && rng.rand_f64() < 0.70 {
            dst.route[best_aid][dup_pos[rng.rand_int(dc)]] = new_s as i16;
        } else if est_t[best_aid] + bdel <= prob.day_steps + 2 && len < MAX_SPOTS - 1 {
            for i in (bpos + 1..=len).rev() {
                dst.route[best_aid][i] = dst.route[best_aid][i - 1];
            }
            dst.route[best_aid][bpos] = new_s as i16;
            dst.len[best_aid] += 1;
        } else if len > 0 {
            let rpos = if dc > 0 { dup_pos[rng.rand_int(dc)] } else { rng.rand_int(len) };
            dst.route[best_aid][rpos] = new_s as i16;
        } else if len < MAX_SPOTS - 1 {
            dst.route[best_aid][0] = new_s as i16;
            dst.len[best_aid] += 1;
        } else {
            return false;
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
        let pa = rng.rand_int(dst.len[aid_a] as usize + 1);
        let pb = rng.rand_int(dst.len[aid_b] as usize + 1);
        let mut tmp_a = [0i16; MAX_SPOTS];
        let mut tmp_b = [0i16; MAX_SPOTS];
        let mut na = pa;
        let mut nb = pb;
        tmp_a[..pa].copy_from_slice(&dst.route[aid_a][..pa]);
        for i in pb..dst.len[aid_b] as usize {
            let s = dst.route[aid_b][i];
            if !tmp_a[..na].contains(&s) && !prob.agent_daily_coll[aid_a].get(s as i32) {
                tmp_a[na] = s;
                na += 1;
            }
        }
        tmp_b[..pb].copy_from_slice(&dst.route[aid_b][..pb]);
        for i in pa..dst.len[aid_a] as usize {
            let s = dst.route[aid_a][i];
            if !tmp_b[..nb].contains(&s) && !prob.agent_daily_coll[aid_b].get(s as i32) {
                tmp_b[nb] = s;
                nb += 1;
            }
        }
        dst.len[aid_a] = na as u8;
        dst.route[aid_a][..na].copy_from_slice(&tmp_a[..na]);
        dst.len[aid_b] = nb as u8;
        dst.route[aid_b][..nb].copy_from_slice(&tmp_b[..nb]);
        dst.mid_refuel[aid_a][1] = -1;
        if dst.mid_refuel[aid_a][0] > pa as i16 {
            dst.mid_refuel[aid_a][0] = -1;
        }
        normalize_refuels(dst, aid_a);
        dst.mid_refuel[aid_b][1] = -1;
        if dst.mid_refuel[aid_b][0] > pb as i16 {
            dst.mid_refuel[aid_b][0] = -1;
        }
        normalize_refuels(dst, aid_b);
        return true;
    }

    if op_type == 7 && prob.num_tankers > 0 {
        let mut pri = [0usize; MAX_AGENTS];
        let mut pc = 0usize;
        for &ca in &prob.patrol_ids[..prob.num_patrols] {
            if prob.agent_fuel[ca] < prob.danger_fuel_line || dst.len[ca] >= 3 {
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
            && rng.rand_f64() < 0.55
        {
            let mut used_ch = BitMask256::default();
            for &pa in &prob.patrol_ids[..prob.num_patrols] {
                for i in 0..dst.len[pa] as usize {
                    used_ch.set(prob.spot_chain[dst.route[pa][i] as usize]);
                }
            }
            let mut bval = -1.0f64;
            let mut bs: Option<usize> = None;
            let mut bp = 0usize;
            let alen = dst.len[aid] as usize;
            for s in 0..prob.num_spots {
                let ch = prob.spot_chain[s];
                if assigned_cnt[s] >= prob.spot_stock[s] || used_ch.get(ch) {
                    continue;
                }
                if has_spot(dst, aid, s) || prob.agent_daily_coll[aid].get(s as i32) {
                    continue;
                }
                let prize = if !prob.match_chain_mask.get(ch) { 8_000.0 } else { 2_000.0 };
                let sc = prob.spot_cell[s];
                for pos in 0..=alen {
                    let prev_c = if pos == 0 {
                        prob.agent_cell[aid]
                    } else {
                        prob.spot_cell[dst.route[aid][pos - 1] as usize]
                    };
                    let mut d = prob.p_steps(0, prev_c, sc);
                    if pos < alen {
                        let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                        d += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                    }
                    let v = prize / (d as f64).max(1.0);
                    if v > bval {
                        bval = v;
                        bs = Some(s);
                        bp = pos;
                    }
                }
            }
            if let Some(s_ins) = bs {
                for i in (bp + 1..=alen).rev() {
                    dst.route[aid][i] = dst.route[aid][i - 1];
                }
                dst.route[aid][bp] = s_ins as i16;
                dst.len[aid] += 1;
            }
        }
        return true;
    }

    if op_type == 9 {
        // Op 9: GTSP Same-Chain Branch Swap (multi-spot-per-chain maps)
        if !prob.has_multi_spot_chains {
            return false;
        }
        let has_alt_branch = |st: &CandidateState, aid: usize, s_old: usize| -> bool {
            let ch = prob.spot_chain[s_old];
            for s_alt in 0..prob.num_spots {
                if s_alt != s_old
                    && prob.spot_chain[s_alt] == ch
                    && assigned_cnt[s_alt] < prob.spot_stock[s_alt]
                    && !has_spot(st, aid, s_alt)
                    && !prob.agent_daily_coll[aid].get(s_alt as i32)
                {
                    return true;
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
                if has_alt_branch(dst, aid, s_old) {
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
                if has_alt_branch(dst, aid, s_old) {
                    if cur_idx == pick {
                        chosen_aid = aid;
                        chosen_pos = pos;
                        break 'find_elig;
                    }
                    cur_idx += 1;
                }
            }
        }

        let old_len = dst.len[chosen_aid] as usize;
        let s_old = dst.route[chosen_aid][chosen_pos] as usize;
        let ch = prob.spot_chain[s_old];
        for i in chosen_pos..old_len - 1 {
            dst.route[chosen_aid][i] = dst.route[chosen_aid][i + 1];
        }
        dst.len[chosen_aid] -= 1;
        normalize_refuels(dst, chosen_aid);

        let rem_len = dst.len[chosen_aid] as usize;
        let mut best_choice: Option<(usize, usize)> = None;
        let mut best_cost = (i32::MAX, i32::MAX);

        for s_alt in 0..prob.num_spots {
            if s_alt == s_old
                || prob.spot_chain[s_alt] != ch
                || assigned_cnt[s_alt] >= prob.spot_stock[s_alt]
                || has_spot(dst, chosen_aid, s_alt)
                || prob.agent_daily_coll[chosen_aid].get(s_alt as i32)
            {
                continue;
            }
            let sc = prob.spot_cell[s_alt];
            for ins_pos in 0..=rem_len {
                let prev = if ins_pos == 0 {
                    prob.agent_cell[chosen_aid]
                } else {
                    prob.spot_cell[dst.route[chosen_aid][ins_pos - 1] as usize]
                };
                let ds1 = prob.p_steps(0, prev, sc);
                let df1 = prob.p_fuel(0, prev, sc);
                if ds1 >= INF_DIST {
                    continue;
                }
                let (d_step, d_fuel) = if ins_pos < rem_len {
                    let nxt = prob.spot_cell[dst.route[chosen_aid][ins_pos] as usize];
                    let ds2 = prob.p_steps(0, sc, nxt);
                    let df2 = prob.p_fuel(0, sc, nxt);
                    let ds_old = prob.p_steps(0, prev, nxt);
                    let df_old = prob.p_fuel(0, prev, nxt);
                    if ds2 >= INF_DIST || ds_old >= INF_DIST {
                        continue;
                    }
                    (ds1 + ds2 - ds_old, df1 + df2 - df_old)
                } else {
                    (ds1, df1)
                };
                let cost = (d_step, d_fuel);
                if cost < best_cost {
                    best_cost = cost;
                    best_choice = Some((s_alt, ins_pos));
                }
            }
        }

        let Some((best_alt, best_pos)) = best_choice else {
            return false;
        };
        for i in (best_pos + 1..=rem_len).rev() {
            dst.route[chosen_aid][i] = dst.route[chosen_aid][i - 1];
        }
        dst.route[chosen_aid][best_pos] = best_alt as i16;
        dst.len[chosen_aid] += 1;
        normalize_refuels(dst, chosen_aid);
        return true;
    }

    // Op 8: Ruin & Capacity-Aware Repair
    let mut ch_cnt = [0i32; MAX_CHAINS];
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for i in 0..dst.len[aid] as usize {
            let chu = prob.spot_chain[dst.route[aid][i] as usize] as usize;
            if chu < MAX_CHAINS {
                ch_cnt[chu] += 1;
            }
        }
    }
    let k_rm = total_assigned.min(2 + rng.rand_int(4));
    for _ in 0..k_rm {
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
        for i in pos..len - 1 {
            dst.route[aid][i] = dst.route[aid][i + 1];
        }
        dst.len[aid] -= 1;
        normalize_refuels(dst, aid);
    }

    let mut est_t = [0i32; MAX_AGENTS];
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        est_t[aid] = approx_route_steps(prob, dst, aid);
    }

    let mut cov_ch = BitMask256::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for i in 0..dst.len[aid] as usize {
            cov_ch.set(prob.spot_chain[dst.route[aid][i] as usize]);
        }
    }
    for _ in 0..=k_rm + 1 {
        let mut best_score = -1.0f64;
        let mut b_aid: Option<usize> = None;
        let mut b_s = 0usize;
        let mut b_pos = 0usize;
        let mut b_d = 0i32;
        for s in 0..prob.num_spots {
            if assigned_cnt[s] >= prob.spot_stock[s] {
                continue;
            }
            let ch = prob.spot_chain[s];
            let prize = if !cov_ch.get(ch) {
                if !prob.match_chain_mask.get(ch) {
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
                for pos in 0..=len {
                    let prev_c = if pos == 0 {
                        prob.agent_cell[aid]
                    } else {
                        prob.spot_cell[dst.route[aid][pos - 1] as usize]
                    };
                    let mut d = prob.p_steps(0, prev_c, sc);
                    if pos < len {
                        let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                        d += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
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
                    }
                }
            }
        }
        if let Some(aid) = b_aid {
            let len = dst.len[aid] as usize;
            for i in (b_pos + 1..=len).rev() {
                dst.route[aid][i] = dst.route[aid][i - 1];
            }
            dst.route[aid][b_pos] = b_s as i16;
            dst.len[aid] += 1;
            est_t[aid] += b_d;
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
    early_stop_ceiling: Option<i32>,
) -> (FlatPlan, DecodedMetrics, CandidateState, u64, Vec<FlatPlan>, bool) {
    let t_core = Instant::now();
    let eff_ms = rem_ms.max(1.0);
    let deadline = t_core + Duration::from_micros((eff_ms * 965.0) as u64);
    let es_ceil = early_stop_ceiling.unwrap_or(0);
    let es_min_elapsed_us = ((eff_ms * 0.25).clamp(100.0, 380.0) * 1000.0) as u64;
    let es_plateau_us = ((eff_ms * 0.15).clamp(70.0, 220.0) * 1000.0) as u64;

    struct SharedBest {
        plan: FlatPlan,
        metrics: DecodedMetrics,
        state: CandidateState,
        sig_obj: i64,
        sig_chains: i32,
        sig_udons: i32,
    }

    let global_best_obj = AtomicI64::new(i64::MIN / 2);
    let best_daily_chains = AtomicI64::new(0);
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
            let mut sb = shared_best.lock().unwrap();
            sb.plan = tmp_p;
            sb.metrics = tmp_m;
            sb.state = empty_st;
            sb.sig_obj = tmp_m.objective;
            sb.sig_chains = tmp_m.daily_chains;
            sb.sig_udons = tmp_m.udons;
        }
        if let Some(st0) = init_state {
            let mut init_p = FlatPlan::default();
            let mut init_m = DecodedMetrics::default();
            decode_and_score(prob, st0, &mut ws, &mut init_p, &mut init_m);
            if init_m.valid && init_m.objective > global_best_obj.load(AtomicOrd::Relaxed) {
                global_best_obj.store(init_m.objective, AtomicOrd::Relaxed);
                best_daily_chains.store(init_m.daily_chains as i64, AtomicOrd::Relaxed);
                let mut sb = shared_best.lock().unwrap();
                sb.plan = init_p;
                sb.metrics = init_m;
                sb.state = st0.clone();
                sb.sig_obj = init_m.objective;
                sb.sig_chains = init_m.daily_chains;
                sb.sig_udons = init_m.udons;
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
            let imp_us_ref = &last_improve_us;
            let es_flag_ref = &early_stop_flag;
            let best_ref = &shared_best;
            let iters_ref = &total_iters;
            let islands_ref = &island_plans;
            scope.spawn(move || {
                let mut rng =
                    SplitMix64::new(seed ^ ((tid as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
                let mut ws = Box::new(DecodeWorkspace::new());
                let mut cur_st = Box::new(CandidateState::default());
                if let Some(st0) = init_state {
                    if temp_scale <= 0.20
                        || (tid >= 6 && (tid % 4 == 0 || (temp_scale < 0.8 && tid % 2 == 0)))
                    {
                        *cur_st = st0.clone();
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
                let mut cur_m = DecodedMetrics::default();
                let mut cand_m = DecodedMetrics::default();

                decode_and_score(prob_ref, &cur_st, &mut ws, &mut cur_plan, &mut cur_m);
                let mut island_best_obj = if cur_m.valid {
                    cur_m.objective
                } else {
                    i64::MIN / 2
                };
                let mut island_best_plan: Option<FlatPlan> = if cur_m.valid {
                    Some((*cur_plan).clone())
                } else {
                    None
                };
                if cur_m.valid {
                    canonicalize_state(&mut cur_st, &cur_m, prob_ref);
                }
                if cur_m.valid && cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                    let mut sb = best_ref.lock().unwrap();
                    if cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                        obj_ref.store(cur_m.objective, AtomicOrd::Relaxed);
                        chains_ref.store(cur_m.daily_chains as i64, AtomicOrd::Relaxed);
                        if cur_m.daily_chains > sb.sig_chains
                            || cur_m.udons > sb.sig_udons
                            || cur_m.objective.saturating_sub(sb.sig_obj) >= 20_000
                        {
                            sb.sig_chains = cur_m.daily_chains;
                            sb.sig_udons = cur_m.udons;
                            sb.sig_obj = cur_m.objective;
                            imp_us_ref.store(t_core.elapsed().as_micros() as u64, AtomicOrd::Relaxed);
                        }
                        sb.plan = (*cur_plan).clone();
                        sb.metrics = cur_m;
                        sb.state = (*cur_st).clone();
                    }
                }

                let base_temp = match tid % 4 {
                    0 => 4_500_000.0,
                    1 => 600_000.0,
                    2 => 160_000.0,
                    _ => 35_000.0,
                };
                let t_end_temp = 600.0f64;
                let t_start_temp = (base_temp * temp_scale).max(t_end_temp * 2.0);
                let mut weights = [
                    2.4,
                    1.0,
                    1.6,
                    1.6,
                    1.6,
                    2.8,
                    1.1,
                    if prob_ref.num_tankers > 0 { 1.7 } else { 0.01 },
                    2.2,
                    if prob_ref.has_multi_spot_chains { 2.1 } else { 0.0 },
                ];
                let mut local_iters = 0u64;
                let mut cand_st = Box::new(CandidateState::default());

                loop {
                    if (local_iters & 63) == 0 {
                        if es_flag_ref.load(AtomicOrd::Relaxed) || Instant::now() >= deadline {
                            break;
                        }
                        if es_ceil > 0
                            && chains_ref.load(AtomicOrd::Relaxed) >= es_ceil as i64
                        {
                            let now_us = t_core.elapsed().as_micros() as u64;
                            if now_us >= es_min_elapsed_us
                                && now_us.saturating_sub(imp_us_ref.load(AtomicOrd::Relaxed))
                                    >= es_plateau_us
                            {
                                es_flag_ref.store(true, AtomicOrd::Relaxed);
                                break;
                            }
                        }
                    }
                    local_iters += 1;

                    let elapsed_ms = t_core.elapsed().as_secs_f64() * 1000.0;
                    let frac = (elapsed_ms / eff_ms).min(1.0);
                    let temp = t_start_temp * (t_end_temp / t_start_temp).powf(frac);

                    if (local_iters & 2047) == 0 && rng.rand_f64() < 0.25 {
                        let sb = best_ref.lock().unwrap();
                        *cur_st = sb.state.clone();
                        cur_m = sb.metrics;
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
                    decode_and_score(prob_ref, &cand_st, &mut ws, &mut cand_plan, &mut cand_m);
                    if !cand_m.valid {
                        continue;
                    }

                    if cand_m.objective > island_best_obj {
                        island_best_obj = cand_m.objective;
                        island_best_plan = Some((*cand_plan).clone());
                    }

                    let delta = cand_m.objective - cur_m.objective;
                    let mut accept = delta >= 0;
                    if !accept && temp > 1.0 {
                        let prob_acc = ((delta as f64) / temp).exp();
                        if rng.rand_f64() < prob_acc {
                            accept = true;
                        }
                    }

                    if accept {
                        if cand_m.objective > cur_m.objective {
                            weights[op] = (weights[op] * 0.98 + 0.15).min(10.0);
                        } else {
                            weights[op] = (weights[op] * 0.995 + 0.005).max(0.2);
                        }
                        canonicalize_state(&mut cand_st, &cand_m, prob_ref);
                        *cur_st = (*cand_st).clone();
                        cur_m = cand_m;

                        if cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                            let mut sb = best_ref.lock().unwrap();
                            if cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                                obj_ref.store(cur_m.objective, AtomicOrd::Relaxed);
                                chains_ref.store(cur_m.daily_chains as i64, AtomicOrd::Relaxed);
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
                                sb.plan = (*cand_plan).clone();
                                sb.metrics = cur_m;
                                sb.state = (*cur_st).clone();
                                weights[op] = (weights[op] + 0.5).min(10.0);
                            }
                        }
                    } else {
                        weights[op] = (weights[op] * 0.997).max(0.2);
                    }
                }
                if let Some(ip) = island_best_plan {
                    islands_ref.lock().unwrap().push(ip);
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

pub unsafe fn solve_day_v2_entry(
    width: i32,
    height: i32,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: i32,
    num_chains: i32,
    num_agents: i32,
    current_day: i32,
    total_days: i32,
    terrain: *const i32,
    road_state: *const i32,
    cell_spot: *const i32,
    spot_cell: *const i32,
    spot_chain: *const i32,
    spot_stock: *const i32,
    match_chain_collected: *const u8,
    agent_type: *const i32,
    agent_cell: *const i32,
    agent_fuel: *const i32,
    agent_daily_coll: *const u8,
    future_day_steps: *const i32,
    warm1_offsets: *const i32,
    warm1_spots: *const i32,
    warm2_offsets: *const i32,
    warm2_spots: *const i32,
    prev_road_stays: *const i32,
    busy_threshold: f64,
    jam_threshold: f64,
    players: i32,
    time_budget_ms: f64,
    seed: u64,
    num_threads: i32,
    out_score: *mut i32,
    out_iterations: *mut u64,
    out_act_offsets: *mut i32,
    out_act_kind: *mut i32,
    out_act_val: *mut i32,
    max_actions: i32,
) -> i32 {
    if width <= 0
        || height <= 0
        || (width * height) as usize > MAX_CELLS
        || num_agents <= 0
        || (num_agents as usize) > MAX_AGENTS
        || num_spots < 0
        || (num_spots as usize) > MAX_SPOTS
        || num_chains < 0
        || (num_chains as usize) > MAX_CHAINS
        || terrain.is_null()
        || road_state.is_null()
        || cell_spot.is_null()
        || agent_type.is_null()
        || agent_cell.is_null()
        || agent_fuel.is_null()
        || out_score.is_null()
        || out_iterations.is_null()
        || out_act_offsets.is_null()
        || out_act_kind.is_null()
        || out_act_val.is_null()
    {
        return -1;
    }

    let n = (width * height) as usize;
    let na = num_agents as usize;
    let ns = num_spots as usize;
    let nc = num_chains as usize;

    let write_safe_wait = || {
        let mut cur = 0i32;
        let offs = std::slice::from_raw_parts_mut(out_act_offsets, na + 1);
        let kinds = std::slice::from_raw_parts_mut(out_act_kind, max_actions.max(0) as usize);
        let vals = std::slice::from_raw_parts_mut(out_act_val, max_actions.max(0) as usize);
        for a in 0..na {
            offs[a] = cur;
            if day_steps > 0 && cur < max_actions {
                kinds[cur as usize] = 1;
                vals[cur as usize] = day_steps;
                cur += 1;
            }
        }
        offs[na] = cur;
        std::slice::from_raw_parts_mut(out_score, 5).fill(0);
        *out_iterations = 0;
    };

    if day_steps <= 0 || max_actions < num_agents {
        write_safe_wait();
        return 0;
    }

    let terrain_s = std::slice::from_raw_parts(terrain, n);
    let road_s = std::slice::from_raw_parts(road_state, n);
    let cspot_s = std::slice::from_raw_parts(cell_spot, n);
    let atype_s = std::slice::from_raw_parts(agent_type, na);
    let acell_s = std::slice::from_raw_parts(agent_cell, na);
    let afuel_s = std::slice::from_raw_parts(agent_fuel, na);

    let rem_days = (total_days - current_day).max(0) as usize;
    let next_ds = if rem_days > 0 && !future_day_steps.is_null() {
        *future_day_steps
    } else if rem_days > 0 {
        75
    } else {
        0
    };
    let mut future_sum = 0i32;
    for i in 0..rem_days {
        future_sum += if !future_day_steps.is_null() {
            *future_day_steps.add(i)
        } else {
            day_steps
        };
    }

    let is_last = current_day >= total_days;
    let eff_players = players.max(1);
    let eff_busy = if busy_threshold > 0.0 { busy_threshold } else { 4.0 };
    let eff_jam = if jam_threshold > eff_busy { jam_threshold } else { eff_busy * 2.0 };
    let fragile_roads = !is_last
        && (eff_busy * (eff_players as f64) <= 2.5)
        && (eff_jam * (eff_players as f64) > 2.5);
    let eve_bottleneck = !is_last && (eff_busy * (eff_players as f64) <= 6.5) && (next_ds <= 75);

    let mut prob = Box::new(SolverProblem {
        grid: GridInfo::new(width, height, terrain_s, road_s),
        day_steps,
        fuel_limit,
        num_spots: ns,
        num_chains: nc,
        has_multi_spot_chains: ns > nc && nc > 0,
        num_agents: na,
        current_day,
        total_days,
        is_last_day: is_last,
        next_day_steps: next_ds,
        eve_of_bottleneck: eve_bottleneck,
        fragile_roads,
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
        match_chain_mask: BitMask256::default(),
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
        tanker_hub_cell: 0,
        relay_cells: [0; 16],
        relay_cnt: 0,
        apsp_steps: Vec::new(),
        apsp_fuel: Vec::new(),
        apsp_dir: Vec::new(),
        tk_steps: Vec::new(),
        tk_dir: Vec::new(),
        nearest_spots: Vec::new(),
    });

    prob.cell_spot[..n].copy_from_slice(cspot_s);
    if !prev_road_stays.is_null() {
        prob.prev_road_stays[..n].copy_from_slice(std::slice::from_raw_parts(prev_road_stays, n));
    }
    if ns > 0 {
        prob.spot_cell[..ns].copy_from_slice(std::slice::from_raw_parts(spot_cell, ns));
        prob.spot_chain[..ns].copy_from_slice(std::slice::from_raw_parts(spot_chain, ns));
        prob.spot_stock[..ns].copy_from_slice(std::slice::from_raw_parts(spot_stock, ns));
    }
    if !match_chain_collected.is_null() && nc > 0 {
        let mc_s = std::slice::from_raw_parts(match_chain_collected, nc);
        for (c, &b) in mc_s.iter().enumerate() {
            if b != 0 {
                prob.match_chain_mask.set(c as i32);
            }
        }
    }
    for a in 0..na {
        prob.agent_type[a] = atype_s[a];
        prob.agent_cell[a] = acell_s[a];
        prob.agent_fuel[a] = afuel_s[a];
        if !agent_daily_coll.is_null() && ns > 0 {
            let row = std::slice::from_raw_parts(agent_daily_coll.add(a * ns), ns);
            for (s, &b) in row.iter().enumerate() {
                if b != 0 {
                    prob.agent_daily_coll[a].set(s as i32);
                }
            }
        }
        if atype_s[a] == 0 {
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
        prob.danger_fuel_line = fuel_limit.min(((next_ds * 45) / 100).max(6));
        prob.starve_fuel_line = prob.danger_fuel_line.min(20.min(((next_ds * 24) / 100).max(6)));
        prob.safe_fuel_line =
            fuel_limit.min(((future_sum * 55) / 100).max(prob.danger_fuel_line + 10));
    }

    let warm1_opt = if !warm1_offsets.is_null() && !warm1_spots.is_null() {
        let wo = std::slice::from_raw_parts(warm1_offsets, na + 1);
        let ws = std::slice::from_raw_parts(warm1_spots, wo[na].max(0) as usize);
        Some((wo, ws))
    } else {
        None
    };
    let warm2_opt = if !warm2_offsets.is_null() && !warm2_spots.is_null() {
        let wo = std::slice::from_raw_parts(warm2_offsets, na + 1);
        let ws = std::slice::from_raw_parts(warm2_spots, wo[na].max(0) as usize);
        Some((wo, ws))
    } else {
        None
    };

    let t_start = Instant::now();
    let hw = thread::available_parallelism().map(|p| p.get()).unwrap_or(4);
    let mut threads = if num_threads > 0 { num_threads as usize } else { hw.min(16) };
    if time_budget_ms < 15.0 {
        threads = threads.min(4);
    }
    let apsp_threads = if num_threads == 1 { 1 } else { threads.max(hw).min(8) };
    prob.precompute_apsp(apsp_threads);

    let pre_ms = t_start.elapsed().as_secs_f64() * 1000.0;
    let rem_ms = (time_budget_ms - pre_ms).max(1.0);
    let (best_plan, best_metrics, _best_st, total_iters) =
        solve_day_core(&prob, warm1_opt, warm2_opt, rem_ms, seed, threads);

    if !best_metrics.valid || best_plan.total_len > max_actions as usize {
        write_safe_wait();
        return 0;
    }

    let mut final_check = SimEvalOut::default();
    let mut final_rs_cell: Box<[u16; MAX_CELLS]> = vec![0u16; MAX_CELLS]
        .into_boxed_slice()
        .try_into()
        .unwrap();
    let mut final_tr: Box<[u16; MAX_CELLS]> = vec![0u16; MAX_CELLS]
        .into_boxed_slice()
        .try_into()
        .unwrap();
    let mut final_tc = 0usize;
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
        &best_plan.offsets,
        &best_plan.kinds,
        &best_plan.vals,
        &mut final_rs_cell,
        &mut final_tr,
        &mut final_tc,
        &mut final_check,
    );
    if final_check.valid == 0 {
        write_safe_wait();
        return 0;
    }

    std::slice::from_raw_parts_mut(out_act_offsets, na + 1)
        .copy_from_slice(&best_plan.offsets[..=na]);
    std::slice::from_raw_parts_mut(out_act_kind, best_plan.total_len)
        .copy_from_slice(&best_plan.kinds[..best_plan.total_len]);
    std::slice::from_raw_parts_mut(out_act_val, best_plan.total_len)
        .copy_from_slice(&best_plan.vals[..best_plan.total_len]);
    let s_out = std::slice::from_raw_parts_mut(out_score, 5);
    s_out[0] = best_metrics.new_match_chains;
    s_out[1] = best_metrics.daily_chains;
    s_out[2] = best_metrics.udons;
    s_out[3] = best_metrics.park_bonus;
    s_out[4] = best_metrics.end_fuel_sum;
    *out_iterations = total_iters;
    0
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
    let total_days = cfg.day_steps.len().max(1) as i32;
    let day_idx = (current_day_1idx - 1).clamp(0, total_days - 1) as usize;
    let ds = cfg.day_steps.get(day_idx).copied().unwrap_or(0);
    let emergency_wait = crate::wire::make_emergency_wait_plan(cfg.num_agents, ds);

    if ds <= 0 || cfg.num_agents == 0 {
        let g = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, road_state));
        let tr = crate::sim::simulate_day_trace(
            &g,
            ds.max(0),
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_agents,
            &cfg.cell_spot,
            &cfg.spot_chain,
            spot_stocks,
            agent_types,
            agent_cells,
            agent_fuels,
            None,
            &emergency_wait,
            true,
        );
        let sc = crate::polish::score_config_plan(
            cfg,
            prev_road_stays,
            match_collected_chains,
            agent_types,
            current_day_1idx,
            &tr,
        );
        return DaySolveSummary {
            plan: emergency_wait,
            new_match_chains: tr.daily_chain_mask.popcount_andnot(match_collected_chains),
            daily_chains: tr.daily_chains,
            udons: tr.udons,
            iterations: 0,
            canonical_score: sc,
        };
    }

    // 1. Sub-2ms Tactical Seeds (Blitz + Balanced)
    let seed_blitz = crate::seeder::seed_day_fast(
        cfg,
        road_state,
        spot_stocks,
        match_collected_chains,
        agent_types,
        agent_cells,
        agent_fuels,
        current_day_1idx,
        crate::seeder::TacticalStyle::Blitz,
    );
    let seed_bal = crate::seeder::seed_day_fast(
        cfg,
        road_state,
        spot_stocks,
        match_collected_chains,
        agent_types,
        agent_cells,
        agent_fuels,
        current_day_1idx,
        crate::seeder::TacticalStyle::Balanced,
    );
    let warm1 = pack_warm_tours(cfg.num_agents, &seed_blitz.spot_tours);
    let warm2 = pack_warm_tours(cfg.num_agents, &seed_bal.spot_tours);

    // 2. Build 3-Tensor DayRepresentation + GPU/AVX2 Crowd MC + Single-Pass APSP
    let hw = thread::available_parallelism().map(|p| p.get()).unwrap_or(4);
    let mut threads = if num_threads > 0 {
        num_threads
    } else {
        hw.min(16)
    };
    if time_budget_ms < 15.0 {
        threads = threads.min(4);
    }
    let apsp_threads = threads.min(8);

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

    let use_repr =
        time_budget_ms >= 45.0 || opts.commander.is_some() || opts.crowd_hist.is_some();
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
        if opts.enable_gpu_mc && cfg.players >= 6 && time_budget_ms >= 80.0 {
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
                    let r_pen = (repr.crowd.marginal_road_risk[c] / 25).min(9_500);
                    prob.road_pen[c] = prob.road_pen[c].max(r_pen);
                }
            }
            prob.eve_of_bottleneck |= repr.crowd.eve_of_bottleneck_true;
            prob.fragile_roads |= repr.crowd.fragile_roads_true;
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

    prob.precompute_apsp(apsp_threads);

    // 2b. Non-blocking PC 2 Day Broadcast
    if let (Some(cmd), Some(repr)) = (opts.commander, repr_opt.as_deref()) {
        let archetypes = build_endgame_archetypes(cfg, &prob, repr);
        cmd.broadcast_day(
            opts.match_epoch,
            current_day_1idx,
            (time_budget_ms * 0.82).max(20.0) as u32,
            road_state,
            spot_stocks,
            match_collected_chains,
            agent_cells,
            agent_fuels,
            &repr.crowd.scenarios,
            &archetypes,
        );
    }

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

    let post_reserve_ms = (time_budget_ms * 0.045).clamp(10.0, 55.0);
    let stitch_reserve_ms = if prob.num_patrols > 0 && time_budget_ms >= 50.0 {
        (time_budget_ms * 0.014).clamp(8.0, 26.0)
    } else {
        0.0
    };
    let elapsed_pre = t_start.elapsed().as_secs_f64() * 1000.0;
    let rem_pre_polish =
        (time_budget_ms - post_reserve_ms - stitch_reserve_ms - elapsed_pre).max(2.0);
    let beam_ms = if prob.num_patrols > 0 && rem_pre_polish >= 60.0 {
        (rem_pre_polish * 0.05).clamp(8.0, 45.0)
    } else {
        0.0
    };
    let sa_budget_ms = (rem_pre_polish - beam_ms).max(2.0);
    let need_deep_rescue = prob.day_steps <= 75
        && (prob.players > 1
            || prob.fuel_limit < 90
            || (prob.jam_th * (prob.players.max(1) as f64)) <= 4.5);
    let w1_frac = if need_deep_rescue { 0.74 } else { 0.90 };
    let w1_ms = (sa_budget_ms * w1_frac).max(2.0);

    let es_opt = if opts.enable_early_stop && active_chain_ceiling > 0 {
        Some(active_chain_ceiling)
    } else {
        None
    };

    // 3. Primary Wave 1 Island ALNS/SA (harvesting ALL SA islands into RoutePool)
    let (w1_plan, w1_metrics, w1_st, mut total_iters, w1_islands, w1_early_stopped) =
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

    let mut raw_plans: Vec<FlatPlan> = Vec::with_capacity(10);
    raw_plans.push(seed_blitz.plan);
    raw_plans.push(seed_bal.plan);
    if w1_metrics.valid {
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &w1_plan, crate::pool::SOURCE_ALNS);
        }
        raw_plans.push(w1_plan.clone());
    }
    if repr_opt.is_some() {
        for ip in &w1_islands {
            pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), ip, crate::pool::SOURCE_ALNS);
        }
    }

    // 3b. Local Chokudai Beam Column Generation over MacroParetoGraph
    if beam_ms >= 8.0 && prob.num_patrols > 0 {
        if let Some(ref repr) = repr_opt {
            let eff_beam_ms = if w1_early_stopped {
                beam_ms.min(20.0)
            } else {
                beam_ms
            };
            let beam_cols = crate::beam::ChokudaiBeamEngine::search_patrol_columns(
                &prob,
                repr,
                &crate::beam::BeamConfig {
                    max_width: if eff_beam_ms >= 25.0 { 32 } else { 20 },
                    max_depth: 12,
                    time_budget_ms: eff_beam_ms,
                    seed: seed ^ 0xB3A4_2026,
                    source_tag: crate::pool::SOURCE_BEAM_LOCAL,
                },
            );
            for col in beam_cols {
                pool.insert(col);
            }
        }
    }

    // 4. Wave 2: Chain Rescue (when below ceiling) OR Exploitation Refinement (when not early-stopped)
    let rem_before_post = (time_budget_ms - post_reserve_ms - stitch_reserve_ms)
        - t_start.elapsed().as_secs_f64() * 1000.0;

    if w1_metrics.daily_chains < active_chain_ceiling && rem_before_post >= 35.0 {
        let mut rescue_mask = *match_collected_chains;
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
                &w1_plan,
                false,
            );
            rescue_mask = tr_w1.daily_chain_mask;
            for k in 0..4 {
                rescue_mask.w[k] &= match_collected_chains.w[k];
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

        let w2_ms = ((time_budget_ms - post_reserve_ms - stitch_reserve_ms)
            - t_start.elapsed().as_secs_f64() * 1000.0)
            .max(5.0);
        if w2_ms >= 10.0 {
            let (w2_plan, w2_metrics, _w2_st, w2_iters, w2_islands, _) = solve_day_core_ext(
                &prob,
                Some((&warm_eco.0, &warm_eco.1)),
                Some((&warm_blitz_r.0, &warm_blitz_r.1)),
                None,
                1.0,
                w2_ms,
                seed ^ 0x5DEECE66Du64,
                threads,
                es_opt,
            );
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
            if repr_opt.is_some() {
                for ip in &w2_islands {
                    pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), ip, crate::pool::SOURCE_ALNS);
                }
            }
        }
    } else if !w1_early_stopped && w1_metrics.valid && rem_before_post >= 45.0 {
        let w1_tours = pack_state_tours(cfg.num_agents, &w1_st);
        let w2_ms = ((time_budget_ms - post_reserve_ms - stitch_reserve_ms)
            - t_start.elapsed().as_secs_f64() * 1000.0)
            .max(5.0);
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
                None,
            );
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
            if repr_opt.is_some() {
                for ip in &w2_islands {
                    pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), ip, crate::pool::SOURCE_ALNS);
                }
            }
        }
    }

    // 4b. Remote PC 2 Drain + AVX2 ExactSetPackingStitcher
    let mut oracle_scores: Vec<(u16, i64)> = Vec::new();
    if let Some(cmd) = opts.commander {
        cmd.drain_day_results(opts.match_epoch, current_day_1idx, &mut pool, &mut oracle_scores);
    }
    if prob.num_patrols > 0
        && pool.total_columns() > 0
        && (time_budget_ms >= 50.0 || opts.commander.is_some())
    {
        let rem_for_stitch =
            (time_budget_ms - post_reserve_ms * 0.5) - t_start.elapsed().as_secs_f64() * 1000.0;
        let stitch_ms = if w1_early_stopped {
            stitch_reserve_ms.clamp(8.0, 20.0)
        } else {
            stitch_reserve_ms
                .min(rem_for_stitch.max(8.0))
                .clamp(8.0, 28.0)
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
            raw_plans.push(stitched.plan);
        }
    }

    // 5. Closed-Loop Post-Polish + Stage 2 Free-Fuel Boost
    let mut rem_polish_ms = (time_budget_ms - t_start.elapsed().as_secs_f64() * 1000.0)
        .max(post_reserve_ms.min(8.0));
    if w1_early_stopped {
        rem_polish_ms = rem_polish_ms.min(post_reserve_ms.max(40.0));
    }
    let polished = crate::polish::polish_and_boost_day(
        &prob,
        &raw_plans,
        rem_polish_ms,
        seed ^ 0x9E37_79B9_7F4A_7C15u64,
    );

    // 6. Strict validation & canonical ranking across all candidates + emergency wait fallback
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

    for cand in std::iter::once(&polished).chain(raw_plans.iter()) {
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
                best_trace = tr;
                best_plan = cand.clone();
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let mock_s = std::fs::read_to_string(root.join(".bench/vn/mock_contest_maps.json")).unwrap();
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
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let mock_s = std::fs::read_to_string(root.join(".bench/vn/mock_contest_maps.json")).unwrap();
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
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let prac_s = std::fs::read_to_string(root.join(".bench/vn/practice_maps.json")).unwrap();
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
        assert!(
            elapsed_ms < 1100.0,
            "Adaptive Early-Stop must save response time on ceiling hit (took {:.1}ms / 1500ms)",
            elapsed_ms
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
            260.0,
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
        assert_eq!(tr.daily_chains, cfg.num_chains as i32);
    }
}
