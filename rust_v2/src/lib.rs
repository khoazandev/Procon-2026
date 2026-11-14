#![allow(non_snake_case, dead_code, clippy::too_many_arguments)]

use std::cmp::Ordering;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering as AtomicOrd};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

const INF_DIST: i32 = 1_000_000_000;
const MAX_CELLS: usize = 1024;
const MAX_AGENTS: usize = 8;
const MAX_SPOTS: usize = 256;
const MAX_CHAINS: usize = 256;
const MAX_ACT_PER_AGENT: usize = 512;
const MAX_FRONT: usize = 24;

const EVEN_DX: [i32; 6] = [0, 1, 1, 1, 0, -1];
const EVEN_DY: [i32; 6] = [-1, -1, 0, 1, 1, 0];
const ODD_DX: [i32; 6] = [-1, 0, 1, 0, -1, -1];
const ODD_DY: [i32; 6] = [-1, -1, 0, 1, 1, 0];

struct GridInfo {
    w: i32,
    h: i32,
    n: usize,
    neigh: [[i32; 6]; MAX_CELLS],
    step_cost: [u8; MAX_CELLS],
    fuel_cost: [u8; MAX_CELLS],
    is_pond: [u8; MAX_CELLS],
    is_road: [u8; MAX_CELLS],
}

impl GridInfo {
    fn new(w: i32, h: i32, terrain: &[i32], road_state: &[i32]) -> Self {
        let n = (w * h) as usize;
        let mut g = Self {
            w,
            h,
            n,
            neigh: [[-1; 6]; MAX_CELLS],
            step_cost: [0; MAX_CELLS],
            fuel_cost: [0; MAX_CELLS],
            is_pond: [0; MAX_CELLS],
            is_road: [0; MAX_CELLS],
        };
        for y in 0..h {
            let (dx, dy) = if (y & 1) != 0 { (&ODD_DX, &ODD_DY) } else { (&EVEN_DX, &EVEN_DY) };
            for x in 0..w {
                let id = (y * w + x) as usize;
                let t = terrain[id];
                let rs = road_state[id];
                g.is_pond[id] = if t == 2 { 1 } else { 0 };
                g.is_road[id] = if t == 3 { 1 } else { 0 };
                match t {
                    0 => {
                        g.step_cost[id] = 2;
                        g.fuel_cost[id] = 1;
                    }
                    1 => {
                        g.step_cost[id] = 3;
                        g.fuel_cost[id] = 2;
                    }
                    3 => {
                        g.fuel_cost[id] = 2;
                        g.step_cost[id] = match rs {
                            0 => 1,
                            1 => 2,
                            _ => 4,
                        };
                    }
                    _ => {
                        g.step_cost[id] = 0;
                        g.fuel_cost[id] = 0;
                    }
                }
                for d in 0..6 {
                    let nx = x + dx[d];
                    let ny = y + dy[d];
                    if nx >= 0 && nx < w && ny >= 0 && ny < h {
                        let nid = (ny * w + nx) as usize;
                        g.neigh[id][d] = if terrain[nid] == 2 { -1 } else { nid as i32 };
                    } else {
                        g.neigh[id][d] = -1;
                    }
                }
            }
        }
        g
    }
}

#[derive(Clone, Copy, Default)]
struct BitMask256 {
    w: [u64; 4],
}

impl BitMask256 {
    #[inline(always)]
    fn clear(&mut self) {
        self.w = [0; 4];
    }
    #[inline(always)]
    fn set(&mut self, idx: i32) {
        if idx >= 0 && idx < 256 {
            let u = idx as usize;
            self.w[u >> 6] |= 1u64 << (u & 63);
        }
    }
    #[inline(always)]
    fn get(&self, idx: i32) -> bool {
        if idx < 0 || idx >= 256 {
            return false;
        }
        let u = idx as usize;
        ((self.w[u >> 6] >> (u & 63)) & 1u64) != 0
    }
    #[inline(always)]
    fn popcount(&self) -> i32 {
        (self.w[0].count_ones()
            + self.w[1].count_ones()
            + self.w[2].count_ones()
            + self.w[3].count_ones()) as i32
    }
    #[inline(always)]
    fn popcount_andnot(&self, ex: &BitMask256) -> i32 {
        ((self.w[0] & !ex.w[0]).count_ones()
            + (self.w[1] & !ex.w[1]).count_ones()
            + (self.w[2] & !ex.w[2]).count_ones()
            + (self.w[3] & !ex.w[3]).count_ones()) as i32
    }
}

struct SplitMix64 {
    x: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self {
            x: if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed },
        }
    }
    #[inline(always)]
    fn next_u64(&mut self) -> u64 {
        self.x = self.x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[inline(always)]
    fn rand_int(&mut self, n: usize) -> usize {
        (self.next_u64() % (n as u64)) as usize
    }
    #[inline(always)]
    fn rand_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / 9_007_199_254_740_992.0)
    }
}

#[derive(Clone, Copy)]
struct HeapItem {
    dist: u64,
    node: usize,
}

fn compute_sssp_mode(
    g: &GridInfo,
    src: usize,
    mode_kind: i32,
    road_pen: &[u64; MAX_CELLS],
    spot_bonus: &[u64; MAX_CELLS],
    out_steps: &mut [i32],
    out_fuel: &mut [i32],
    out_first_dir: &mut [i8],
) {
    let n = g.n;
    let mut dist_k = [u64::MAX; MAX_CELLS];
    for i in 0..n {
        out_steps[i] = INF_DIST;
        out_fuel[i] = INF_DIST;
        out_first_dir[i] = -1;
    }
    if g.is_pond[src] != 0 {
        return;
    }
    dist_k[src] = 0;
    out_steps[src] = 0;
    out_fuel[src] = 0;

    let mut heap = [HeapItem { dist: 0, node: 0 }; MAX_CELLS * 6];
    heap[0] = HeapItem { dist: 0, node: src };
    let mut hsz: usize = 1;

    while hsz > 0 {
        let top = heap[0];
        hsz -= 1;
        if hsz > 0 {
            let last = heap[hsz];
            let mut idx = 0usize;
            loop {
                let l = (idx << 1) + 1;
                if l >= hsz {
                    break;
                }
                let r = l + 1;
                let sm = if r < hsz && heap[r].dist < heap[l].dist { r } else { l };
                if last.dist <= heap[sm].dist {
                    break;
                }
                heap[idx] = heap[sm];
                idx = sm;
            }
            heap[idx] = last;
        }

        let u = top.node;
        if top.dist > dist_k[u] {
            continue;
        }
        let sc = g.step_cost[u] as u64;
        let fc = g.fuel_cost[u] as u64;
        let ns = out_steps[u] + sc as i32;
        let nf = out_fuel[u] + fc as i32;

        for d in 0..6 {
            let v_i = g.neigh[u][d];
            if v_i < 0 {
                continue;
            }
            let v = v_i as usize;
            let rd_v = g.is_road[v] as u64;
            let pen_v = road_pen[v];
            let sb_v = spot_bonus[v];

            let ew = match mode_kind {
                // 0: Pure Fast patrol (strict min-steps + tiny jam tie-breaker so tight days never lose reachability)
                0 => (sc * 10_000 + fc * 25 + rd_v * 8 + pen_v.min(3_200) / 4).saturating_sub(sb_v).max(1),
                // 1: Pure Min-Fuel patrol
                1 => (fc * 1_000_000 + sc * 10_000 + rd_v * 8 + pen_v.min(3_200) / 4).saturating_sub(sb_v).max(1),
                // 2: Tanker (0 fuel, prefers PLAIN 2s over CONGESTED ROAD 2s without sacrificing min-step reachability)
                2 => (sc * 10_000 + rd_v * 250 + pen_v.min(3_000)).max(1),
                // 3: Balanced / Jam-Avoiding patrol (uses SMOOTH ROAD, detours around about-to-jam roads)
                3 => (sc * 10_000 + fc * 3_500 + rd_v * 12 + pen_v).saturating_sub(sb_v).max(1),
                // 4: Off-road / Semi-Eco patrol (prefers PLAIN 2s/1f over SMOOTH ROAD 1s/2f)
                _ => (sc * 10_000 + fc * 11_500 + rd_v * 600 + pen_v * 2).saturating_sub(sb_v).max(1),
            };
            let nd = top.dist + ew;
            if nd < dist_k[v]
                || (nd == dist_k[v] && (ns < out_steps[v] || (ns == out_steps[v] && nf < out_fuel[v])))
            {
                dist_k[v] = nd;
                out_steps[v] = ns;
                out_fuel[v] = nf;
                out_first_dir[v] = if u == src { d as i8 } else { out_first_dir[u] };
                let mut idx = hsz;
                hsz += 1;
                while idx > 0 {
                    let p = (idx - 1) >> 1;
                    if heap[p].dist <= nd {
                        break;
                    }
                    heap[idx] = heap[p];
                    idx = p;
                }
                heap[idx] = HeapItem { dist: nd, node: v };
            }
        }
    }
}

struct SimEvalOut {
    valid: i32,
    error_code: i32,
    udons: i32,
    daily_chains: i32,
    new_match_chains: i32,
    road_stays: i32,
    daily_chain_mask: BitMask256,
    cells: [i32; MAX_AGENTS],
    fuels: [i32; MAX_AGENTS],
}

impl Default for SimEvalOut {
    fn default() -> Self {
        Self {
            valid: 1,
            error_code: 0,
            udons: 0,
            daily_chains: 0,
            new_match_chains: 0,
            road_stays: 0,
            daily_chain_mask: BitMask256::default(),
            cells: [0; MAX_AGENTS],
            fuels: [0; MAX_AGENTS],
        }
    }
}

fn simulate_internal_fast(
    g: &GridInfo,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: usize,
    num_agents: usize,
    strict: bool,
    cell_spot: &[i32],
    spot_chain: &[i32],
    spot_stock_in: &[i32],
    match_chain_mask: &BitMask256,
    agent_type: &[i32],
    agent_cell_in: &[i32],
    agent_fuel_in: &[i32],
    agent_daily_coll_in: &[BitMask256],
    act_offsets: &[i32],
    act_kind: &[i32],
    act_val: &[i32],
    road_stays_cell: &mut [u16; MAX_CELLS],
    touched_roads: &mut [u16; MAX_CELLS],
    touched_road_cnt: &mut usize,
    out: &mut SimEvalOut,
) {
    for i in 0..*touched_road_cnt {
        road_stays_cell[touched_roads[i] as usize] = 0;
    }
    *touched_road_cnt = 0;

    let mut cell = [0i32; MAX_AGENTS];
    let mut fuel = [0i32; MAX_AGENTS];
    let mut free_at = [0i32; MAX_AGENTS];
    let mut act_idx = [0usize; MAX_AGENTS];
    let mut act_end = [0usize; MAX_AGENTS];
    let mut target = [-1i32; MAX_AGENTS];
    let mut pend_fuel = [0i32; MAX_AGENTS];
    let mut moving = [false; MAX_AGENTS];
    let mut agent_coll = [BitMask256::default(); MAX_AGENTS];
    let mut stock = [0i32; MAX_SPOTS];

    for a in 0..num_agents {
        cell[a] = agent_cell_in[a];
        fuel[a] = agent_fuel_in[a];
        act_idx[a] = act_offsets[a] as usize;
        act_end[a] = act_offsets[a + 1] as usize;
        agent_coll[a] = agent_daily_coll_in[a];
    }
    stock[..num_spots].copy_from_slice(&spot_stock_in[..num_spots]);

    let mut daily_chain_mask = BitMask256::default();
    out.valid = 1;
    out.error_code = 0;
    out.udons = 0;
    out.road_stays = 0;

    for t in 0..=day_steps {
        if t > 0 {
            for a in 0..num_agents {
                if moving[a] && free_at[a] == t {
                    moving[a] = false;
                    if agent_type[a] == 0 {
                        if fuel[a] < pend_fuel[a] {
                            if strict {
                                out.valid = 0;
                                out.error_code = 2;
                                return;
                            }
                            continue;
                        }
                        fuel[a] -= pend_fuel[a];
                    }
                    cell[a] = target[a];
                }
            }
            for a in 0..num_agents {
                if agent_type[a] != 0 {
                    continue;
                }
                let sp = cell_spot[cell[a] as usize];
                if sp >= 0 {
                    let spu = sp as usize;
                    if !agent_coll[a].get(sp) && stock[spu] > 0 {
                        stock[spu] -= 1;
                        agent_coll[a].set(sp);
                        out.udons += 1;
                        daily_chain_mask.set(spot_chain[spu]);
                    }
                }
            }
            for r in 0..num_agents {
                if agent_type[r] != 1 {
                    continue;
                }
                let rc = cell[r];
                for a in 0..num_agents {
                    if agent_type[a] == 0 && cell[a] == rc {
                        fuel[a] = fuel_limit;
                    }
                }
            }
            for a in 0..num_agents {
                let cu = cell[a] as usize;
                if g.is_road[cu] != 0 {
                    if road_stays_cell[cu] == 0 {
                        touched_roads[*touched_road_cnt] = cu as u16;
                        *touched_road_cnt += 1;
                    }
                    road_stays_cell[cu] = road_stays_cell[cu].saturating_add(1);
                    out.road_stays += 1;
                }
            }
        }
        if t == day_steps {
            break;
        }

        for a in 0..num_agents {
            if free_at[a] != t {
                continue;
            }
            if act_idx[a] >= act_end[a] {
                if strict {
                    out.valid = 0;
                    out.error_code = 5;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            let p = act_idx[a];
            act_idx[a] += 1;
            let kind = act_kind[p];
            let mut val = act_val[p];
            if kind == 1 {
                if val <= 0 || t + val > day_steps {
                    if strict {
                        out.valid = 0;
                        out.error_code = 4;
                        return;
                    }
                    val = 1.max(val.min(day_steps - t));
                }
                free_at[a] = t + val;
                continue;
            }
            if kind != 0 {
                if strict {
                    out.valid = 0;
                    out.error_code = 6;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            if val < 0 || val >= 6 {
                if strict {
                    out.valid = 0;
                    out.error_code = 1;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            let cu = cell[a] as usize;
            if g.is_pond[cu] != 0 {
                if strict {
                    out.valid = 0;
                    out.error_code = 1;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            let nb = g.neigh[cu][val as usize];
            if nb < 0 {
                if strict {
                    out.valid = 0;
                    out.error_code = 1;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            let sc = g.step_cost[cu] as i32;
            let fc = if agent_type[a] == 1 { 0 } else { g.fuel_cost[cu] as i32 };
            if t + sc > day_steps {
                if strict {
                    out.valid = 0;
                    out.error_code = 3;
                    return;
                }
                free_at[a] = day_steps;
                continue;
            }
            moving[a] = true;
            target[a] = nb;
            pend_fuel[a] = fc;
            free_at[a] = t + sc;
        }
    }
    if strict {
        for a in 0..num_agents {
            if act_idx[a] < act_end[a] {
                out.valid = 0;
                out.error_code = 3;
                return;
            }
        }
    }

    out.cells[..num_agents].copy_from_slice(&cell[..num_agents]);
    out.fuels[..num_agents].copy_from_slice(&fuel[..num_agents]);
    out.daily_chain_mask = daily_chain_mask;
    out.daily_chains = daily_chain_mask.popcount();
    out.new_match_chains = daily_chain_mask.popcount_andnot(match_chain_mask);
}

struct SolverProblem {
    grid: GridInfo,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: usize,
    num_chains: usize,
    num_agents: usize,
    current_day: i32,
    total_days: i32,
    is_last_day: bool,
    next_day_steps: i32,
    eve_of_bottleneck: bool,
    fragile_roads: bool,

    prev_road_stays: [i32; MAX_CELLS],
    busy_th: f64,
    jam_th: f64,
    players: i32,
    road_pen: [u64; MAX_CELLS],
    spot_bonus: [u64; MAX_CELLS],

    cell_spot: [i32; MAX_CELLS],
    spot_cell: [i32; MAX_SPOTS],
    spot_chain: [i32; MAX_SPOTS],
    spot_stock: [i32; MAX_SPOTS],
    match_chain_mask: BitMask256,

    agent_type: [i32; MAX_AGENTS],
    agent_cell: [i32; MAX_AGENTS],
    agent_fuel: [i32; MAX_AGENTS],
    agent_daily_coll: [BitMask256; MAX_AGENTS],

    patrol_ids: [usize; MAX_AGENTS],
    num_patrols: usize,
    tanker_ids: [usize; MAX_AGENTS],
    num_tankers: usize,

    starve_fuel_line: i32,
    danger_fuel_line: i32,
    safe_fuel_line: i32,
    tanker_hub_cell: i32,
    relay_cells: [i32; 16],
    relay_cnt: usize,

    apsp_steps: Vec<i32>,
    apsp_fuel: Vec<i32>,
    apsp_dir: Vec<i8>,
    tk_steps: Vec<i32>,
    tk_dir: Vec<i8>,
    nearest_spots: Vec<u16>,
}

impl SolverProblem {
    #[inline(always)]
    fn p_steps(&self, m: usize, u: i32, v: i32) -> i32 {
        let n = self.grid.n;
        self.apsp_steps[((u as usize) * 4 + m) * n + v as usize]
    }
    #[inline(always)]
    fn p_fuel(&self, m: usize, u: i32, v: i32) -> i32 {
        let n = self.grid.n;
        self.apsp_fuel[((u as usize) * 4 + m) * n + v as usize]
    }
    #[inline(always)]
    fn p_dir(&self, m: usize, u: i32, v: i32) -> i8 {
        let n = self.grid.n;
        self.apsp_dir[((u as usize) * 4 + m) * n + v as usize]
    }
    #[inline(always)]
    fn t_steps(&self, u: i32, v: i32) -> i32 {
        let n = self.grid.n;
        self.tk_steps[(u as usize) * n + v as usize]
    }
    #[inline(always)]
    fn t_dir(&self, u: i32, v: i32) -> i8 {
        let n = self.grid.n;
        self.tk_dir[(u as usize) * n + v as usize]
    }
    #[inline(always)]
    fn near_spot(&self, cell_u: i32, rank: usize) -> usize {
        self.nearest_spots[(cell_u as usize) * self.num_spots + rank] as usize
    }

    fn precompute_apsp(&mut self, n_threads: usize) {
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
            for c in 0..n {
                if self.grid.is_road[c] != 0 {
                    let sc_c = self.grid.step_cost[c] as i32;
                    let prev_c = if self.current_day >= 2 { self.prev_road_stays[c] } else { 0 };
                    let proj_flow = (prev_c + sc_c) as f64 / eff_players;
                    if proj_flow >= self.jam_th {
                        let base_pen = if self.fragile_roads {
                            if sc_c >= 2 { 10_500.0 } else { 7_200.0 }
                        } else if sc_c >= 2 {
                            7_500.0
                        } else {
                            4_500.0
                        };
                        self.road_pen[c] = (base_pen * urgency).round() as u64;
                    } else if proj_flow >= self.busy_th {
                        let base_busy = if self.fragile_roads { 2_800.0 } else { 1_400.0 };
                        self.road_pen[c] = (base_busy * urgency).round() as u64;
                    }
                }
            }
        }
        for s in 0..self.num_spots {
            if self.spot_stock[s] > 0 {
                let sc = self.spot_cell[s] as usize;
                if sc < n {
                    self.spot_bonus[sc] = 140;
                }
            }
        }

        self.apsp_steps = vec![INF_DIST; 4 * nn];
        self.apsp_fuel = vec![INF_DIST; 4 * nn];
        self.apsp_dir = vec![-1; 4 * nn];
        self.tk_steps = vec![INF_DIST; nn];
        self.tk_dir = vec![-1; nn];

        let mode_map = [0, 1, 3, 4];
        let zero_sb = [0u64; MAX_CELLS];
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
                        let z_sb = [0u64; MAX_CELLS];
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
                                &z_sb,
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
                order_buf[..ns].sort_unstable_by_key(|&si| self.p_steps(0, c as i32, self.spot_cell[si as usize]));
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
struct CandidateState {
    len: [u8; MAX_AGENTS],
    route: [[i16; MAX_SPOTS]; MAX_AGENTS],
    mid_refuel: [[i16; 2]; MAX_AGENTS],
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
fn normalize_refuels(st: &mut CandidateState, aid: usize) {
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

#[derive(Clone)]
struct FlatPlan {
    offsets: [i32; MAX_AGENTS + 1],
    kinds: Vec<i32>,
    vals: Vec<i32>,
    total_len: usize,
}

impl Default for FlatPlan {
    fn default() -> Self {
        Self {
            offsets: [0; MAX_AGENTS + 1],
            kinds: vec![0; MAX_AGENTS * MAX_ACT_PER_AGENT],
            vals: vec![0; MAX_AGENTS * MAX_ACT_PER_AGENT],
            total_len: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct DecodedMetrics {
    objective: i64,
    new_match_chains: i32,
    daily_chains: i32,
    udons: i32,
    park_bonus: i32,
    end_fuel_sum: i32,
    valid: bool,
    reached_len: [u8; MAX_AGENTS],
    actual_refuel: [[i16; 2]; MAX_AGENTS],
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
fn canonicalize_state(st: &mut CandidateState, m: &DecodedMetrics, prob: &SolverProblem) {
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        st.len[aid] = m.reached_len[aid];
        st.mid_refuel[aid][0] = m.actual_refuel[aid][0];
        st.mid_refuel[aid][1] = m.actual_refuel[aid][1];
        normalize_refuels(st, aid);
    }
}

#[inline(always)]
fn approx_route_steps(prob: &SolverProblem, st: &CandidateState, aid: usize) -> i32 {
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
struct LegPoint {
    t: i16,
    fuel: i16,
    mode: i8,
    prev_idx: i8,
}

struct DecodeWorkspace {
    p_kind: [[i32; MAX_ACT_PER_AGENT]; MAX_AGENTS],
    p_val: [[i32; MAX_ACT_PER_AGENT]; MAX_AGENTS],
    tk_kind: [[i32; MAX_ACT_PER_AGENT]; MAX_AGENTS],
    tk_val: [[i32; MAX_ACT_PER_AGENT]; MAX_AGENTS],
    pareto_front: [[LegPoint; MAX_FRONT]; MAX_SPOTS + 1],
    pareto_fcount: [usize; MAX_SPOTS + 1],
    road_stays_cell: [u16; MAX_CELLS],
    touched_roads: [u16; MAX_CELLS],
    touched_road_cnt: usize,
}

impl DecodeWorkspace {
    fn new() -> Self {
        Self {
            p_kind: [[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            p_val: [[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            tk_kind: [[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            tk_val: [[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            pareto_front: [[LegPoint::default(); MAX_FRONT]; MAX_SPOTS + 1],
            pareto_fcount: [0; MAX_SPOTS + 1],
            road_stays_cell: [0; MAX_CELLS],
            touched_roads: [0; MAX_CELLS],
            touched_road_cnt: 0,
        }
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
fn record_spot_visit(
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

fn append_tanker_moves(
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

fn append_patrol_moves_tracked(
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

fn dfs_eod_sweep(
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

fn decode_and_score(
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
                        500,
                    );
                    if reached_tk == best_mc && ct_tk < best_meet_t && tk_cnt[ti] < 500 {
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
                                500,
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
                                500,
                                &mut rem_stock,
                                &mut agent_vis,
                                &mut cov_chains,
                            );
                        }
                    }
                    if ct < best_meet_t && best_meet_t <= prob.day_steps && p_cnt[aid] < 500 {
                        if p_cnt[aid] == 0 && ct == 0 {
                            record_spot_visit(prob, cur, aid, &mut rem_stock, &mut agent_vis, &mut cov_chains);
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
                    500,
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
            record_spot_visit(prob, p_cell[aid], aid, &mut rem_stock, &mut agent_vis, &mut cov_chains);
        }
    }

    // Stage 4: In-Loop EOD Tail Udon Scavenger + Overnight Spot Parking + Multi-Patrol Sequential EOD Sweep
    if prob.is_last_day {
        for _round in 0..3 {
            let mut any_ext = false;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let cur = p_cell[aid];
                let mut ct = p_t[aid];
                let mut cf = p_f[aid];
                let rem = prob.day_steps - ct;
                if rem < 1 || cf < 1 || p_cnt[aid] >= 490 {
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
                        500,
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

            if cur_is_unique_park && rem >= 3 && cf >= 3 && p_cnt[aid] < 485 {
                // Already on a unique-chain spot: check A->B (another unique chain/same chain) OR A->B->A out-and-back Udon scavenge!
                let mut cur_tk_reach = false;
                for ti in 0..prob.num_tankers {
                    if prob.t_steps(tk_cell[ti], cur) <= (prob.day_steps - tk_t[ti]) {
                        cur_tk_reach = true;
                        break;
                    }
                }
                // Option: (is_loop, s1, m1, m2, gain)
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
                    let preserves_unique = (ch1 == cur_ch) || (ch1_u < MAX_CHAINS && chain_park_cnt[ch1_u] == 0);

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
                                && ((cf - df) >= prob.danger_fuel_line || (df <= 4 && (cf - df) >= 10) || dst1_tk_reach)
                            {
                                let ch_b = if is_new_daily { 16_000_000i64 } else { 0 };
                                let f_pen = if dst1_tk_reach { df as i64 * 600 } else { df as i64 * 4_500 };
                                let g = ch_b + udon_scav_w - f_pen - (ds as i64) * 30;
                                if g > best_gain {
                                    best_gain = g;
                                    best_opt = Some((false, s1, mm, 0));
                                }
                            }
                        }
                    } else if !prob.eve_of_bottleneck && (!prob.fragile_roads || is_new_daily) && (!tight_horizon || is_new_daily || cur_tk_reach) && rem >= 4 {
                        // A -> B -> A out-and-back loop returning to `cur`!
                        let loop_modes: &[usize] = if prob.fragile_roads { &[3usize, 1usize] } else { &[0usize, 2usize, 1usize] };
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
                                && (((cf - df_tot) >= prob.danger_fuel_line && df_tot <= 8) || cur_tk_reach)
                            {
                                let ch_b = if is_new_daily { 16_000_000i64 } else { 0 };
                                let f_pen = if cur_tk_reach { df_tot as i64 * 700 } else { df_tot as i64 * 5_500 };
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
                        500,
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
                            500,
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
            } else if !cur_is_unique_park && rem >= 2 && cf >= 2 && p_cnt[aid] < 490 {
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
                    if prob.eve_of_bottleneck && prob.grid.is_road[dst as usize] != 0 && cov_chains.get(ch_i) {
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
                        && (prob.next_day_steps <= 75 || prob.grid.is_road[dst as usize] != 0 || !tanker_reachable)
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
                            && ((cf - df) >= prob.danger_fuel_line || (df <= 2 && (cf - df) >= 8) || tanker_reachable)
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
                            let f_pen = if tanker_reachable { df as i64 * 600 } else { df as i64 * 4_500 };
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
                        500,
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
                && p_cnt[aid] < 500
            {
                for d in 0..6 {
                    let nb = prob.grid.neigh[cur_after as usize][d];
                    if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                        let sc = prob.grid.step_cost[cur_after as usize] as i32;
                        let fc = prob.grid.fuel_cost[cur_after as usize] as i32;
                        if p_cnt[aid] == 0 && p_t[aid] == 0 && sc >= 2 {
                            record_spot_visit(prob, cur_after, aid, &mut rem_stock, &mut agent_vis, &mut cov_chains);
                        }
                        ws.p_kind[aid][p_cnt[aid]] = 0;
                        ws.p_val[aid][p_cnt[aid]] = d as i32;
                        p_cnt[aid] += 1;
                        p_t[aid] += sc;
                        p_f[aid] -= fc;
                        p_cell[aid] = nb;
                        record_spot_visit(prob, nb, aid, &mut rem_stock, &mut agent_vis, &mut cov_chains);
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
                    500,
                );
                tc = reached_tk;
                if tc == target_c {
                    let t_meet = 1.max(tt.max(stop_t));
                    if t_meet <= prob.day_steps {
                        if tt < t_meet && tk_cnt[ti] < 500 {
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
                    if rem_p <= 0 || p_cnt[aid] >= 490 {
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
                        500,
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
                        500,
                    );
                    p_cell[hw_aid] = rc_p;
                    p_t[hw_aid] = pt0;
                    p_f[hw_aid] = pf0;
                    tc = rc_tk;
                    if rc_p == hw_mc && rc_tk == hw_mc {
                        let t_meet = 1.max(pt0.max(tt));
                        if t_meet <= prob.day_steps {
                            if tt < t_meet && tk_cnt[ti] < 500 {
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
                && tk_cnt[ti] < 500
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
                while c_cur != prob.tanker_hub_cell && tk_cnt[ti] < 500 {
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
    let udon_w = if tight_horizon {
        22_000i64
    } else if prob.fragile_roads {
        if prob.next_day_steps <= 75 { 38_000i64 } else { 62_000i64 }
    } else {
        85_000i64
    };
    let mid_f_w = if tight_horizon { 4_200i64 } else { 1_800i64 };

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

    // Exact 2-day TrafficTracker self-congestion / self-jam evaluation over touched roads
    let eff_players = (prob.players.max(1)) as f64;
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

    let (jam_unit, busy_unit, road_stay_unit) = if prob.fragile_roads && prob.next_day_steps <= 75 {
        (62_000i64, 16_500i64, 360i64)
    } else if prob.fragile_roads {
        (68_000i64, 9_500i64, 240i64)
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
        if prob.num_tankers > 0 && (est_f[aid] < 6 || (with_refuels && est_f[aid] < prob.danger_fuel_line)) {
            st.mid_refuel[aid][0] = 0;
            ref_used[aid] = 1;
            est_f[aid] = prob.fuel_limit;
            let dt0 = prob.t_steps(prob.agent_cell[prob.tanker_ids[0]], prob.agent_cell[aid]);
            est_t[aid] = prob.day_steps.min(if dt0 >= INF_DIST { prob.day_steps } else { dt0 / 2 + 2 });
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

    // Phase 1: Regret-2 insertion over uncovered chains (prioritizing uncollected match chains)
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
                            let use_m = if prob.p_steps(rmode, sc, nxt_c) < INF_DIST { rmode } else { 0 };
                            ds += prob.p_steps(use_m, sc, nxt_c) - prob.p_steps(use_m, prev_c, nxt_c);
                            df += prob.p_fuel(use_m, sc, nxt_c) - prob.p_fuel(use_m, prev_c, nxt_c);
                        }
                        if est_t[aid] + ds > prob.day_steps {
                            continue;
                        }
                        if df > est_f[aid] && !(prob.num_tankers > 0 && with_refuels && ref_used[aid] < 2) {
                            continue;
                        }
                        if ds < best_p_d {
                            best_p_d = ds;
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
        } else {
            break;
        }
    }

    if !pack_extra_udons {
        return;
    }

    // Phase 2: Greedily pack extra stocked Udon spots by cheapest step-insertion delta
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
                if rem_stock[s] <= 0 || prob.agent_daily_coll[aid].get(s as i32) || has_spot(st, aid, s) {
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
    if tid == 2 {
        if let (Some(wo), Some(ws)) = (warm2_offsets, warm2_spots) {
            apply_warm_seed(prob, wo, ws, false, st);
        } else {
            let pack_u = !prob.fragile_roads && prob.day_steps >= 70 && prob.fuel_limit >= 85;
            init_regret2_candidate(prob, false, 0, pack_u, st);
        }
        return;
    }
    if tid == 3 {
        let rmode = if prob.fragile_roads { 3 } else { 0 };
        init_regret2_candidate(prob, true, rmode, false, st);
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
        if prob.num_tankers > 0 && (cur_f[aid] < 4 || ((tid & 1) == 1 && cur_f[aid] < prob.danger_fuel_line)) {
            st.mid_refuel[aid][ref_used[aid]] = 0;
            ref_used[aid] += 1;
            cur_f[aid] = prob.fuel_limit;
            let dt0 = prob.t_steps(prob.agent_cell[prob.tanker_ids[0]], cur_cell[aid]);
            cur_t[aid] = prob.day_steps.min(if dt0 >= INF_DIST { prob.day_steps } else { dt0 / 2 + 2 });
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

fn mutate_candidate(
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

    if op_type == 0 || (total_assigned == 0 && op_type != 7) {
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
            // Spatially guided nearest-spot candidate selection along `aid`'s trajectory!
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
        if prob.agent_daily_coll[aid_a].get(sb as i32) || prob.agent_daily_coll[aid_b].get(sa as i32) {
            return false;
        }
        // Reinsert swapped spots at cheapest slot rather than blind index swap when beneficial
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
                let prev_c = if pos == 0 { prob.agent_cell[aid_a] } else { prob.spot_cell[dst.route[aid_a][pos - 1] as usize] };
                let mut d = prob.p_steps(0, prev_c, sc_b);
                if pos < rla {
                    let nxt_c = prob.spot_cell[dst.route[aid_a][pos] as usize];
                    d += prob.p_steps(0, sc_b, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if d < bda { bda = d; bpa = pos; }
            }
            for i in (bpa + 1..=rla).rev() { dst.route[aid_a][i] = dst.route[aid_a][i - 1]; }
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
                let prev_c = if pos == 0 { prob.agent_cell[aid_b] } else { prob.spot_cell[dst.route[aid_b][pos - 1] as usize] };
                let mut d = prob.p_steps(0, prev_c, sc_a);
                if pos < rlb {
                    let nxt_c = prob.spot_cell[dst.route[aid_b][pos] as usize];
                    d += prob.p_steps(0, sc_a, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if d < bdb { bdb = d; bpb = pos; }
            }
            for i in (bpb + 1..=rlb).rev() { dst.route[aid_b][i] = dst.route[aid_b][i - 1]; }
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
                    d = d.min(prob.p_steps(0, prob.spot_cell[dst.route[aid][i] as usize], prob.spot_cell[new_s]));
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
        let mut aid_b = prob.patrol_ids[(rng.rand_int(prob.num_patrols - 1) + 1) % prob.num_patrols];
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

        if dst.mid_refuel[aid][0] >= 0 && (dst.len[aid] as usize) < MAX_SPOTS - 1 && rng.rand_f64() < 0.55 {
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

// ======================= EXTERN C ABI EXPORTS =======================

#[no_mangle]
pub extern "C" fn hx_version() -> i32 {
    2
}

#[no_mangle]
pub unsafe extern "C" fn hx_simulate_day(
    width: i32,
    height: i32,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: i32,
    num_agents: i32,
    strict: i32,
    terrain: *const i32,
    road_state: *const i32,
    cell_spot: *const i32,
    spot_chain: *const i32,
    spot_stock_in: *const i32,
    agent_type: *const i32,
    agent_cell_in: *const i32,
    agent_fuel_in: *const i32,
    agent_daily_coll_in: *const u8,
    act_offsets: *const i32,
    act_kind: *const i32,
    act_val: *const i32,
    out_valid: *mut i32,
    out_error_code: *mut i32,
    out_cells: *mut i32,
    out_fuels: *mut i32,
    out_udons: *mut i32,
    out_daily_chains: *mut i32,
    out_collected_spots: *mut u8,
    out_spot_stock: *mut i32,
    out_stays: *mut i32,
) -> i32 {
    if width <= 0
        || height <= 0
        || (width * height) as usize > MAX_CELLS
        || num_agents <= 0
        || (num_agents as usize) > MAX_AGENTS
        || num_spots < 0
        || terrain.is_null()
        || road_state.is_null()
        || cell_spot.is_null()
        || agent_type.is_null()
        || agent_cell_in.is_null()
        || agent_fuel_in.is_null()
        || act_offsets.is_null()
        || out_valid.is_null()
        || out_error_code.is_null()
        || out_cells.is_null()
        || out_fuels.is_null()
        || out_udons.is_null()
        || out_daily_chains.is_null()
    {
        return -1;
    }
    if num_spots > 0 && (spot_chain.is_null() || spot_stock_in.is_null()) {
        return -1;
    }

    let n = (width * height) as usize;
    let na = num_agents as usize;
    let ns = num_spots as usize;
    let terrain_s = std::slice::from_raw_parts(terrain, n);
    let road_s = std::slice::from_raw_parts(road_state, n);
    let cspot_s = std::slice::from_raw_parts(cell_spot, n);
    let atype_s = std::slice::from_raw_parts(agent_type, na);
    let acell_s = std::slice::from_raw_parts(agent_cell_in, na);
    let afuel_s = std::slice::from_raw_parts(agent_fuel_in, na);
    let off_s = std::slice::from_raw_parts(act_offsets, na + 1);
    let total_acts = off_s[na].max(0) as usize;
    let kind_s = if total_acts > 0 && !act_kind.is_null() {
        std::slice::from_raw_parts(act_kind, total_acts)
    } else {
        &[]
    };
    let val_s = if total_acts > 0 && !act_val.is_null() {
        std::slice::from_raw_parts(act_val, total_acts)
    } else {
        &[]
    };

    let g = GridInfo::new(width, height, terrain_s, road_s);
    let mut cell = [0i32; MAX_AGENTS];
    let mut fuel = [0i32; MAX_AGENTS];
    let mut free_at = [0i32; MAX_AGENTS];
    let mut act_idx = [0usize; MAX_AGENTS];
    let mut act_end = [0usize; MAX_AGENTS];
    let mut target = [-1i32; MAX_AGENTS];
    let mut pend_fuel = [0i32; MAX_AGENTS];
    let mut moving = [false; MAX_AGENTS];
    for a in 0..na {
        cell[a] = acell_s[a];
        fuel[a] = afuel_s[a];
        act_idx[a] = off_s[a] as usize;
        act_end[a] = off_s[a + 1] as usize;
    }

    let mut agent_coll = vec![0u8; na * ns.max(1)];
    if !agent_daily_coll_in.is_null() && ns > 0 {
        let src = std::slice::from_raw_parts(agent_daily_coll_in, na * ns);
        agent_coll[..na * ns].copy_from_slice(src);
    }
    let schain_s = if ns > 0 { std::slice::from_raw_parts(spot_chain, ns) } else { &[] };
    let sstock_in = if ns > 0 { std::slice::from_raw_parts(spot_stock_in, ns) } else { &[] };
    let mut stock = sstock_in.to_vec();

    let max_chain = schain_s.iter().copied().max().unwrap_or(-1);
    let mut daily_chains = vec![0u8; (max_chain + 1).max(1) as usize];
    let mut coll_spots = vec![0u8; ns.max(1)];
    let stays_out = if !out_stays.is_null() {
        let s = std::slice::from_raw_parts_mut(out_stays, n);
        s.fill(0);
        Some(s)
    } else {
        None
    };
    let mut stays_local = [0i32; MAX_CELLS];

    *out_valid = 1;
    *out_error_code = 0;
    *out_udons = 0;
    *out_daily_chains = 0;
    let is_strict = strict != 0;

    for t in 0..=day_steps {
        if t > 0 {
            for a in 0..na {
                if moving[a] && free_at[a] == t {
                    moving[a] = false;
                    if atype_s[a] == 0 {
                        if fuel[a] < pend_fuel[a] {
                            if is_strict {
                                *out_valid = 0;
                                *out_error_code = 2;
                                return 0;
                            }
                            continue;
                        }
                        fuel[a] -= pend_fuel[a];
                    }
                    cell[a] = target[a];
                }
            }
            for a in 0..na {
                if atype_s[a] != 0 {
                    continue;
                }
                let sp = cspot_s[cell[a] as usize];
                if sp >= 0 && (sp as usize) < ns {
                    let spu = sp as usize;
                    let idx = a * ns + spu;
                    if agent_coll[idx] == 0 && stock[spu] > 0 {
                        stock[spu] -= 1;
                        agent_coll[idx] = 1;
                        coll_spots[spu] = 1;
                        *out_udons += 1;
                        if schain_s[spu] >= 0 {
                            daily_chains[schain_s[spu] as usize] = 1;
                        }
                    }
                }
            }
            for r in 0..na {
                if atype_s[r] != 1 {
                    continue;
                }
                let rc = cell[r];
                for a in 0..na {
                    if atype_s[a] == 0 && cell[a] == rc {
                        fuel[a] = fuel_limit;
                    }
                }
            }
            for a in 0..na {
                stays_local[cell[a] as usize] += 1;
            }
        }
        if t == day_steps {
            break;
        }

        for a in 0..na {
            if free_at[a] != t {
                continue;
            }
            if act_idx[a] >= act_end[a] {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 5;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            let p = act_idx[a];
            act_idx[a] += 1;
            let kind = kind_s[p];
            let mut val = val_s[p];
            if kind == 1 {
                if val <= 0 || t + val > day_steps {
                    if is_strict {
                        *out_valid = 0;
                        *out_error_code = 4;
                        return 0;
                    }
                    val = 1.max(val.min(day_steps - t));
                }
                free_at[a] = t + val;
                continue;
            }
            if kind != 0 {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 6;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            if val < 0 || val >= 6 {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 1;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            let cu = cell[a] as usize;
            if g.is_pond[cu] != 0 {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 1;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            let nb = g.neigh[cu][val as usize];
            if nb < 0 {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 1;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            let sc = g.step_cost[cu] as i32;
            let fc = if atype_s[a] == 1 { 0 } else { g.fuel_cost[cu] as i32 };
            if t + sc > day_steps {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 3;
                    return 0;
                }
                free_at[a] = day_steps;
                continue;
            }
            moving[a] = true;
            target[a] = nb;
            pend_fuel[a] = fc;
            free_at[a] = t + sc;
        }
    }
    if is_strict {
        for a in 0..na {
            if act_idx[a] < act_end[a] {
                *out_valid = 0;
                *out_error_code = 3;
                return 0;
            }
        }
    }

    std::slice::from_raw_parts_mut(out_cells, na).copy_from_slice(&cell[..na]);
    std::slice::from_raw_parts_mut(out_fuels, na).copy_from_slice(&fuel[..na]);
    *out_daily_chains = daily_chains.iter().map(|&b| b as i32).sum();
    if !out_collected_spots.is_null() && ns > 0 {
        std::slice::from_raw_parts_mut(out_collected_spots, ns).copy_from_slice(&coll_spots[..ns]);
    }
    if !out_spot_stock.is_null() && ns > 0 {
        std::slice::from_raw_parts_mut(out_spot_stock, ns).copy_from_slice(&stock[..ns]);
    }
    if let Some(st_out) = stays_out {
        st_out.copy_from_slice(&stays_local[..n]);
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn hx_compute_apsp(
    width: i32,
    height: i32,
    terrain: *const i32,
    road_state: *const i32,
    out_dist_steps: *mut i32,
    out_dist_fuel: *mut i32,
    out_first_dir: *mut i8,
) -> i32 {
    if width <= 0
        || height <= 0
        || (width * height) as usize > MAX_CELLS
        || terrain.is_null()
        || road_state.is_null()
        || out_dist_steps.is_null()
        || out_dist_fuel.is_null()
    {
        return -1;
    }
    let n = (width * height) as usize;
    let g = GridInfo::new(
        width,
        height,
        std::slice::from_raw_parts(terrain, n),
        std::slice::from_raw_parts(road_state, n),
    );
    let ds_slice = std::slice::from_raw_parts_mut(out_dist_steps, 3 * n * n);
    let df_slice = std::slice::from_raw_parts_mut(out_dist_fuel, 3 * n * n);
    let mut tmp_dir = vec![0i8; n];
    let mut dir_opt = if !out_first_dir.is_null() {
        Some(std::slice::from_raw_parts_mut(out_first_dir, 3 * n * n))
    } else {
        None
    };
    let z = [0u64; MAX_CELLS];

    for m in 0..3 {
        for s in 0..n {
            let off = (m * n + s) * n;
            let dslice = match dir_opt {
                Some(ref mut full) => &mut full[off..off + n],
                None => &mut tmp_dir[..],
            };
            compute_sssp_mode(
                &g,
                s,
                m as i32,
                &z,
                &z,
                &mut ds_slice[off..off + n],
                &mut df_slice[off..off + n],
                dslice,
            );
        }
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn hx_solve_day_v2(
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

    let mut prob = SolverProblem {
        grid: GridInfo::new(width, height, terrain_s, road_s),
        day_steps,
        fuel_limit,
        num_spots: ns,
        num_chains: nc,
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
    };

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
            prob.patrol_ids[prob.num_patrols] = a;
            prob.num_patrols += 1;
        } else {
            prob.tanker_ids[prob.num_tankers] = a;
            prob.num_tankers += 1;
        }
    }

    if !prob.is_last_day {
        prob.danger_fuel_line = fuel_limit.min(((next_ds * 45) / 100).max(6));
        prob.starve_fuel_line = prob.danger_fuel_line.min(20.min(((next_ds * 24) / 100).max(6)));
        prob.safe_fuel_line = fuel_limit.min(((future_sum * 55) / 100).max(prob.danger_fuel_line + 10));
    }

    let warm1_off_opt = if !warm1_offsets.is_null() {
        Some(std::slice::from_raw_parts(warm1_offsets, na + 1))
    } else {
        None
    };
    let warm1_spots_opt = match (warm1_off_opt, warm1_spots.is_null()) {
        (Some(wo), false) => Some(std::slice::from_raw_parts(warm1_spots, wo[na].max(0) as usize)),
        _ => None,
    };
    let warm2_off_opt = if !warm2_offsets.is_null() {
        Some(std::slice::from_raw_parts(warm2_offsets, na + 1))
    } else {
        None
    };
    let warm2_spots_opt = match (warm2_off_opt, warm2_spots.is_null()) {
        (Some(wo), false) => Some(std::slice::from_raw_parts(warm2_spots, wo[na].max(0) as usize)),
        _ => None,
    };

    let t_start = Instant::now();
    let hw = thread::available_parallelism().map(|p| p.get()).unwrap_or(4);
    let mut threads = if num_threads > 0 { num_threads as usize } else { hw.min(16) };
    if time_budget_ms < 15.0 {
        threads = threads.min(4);
    }
    let apsp_threads = if num_threads == 1 { 1 } else { threads.max(hw).min(8) };
    prob.precompute_apsp(apsp_threads);

    let t_after_pre = Instant::now();
    let pre_ms = t_after_pre.duration_since(t_start).as_secs_f64() * 1000.0;
    let rem_ms = (time_budget_ms - pre_ms).max(1.0);
    let deadline = t_after_pre + Duration::from_micros((rem_ms * 930.0) as u64);

    struct SharedBest {
        plan: FlatPlan,
        metrics: DecodedMetrics,
        state: CandidateState,
    }

    let global_best_obj = AtomicI64::new(i64::MIN / 2);
    let total_iters = AtomicU64::new(0);
    let shared_best = Mutex::new(SharedBest {
        plan: FlatPlan::default(),
        metrics: DecodedMetrics::default(),
        state: CandidateState::default(),
    });

    {
        let mut ws = Box::new(DecodeWorkspace::new());
        let empty_st = CandidateState::default();
        let mut tmp_p = FlatPlan::default();
        let mut tmp_m = DecodedMetrics::default();
        decode_and_score(&prob, &empty_st, &mut ws, &mut tmp_p, &mut tmp_m);
        if tmp_m.valid {
            global_best_obj.store(tmp_m.objective, AtomicOrd::Relaxed);
            let mut sb = shared_best.lock().unwrap();
            sb.plan = tmp_p;
            sb.metrics = tmp_m;
            sb.state = empty_st;
        }
    }

    thread::scope(|scope| {
        for tid in 0..threads {
            let prob_ref = &prob;
            let obj_ref = &global_best_obj;
            let best_ref = &shared_best;
            let iters_ref = &total_iters;
            scope.spawn(move || {
                let mut rng = SplitMix64::new(seed ^ ((tid as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
                let mut ws = Box::new(DecodeWorkspace::new());
                let mut cur_st = Box::new(CandidateState::default());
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

                let mut cur_plan = Box::new(FlatPlan::default());
                let mut cand_plan = Box::new(FlatPlan::default());
                let mut cur_m = DecodedMetrics::default();
                let mut cand_m = DecodedMetrics::default();

                decode_and_score(prob_ref, &cur_st, &mut ws, &mut cur_plan, &mut cur_m);
                if cur_m.valid {
                    canonicalize_state(&mut cur_st, &cur_m, prob_ref);
                }
                if cur_m.valid && cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                    let mut sb = best_ref.lock().unwrap();
                    if cur_m.objective > obj_ref.load(AtomicOrd::Relaxed) {
                        obj_ref.store(cur_m.objective, AtomicOrd::Relaxed);
                        sb.plan = (*cur_plan).clone();
                        sb.metrics = cur_m;
                        sb.state = (*cur_st).clone();
                    }
                }

                // Calibrated to v2 scale (daily_chain=16M) — protects warm chains while exploring refuels/swaps
                let t_start_temp = match tid % 4 {
                    0 => 4_500_000.0,
                    1 => 600_000.0,
                    2 => 160_000.0,
                    _ => 35_000.0,
                };
                let t_end_temp = 600.0f64;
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
                ];
                let mut local_iters = 0u64;
                let mut cand_st = Box::new(CandidateState::default());

                loop {
                    if (local_iters & 63) == 0 && Instant::now() >= deadline {
                        break;
                    }
                    local_iters += 1;

                    let elapsed_ms = t_after_pre.elapsed().as_secs_f64() * 1000.0;
                    let frac = (elapsed_ms / rem_ms).min(1.0);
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
                iters_ref.fetch_add(local_iters, AtomicOrd::Relaxed);
            });
        }
    });

    let sb = shared_best.into_inner().unwrap();
    if !sb.metrics.valid || sb.plan.total_len > max_actions as usize {
        write_safe_wait();
        return 0;
    }

    let mut final_check = SimEvalOut::default();
    let mut final_rs_cell = [0u16; MAX_CELLS];
    let mut final_tr = [0u16; MAX_CELLS];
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
        &sb.plan.offsets,
        &sb.plan.kinds,
        &sb.plan.vals,
        &mut final_rs_cell,
        &mut final_tr,
        &mut final_tc,
        &mut final_check,
    );
    if final_check.valid == 0 {
        write_safe_wait();
        return 0;
    }

    std::slice::from_raw_parts_mut(out_act_offsets, na + 1).copy_from_slice(&sb.plan.offsets[..=na]);
    std::slice::from_raw_parts_mut(out_act_kind, sb.plan.total_len)
        .copy_from_slice(&sb.plan.kinds[..sb.plan.total_len]);
    std::slice::from_raw_parts_mut(out_act_val, sb.plan.total_len)
        .copy_from_slice(&sb.plan.vals[..sb.plan.total_len]);
    let s_out = std::slice::from_raw_parts_mut(out_score, 5);
    s_out[0] = sb.metrics.new_match_chains;
    s_out[1] = sb.metrics.daily_chains;
    s_out[2] = sb.metrics.udons;
    s_out[3] = sb.metrics.park_bonus;
    s_out[4] = sb.metrics.end_fuel_sum;
    *out_iterations = total_iters.load(AtomicOrd::Relaxed);
    0
}

#[no_mangle]
pub unsafe extern "C" fn hx_solve_day(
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
    warm_order_offsets: *const i32,
    warm_order_spots: *const i32,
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
    hx_solve_day_v2(
        width,
        height,
        day_steps,
        fuel_limit,
        num_spots,
        num_chains,
        num_agents,
        current_day,
        total_days,
        terrain,
        road_state,
        cell_spot,
        spot_cell,
        spot_chain,
        spot_stock,
        match_chain_collected,
        agent_type,
        agent_cell,
        agent_fuel,
        agent_daily_coll,
        future_day_steps,
        warm_order_offsets,
        warm_order_spots,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        4.0,
        8.0,
        2,
        time_budget_ms,
        seed,
        num_threads,
        out_score,
        out_iterations,
        out_act_offsets,
        out_act_kind,
        out_act_val,
        max_actions,
    )
}
