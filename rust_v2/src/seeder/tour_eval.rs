use super::*;

#[derive(Clone)]
pub(super) struct RoutePlanEval {
    pub(super) steps: i32,
    pub(super) end_fuel: i32,
    pub(super) mid_refuel: [i16; 2],
    pub(super) leg_slots: Vec<usize>,
}

#[inline]
pub(super) fn ensure_node_row(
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
pub(super) fn calc_tour_min_s0(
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
pub(super) fn eval_patrol_tour_cost(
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

pub(super) fn eval_patrol_tour(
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
pub(super) fn dfs_seed_eod_sweep(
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
