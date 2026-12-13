use super::*;

pub(super) const HEAP_CAP: usize = MAX_CELLS * 6 + 8;

#[inline]
pub(super) fn box_arr<T: Copy, const N: usize>(val: T) -> Box<[T; N]> {
    vec![val; N].into_boxed_slice().try_into().unwrap_or_else(|_| unreachable!())
}

pub(super) struct LazySssp {
    pub(super) n: usize,
    pub(super) grid: Box<GridInfo>,
    pub(super) is_target: Box<[u8; MAX_CELLS]>,
    pub(super) num_targets: usize,
    pub(super) enter_delta: [Box<[i32; MAX_CELLS]>; 3],
    pub(super) modes: [i32; 3], // 0: primary patrol, 1: eco patrol (1), 2: tanker (2)
    pub(super) slot_map: Box<[i32; 3 * MAX_CELLS]>,
    pub(super) num_entries: usize,
    pub(super) slab_valid: Vec<u8>,
    pub(super) slab_steps: Vec<i32>,
    pub(super) slab_fuel: Vec<i32>,
    pub(super) slab_pcell: Vec<i16>,
    pub(super) slab_pdir: Vec<i8>,
    pub(super) dist_k: Box<[u32; MAX_CELLS]>,
    pub(super) seen_gen: Box<[u32; MAX_CELLS]>,
    pub(super) gen_id: u32,
    pub(super) pool_node: Vec<u16>,
    pub(super) pool_dist: Vec<u32>,
    pub(super) pool_next: Vec<i32>,
}

impl LazySssp {
    pub(super) fn new(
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
    pub(super) fn ensure(&mut self, slot: usize, src: usize) -> usize {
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
    pub(super) fn dist(&mut self, slot: usize, u: i32, v: i32) -> (i32, i32) {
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

    pub(super) fn path_dirs(&mut self, slot: usize, u: i32, v: i32) -> Option<(Vec<i32>, i32, i32)> {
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
