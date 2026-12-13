use super::*;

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

#[allow(clippy::too_many_arguments)]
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
    dfs_eod_sweep_until(
        prob, cur_c, cur_t, avail, p_cell, p_t, p_f, vis_mask, cur_val, seq, seq_len, best_val,
        best_seq, best_len, None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dfs_eod_sweep_until(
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
    deadline: Option<Instant>,
) {
    let mut nodes = 0u32;
    let _ = visit_eod_sweeps_until(
        prob,
        cur_c,
        cur_t,
        avail,
        p_cell,
        p_t,
        p_f,
        vis_mask,
        cur_val,
        seq,
        seq_len,
        deadline,
        &mut nodes,
        &mut |_, value, path| {
            if value > *best_val {
                *best_val = value;
                *best_len = path.len();
                best_seq[..path.len()].copy_from_slice(path);
            }
        },
    );
}

#[allow(clippy::too_many_arguments)]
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
    let mut nodes = 0u32;
    let _ = visit_eod_sweeps_until(
        prob, cur_c, cur_t, avail, p_cell, p_t, p_f, vis_mask, cur_val, seq, seq_len, None,
        &mut nodes, visit,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn visit_eod_sweeps_until(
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
    deadline: Option<Instant>,
    nodes: &mut u32,
    visit: &mut impl FnMut(u8, i64, &[usize]),
) -> bool {
    *nodes = nodes.wrapping_add(1);
    if (*nodes & 63) == 0 && deadline.is_some_and(|dl| Instant::now() >= dl) {
        return false;
    }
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
        if !visit_eod_sweeps_until(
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
            deadline,
            nodes,
            visit,
        ) {
            return false;
        }
    }
    true
}

#[inline]
pub(super) fn is_ultra_tight_eve(
    current_day: i32,
    next_day_steps: i32,
    num_chains: usize,
    width: i32,
    num_cells: usize,
    robust: bool,
) -> bool {
    if current_day < 1 || next_day_steps <= 0 {
        return false;
    }
    if next_day_steps <= 70 && num_chains >= 20 && width >= 24 {
        return true;
    }
    if !robust {
        return false;
    }
    let height = (num_cells as i32) / width.max(1);
    let cap = ((width + height) * 3 / 2).min(76);
    next_day_steps <= cap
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
    let ultra_tight_eve = is_ultra_tight_eve(
        current_day,
        next_day_steps,
        num_chains,
        width,
        num_cells,
        true,
    );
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
    pub q4_tight76: bool,
    pub corner_span: bool,
    pub outlier_park: bool,
    pub hk_jam_guard: bool,
}

impl SoloFlankFixes {
    /// All four fixes are on in matheuristic mode. Test builds keep them off so each
    /// unit test opts in explicitly.
    #[inline]
    pub fn resolve(matheuristic_mode: bool, is_test_build: bool) -> Self {
        if !matheuristic_mode || is_test_build {
            return Self::default();
        }
        Self { q4_tight76: true, corner_span: true, outlier_park: true, hk_jam_guard: true }
    }

    #[inline]
    pub fn for_mode(matheuristic_mode: bool) -> Self {
        Self::resolve(matheuristic_mode, cfg!(test))
    }

    #[inline(always)]
    pub fn tight_flank_cap(self) -> i32 {
        if self.q4_tight76 { 76 } else { 72 }
    }

    #[inline(always)]
    pub(super) fn quadrant_distance_threshold(self, spot_count: i32) -> i32 {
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
pub(crate) fn flank_spot_quadrant(gw: i32, gh: i32, sx: i32, sy: i32) -> Option<usize> {
    if sx == gw / 2 {
        return None;
    }
    Some(usize::from(sx > gw / 2) + 2 * usize::from(sy >= gh / 2))
}

#[inline(always)]
pub(crate) fn flank_patrol_quadrant(gw: i32, gh: i32, px: i32, py: i32) -> Option<usize> {
    if (px - gw / 2).abs() <= 3 && (py - gh / 2).abs() <= 3 {
        return None;
    }
    if px == gw / 2 {
        return None;
    }
    Some(usize::from(px > gw / 2) + 2 * usize::from(py >= gh / 2))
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
                if let Some(q) = flank_spot_quadrant(gw, gh, sx, sy) {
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
            if let Some(q) = flank_patrol_quadrant(gw, gh, px, py) {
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
        let Some(q) = flank_spot_quadrant(gw, gh, sx, sy) else {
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

pub(super) fn endpoint_flank_rank_penalty(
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
