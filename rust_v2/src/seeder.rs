use crate::grid::{BitMask256, GridInfo, INF_DIST, MAX_AGENTS, MAX_CELLS, MAX_CHAINS};
use crate::sim::{simulate_day_trace, FlatPlan};
use crate::wire::{make_emergency_wait_plan, MatchConfig};

const HEAP_CAP: usize = MAX_CELLS * 6 + 8;

#[inline]
fn box_arr<T: Copy, const N: usize>(val: T) -> Box<[T; N]> {
    vec![val; N].into_boxed_slice().try_into().unwrap_or_else(|_| unreachable!())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TacticalStyle {
    Blitz,
    Balanced,
    Eco,
}

#[derive(Clone, Debug)]
pub struct SeedDayOut {
    pub plan: FlatPlan,
    pub spot_tours: Vec<Vec<i32>>,
}

struct LazySssp {
    n: usize,
    grid: Box<GridInfo>,
    is_target: Box<[u8; MAX_CELLS]>,
    num_targets: usize,
    enter_delta: [Box<[i32; MAX_CELLS]>; 3],
    modes: [i32; 3], // 0: primary patrol, 1: eco patrol (1), 2: tanker (2)
    slot_map: Box<[i32; 3 * MAX_CELLS]>,
    num_entries: usize,
    slab_valid: Vec<u8>,
    slab_steps: Vec<i32>,
    slab_fuel: Vec<i32>,
    slab_pcell: Vec<i16>,
    slab_pdir: Vec<i8>,
    dist_k: Box<[u32; MAX_CELLS]>,
    seen_gen: Box<[u32; MAX_CELLS]>,
    gen_id: u32,
    pool_node: Vec<u16>,
    pool_dist: Vec<u32>,
    pool_next: Vec<i32>,
}

impl LazySssp {
    fn new(
        cfg: &MatchConfig,
        road_state: &[i32],
        spot_stocks: &[i32],
        agent_cells: &[i32],
        is_last_day: bool,
        next_ds: i32,
        primary_mode: i32,
    ) -> Self {
        let n = cfg.num_cells.min(MAX_CELLS).max(1);
        let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, road_state));
        let mut is_target = box_arr::<u8, MAX_CELLS>(0);
        let mut num_targets = 0usize;
        for &ac in agent_cells.iter().take(cfg.num_agents) {
            if ac >= 0 && (ac as usize) < n && grid.is_pond[ac as usize] == 0 && is_target[ac as usize] == 0 {
                is_target[ac as usize] = 1;
                num_targets += 1;
            }
        }
        for &sc in cfg.spot_cell.iter().take(cfg.num_spots) {
            if sc >= 0 && (sc as usize) < n && grid.is_pond[sc as usize] == 0 && is_target[sc as usize] == 0 {
                is_target[sc as usize] = 1;
                num_targets += 1;
            }
        }
        let mut road_pen = box_arr::<i32, MAX_CELLS>(0);
        let mut spot_bonus = box_arr::<i32, MAX_CELLS>(0);

        if !is_last_day {
            let eff_players = (cfg.players.max(1)) as f64;
            let eff_busy = if cfg.busy > 0.0 { cfg.busy } else { 4.0 };
            let eff_jam = if cfg.jammed > eff_busy { cfg.jammed } else { eff_busy * 2.0 };
            let fragile = eff_busy * eff_players <= 2.5;
            let urgency = if next_ds <= 76 { 1.35 } else { 0.95 };
            for c in 0..n {
                if grid.is_road[c] != 0 {
                    let sc_c = grid.step_cost[c] as i32;
                    let proj_flow = (sc_c as f64) / eff_players;
                    if proj_flow >= eff_jam {
                        let base = if fragile { 14_000.0 } else { 5_500.0 };
                        road_pen[c] = (base * urgency) as i32;
                    } else if proj_flow >= eff_busy {
                        let base = if fragile { 5_200.0 } else { 1_400.0 };
                        road_pen[c] = (base * urgency) as i32;
                    }
                }
            }
        }
        for s in 0..cfg.num_spots.min(spot_stocks.len()) {
            if spot_stocks[s] > 0 {
                let sc = cfg.spot_cell[s] as usize;
                if sc < n {
                    spot_bonus[sc] = 1;
                }
            }
        }

        let modes = [primary_mode, 1, 2];
        let build_enter_delta = |mk: i32| -> Box<[i32; MAX_CELLS]> {
            let mut v_out = box_arr::<i32, MAX_CELLS>(0);
            for v in 0..n {
                let rd_v = grid.is_road[v] as i32;
                let pen_v = road_pen[v];
                let sb_v = if mk == 2 { 0 } else { spot_bonus[v] };
                v_out[v] = match mk {
                    0 | 1 => rd_v + (pen_v.min(3_200) >> 6) - sb_v,
                    2 => rd_v * 2 + (pen_v.min(3_000) >> 6),
                    3 => rd_v + (pen_v.min(6_400) >> 6) - sb_v,
                    _ => rd_v * 4 + (pen_v.min(6_400) >> 5) - sb_v,
                };
            }
            v_out
        };
        let enter_delta = [
            build_enter_delta(modes[0]),
            build_enter_delta(modes[1]),
            build_enter_delta(modes[2]),
        ];

        let init_cap = (num_targets + 16) * n;
        Self {
            n,
            grid,
            is_target,
            num_targets,
            enter_delta,
            modes,
            slot_map: box_arr::<i32, { 3 * MAX_CELLS }>(-1),
            num_entries: 0,
            slab_valid: vec![0u8; init_cap],
            slab_steps: vec![0i32; init_cap],
            slab_fuel: vec![0i32; init_cap],
            slab_pcell: vec![0i16; init_cap],
            slab_pdir: vec![0i8; init_cap],
            dist_k: box_arr::<u32, MAX_CELLS>(0),
            seen_gen: box_arr::<u32, MAX_CELLS>(0),
            gen_id: 0,
            pool_node: vec![0u16; HEAP_CAP],
            pool_dist: vec![0u32; HEAP_CAP],
            pool_next: vec![0i32; HEAP_CAP],
        }
    }

    #[inline]
    fn ensure(&mut self, slot: usize, src: usize) -> usize {
        let eff_slot = if slot == 1 && self.modes[0] == 1 { 0 } else { slot };
        let n = self.n;
        let key = eff_slot * MAX_CELLS + src;
        let existing = self.slot_map[key];
        if existing >= 0 {
            return existing as usize;
        }

        let idx = self.num_entries;
        self.num_entries += 1;
        let base_off = idx * n;
        if base_off + n > self.slab_steps.len() {
            let new_len = (base_off + n * 16).max(self.slab_steps.len() * 2);
            self.slab_valid.resize(new_len, 0);
            self.slab_steps.resize(new_len, 0);
            self.slab_fuel.resize(new_len, 0);
            self.slab_pcell.resize(new_len, 0);
            self.slab_pdir.resize(new_len, 0);
        }

        let mode_kind = self.modes[eff_slot];

        if src < n && self.grid.is_pond[src] == 0 {
            self.gen_id = self.gen_id.wrapping_add(1);
            if self.gen_id == 0 {
                self.seen_gen.fill(0);
                self.gen_id = 1;
            }
            let cur_gen = self.gen_id;

            let grid = &*self.grid;
            let step_cost = &grid.step_cost;
            let fuel_cost = &grid.fuel_cost;
            let neigh = &grid.neigh;
            let is_tgt = &*self.is_target;
            let mut rem_targets = if eff_slot != 2 { self.num_targets } else { usize::MAX };
            let enter_d = &*self.enter_delta[eff_slot];
            let dist_k = &mut *self.dist_k;
            let seen_gen = &mut *self.seen_gen;
            let pool_node = &mut self.pool_node;
            let pool_dist = &mut self.pool_dist;
            let pool_next = &mut self.pool_next;
            let val_sl = &mut self.slab_valid[base_off..base_off + n];
            let st_sl = &mut self.slab_steps[base_off..base_off + n];
            let fl_sl = &mut self.slab_fuel[base_off..base_off + n];
            let pc_sl = &mut self.slab_pcell[base_off..base_off + n];
            let pd_sl = &mut self.slab_pdir[base_off..base_off + n];

            let mut head = [-1i32; 512];
            seen_gen[src] = cur_gen;
            dist_k[src] = 0;
            val_sl[src] = 1;
            st_sl[src] = 0;
            fl_sl[src] = 0;
            pc_sl[src] = -1;
            pd_sl[src] = -1;
            pool_node[0] = src as u16;
            pool_dist[0] = 0;
            pool_next[0] = -1;
            head[0] = 0;
            let mut psz = 1usize;
            let mut in_q = 1usize;
            let mut cur_b = 0usize;

            while in_q > 0 {
                while head[cur_b] < 0 {
                    cur_b = (cur_b + 1) & 511;
                }
                let eidx = head[cur_b] as usize;
                head[cur_b] = pool_next[eidx];
                in_q -= 1;

                let u = pool_node[eidx] as usize;
                let top_d = pool_dist[eidx];
                if top_d > dist_k[u] || val_sl[u] == 2 {
                    continue;
                }
                val_sl[u] = 2;
                if eff_slot != 2 && is_tgt[u] != 0 {
                    rem_targets -= 1;
                    if rem_targets == 0 {
                        break;
                    }
                }
                let sc = step_cost[u] as i32;
                let fc = fuel_cost[u] as i32;
                let ns = st_sl[u] + sc;
                let nf = fl_sl[u] + fc;
                let nb_row = &neigh[u];
                let u_base = match mode_kind {
                    0 => sc * 64 + fc,
                    1 => fc * 128 + sc * 8,
                    2 => sc * 64,
                    3 => sc * 64 + fc * 22,
                    _ => sc * 64 + fc * 72,
                };

                let mut d = 0usize;
                while d < 6 {
                    let v_i = nb_row[d];
                    d += 1;
                    if v_i < 0 {
                        continue;
                    }
                    let v = v_i as usize;
                    let unvisited = seen_gen[v] != cur_gen;
                    if !unvisited && val_sl[v] == 2 {
                        continue;
                    }
                    let ew = (u_base + enter_d[v]).clamp(1, 511) as u32;
                    let nd = top_d + ew;
                    let cur_dk = dist_k[v];
                    if unvisited
                        || nd < cur_dk
                        || (nd == cur_dk
                            && (ns < st_sl[v] || (ns == st_sl[v] && nf < fl_sl[v])))
                    {
                        seen_gen[v] = cur_gen;
                        dist_k[v] = nd;
                        val_sl[v] = 1;
                        st_sl[v] = ns;
                        fl_sl[v] = nf;
                        pc_sl[v] = u as i16;
                        pd_sl[v] = (d - 1) as i8;
                        if psz >= pool_node.len() {
                            let new_cap = pool_node.len() * 2;
                            pool_node.resize(new_cap, 0);
                            pool_dist.resize(new_cap, 0);
                            pool_next.resize(new_cap, 0);
                        }
                        let b = (nd as usize) & 511;
                        pool_node[psz] = v as u16;
                        pool_dist[psz] = nd;
                        pool_next[psz] = head[b];
                        head[b] = psz as i32;
                        psz += 1;
                        in_q += 1;
                    }
                }
            }
        }

        self.slot_map[key] = idx as i32;
        idx
    }

    #[inline]
    fn dist(&mut self, slot: usize, u: i32, v: i32) -> (i32, i32) {
        if u < 0 || v < 0 || (u as usize) >= self.n || (v as usize) >= self.n {
            return (INF_DIST, INF_DIST);
        }
        if u == v {
            return (0, 0);
        }
        let idx = self.ensure(slot, u as usize);
        let off = idx * self.n + (v as usize);
        if self.slab_valid[off] == 0 {
            (INF_DIST, INF_DIST)
        } else {
            (self.slab_steps[off], self.slab_fuel[off])
        }
    }

    fn path_dirs(&mut self, slot: usize, u: i32, v: i32) -> Option<(Vec<i32>, i32, i32)> {
        if u == v {
            return Some((Vec::new(), 0, 0));
        }
        let (ds, df) = self.dist(slot, u, v);
        if ds >= INF_DIST {
            return None;
        }
        let idx = self.ensure(slot, u as usize);
        let base_off = idx * self.n;
        let mut rev = Vec::with_capacity(32);
        let mut cur = v as usize;
        let target = u as usize;
        let mut guard = 0usize;
        while cur != target {
            guard += 1;
            if guard > self.n {
                return None;
            }
            let d = self.slab_pdir[base_off + cur];
            let p = self.slab_pcell[base_off + cur];
            if d < 0 || p < 0 {
                return None;
            }
            rev.push(d as i32);
            cur = p as usize;
        }
        rev.reverse();
        Some((rev, ds, df))
    }
}

#[derive(Clone)]
struct RoutePlanEval {
    steps: i32,
    end_fuel: i32,
    mid_refuel: [i16; 2],
    leg_slots: Vec<usize>,
}

#[inline]
fn ensure_node_row(
    sssp: &mut LazySssp,
    slot: usize,
    u_id: usize,
    m_nodes: usize,
    node_cells: &[i32],
    table: &mut [(i32, i32)],
    ready: &mut [bool],
) {
    if !ready[u_id] {
        ready[u_id] = true;
        let uc = node_cells[u_id];
        if uc >= 0 && (uc as usize) < sssp.n {
            let idx = sssp.ensure(slot, uc as usize);
            let base_off = idx * sssp.n;
            let row = &mut table[u_id * m_nodes..(u_id + 1) * m_nodes];
            for v_id in 0..m_nodes {
                let vc = node_cells[v_id];
                if vc == uc {
                    row[v_id] = (0, 0);
                } else if vc >= 0 && (vc as usize) < sssp.n {
                    let off = base_off + (vc as usize);
                    if sssp.slab_valid[off] != 0 {
                        row[v_id] = (sssp.slab_steps[off], sssp.slab_fuel[off]);
                    }
                }
            }
        }
    }
}

#[inline]
fn calc_tour_min_s0(
    sssp: &mut LazySssp,
    start_id: usize,
    route: &[usize],
    m_nodes: usize,
    node_cells: &[i32],
    d0: &mut [(i32, i32)],
    d0_ready: &mut [bool],
) -> i32 {
    let mut sum = 0i32;
    let mut pid = start_id;
    for &sp in route {
        if !d0_ready[pid] {
            ensure_node_row(sssp, 0, pid, m_nodes, node_cells, d0, d0_ready);
        }
        let ds = d0[pid * m_nodes + sp].0;
        if ds >= INF_DIST {
            return INF_DIST;
        }
        sum += ds;
        pid = sp;
    }
    sum
}

#[allow(clippy::too_many_arguments)]
fn eval_patrol_tour_cost(
    sssp: &mut LazySssp,
    m_nodes: usize,
    node_cells: &[i32],
    d0: &mut [(i32, i32)],
    d0_ready: &mut [bool],
    d1: &mut [(i32, i32)],
    d1_ready: &mut [bool],
    fuel_limit: i32,
    start_id: usize,
    start_fuel: i32,
    day_steps: i32,
    num_tankers: usize,
    min_end_fuel: i32,
    prefer_eco_pre_refuel: bool,
    route: &[usize],
) -> Option<(i32, i32, i32)> {
    if route.is_empty() {
        return Some((0, start_fuel, 0));
    }

    let max_burn = start_fuel - min_end_fuel;

    // Fast path: check pure primary (slot 0) first via flat d0 slice
    if sssp.modes[0] != 1 {
        let is_pure_min_step = sssp.modes[0] == 0;
        let mut fast_s = 0i32;
        let mut fast_f = 0i32;
        let mut prev_id = start_id;
        let mut fast_ok = true;
        for &sp in route {
            if !d0_ready[prev_id] {
                ensure_node_row(sssp, 0, prev_id, m_nodes, node_cells, d0, d0_ready);
            }
            let (ds, df) = d0[prev_id * m_nodes + sp];
            if ds >= INF_DIST {
                return None;
            }
            fast_s += ds;
            if fast_s > day_steps {
                if is_pure_min_step {
                    return None;
                }
                fast_ok = false;
                break;
            }
            fast_f += df;
            if fast_f > max_burn {
                fast_ok = false;
                break;
            }
            prev_id = sp;
        }
        if fast_ok {
            return Some((fast_s, start_fuel - fast_f, 0));
        }
    }

    if num_tankers == 0 || prefer_eco_pre_refuel || fuel_limit < 110 {
        let mut eco_s = 0i32;
        let mut eco_f = 0i32;
        let mut prev_id = start_id;
        let mut eco_ok = true;
        for &sp in route {
            if !d1_ready[prev_id] {
                ensure_node_row(sssp, 1, prev_id, m_nodes, node_cells, d1, d1_ready);
            }
            let (ds, df) = d1[prev_id * m_nodes + sp];
            if ds >= INF_DIST {
                eco_ok = false;
                break;
            }
            eco_s += ds;
            eco_f += df;
            if eco_s > day_steps || eco_f > max_burn {
                eco_ok = false;
                break;
            }
            prev_id = sp;
        }

        if eco_ok {
            let mut cur_s = eco_s;
            let mut cur_f = eco_f;
            if sssp.modes[0] != 1 {
                let mut pid = start_id;
                for &sp in route {
                    if !d0_ready[pid] {
                        ensure_node_row(sssp, 0, pid, m_nodes, node_cells, d0, d0_ready);
                    }
                    let (ds0, df0) = d0[pid * m_nodes + sp];
                    let (ds1, df1) = d1[pid * m_nodes + sp];
                    if ds0 < INF_DIST
                        && cur_s + (ds0 - ds1) <= day_steps
                        && cur_f + (df0 - df1) <= max_burn
                    {
                        cur_s += ds0 - ds1;
                        cur_f += df0 - df1;
                    }
                    pid = sp;
                }
            }
            return Some((cur_s, start_fuel - cur_f, 0));
        }
    }

    if num_tankers == 0 {
        return None;
    }

    let mut cur_t = 0i32;
    let mut cur_f = start_fuel;
    let mut ref_cnt = 0i32;
    let mut pid = start_id;
    let pref_slot = if prefer_eco_pre_refuel || fuel_limit < 110 { 1 } else { 0 };
    let post_slot = if fuel_limit < 110 { 1 } else { pref_slot };

    for (i, &sp) in route.iter().enumerate() {
        if pref_slot == 0 {
            if !d0_ready[pid] {
                ensure_node_row(sssp, 0, pid, m_nodes, node_cells, d0, d0_ready);
            }
        } else if !d1_ready[pid] {
            ensure_node_row(sssp, 1, pid, m_nodes, node_cells, d1, d1_ready);
        }
        let (mut ds, mut df) = if pref_slot == 0 {
            d0[pid * m_nodes + sp]
        } else {
            d1[pid * m_nodes + sp]
        };
        let mut chosen_slot = pref_slot;
        if df > cur_f && chosen_slot == 0 && ref_cnt >= 2 {
            if !d1_ready[pid] {
                ensure_node_row(sssp, 1, pid, m_nodes, node_cells, d1, d1_ready);
            }
            let (ds1, df1) = d1[pid * m_nodes + sp];
            if df1 <= cur_f && cur_t + ds1 <= day_steps {
                ds = ds1;
                df = df1;
                chosen_slot = 1;
            }
        }
        if ds >= INF_DIST {
            return None;
        }
        if df > cur_f {
            if ref_cnt >= 2 {
                return None;
            }
            ref_cnt += 1;
            cur_f = fuel_limit;
            cur_t += if i == 0 { 8 } else { 6 };
            if post_slot == 0 {
                if !d0_ready[pid] {
                    ensure_node_row(sssp, 0, pid, m_nodes, node_cells, d0, d0_ready);
                }
            } else if !d1_ready[pid] {
                ensure_node_row(sssp, 1, pid, m_nodes, node_cells, d1, d1_ready);
            }
            let (ds_r, df_r) = if post_slot == 0 {
                d0[pid * m_nodes + sp]
            } else {
                d1[pid * m_nodes + sp]
            };
            if df_r <= cur_f {
                ds = ds_r;
                df = df_r;
                chosen_slot = post_slot;
            } else {
                if !d1_ready[pid] {
                    ensure_node_row(sssp, 1, pid, m_nodes, node_cells, d1, d1_ready);
                }
                let (ds1, df1) = d1[pid * m_nodes + sp];
                ds = ds1;
                df = df1;
                chosen_slot = 1;
            }
            if ds >= INF_DIST || df > cur_f {
                return None;
            }
        }
        if cur_t + ds > day_steps {
            if chosen_slot != 0 {
                if !d0_ready[pid] {
                    ensure_node_row(sssp, 0, pid, m_nodes, node_cells, d0, d0_ready);
                }
                let (ds0, df0) = d0[pid * m_nodes + sp];
                if ds0 < INF_DIST && cur_t + ds0 <= day_steps && df0 <= cur_f {
                    ds = ds0;
                    df = df0;
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
        cur_t += ds;
        cur_f -= df;
        pid = sp;
    }

    if cur_t > day_steps {
        return None;
    }
    Some((cur_t, cur_f, ref_cnt))
}

fn eval_patrol_tour(
    sssp: &mut LazySssp,
    cfg: &MatchConfig,
    start_cell: i32,
    start_fuel: i32,
    day_steps: i32,
    num_tankers: usize,
    min_end_fuel: i32,
    prefer_eco_pre_refuel: bool,
    route: &[usize],
) -> Option<RoutePlanEval> {
    if route.is_empty() {
        return Some(RoutePlanEval {
            steps: 0,
            end_fuel: start_fuel,
            mid_refuel: [-1, -1],
            leg_slots: Vec::new(),
        });
    }

    let len = route.len();
    let max_burn = start_fuel - min_end_fuel;

    // Fast path: pure primary (slot 0) on all legs when steps and fuel both suffice
    if sssp.modes[0] != 1 {
        let is_pure_min_step = sssp.modes[0] == 0;
        let mut fast_s = 0i32;
        let mut fast_f = 0i32;
        let mut prev = start_cell;
        let mut fast_ok = true;
        for &sp in route {
            let dst = cfg.spot_cell[sp];
            let (ds, df) = sssp.dist(0, prev, dst);
            if ds >= INF_DIST {
                return None;
            }
            fast_s += ds;
            if fast_s > day_steps {
                if is_pure_min_step {
                    return None;
                }
                fast_ok = false;
                break;
            }
            fast_f += df;
            if fast_f > max_burn {
                fast_ok = false;
                break;
            }
            prev = dst;
        }
        if fast_ok {
            return Some(RoutePlanEval {
                steps: fast_s,
                end_fuel: start_fuel - fast_f,
                mid_refuel: [-1, -1],
                leg_slots: vec![0usize; len],
            });
        }
    }

    // Hybrid zero-refuel path: eco (slot 1) baseline upgraded per-leg to primary (slot 0)
    if num_tankers == 0 || prefer_eco_pre_refuel || cfg.fuel_limit < 110 {
        let mut eco_s = 0i32;
        let mut eco_f = 0i32;
        let mut prev = start_cell;
        let mut eco_ok = true;
        for &sp in route {
            let dst = cfg.spot_cell[sp];
            let (ds, df) = sssp.dist(1, prev, dst);
            if ds >= INF_DIST {
                eco_ok = false;
                break;
            }
            eco_s += ds;
            eco_f += df;
            prev = dst;
        }

        if eco_ok && eco_f <= max_burn && eco_s <= day_steps {
            let mut leg_slots = vec![1usize; len];
            let mut cur_s = eco_s;
            let mut cur_f = eco_f;
            if sssp.modes[0] != 1 {
                let mut prev_c = start_cell;
                for (i, &sp) in route.iter().enumerate() {
                    let dst = cfg.spot_cell[sp];
                    let (ds0, df0) = sssp.dist(0, prev_c, dst);
                    let (ds1, df1) = sssp.dist(1, prev_c, dst);
                    if ds0 < INF_DIST
                        && cur_s + (ds0 - ds1) <= day_steps
                        && cur_f + (df0 - df1) <= start_fuel - min_end_fuel
                    {
                        cur_s += ds0 - ds1;
                        cur_f += df0 - df1;
                        leg_slots[i] = 0;
                    }
                    prev_c = dst;
                }
            }
            return Some(RoutePlanEval {
                steps: cur_s,
                end_fuel: start_fuel - cur_f,
                mid_refuel: [-1, -1],
                leg_slots,
            });
        }
    }

    if num_tankers == 0 {
        return None;
    }

    // With tanker support: allow up to 2 mid-day refuel checkpoints
    let mut cur_t = 0i32;
    let mut cur_f = start_fuel;
    let mut mid_refuel = [-1i16; 2];
    let mut ref_cnt = 0usize;
    let mut leg_slots = Vec::with_capacity(len);
    let mut prev_c = start_cell;

    for (i, &sp) in route.iter().enumerate() {
        let dst = cfg.spot_cell[sp];
        let pref_slot = if prefer_eco_pre_refuel || cfg.fuel_limit < 110 { 1 } else { 0 };
        let (mut ds, mut df) = sssp.dist(pref_slot, prev_c, dst);
        let mut chosen_slot = pref_slot;
        if df > cur_f && chosen_slot == 0 && ref_cnt >= 2 {
            let (ds1, df1) = sssp.dist(1, prev_c, dst);
            if df1 <= cur_f && cur_t + ds1 <= day_steps {
                ds = ds1;
                df = df1;
                chosen_slot = 1;
            }
        }
        if ds >= INF_DIST {
            return None;
        }
        if df > cur_f {
            if ref_cnt >= 2 {
                return None;
            }
            mid_refuel[ref_cnt] = i as i16;
            ref_cnt += 1;
            cur_f = cfg.fuel_limit;
            cur_t += if i == 0 { 8 } else { 6 };
            let post_slot = if cfg.fuel_limit < 110 { 1 } else { pref_slot };
            let (ds_r, df_r) = sssp.dist(post_slot, prev_c, dst);
            if df_r <= cur_f {
                ds = ds_r;
                df = df_r;
                chosen_slot = post_slot;
            } else {
                let (ds1, df1) = sssp.dist(1, prev_c, dst);
                ds = ds1;
                df = df1;
                chosen_slot = 1;
            }
            if ds >= INF_DIST || df > cur_f {
                return None;
            }
        }
        if cur_t + ds > day_steps {
            if chosen_slot != 0 {
                let (ds0, df0) = sssp.dist(0, prev_c, dst);
                if ds0 < INF_DIST && cur_t + ds0 <= day_steps && df0 <= cur_f {
                    ds = ds0;
                    df = df0;
                    chosen_slot = 0;
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
        cur_t += ds;
        cur_f -= df;
        leg_slots.push(chosen_slot);
        prev_c = dst;
    }

    if cur_t > day_steps {
        return None;
    }
    Some(RoutePlanEval {
        steps: cur_t,
        end_fuel: cur_f,
        mid_refuel,
        leg_slots,
    })
}

#[allow(clippy::too_many_arguments)]
fn dfs_seed_eod_sweep(
    sssp: &mut LazySssp,
    fuel_limit: i32,
    day_steps: i32,
    danger_line: i32,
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
        if sssp.grid.is_road[cur_c as usize] != 0 && cur_t >= day_steps {
            eff_val -= 2_500;
        }
        if eff_val > *best_val {
            *best_val = eff_val;
            *best_len = seq_len;
            best_seq[..seq_len].copy_from_slice(&seq[..seq_len]);
        }
    }

    for (idx, &aid) in avail.iter().enumerate() {
        if (vis_mask & (1u8 << idx)) != 0 {
            continue;
        }
        let end_c = p_cell[aid];
        let stop_t = p_t[aid];
        let (ds, _) = sssp.dist(2, cur_c, end_c);
        if ds >= INF_DIST {
            continue;
        }
        let arr_tk = cur_t + ds;
        let t_meet = 1.max(arr_tk.max(stop_t));
        if t_meet > day_steps {
            continue;
        }
        let mut gain = 0i64;
        let mut co_mask = 0u8;
        for (j, &aj) in avail.iter().enumerate() {
            if (vis_mask & (1u8 << j)) == 0 && p_cell[aj] == end_c && p_t[aj] <= t_meet {
                let deficit = (fuel_limit - p_f[aj]).max(0) as i64;
                let starve_l = danger_line.min(20).max(6);
                let mult = if p_f[aj] < starve_l {
                    1_800
                } else if p_f[aj] < danger_line {
                    420
                } else {
                    95
                };
                gain += deficit * mult + if p_f[aj] < 6 { 45_000 } else { 0 };
                co_mask |= 1u8 << j;
            }
        }
        if co_mask == 0 {
            continue;
        }
        if sssp.grid.is_road[end_c as usize] != 0 && arr_tk < t_meet {
            gain -= ((t_meet - arr_tk) as i64) * 400;
        }
        let mut nxt_seq = *seq;
        nxt_seq[seq_len] = aid;
        dfs_seed_eod_sweep(
            sssp,
            fuel_limit,
            day_steps,
            danger_line,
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

pub fn seed_day_fast(
    cfg: &MatchConfig,
    road_state: &[i32],
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    agent_cells: &[i32],
    agent_fuels: &[i32],
    current_day_1idx: i32,
    style: TacticalStyle,
) -> SeedDayOut {
    let na = cfg.num_agents.min(MAX_AGENTS);
    let n_days = cfg.day_steps.len() as i32;
    let day_idx = (current_day_1idx - 1).clamp(0, (n_days - 1).max(0)) as usize;
    let day_steps = cfg.day_steps.get(day_idx).copied().unwrap_or(0);

    if na == 0 || day_steps <= 0 || cfg.num_spots == 0 {
        return SeedDayOut {
            plan: make_emergency_wait_plan(na, day_steps.max(0)),
            spot_tours: vec![Vec::new(); na],
        };
    }

    let is_last_day = current_day_1idx >= n_days;
    let next_ds = if !is_last_day {
        cfg.day_steps.get(day_idx + 1).copied().unwrap_or(75)
    } else {
        0
    };
    let next2_ds = if (day_idx + 2) < cfg.day_steps.len() {
        cfg.day_steps[day_idx + 2]
    } else {
        next_ds
    };
    let eff_players = (cfg.players.max(1)) as f64;
    let eff_busy = if cfg.busy > 0.0 { cfg.busy } else { 4.0 };
    let fragile = !is_last_day && eff_busy * eff_players <= 2.5;
    let horizon_min_ds = next_ds.min(next2_ds);
    let sssp_next_ds = if fragile { horizon_min_ds } else { next_ds };
    let danger_line = if is_last_day {
        0
    } else {
        cfg.fuel_limit.min(((next_ds * 45) / 100).max(6))
    };

    let primary_mode = match style {
        TacticalStyle::Blitz => 0,
        TacticalStyle::Balanced => {
            if fragile && horizon_min_ds <= 76 {
                4
            } else {
                3
            }
        }
        TacticalStyle::Eco => 1,
    };

    let mut patrols = Vec::with_capacity(na);
    let mut tankers = Vec::with_capacity(na);
    for a in 0..na {
        if agent_types[a] == 0 {
            patrols.push(a);
        } else {
            tankers.push(a);
        }
    }
    if patrols.is_empty() {
        return SeedDayOut {
            plan: make_emergency_wait_plan(na, day_steps),
            spot_tours: vec![Vec::new(); na],
        };
    }

    let mut sssp = LazySssp::new(
        cfg,
        road_state,
        spot_stocks,
        agent_cells,
        is_last_day,
        sssp_next_ds,
        primary_mode,
    );

    let ns = cfg.num_spots.min(spot_stocks.len());
    let mut rem_stock = vec![0i32; ns];
    rem_stock.copy_from_slice(&spot_stocks[..ns]);

    // Lazy dense (ns + na) x (ns + na) slot-0 and slot-1 (steps, fuel) tables in L1 cache
    let m_nodes = ns + na;
    let mut node_cells = Vec::with_capacity(m_nodes);
    for s in 0..ns {
        node_cells.push(cfg.spot_cell[s]);
    }
    for a in 0..na {
        node_cells.push(agent_cells[a]);
    }
    let mut d0_vec = vec![(INF_DIST, INF_DIST); m_nodes * m_nodes];
    let mut d0_ready = vec![false; m_nodes];
    let mut d1_vec = vec![(INF_DIST, INF_DIST); m_nodes * m_nodes];
    let mut d1_ready = vec![false; m_nodes];

    let mut tours: Vec<Vec<usize>> = vec![Vec::new(); na];
    let mut in_tour = [BitMask256::default(); MAX_AGENTS];
    let mut min_s0 = [0i32; MAX_AGENTS];
    let mut cur_evals: Vec<RoutePlanEval> = (0..na)
        .map(|a| RoutePlanEval {
            steps: 0,
            end_fuel: agent_fuels[a],
            mid_refuel: [-1, -1],
            leg_slots: Vec::new(),
        })
        .collect();

    let min_end_f_cover = if is_last_day || !tankers.is_empty() {
        0
    } else {
        match style {
            TacticalStyle::Blitz => 2.min(cfg.fuel_limit),
            TacticalStyle::Balanced => (danger_line / 2).min(cfg.fuel_limit),
            TacticalStyle::Eco => danger_line.min(cfg.fuel_limit),
        }
    };
    let prefer_eco_pre = style == TacticalStyle::Eco || cfg.fuel_limit < 110;

    let mut cov_chains = BitMask256::default();

    // Seed any standing stocked spot on a patrol's start cell first (0 steps, 0 fuel!)
    for &aid in &patrols {
        let sp0 = cfg.cell_spot[agent_cells[aid] as usize];
        if sp0 >= 0 && (sp0 as usize) < ns && rem_stock[sp0 as usize] > 0 {
            let su = sp0 as usize;
            tours[aid].push(su);
            in_tour[aid].set(su as i32);
            rem_stock[su] -= 1;
            cov_chains.set(cfg.spot_chain[su]);
            min_s0[aid] = calc_tour_min_s0(
                &mut sssp,
                ns + aid,
                &tours[aid],
                m_nodes,
                &node_cells,
                &mut d0_vec,
                &mut d0_ready,
            );
            if let Some(ev) = eval_patrol_tour(
                &mut sssp,
                cfg,
                agent_cells[aid],
                agent_fuels[aid],
                day_steps,
                tankers.len(),
                min_end_f_cover,
                prefer_eco_pre,
                &tours[aid],
            ) {
                cur_evals[aid] = ev;
            }
        }
    }

    // Regret-2 GTSP chain-cover assignment across patrols
    let mut trial_route = Vec::with_capacity(32);
    for _iter in 0..cfg.num_chains {
        let mut best_regret = i64::MIN;
        let mut chosen: Option<(usize, usize, usize)> = None;

        for ch in 0..cfg.num_chains {
            if cov_chains.get(ch as i32) {
                continue;
            }
            let is_new_match = !match_collected_chains.get(ch as i32);
            let mut best1 = INF_DIST;
            let mut best2 = INF_DIST;
            let mut b1_choice: Option<(usize, usize, usize)> = None;

            for &aid in &patrols {
                let len = tours[aid].len();
                let base_steps = cur_evals[aid].steps;
                let base_end_f = cur_evals[aid].end_fuel;
                let base_min_s0 = min_s0[aid];
                let pure_slot0 = sssp.modes[0] != 1
                    && cur_evals[aid].mid_refuel[0] < 0
                    && cur_evals[aid].leg_slots.iter().all(|&sl| sl == 0);
                let mut best_p_delta = INF_DIST;
                let mut best_p_slot: Option<(usize, usize)> = None;

                for s in 0..ns {
                    if cfg.spot_chain[s] != ch as i32 || rem_stock[s] <= 0 || in_tour[aid].get(s as i32)
                    {
                        continue;
                    }
                    // Quick lower-bound filter + O(1) exact pure-slot0 shortcut via L1 d0 table
                    for pos in 0..=len {
                        let prev_id = if pos == 0 { ns + aid } else { tours[aid][pos - 1] };
                        if !d0_ready[prev_id] {
                            ensure_node_row(
                                &mut sssp,
                                0,
                                prev_id,
                                m_nodes,
                                &node_cells,
                                &mut d0_vec,
                                &mut d0_ready,
                            );
                        }
                        let (d_prev, f_prev) = d0_vec[prev_id * m_nodes + s];
                        if d_prev >= INF_DIST {
                            continue;
                        }
                        let (exact_ds, exact_df) = if pos < len {
                            let nxt_id = tours[aid][pos];
                            if !d0_ready[s] {
                                ensure_node_row(
                                    &mut sssp,
                                    0,
                                    s,
                                    m_nodes,
                                    &node_cells,
                                    &mut d0_vec,
                                    &mut d0_ready,
                                );
                            }
                            let (d_nxt, f_nxt) = d0_vec[s * m_nodes + nxt_id];
                            if d_nxt >= INF_DIST {
                                continue;
                            }
                            let (d_old, f_old) = d0_vec[prev_id * m_nodes + nxt_id];
                            (d_prev + d_nxt - d_old, f_prev + f_nxt - f_old)
                        } else {
                            (d_prev, f_prev)
                        };
                        let approx_delta = exact_ds.max(0);
                        if (approx_delta >= best_p_delta && best_p_slot.is_some())
                            || (sssp.modes[0] == 0 && base_min_s0 + exact_ds > day_steps)
                        {
                            continue;
                        }

                        if pure_slot0
                            && base_steps + exact_ds <= day_steps
                            && base_end_f - exact_df >= min_end_f_cover
                        {
                            let real_delta = exact_ds.max(0);
                            if real_delta < best_p_delta {
                                best_p_delta = real_delta;
                                best_p_slot = Some((s, pos));
                            }
                            continue;
                        }

                        trial_route.clear();
                        trial_route.extend_from_slice(&tours[aid][..pos]);
                        trial_route.push(s);
                        trial_route.extend_from_slice(&tours[aid][pos..]);

                        if let Some((ev_steps, _, _)) = eval_patrol_tour_cost(
                            &mut sssp,
                            m_nodes,
                            &node_cells,
                            &mut d0_vec,
                            &mut d0_ready,
                            &mut d1_vec,
                            &mut d1_ready,
                            cfg.fuel_limit,
                            ns + aid,
                            agent_fuels[aid],
                            day_steps,
                            tankers.len(),
                            min_end_f_cover,
                            prefer_eco_pre,
                            &trial_route,
                        ) {
                            let real_delta = (ev_steps - base_steps).max(0);
                            if real_delta < best_p_delta {
                                best_p_delta = real_delta;
                                best_p_slot = Some((s, pos));
                            }
                        }
                    }
                }

                if let Some((s, pos)) = best_p_slot {
                    if best_p_delta < best1 {
                        best2 = best1;
                        best1 = best_p_delta;
                        b1_choice = Some((aid, s, pos));
                    } else if best_p_delta < best2 {
                        best2 = best_p_delta;
                    }
                }
            }

            if let Some(ch_info) = b1_choice {
                let d2_eff = if best2 >= INF_DIST { day_steps + 30 } else { best2 };
                let match_bonus = if is_new_match {
                    if style == TacticalStyle::Eco {
                        4_000_000i64
                    } else {
                        1_000_000i64
                    }
                } else {
                    0
                };
                let regret = ((d2_eff - best1).max(0) as i64) * 100 - (best1 as i64) + match_bonus;
                if regret > best_regret {
                    best_regret = regret;
                    chosen = Some(ch_info);
                }
            }
        }

        if let Some((aid, s, pos)) = chosen {
            tours[aid].insert(pos, s);
            if let Some(ev) = eval_patrol_tour(
                &mut sssp,
                cfg,
                agent_cells[aid],
                agent_fuels[aid],
                day_steps,
                tankers.len(),
                min_end_f_cover,
                prefer_eco_pre,
                &tours[aid],
            ) {
                cur_evals[aid] = ev;
                min_s0[aid] = calc_tour_min_s0(
                    &mut sssp,
                    ns + aid,
                    &tours[aid],
                    m_nodes,
                    &node_cells,
                    &mut d0_vec,
                    &mut d0_ready,
                );
                rem_stock[s] -= 1;
                in_tour[aid].set(s as i32);
                cov_chains.set(cfg.spot_chain[s]);
            } else {
                tours[aid].remove(pos);
                break;
            }
        } else {
            break;
        }
    }

    // Per-patrol 2-opt tour tightening
    for &aid in &patrols {
        if tours[aid].len() >= 3 {
            let mut improved = true;
            let mut guard = 0;
            while improved && guard < 16 {
                improved = false;
                guard += 1;
                let len = tours[aid].len();
                let cur_refs = (cur_evals[aid].mid_refuel[0] >= 0) as i32
                    + (cur_evals[aid].mid_refuel[1] >= 0) as i32;
                let cur_key = (cur_refs, cur_evals[aid].steps, -cur_evals[aid].end_fuel);
                let pure_slot0 = sssp.modes[0] != 1
                    && cur_refs == 0
                    && cur_evals[aid].leg_slots.iter().all(|&sl| sl == 0);
                'outer: for i in 0..len - 1 {
                    for j in i + 1..len {
                        trial_route.clear();
                        trial_route.extend_from_slice(&tours[aid]);
                        trial_route[i..=j].reverse();
                        let cost_opt = if pure_slot0 {
                            let mut fs = 0i32;
                            let mut ff = 0i32;
                            let mut prev_id = ns + aid;
                            let mut ok0 = true;
                            for &sp in &trial_route {
                                if !d0_ready[prev_id] {
                                    ensure_node_row(
                                        &mut sssp,
                                        0,
                                        prev_id,
                                        m_nodes,
                                        &node_cells,
                                        &mut d0_vec,
                                        &mut d0_ready,
                                    );
                                }
                                let (ds, df) = d0_vec[prev_id * m_nodes + sp];
                                if ds >= INF_DIST {
                                    ok0 = false;
                                    break;
                                }
                                fs += ds;
                                ff += df;
                                prev_id = sp;
                            }
                            if ok0 && fs <= day_steps && agent_fuels[aid] - ff >= min_end_f_cover {
                                Some((fs, agent_fuels[aid] - ff, 0))
                            } else if ok0 && sssp.modes[0] == 0 && fs > day_steps {
                                None
                            } else {
                                eval_patrol_tour_cost(
                                    &mut sssp,
                                    m_nodes,
                                    &node_cells,
                                    &mut d0_vec,
                                    &mut d0_ready,
                                    &mut d1_vec,
                                    &mut d1_ready,
                                    cfg.fuel_limit,
                                    ns + aid,
                                    agent_fuels[aid],
                                    day_steps,
                                    tankers.len(),
                                    min_end_f_cover,
                                    prefer_eco_pre,
                                    &trial_route,
                                )
                            }
                        } else {
                            eval_patrol_tour_cost(
                                &mut sssp,
                                m_nodes,
                                &node_cells,
                                &mut d0_vec,
                                &mut d0_ready,
                                &mut d1_vec,
                                &mut d1_ready,
                                cfg.fuel_limit,
                                ns + aid,
                                agent_fuels[aid],
                                day_steps,
                                tankers.len(),
                                min_end_f_cover,
                                prefer_eco_pre,
                                &trial_route,
                            )
                        };
                        if let Some((ns_t, nf_t, nrefs)) = cost_opt {
                            if (nrefs, ns_t, -nf_t) < cur_key {
                                if let Some(ev) = eval_patrol_tour(
                                    &mut sssp,
                                    cfg,
                                    agent_cells[aid],
                                    agent_fuels[aid],
                                    day_steps,
                                    tankers.len(),
                                    min_end_f_cover,
                                    prefer_eco_pre,
                                    &trial_route,
                                ) {
                                    tours[aid].clear();
                                    tours[aid].extend_from_slice(&trial_route);
                                    cur_evals[aid] = ev;
                                    min_s0[aid] = calc_tour_min_s0(
                                        &mut sssp,
                                        ns + aid,
                                        &tours[aid],
                                        m_nodes,
                                        &node_cells,
                                        &mut d0_vec,
                                        &mut d0_ready,
                                    );
                                    improved = true;
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Greedy extra Udon spot packing according to TacticalStyle
    let allow_extra = match style {
        TacticalStyle::Blitz => is_last_day || cfg.fuel_limit >= 85 || !tankers.is_empty(),
        TacticalStyle::Balanced => is_last_day || cfg.fuel_limit >= 100,
        TacticalStyle::Eco => is_last_day,
    };
    if allow_extra {
        let min_end_f_extra = if is_last_day {
            0
        } else if !tankers.is_empty() {
            match style {
                TacticalStyle::Blitz => (danger_line / 3).min(cfg.fuel_limit),
                _ => danger_line.min(cfg.fuel_limit),
            }
        } else {
            danger_line.max(6).min(cfg.fuel_limit)
        };
        let max_extra = if style == TacticalStyle::Blitz { ns } else { ns / 2 };
        for _ in 0..max_extra {
            let mut best_cost = INF_DIST;
            let mut best_add: Option<(usize, usize, usize)> = None;

            for &aid in &patrols {
                let len = tours[aid].len();
                let base_steps = cur_evals[aid].steps;
                let base_end_f = cur_evals[aid].end_fuel;
                let base_min_s0 = min_s0[aid];
                if base_steps + 2 > day_steps {
                    continue;
                }
                let pure_slot0 = sssp.modes[0] != 1
                    && cur_evals[aid].mid_refuel[0] < 0
                    && cur_evals[aid].leg_slots.iter().all(|&sl| sl == 0);
                for s in 0..ns {
                    if rem_stock[s] <= 0 || in_tour[aid].get(s as i32) {
                        continue;
                    }
                    // Append at end or best insertion slot
                    for pos in 0..=len {
                        let prev_id = if pos == 0 { ns + aid } else { tours[aid][pos - 1] };
                        if !d0_ready[prev_id] {
                            ensure_node_row(
                                &mut sssp,
                                0,
                                prev_id,
                                m_nodes,
                                &node_cells,
                                &mut d0_vec,
                                &mut d0_ready,
                            );
                        }
                        let (d_prev, f_prev) = d0_vec[prev_id * m_nodes + s];
                        if d_prev >= INF_DIST {
                            continue;
                        }
                        let (exact_ds, exact_df) = if pos < len {
                            let nxt_id = tours[aid][pos];
                            if !d0_ready[s] {
                                ensure_node_row(
                                    &mut sssp,
                                    0,
                                    s,
                                    m_nodes,
                                    &node_cells,
                                    &mut d0_vec,
                                    &mut d0_ready,
                                );
                            }
                            let (d_nxt, f_nxt) = d0_vec[s * m_nodes + nxt_id];
                            if d_nxt >= INF_DIST {
                                continue;
                            }
                            let (d_old, f_old) = d0_vec[prev_id * m_nodes + nxt_id];
                            (d_prev + d_nxt - d_old, f_prev + f_nxt - f_old)
                        } else {
                            (d_prev, f_prev)
                        };
                        let approx_delta = exact_ds.max(0);
                        if approx_delta * 4 >= best_cost
                            || (sssp.modes[0] == 0 && base_min_s0 + exact_ds > day_steps)
                        {
                            continue;
                        }
                        if pure_slot0
                            && base_steps + exact_ds <= day_steps
                            && base_end_f - exact_df >= min_end_f_extra
                        {
                            let cost = approx_delta * 4 + exact_df.max(0);
                            if cost < best_cost {
                                best_cost = cost;
                                best_add = Some((aid, s, pos));
                            }
                            continue;
                        }
                        trial_route.clear();
                        trial_route.extend_from_slice(&tours[aid][..pos]);
                        trial_route.push(s);
                        trial_route.extend_from_slice(&tours[aid][pos..]);
                        if let Some((ev_steps, ev_end_f, _)) = eval_patrol_tour_cost(
                            &mut sssp,
                            m_nodes,
                            &node_cells,
                            &mut d0_vec,
                            &mut d0_ready,
                            &mut d1_vec,
                            &mut d1_ready,
                            cfg.fuel_limit,
                            ns + aid,
                            agent_fuels[aid],
                            day_steps,
                            tankers.len(),
                            min_end_f_extra,
                            prefer_eco_pre,
                            &trial_route,
                        ) {
                            let delta_s = (ev_steps - base_steps).max(0);
                            let cost = delta_s * 4 + (base_end_f - ev_end_f).max(0);
                            if cost < best_cost {
                                best_cost = cost;
                                best_add = Some((aid, s, pos));
                            }
                        }
                    }
                }
            }
            if let Some((aid, s, pos)) = best_add {
                tours[aid].insert(pos, s);
                if let Some(ev) = eval_patrol_tour(
                    &mut sssp,
                    cfg,
                    agent_cells[aid],
                    agent_fuels[aid],
                    day_steps,
                    tankers.len(),
                    min_end_f_extra,
                    prefer_eco_pre,
                    &tours[aid],
                ) {
                    cur_evals[aid] = ev;
                    min_s0[aid] = calc_tour_min_s0(
                        &mut sssp,
                        ns + aid,
                        &tours[aid],
                        m_nodes,
                        &node_cells,
                        &mut d0_vec,
                        &mut d0_ready,
                    );
                    rem_stock[s] -= 1;
                    in_tour[aid].set(s as i32);
                } else {
                    tours[aid].remove(pos);
                    break;
                }
            } else {
                break;
            }
        }
    }

    // Materialize exact synchronized action sequences for patrols + tankers
    let mut acts: Vec<Vec<(i32, i32)>> = vec![Vec::with_capacity(128); na];
    let mut p_cell = [0i32; MAX_AGENTS];
    let mut p_t = [0i32; MAX_AGENTS];
    let mut p_f = [0i32; MAX_AGENTS];
    let mut p_idx = [0usize; MAX_AGENTS];
    let mut wave0_ok = [false; MAX_AGENTS];

    for &aid in &patrols {
        p_cell[aid] = agent_cells[aid];
        p_f[aid] = agent_fuels[aid];
        // If starting on a SMOOTH ROAD (step_cost == 1) with a stocked spot in tour[0], wait 1 step so t=1 harvests it!
        if !tours[aid].is_empty()
            && cfg.spot_cell[tours[aid][0]] == p_cell[aid]
            && sssp.grid.step_cost[p_cell[aid] as usize] == 1
            && day_steps >= 1
        {
            acts[aid].push((1, 1));
            p_t[aid] = 1;
        }
    }

    let mut tk_cell = [0i32; MAX_AGENTS];
    let mut tk_t = [0i32; MAX_AGENTS];
    for (ti, &tid) in tankers.iter().enumerate() {
        tk_cell[ti] = agent_cells[tid];
    }

    let emit_patrol_segment = |sssp_m: &mut LazySssp,
                               cur_c: &mut i32,
                               cur_t: &mut i32,
                               cur_f: &mut i32,
                               out_acts: &mut Vec<(i32, i32)>,
                               seg_spots: &[usize],
                               seg_slots: &[usize]|
     -> usize {
        let mut reached = 0usize;
        for (k, &sp) in seg_spots.iter().enumerate() {
            let dst = cfg.spot_cell[sp];
            if dst == *cur_c {
                reached += 1;
                continue;
            }
            let pref = seg_slots.get(k).copied().unwrap_or(0);
            let mut path_opt = sssp_m.path_dirs(pref, *cur_c, dst);
            if let Some((_, ds, df)) = path_opt.as_ref() {
                if *cur_t + *ds > day_steps || *df > *cur_f {
                    path_opt = None;
                }
            }
            if path_opt.is_none() {
                let alt = if pref == 1 { 0 } else { 1 };
                if let Some((dirs, ds, df)) = sssp_m.path_dirs(alt, *cur_c, dst) {
                    if *cur_t + ds <= day_steps && df <= *cur_f {
                        path_opt = Some((dirs, ds, df));
                    }
                }
            }
            let Some((dirs, _, _)) = path_opt else {
                break;
            };
            let mut ok = true;
            for d in dirs {
                let cu = *cur_c as usize;
                let sc = sssp_m.grid.step_cost[cu] as i32;
                let fc = sssp_m.grid.fuel_cost[cu] as i32;
                let nb = sssp_m.grid.neigh[cu][d as usize];
                if nb < 0 || *cur_t + sc > day_steps || *cur_f < fc {
                    ok = false;
                    break;
                }
                out_acts.push((0, d));
                *cur_t += sc;
                *cur_f -= fc;
                *cur_c = nb;
            }
            if !ok || *cur_c != dst {
                break;
            }
            reached += 1;
        }
        reached
    };

    // Two-wave mid-day refuel rendezvous
    if !tankers.is_empty() {
        for wave in 0..2 {
            let mut reqs: Vec<(usize, usize, i32, i32)> = Vec::new();
            for &aid in &patrols {
                let r = cur_evals[aid].mid_refuel[wave];
                if r < 0 {
                    continue;
                }
                let ru = (r as usize).min(tours[aid].len());
                if wave == 1 && (!wave0_ok[aid] || ru <= p_idx[aid]) {
                    continue;
                }
                let start_i = p_idx[aid];
                let seg_len = ru.saturating_sub(start_i);
                // Estimate arrival time at ru
                let mut est_t = p_t[aid];
                let mut prev = p_cell[aid];
                for k in 0..seg_len {
                    let sp = tours[aid][start_i + k];
                    let sl = cur_evals[aid].leg_slots.get(start_i + k).copied().unwrap_or(1);
                    let (ds, _) = sssp.dist(sl, prev, cfg.spot_cell[sp]);
                    if ds < INF_DIST {
                        est_t += ds;
                        prev = cfg.spot_cell[sp];
                    }
                }
                reqs.push((aid, ru, prev, est_t));
            }
            reqs.sort_unstable_by_key(|x| x.3);

            for (aid, ru, _, _) in reqs {
                let start_i = p_idx[aid];
                let seg_len = ru.saturating_sub(start_i);
                if seg_len > 0 {
                    let reached = emit_patrol_segment(
                        &mut sssp,
                        &mut p_cell[aid],
                        &mut p_t[aid],
                        &mut p_f[aid],
                        &mut acts[aid],
                        &tours[aid][start_i..ru],
                        &cur_evals[aid].leg_slots[start_i..ru],
                    );
                    p_idx[aid] = start_i + reached;
                }

                let mut best_ti: Option<usize> = None;
                let mut best_mc = p_cell[aid];

                if seg_len > 0 && p_idx[aid] > start_i {
                    let mut best_meet_t = INF_DIST;
                    let mc = p_cell[aid];
                    for ti in 0..tankers.len() {
                        let (dt, _) = sssp.dist(2, tk_cell[ti], mc);
                        if dt >= INF_DIST {
                            continue;
                        }
                        let t_meet = 1.max((tk_t[ti] + dt).max(p_t[aid]));
                        if t_meet <= day_steps && t_meet < best_meet_t {
                            best_meet_t = t_meet;
                            best_ti = Some(ti);
                            best_mc = mc;
                        }
                    }
                } else {
                    // Refuel at pos 0: evaluate start cells + spot cells for fastest rendezvous
                    let mut cands = Vec::with_capacity(ns + 4);
                    cands.push(p_cell[aid]);
                    for &tid in &tankers {
                        cands.push(agent_cells[tid]);
                    }
                    for s in 0..ns {
                        cands.push(cfg.spot_cell[s]);
                    }
                    let mut best_score = INF_DIST;
                    for ti in 0..tankers.len() {
                        for &mc in &cands {
                            let (dp, fp) = sssp.dist(1, p_cell[aid], mc);
                            let (dt, _) = sssp.dist(2, tk_cell[ti], mc);
                            if dp >= INF_DIST || dt >= INF_DIST || fp > p_f[aid] {
                                continue;
                            }
                            let t_meet = 1.max((p_t[aid] + dp).max(tk_t[ti] + dt));
                            if t_meet > day_steps || t_meet * 4 >= best_score {
                                continue;
                            }
                            let next_d = if p_idx[aid] < tours[aid].len() {
                                sssp.dist(0, mc, cfg.spot_cell[tours[aid][p_idx[aid]]]).0.min(500)
                            } else {
                                0
                            };
                            let sc = t_meet * 4 + next_d;
                            if sc < best_score {
                                best_score = sc;
                                best_mc = mc;
                                best_ti = Some(ti);
                            }
                        }
                    }
                }

                if let Some(ti) = best_ti {
                    let tid = tankers[ti];
                    if best_mc != p_cell[aid] {
                        if let Some((dirs, ds, df)) = sssp.path_dirs(1, p_cell[aid], best_mc) {
                            if p_t[aid] + ds <= day_steps && df <= p_f[aid] {
                                for d in dirs {
                                    acts[aid].push((0, d));
                                }
                                p_t[aid] += ds;
                                p_f[aid] -= df;
                                p_cell[aid] = best_mc;
                            }
                        }
                    }
                    if best_mc != tk_cell[ti] {
                        if let Some((dirs, dt, _)) = sssp.path_dirs(2, tk_cell[ti], best_mc) {
                            if tk_t[ti] + dt <= day_steps {
                                for d in dirs {
                                    acts[tid].push((0, d));
                                }
                                tk_t[ti] += dt;
                                tk_cell[ti] = best_mc;
                            }
                        }
                    }
                    if p_cell[aid] == best_mc && tk_cell[ti] == best_mc {
                        let t_meet = 1.max(p_t[aid].max(tk_t[ti]));
                        if t_meet <= day_steps {
                            if p_t[aid] < t_meet {
                                acts[aid].push((1, t_meet - p_t[aid]));
                                p_t[aid] = t_meet;
                            }
                            if tk_t[ti] < t_meet {
                                acts[tid].push((1, t_meet - tk_t[ti]));
                                tk_t[ti] = t_meet;
                            }
                            p_f[aid] = cfg.fuel_limit;
                            if wave == 0 {
                                wave0_ok[aid] = true;
                            }
                        }
                    }
                }
            }
        }
    }

    // Emit remaining suffix for each patrol
    for &aid in &patrols {
        let start_i = p_idx[aid];
        if start_i < tours[aid].len() {
            let slots_tail = if start_i < cur_evals[aid].leg_slots.len() {
                &cur_evals[aid].leg_slots[start_i..]
            } else {
                &[]
            };
            let reached = emit_patrol_segment(
                &mut sssp,
                &mut p_cell[aid],
                &mut p_t[aid],
                &mut p_f[aid],
                &mut acts[aid],
                &tours[aid][start_i..],
                slots_tail,
            );
            p_idx[aid] = start_i + reached;
        }
    }

    // Non-final day: unique-chain spot parking + tanker EOD sweep + off-road escape
    if !is_last_day {
        let mut chain_park_cnt = [0i32; MAX_CHAINS];
        for &aid in &patrols {
            let sp = cfg.cell_spot[p_cell[aid] as usize];
            if sp >= 0 {
                let ch = cfg.spot_chain[sp as usize] as usize;
                if ch < MAX_CHAINS {
                    chain_park_cnt[ch] += 1;
                }
            }
        }
        for &aid in &patrols {
            let cur = p_cell[aid];
            let rem = day_steps - p_t[aid];
            if rem < 2 || p_f[aid] < 2 {
                continue;
            }
            let cur_sp = cfg.cell_spot[cur as usize];
            let is_unique = cur_sp >= 0
                && (cfg.spot_chain[cur_sp as usize] as usize) < MAX_CHAINS
                && chain_park_cnt[cfg.spot_chain[cur_sp as usize] as usize] == 1;
            if !is_unique {
                let park_slot = if style == TacticalStyle::Blitz { 0 } else { 1 };
                let mut best_s: Option<(usize, i32, i32)> = None;
                let mut best_v = 0i64;
                for s in 0..ns {
                    let ch = cfg.spot_chain[s];
                    let chu = ch as usize;
                    if chu >= MAX_CHAINS || chain_park_cnt[chu] > 0 {
                        continue;
                    }
                    let dst = cfg.spot_cell[s];
                    let (ds, df) = sssp.dist(park_slot, cur, dst);
                    if ds < INF_DIST && ds <= rem && (p_f[aid] - df) >= danger_line.max(2) {
                        let mut val = 145_000i64 - (df as i64) * 3_500 - (ds as i64) * 40;
                        if !match_collected_chains.get(ch) && !cov_chains.get(ch) {
                            val += 220_000;
                        }
                        if val > best_v {
                            best_v = val;
                            best_s = Some((s, ds, df));
                        }
                    }
                }
                if let Some((bs, ds, df)) = best_s {
                    if let Some((dirs, _, _)) = sssp.path_dirs(park_slot, cur, cfg.spot_cell[bs]) {
                        if cur_sp >= 0 {
                            let och = cfg.spot_chain[cur_sp as usize] as usize;
                            if och < MAX_CHAINS {
                                chain_park_cnt[och] -= 1;
                            }
                        }
                        for d in dirs {
                            acts[aid].push((0, d));
                        }
                        p_t[aid] += ds;
                        p_f[aid] -= df;
                        p_cell[aid] = cfg.spot_cell[bs];
                        chain_park_cnt[cfg.spot_chain[bs] as usize] += 1;
                    }
                }
            }
            // Step off road if ending on a road cell without spot
            let cur2 = p_cell[aid] as usize;
            let sc2 = sssp.grid.step_cost[cur2] as i32;
            let fc2 = sssp.grid.fuel_cost[cur2] as i32;
            if cfg.cell_spot[cur2] < 0
                && sssp.grid.is_road[cur2] != 0
                && p_t[aid] + sc2 <= day_steps
                && p_f[aid] >= fc2 + 1
            {
                for d in 0..6 {
                    let nb = sssp.grid.neigh[cur2][d];
                    if nb >= 0 && sssp.grid.is_road[nb as usize] == 0 {
                        acts[aid].push((0, d as i32));
                        p_t[aid] += sc2;
                        p_f[aid] -= fc2;
                        p_cell[aid] = nb;
                        break;
                    }
                }
            }
        }

        // Exact DFS EOD sweep for tankers
        let mut eod_refueled = [false; MAX_AGENTS];
        for (ti, &tid) in tankers.iter().enumerate() {
            let mut tc = tk_cell[ti];
            let mut tt = tk_t[ti];
            if tt >= day_steps {
                continue;
            }
            let avail: Vec<usize> = patrols
                .iter()
                .copied()
                .filter(|&aid| !eod_refueled[aid] && (cfg.fuel_limit - p_f[aid]) > 2)
                .collect();
            let mut best_val = 0i64;
            let mut best_seq = [0usize; MAX_AGENTS];
            let mut best_len = 0usize;
            if !avail.is_empty() && avail.len() <= 8 {
                let empty_seq = [0usize; MAX_AGENTS];
                dfs_seed_eod_sweep(
                    &mut sssp,
                    cfg.fuel_limit,
                    day_steps,
                    danger_line,
                    tc,
                    tt,
                    &avail,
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
            for &aid in &best_seq[..best_len] {
                if eod_refueled[aid] {
                    continue;
                }
                let end_c = p_cell[aid];
                let stop_t = p_t[aid];
                if let Some((dirs, dt, _)) = sssp.path_dirs(2, tc, end_c) {
                    if tt + dt <= day_steps {
                        for d in dirs {
                            acts[tid].push((0, d));
                        }
                        tt += dt;
                        tc = end_c;
                        let t_meet = 1.max(tt.max(stop_t));
                        if t_meet <= day_steps {
                            if tt < t_meet {
                                acts[tid].push((1, t_meet - tt));
                                tt = t_meet;
                            }
                            for &aj in &avail {
                                if !eod_refueled[aj] && p_cell[aj] == end_c && p_t[aj] <= t_meet {
                                    eod_refueled[aj] = true;
                                    p_f[aj] = cfg.fuel_limit;
                                }
                            }
                        }
                    }
                }
            }
            // Escape road at EOD for tanker
            let tcu = tc as usize;
            let sc_tk = sssp.grid.step_cost[tcu] as i32;
            if sssp.grid.is_road[tcu] != 0 && tt + sc_tk <= day_steps {
                for d in 0..6 {
                    let nb = sssp.grid.neigh[tcu][d];
                    if nb >= 0 && sssp.grid.is_road[nb as usize] == 0 {
                        acts[tid].push((0, d as i32));
                        tt += sc_tk;
                        break;
                    }
                }
            }
            tk_t[ti] = tt;
        }
    }

    // Pack into FlatPlan with trailing WAIT padding
    let mut plan = FlatPlan::default();
    let mut cursor = 0usize;
    for a in 0..na {
        plan.offsets[a] = cursor as i32;
        let used_t = if agent_types[a] == 0 {
            p_t[a]
        } else {
            let ti = tankers.iter().position(|&x| x == a).unwrap_or(0);
            tk_t[ti]
        };
        for &(k, v) in &acts[a] {
            if cursor >= plan.kinds.len() {
                plan.kinds.push(0);
                plan.vals.push(0);
            }
            plan.kinds[cursor] = k;
            plan.vals[cursor] = v;
            cursor += 1;
        }
        let rem = day_steps - used_t;
        if rem > 0 {
            if cursor >= plan.kinds.len() {
                plan.kinds.push(0);
                plan.vals.push(0);
            }
            plan.kinds[cursor] = 1;
            plan.vals[cursor] = rem;
            cursor += 1;
        }
    }
    plan.offsets[na] = cursor as i32;
    plan.total_len = cursor;

    let trace = simulate_day_trace(
        &sssp.grid,
        day_steps,
        cfg.fuel_limit,
        ns,
        na,
        &cfg.cell_spot,
        &cfg.spot_chain,
        &spot_stocks[..ns],
        &agent_types[..na],
        &agent_cells[..na],
        &agent_fuels[..na],
        None,
        &plan,
        true,
    );

    if !trace.valid {
        return SeedDayOut {
            plan: make_emergency_wait_plan(na, day_steps),
            spot_tours: vec![Vec::new(); na],
        };
    }

    // Extract dense spot_tours in chronological visit order from trace
    let mut spot_tours = vec![Vec::new(); na];
    for &aid in &patrols {
        let mut seen = BitMask256::default();
        let mut seq = Vec::with_capacity(tours[aid].len() + 2);
        for frame in trace.trace_cells.iter().skip(1) {
            let c = frame[aid] as usize;
            if c < cfg.cell_spot.len() {
                let sp = cfg.cell_spot[c];
                if sp >= 0 && (sp as usize) < ns && spot_stocks[sp as usize] > 0 && !seen.get(sp) {
                    seen.set(sp);
                    seq.push(sp);
                }
            }
        }
        spot_tours[aid] = seq;
    }

    SeedDayOut { plan, spot_tours }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::GridInfo;
    use crate::sim::simulate_day_trace;

    #[test]
    fn test_seed_day_fast_styles_produce_valid_plans_and_spot_tours() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let mock_s = std::fs::read_to_string(root.join(".bench/vn/mock_contest_maps.json")).unwrap();
        let mock_j = crate::json::parse_json(&mock_s).unwrap();
        let maps = mock_j.get("maps").unwrap().as_arr().unwrap();
        let cfg = crate::wire::parse_match_config(maps[0].get("config").unwrap()).unwrap();

        let na = cfg.num_agents;
        let mut agent_types = vec![0i32; na];
        agent_types[na - 1] = 1;
        let agent_fuels = vec![cfg.fuel_limit; na];
        let road_state = vec![0i32; cfg.num_cells];
        let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &road_state));

        for style in [TacticalStyle::Blitz, TacticalStyle::Balanced, TacticalStyle::Eco] {
            let out = seed_day_fast(
                &cfg,
                &road_state,
                &cfg.spot_stock,
                &BitMask256::default(),
                &agent_types,
                &cfg.agent_starts,
                &agent_fuels,
                1,
                style,
            );
            assert_eq!(out.spot_tours.len(), na);
            assert!(out.spot_tours[na - 1].is_empty(), "tanker spot tour must be empty");
            let total_tour_spots: usize = out.spot_tours[..na - 1].iter().map(|t| t.len()).sum();
            assert!(total_tour_spots >= 15, "expected >=15 spots in tour, got {}", total_tour_spots);

            let tr = simulate_day_trace(
                &grid,
                cfg.day_steps[0],
                cfg.fuel_limit,
                cfg.num_spots,
                na,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                &agent_types,
                &cfg.agent_starts,
                &agent_fuels,
                None,
                &out.plan,
                true,
            );
            assert!(tr.valid, "seed plan invalid for {:?}: err={}", style, tr.error_code);
            assert!(tr.daily_chains >= 15, "expected >=15 daily_chains, got {}", tr.daily_chains);
        }
    }

    #[test]
    fn test_lazy_sssp_diamond_tie_break_reaches_distant_target() {
        // 8x3 hex map where two paths from src=8 ((0,1) PLAIN) reach target mid=2 ((2,0) PLAIN spot)
        // with identical composite key dist_k[2] = 515:
        //   Upper (popped earlier at d=322): 8 -> 0 (MOUNTAIN spot: 128) -> 1 (MOUNTAIN: 194) -> 2 (193) = 515, (steps=8, fuel=5)
        //   Lower (popped later at d=387):  8 -> 16 -> 17 -> 10 -> 2 (129+129+129+128) = 515, (steps=8, fuel=4)
        // Lower path pushes node 2 a second time with strictly better fuel tie-break (4 < 5).
        // Without settled-node tracking, popping node 2 twice decrements rem_targets (4 -> 2 -> 1 -> 0)
        // prematurely before reaching far_spot=7 ((7,0) PLAIN spot at dist_k=1159).
        let raw = r#"{
          "daySeconds": [30.0],
          "daySteps": [90],
          "fuelLimits": 100,
          "players": 1,
          "busyThreshold": 4,
          "jammedThreshold": 8,
          "agents": [8],
          "spots": [
            {"pos": 0, "brand": 0, "stocks": 1},
            {"pos": 2, "brand": 1, "stocks": 1},
            {"pos": 7, "brand": 2, "stocks": 1}
          ],
          "map": {
            "width": 8,
            "height": 3,
            "cells": [
              [2, 2, 0, 0, 0, 0, 0, 0],
              [0, 3, 0, 3, 3, 3, 3, 3],
              [0, 0, 3, 3, 3, 3, 3, 3]
            ]
          }
        }"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
        let road_state = vec![0i32; cfg.num_cells];
        let mut sssp = LazySssp::new(
            &cfg,
            &road_state,
            &cfg.spot_stock,
            &cfg.agent_starts,
            true,
            0,
            0,
        );
        assert_eq!(sssp.num_targets, 4);
        assert_eq!(
            sssp.dist(0, 8, 2),
            (8, 4),
            "equal-nd fuel tie-break must select lower PLAIN path (8 steps, 4 fuel)"
        );
        assert_eq!(
            sssp.dist(0, 8, 7),
            (18, 9),
            "LazySssp must not exit prematurely on duplicate tie-break pop before distant target 7"
        );
    }
}
