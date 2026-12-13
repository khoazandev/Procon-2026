use super::*;

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_solo_stage_flank_pen(
    smap: &SoloSpotFlankMap,
    gw: i32,
    gh: i32,
    n_cells: usize,
    num_spots: usize,
    spot_cell: &[i32],
    spot_stocks: &[i32],
    pc_arr: &[i32],
) -> i64 {
    let pstate = eval_patrol_flank_state(
        gw,
        gh,
        n_cells,
        num_spots,
        spot_cell,
        spot_stocks,
        pc_arr,
        |pc, sc| hex_cell_dist(gw, pc, sc) * 2,
    );
    let mut pen = 0i64;
    for fi in 0..4 {
        if smap.f_ch[fi] >= 4 && pstate.f_p[fi] == 0 {
            pen += 850_000;
        }
    }
    for q in 0..4 {
        if smap.q_ch[q] >= 3 && pstate.strict_qp[q] == 0 && pstate.q_worst_d[q] >= 18 {
            pen += 950_000 + (pstate.q_worst_d[q] - 18) as i64 * 45_000;
        } else if pstate.q_worst_d[q] >= 22 {
            pen += (pstate.q_worst_d[q] - 20) as i64 * 85_000;
        }
    }
    let active_s_cnt = smap.q_ch[0] + smap.q_ch[1] + smap.q_ch[2] + smap.q_ch[3];
    let east_ch = smap.q_ch[1] + smap.q_ch[3];
    let east_p = pstate.strict_qp[1] + pstate.strict_qp[3];
    if active_s_cnt >= 20
        && east_ch >= 4
        && east_ch <= (active_s_cnt * 28) / 100
        && east_p >= 2
        && smap.east_compact_y
    {
        pen += (east_p - 1) as i64 * 950_000;
    }
    let west_ch = smap.q_ch[0] + smap.q_ch[2];
    let west_p = pstate.strict_qp[0] + pstate.strict_qp[2];
    if active_s_cnt >= 20
        && west_ch >= 4
        && west_ch <= (active_s_cnt * 28) / 100
        && west_p >= 2
        && smap.west_compact_y
    {
        pen += (west_p - 1) as i64 * 950_000;
    }
    pen += pstate.close_pairs as i64 * 450_000;
    pen
}

#[cfg(test)]
pub(crate) fn solo_terminal_variants(
    prob: &SolverProblem,
    plan: &FlatPlan,
    trace: &SimTraceResult,
    missing: &BitMask256,
    solo_fixes: SoloFlankFixes,
) -> Vec<FlatPlan> {
    solo_terminal_variants_with(prob, plan, trace, missing, None, solo_fixes)
}

pub(crate) fn solo_terminal_variants_until(
    prob: &SolverProblem,
    plan: &FlatPlan,
    trace: &SimTraceResult,
    missing: &BitMask256,
    deadline: Option<Instant>,
) -> Vec<FlatPlan> {
    let solo_fixes = SoloFlankFixes::for_mode(prob.matheuristic_mode);
    solo_terminal_variants_with(prob, plan, trace, missing, deadline, solo_fixes)
}

pub(super) fn solo_terminal_variants_with(
    prob: &SolverProblem,
    plan: &FlatPlan,
    trace: &SimTraceResult,
    missing: &BitMask256,
    deadline: Option<Instant>,
    solo_fixes: SoloFlankFixes,
) -> Vec<FlatPlan> {
    let expired = || deadline.is_some_and(|until| Instant::now() >= until);
    let gw = prob.grid.w.max(1);
    let mut ch_spot_cell = [-1i32; 256];
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] > 0 {
            let ch = prob.spot_chain[s];
            if ch >= 0 && (ch as usize) < 256 && ch_spot_cell[ch as usize] < 0 {
                ch_spot_cell[ch as usize] = prob.spot_cell[s];
            }
        }
    }
    let use_cong_miss_d = prob.matheuristic_mode && prob.fragile_roads && prob.current_day >= 2;
    let miss_chain_d = |cell: i32, fuel: i32, chain: usize| -> i32 {
        let base_d = i32::from(prob.base_chain_dist[cell as usize * prob.num_chains + chain]);
        let eff_d = if use_cong_miss_d && chain < 256 && ch_spot_cell[chain] >= 0 {
            base_d.max((crate::solver::hex_cell_dist(gw, cell, ch_spot_cell[chain]) * 7) / 4)
        } else {
            base_d
        };
        eff_d + (prob.danger_fuel_line - fuel).max(0) / 2
    };
    let distance = |aid: usize, cell: i32, fuel: i32, chain: usize| {
        let mut closest = miss_chain_d(cell, fuel, chain);
        for &other in &prob.patrol_ids[..prob.num_patrols] {
            if other != aid {
                let d = miss_chain_d(trace.end_cells[other], trace.end_fuels[other], chain);
                closest = closest.min(d);
            }
        }
        closest
    };
    let missing: Vec<_> = (0..prob.num_chains).filter(|&c| missing.get(c as i32)).collect();
    let mut base_actions: Vec<_> = (0..prob.num_agents).map(|aid| unpack_agent_actions(plan, aid)).collect();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        while base_actions[aid].len() >= 2 {
            let n_act = base_actions[aid].len();
            if base_actions[aid][n_act - 1].0 == 1 && base_actions[aid][n_act - 2].0 == 1 {
                let w_tail = base_actions[aid].pop().unwrap().1;
                base_actions[aid][n_act - 2].1 += w_tail;
            } else {
                break;
            }
        }
    }

    let min_keep_f = if prob.matheuristic_mode && prob.next_day_steps <= solo_fixes.tight_reserve_cap() {
        prob.danger_fuel_line.max(32)
    } else {
        prob.danger_fuel_line.max(16)
    };
    let n_cells = prob.grid.n;
    let mut variants = Vec::new();
    if n_cells == 0 {
        return variants;
    }

    let gh = (n_cells as i32 / gw).max(1);
    let use_flank_stage = prob.matheuristic_mode
        && prob.num_patrols >= 4
        && gw >= 24
        && gh >= 24
        && prob.next_day_steps <= solo_fixes.tight_flank_cap()
        && !prob.base_chain_dist.is_empty();
    let stage_map = use_flank_stage.then(|| {
        SoloSpotFlankMap::build(
            gw,
            gh,
            prob.num_spots,
            &prob.spot_cell,
            &prob.spot_stock,
            solo_fixes,
        )
    });
    let flank_stage_pen = |pc_arr: &[i32]| -> i64 {
        let Some(ref smap) = stage_map else {
            return 0;
        };
        compute_solo_stage_flank_pen(
            smap,
            gw,
            gh,
            n_cells,
            prob.num_spots,
            &prob.spot_cell,
            &prob.spot_stock,
            pc_arr,
        )
    };

    let eod_stage_disp = |pc_arr: &[i32], pf_arr: &[i32]| -> i64 {
        compute_eod_dispersion_pen(
            &prob.base_chain_dist,
            &prob.spot_cell[..prob.num_spots],
            &prob.spot_chain[..prob.num_spots],
            prob.num_spots,
            prob.grid.w,
            prob.grid.n,
            prob.num_chains,
            prob.current_day.max(2),
            prob.danger_fuel_line,
            prob.horizon_min_steps,
            prob.next_day_steps,
            &prob.match_chain_mask,
            &trace.daily_chain_mask,
            pc_arr,
            pf_arr,
        )
    };

    // 1. Joint Multi-Patrol Coordinated Off-Road (`tag = 100`) & Jam-Safe Road-Bridge (`tag = 101`) Repositioning!
    if prob.num_patrols >= 2 {
        let mut p_order: Vec<(i32, usize, usize, i32, i32)> = Vec::with_capacity(prob.num_patrols);
        let mut pc_init = [0i32; MAX_AGENTS];
        let mut pf_init = [0i32; MAX_AGENTS];
        for (pi, &aid) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
            pc_init[pi] = trace.end_cells[aid];
            pf_init[pi] = trace.end_fuels[aid];
            if let Some(&(1, wait)) = base_actions[aid].last() {
                let tail_start = prob.day_steps - wait;
                let last_fill = (tail_start.max(0) as usize + 1..trace.trace_fuels.len())
                    .rev()
                    .find(|&t| trace.trace_fuels[t][aid] > trace.trace_fuels[t - 1][aid])
                    .map_or(tail_start, |t| t as i32);
                let slack = prob.day_steps - last_fill;
                if slack >= 2 && trace.end_fuels[aid] > min_keep_f {
                    p_order.push((slack, pi, aid, wait, slack));
                }
            }
        }
        p_order.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let allow_joint_bridge = prob.matheuristic_mode
            && (prob.current_day >= 1 && prob.next_day_steps <= solo_fixes.tight_flank_cap());
        let jam_cap_j = prob.jam_th * (prob.players.max(1) as f64);

        for joint_bridge in [false, true] {
            if joint_bridge && !allow_joint_bridge {
                continue;
            }
            let mut pc_joint = pc_init;
            let mut pf_joint = pf_init;
            let mut live_stays: Vec<i32> = (0..n_cells)
                .map(|c| trace.stays.get(c).copied().unwrap_or(0))
                .collect();
            let mut joint_actions = base_actions.clone();
            let mut moved_cnt = 0usize;
            for &(_, pi, aid, wait, slack) in &p_order {
                if expired() {
                    return variants;
                }
                let origin = pc_joint[pi];
                let fuel = pf_joint[pi];
                let mut dist_w = vec![i32::MAX; n_cells];
                let mut dist_s = vec![i32::MAX; n_cells];
                let mut dist_f = vec![i32::MAX; n_cells];
                let mut par_c = vec![-1i32; n_cells];
                let mut par_d = vec![-1i8; n_cells];
                let mut heap = std::collections::BinaryHeap::new();
                let orig_u = origin as usize;
                dist_w[orig_u] = 0;
                dist_s[orig_u] = 0;
                dist_f[orig_u] = 0;
                heap.push(std::cmp::Reverse((0i32, 0i32, orig_u)));
                while let Some(std::cmp::Reverse((cw, cs, u))) = heap.pop() {
                    if cw > dist_w[u] {
                        continue;
                    }
                    let cf = dist_f[u];
                    let sc = i32::from(prob.grid.step_cost[u]);
                    let fc = i32::from(prob.grid.fuel_cost[u]);
                    if cs + sc > slack || fuel - (cf + fc) < min_keep_f {
                        continue;
                    }
                    for dir in 0..6usize {
                        let nxt = prob.grid.neigh[u][dir];
                        if nxt < 0 {
                            continue;
                        }
                        let v = nxt as usize;
                        if prob.grid.is_pond[v] != 0 {
                            continue;
                        }
                        let mut extra_w = 0i32;
                        if prob.grid.is_road[v] != 0 {
                            if !joint_bridge {
                                continue;
                            }
                            let prev_c = if prob.current_day >= 2 {
                                prob.prev_road_stays[v]
                            } else {
                                0
                            };
                            let sc_v = i32::from(prob.grid.step_cost[v]);
                            if ((prev_c + live_stays[v] + sc_v) as f64) >= jam_cap_j {
                                continue;
                            }
                            extra_w = if prev_c + live_stays[v] == 0 { 6 } else { 14 };
                        }
                        let nw = cw + sc * 4 + fc + extra_w;
                        if nw < dist_w[v] {
                            dist_w[v] = nw;
                            dist_s[v] = cs + sc;
                            dist_f[v] = cf + fc;
                            par_c[v] = u as i32;
                            par_d[v] = dir as i8;
                            heap.push(std::cmp::Reverse((nw, cs + sc, v)));
                        }
                    }
                }
                let cur_disp = eod_stage_disp(&pc_joint[..prob.num_patrols], &pf_joint[..prob.num_patrols]);
                let cur_fpen = flank_stage_pen(&pc_joint[..prob.num_patrols]);
                let orig_miss: i32 = missing
                    .iter()
                    .map(|&ch| {
                        let mut cl = miss_chain_d(origin, fuel, ch);
                        for opi in 0..prob.num_patrols {
                            if opi != pi {
                                cl = cl.min(miss_chain_d(pc_joint[opi], pf_joint[opi], ch));
                            }
                        }
                        cl
                    })
                    .sum();
                let mut best_jc = -1i32;
                let mut best_jgain = 22_000i64;
                for c in 0..n_cells {
                    if c % 32 == 0 && expired() {
                        return variants;
                    }
                    let ci = c as i32;
                    if ci == origin || dist_s[c] > slack || prob.grid.is_road[c] != 0 {
                        continue;
                    }
                    let rem_f = fuel - dist_f[c];
                    if rem_f < min_keep_f {
                        continue;
                    }
                    let mut pc_try = pc_joint;
                    let mut pf_try = pf_joint;
                    pc_try[pi] = ci;
                    pf_try[pi] = rem_f;
                    let ndisp = eod_stage_disp(&pc_try[..prob.num_patrols], &pf_try[..prob.num_patrols]);
                    let nfpen = flank_stage_pen(&pc_try[..prob.num_patrols]);
                    let new_miss: i32 = missing
                        .iter()
                        .map(|&ch| {
                            let mut cl = miss_chain_d(ci, rem_f, ch);
                            for opi in 0..prob.num_patrols {
                                if opi != pi {
                                    cl = cl.min(miss_chain_d(pc_joint[opi], pf_joint[opi], ch));
                                }
                            }
                            cl
                        })
                        .sum();
                    let f_cost = if prob.matheuristic_mode {
                        (dist_f[c] as i64) * 3_500
                    } else {
                        0
                    };
                    let jgain = (orig_miss - new_miss) as i64 * 75_000
                        + (cur_disp - ndisp)
                        + (cur_fpen - nfpen)
                        - f_cost;
                    if jgain > best_jgain {
                        best_jgain = jgain;
                        best_jc = ci;
                    }
                }
                if best_jc >= 0 {
                    let mut dirs: Vec<i32> = Vec::new();
                    let mut path_cells: Vec<usize> = Vec::new();
                    let mut cur = best_jc;
                    while cur != origin && cur >= 0 {
                        path_cells.push(cur as usize);
                        let d = par_d[cur as usize];
                        let p = par_c[cur as usize];
                        if d < 0 || p < 0 {
                            dirs.clear();
                            break;
                        }
                        dirs.push(d as i32);
                        cur = p;
                    }
                    if !dirs.is_empty() {
                        dirs.reverse();
                        if joint_bridge {
                            for &vc in &path_cells {
                                if prob.grid.is_road[vc] != 0 {
                                    live_stays[vc] += i32::from(prob.grid.step_cost[vc]).max(1);
                                }
                            }
                        }
                        let final_s = dist_s[best_jc as usize];
                        joint_actions[aid].pop();
                        push_coalesced_act(&mut joint_actions[aid], 1, wait - slack);
                        for d_mv in dirs {
                            joint_actions[aid].push((0, d_mv));
                        }
                        push_coalesced_act(&mut joint_actions[aid], 1, slack - final_s);
                        pc_joint[pi] = best_jc;
                        pf_joint[pi] = fuel - dist_f[best_jc as usize];
                        moved_cnt += 1;
                    }
                }
            }
            if moved_cnt >= 1 {
                if let Some(jplan) = pack_and_pad_plan(
                    &prob.grid,
                    prob.num_agents,
                    prob.day_steps,
                    &prob.agent_cell[..prob.num_agents],
                    &joint_actions,
                ) {
                    variants.push(jplan);
                }
            }
        }
    }

    if prob.matheuristic_mode
        && solo_fixes.outlier_park
        && !prob.is_last_day
        && prob.next_day_steps > 0
        && prob.next_day_steps <= solo_fixes.tight_reserve_cap()
    {
        let outlier_spots = find_outlier_spots(prob);
        let jam_cap_j = prob.jam_th * (prob.players.max(1) as f64);
        let mut pc_base_out = [0i32; MAX_AGENTS];
        let mut pf_base_out = [0i32; MAX_AGENTS];
        for (pi_k, &ak) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
            pc_base_out[pi_k] = trace.end_cells[ak];
            pf_base_out[pi_k] = trace.end_fuels[ak];
        }
        for s_out in outlier_spots {
            if expired() {
                return variants;
            }
            let out_c = prob.spot_cell[s_out];
            if prob.patrol_ids[..prob.num_patrols].iter().any(|&p| {
                trace.end_cells[p] >= 0 && hex_cell_dist(gw, trace.end_cells[p], out_c) <= 6
            }) {
                continue;
            }
            let mut best_walk: Option<((i32, i64, i32), usize, i32, i32, Vec<i32>, i32)> = None;
            for (my_pi, &aid) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
                if expired() {
                    return variants;
                }
                let Some(&(1, wait)) = base_actions[aid].last() else { continue };
                let tail_start = prob.day_steps - wait;
                let last_fill = (tail_start.max(0) as usize + 1..trace.trace_fuels.len())
                    .rev()
                    .find(|&t| trace.trace_fuels[t][aid] > trace.trace_fuels[t - 1][aid])
                    .map_or(tail_start, |t| t as i32);
                let slack = prob.day_steps - last_fill;
                let origin = trace.end_cells[aid];
                let fuel = trace.end_fuels[aid];
                if slack < 2 || fuel <= min_keep_f || origin < 0 {
                    continue;
                }
                let mut dist_w = vec![i32::MAX; n_cells];
                let mut dist_s = vec![i32::MAX; n_cells];
                let mut dist_f = vec![i32::MAX; n_cells];
                let mut par_c = vec![-1i32; n_cells];
                let mut par_d = vec![-1i8; n_cells];
                let mut heap = std::collections::BinaryHeap::new();
                let orig_u = origin as usize;
                dist_w[orig_u] = 0;
                dist_s[orig_u] = 0;
                dist_f[orig_u] = 0;
                heap.push(std::cmp::Reverse((0i32, 0i32, orig_u)));
                while let Some(std::cmp::Reverse((cw, cs, u))) = heap.pop() {
                    if cw > dist_w[u] {
                        continue;
                    }
                    let cf = dist_f[u];
                    let sc = i32::from(prob.grid.step_cost[u]);
                    let fc = i32::from(prob.grid.fuel_cost[u]);
                    if cs + sc > slack || fuel - (cf + fc) < min_keep_f {
                        continue;
                    }
                    for dir in 0..6usize {
                        let nxt = prob.grid.neigh[u][dir];
                        if nxt < 0 {
                            continue;
                        }
                        let v = nxt as usize;
                        if prob.grid.is_pond[v] != 0 {
                            continue;
                        }
                        let mut extra_w = 0i32;
                        if prob.grid.is_road[v] != 0 {
                            let prev_c = if prob.current_day >= 2 {
                                prob.prev_road_stays[v]
                            } else {
                                0
                            };
                            let live_s = trace.stays.get(v).copied().unwrap_or(0);
                            let sc_v = i32::from(prob.grid.step_cost[v]);
                            if ((prev_c + live_s + sc_v) as f64) >= jam_cap_j {
                                continue;
                            }
                            extra_w = if prev_c + live_s == 0 { 6 } else { 14 };
                        }
                        let nw = cw + sc * 4 + fc + extra_w;
                        if nw < dist_w[v] {
                            dist_w[v] = nw;
                            dist_s[v] = cs + sc;
                            dist_f[v] = cf + fc;
                            par_c[v] = u as i32;
                            par_d[v] = dir as i8;
                            heap.push(std::cmp::Reverse((nw, cs + sc, v)));
                        }
                    }
                }
                for c in 0..n_cells {
                    if c % 32 == 0 && expired() {
                        return variants;
                    }
                    let ci = c as i32;
                    if ci == origin || dist_s[c] > slack || prob.grid.is_road[c] != 0 {
                        continue;
                    }
                    let hd = hex_cell_dist(gw, ci, out_c);
                    if hd > 2 {
                        continue;
                    }
                    let rem_f = fuel - dist_f[c];
                    if rem_f < min_keep_f {
                        continue;
                    }
                    let mut pc_try = pc_base_out;
                    let mut pf_try = pf_base_out;
                    pc_try[my_pi] = ci;
                    pf_try[my_pi] = rem_f;
                    let post_pen = eod_stage_disp(&pc_try[..prob.num_patrols], &pf_try[..prob.num_patrols])
                        + flank_stage_pen(&pc_try[..prob.num_patrols])
                        - (rem_f as i64) * 3_500;
                    let key = (hd, post_pen, dist_w[c]);
                    if best_walk.as_ref().is_none_or(|b| key < b.0) {
                        let mut dirs = Vec::new();
                        let mut cur = ci;
                        while cur != origin && cur >= 0 {
                            let d = par_d[cur as usize];
                            let p = par_c[cur as usize];
                            if d < 0 || p < 0 {
                                dirs.clear();
                                break;
                            }
                            dirs.push(d as i32);
                            cur = p;
                        }
                        if !dirs.is_empty() {
                            dirs.reverse();
                            best_walk = Some((key, aid, wait, slack, dirs, dist_s[c]));
                        }
                    }
                }
            }
            if let Some((_, aid, wait, slack, dirs, final_s)) = best_walk {
                let saved = base_actions[aid].clone();
                base_actions[aid].pop();
                push_coalesced_act(&mut base_actions[aid], 1, wait - slack);
                for d_mv in dirs {
                    base_actions[aid].push((0, d_mv));
                }
                push_coalesced_act(&mut base_actions[aid], 1, slack - final_s);
                if let Some(out_plan) = pack_and_pad_plan(
                    &prob.grid,
                    prob.num_agents,
                    prob.day_steps,
                    &prob.agent_cell[..prob.num_agents],
                    &base_actions,
                ) {
                    variants.push(out_plan);
                }
                base_actions[aid] = saved;
            }
        }
    }

    // 2. Single-Patrol Jam-Safe Reachability Dijkstra Sprints (sorted globally by descending gain!)
    let mut single_scored: Vec<(i64, FlatPlan)> = Vec::new();
    'patrols: for &aid in &prob.patrol_ids[..prob.num_patrols] {
        if expired() {
            break;
        }
        let Some(&(1, wait)) = base_actions[aid].last() else { continue };
        let tail_start = prob.day_steps - wait;
        let last_fill = (tail_start.max(0) as usize + 1..trace.trace_fuels.len())
            .rev()
            .find(|&t| trace.trace_fuels[t][aid] > trace.trace_fuels[t - 1][aid])
            .map_or(tail_start, |t| t as i32);
        let slack = prob.day_steps - last_fill;
        let origin = trace.end_cells[aid];
        let fuel = trace.end_fuels[aid];
        let original: i32 = missing.iter().map(|&ch| distance(aid, origin, fuel, ch)).sum();
        if slack >= 2 && fuel > min_keep_f {
            let mut pc_base = [0i32; MAX_AGENTS];
            let mut pf_base = [0i32; MAX_AGENTS];
            let mut my_pi = usize::MAX;
            for (pi_k, &ak) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
                pc_base[pi_k] = trace.end_cells[ak];
                pf_base[pi_k] = trace.end_fuels[ak];
                if ak == aid {
                    my_pi = pi_k;
                }
            }
            let base_disp = if my_pi < prob.num_patrols {
                eod_stage_disp(&pc_base[..prob.num_patrols], &pf_base[..prob.num_patrols])
                    + flank_stage_pen(&pc_base[..prob.num_patrols])
            } else {
                0
            };
            let allow_bridge = prob.current_day >= 2 || prob.next_day_steps <= 68;
            let jam_cap = prob.jam_th * (prob.players.max(1) as f64);
            let mut emitted_cells: Vec<i32> = Vec::with_capacity(6);

            for bridge_mode in [false, true] {
                if expired() {
                    break 'patrols;
                }
                if bridge_mode && !allow_bridge {
                    continue;
                }
                let mut dist_w = vec![i32::MAX; n_cells];
                let mut dist_s = vec![i32::MAX; n_cells];
                let mut dist_f = vec![i32::MAX; n_cells];
                let mut par_c = vec![-1i32; n_cells];
                let mut par_d = vec![-1i8; n_cells];
                let mut heap = std::collections::BinaryHeap::new();

                let orig_u = origin as usize;
                dist_w[orig_u] = 0;
                dist_s[orig_u] = 0;
                dist_f[orig_u] = 0;
                heap.push(std::cmp::Reverse((0i32, 0i32, orig_u)));

                while let Some(std::cmp::Reverse((cw, cs, u))) = heap.pop() {
                    if cw > dist_w[u] {
                        continue;
                    }
                    let cf = dist_f[u];
                    let sc = i32::from(prob.grid.step_cost[u]);
                    let fc = i32::from(prob.grid.fuel_cost[u]);
                    if cs + sc > slack || fuel - (cf + fc) < min_keep_f {
                        continue;
                    }
                    for dir in 0..6usize {
                        let nxt = prob.grid.neigh[u][dir];
                        if nxt < 0 {
                            continue;
                        }
                        let v = nxt as usize;
                        if prob.grid.is_pond[v] != 0 {
                            continue;
                        }
                        let mut extra_w = 0i32;
                        if prob.grid.is_road[v] != 0 {
                            if !bridge_mode {
                                continue;
                            }
                            let prev_c = if prob.current_day >= 2 {
                                prob.prev_road_stays[v]
                            } else {
                                0
                            };
                            let base_cur = trace.stays.get(v).copied().unwrap_or(0);
                            let sc_v = i32::from(prob.grid.step_cost[v]);
                            if ((prev_c + base_cur + sc_v) as f64) >= jam_cap {
                                continue;
                            }
                            extra_w = 3;
                        }
                        let nw = cw + sc * 4 + fc + extra_w;
                        if nw < dist_w[v] {
                            dist_w[v] = nw;
                            dist_s[v] = cs + sc;
                            dist_f[v] = cf + fc;
                            par_c[v] = u as i32;
                            par_d[v] = dir as i8;
                            heap.push(std::cmp::Reverse((nw, cs + sc, v)));
                        }
                    }
                }

                let mut best_miss_c = -1i32;
                let mut best_miss_val = original;
                let mut best_miss_prio = 0i64;
                let mut best_disp_c = -1i32;
                let mut best_disp_gain = 18_000i64;

                for c in 0..n_cells {
                    if c % 32 == 0 && expired() {
                        break 'patrols;
                    }
                    let ci = c as i32;
                    if ci == origin || dist_s[c] > slack || prob.grid.is_road[c] != 0 {
                        continue;
                    }
                    let rem_f = fuel - dist_f[c];
                    if rem_f < min_keep_f {
                        continue;
                    }
                    let mut d_gain = 0i64;
                    if my_pi < prob.num_patrols {
                        let mut pc_try = pc_base;
                        let mut pf_try = pf_base;
                        pc_try[my_pi] = ci;
                        pf_try[my_pi] = rem_f;
                        let new_disp = eod_stage_disp(&pc_try[..prob.num_patrols], &pf_try[..prob.num_patrols])
                            + flank_stage_pen(&pc_try[..prob.num_patrols]);
                        d_gain = base_disp - new_disp - (dist_f[c] as i64) * 3_500;
                        if d_gain > best_disp_gain {
                            best_disp_gain = d_gain;
                            best_disp_c = ci;
                        }
                    }
                    if !missing.is_empty() {
                        let m_val: i32 = missing.iter().map(|&ch| distance(aid, ci, rem_f, ch)).sum();
                        if m_val < best_miss_val && d_gain >= -80_000 {
                            best_miss_val = m_val;
                            best_miss_c = ci;
                            best_miss_prio = (original - m_val) as i64 * 85_000 + d_gain.max(0);
                        }
                    }
                }

                for (cand_c, prio) in [(best_miss_c, best_miss_prio), (best_disp_c, best_disp_gain)] {
                    if cand_c < 0 || emitted_cells.contains(&cand_c) {
                        continue;
                    }
                    emitted_cells.push(cand_c);
                    let mut dirs: Vec<i32> = Vec::new();
                    let mut cur = cand_c;
                    while cur != origin && cur >= 0 {
                        let d = par_d[cur as usize];
                        let p = par_c[cur as usize];
                        if d < 0 || p < 0 {
                            dirs.clear();
                            break;
                        }
                        dirs.push(d as i32);
                        cur = p;
                    }
                    if dirs.is_empty() {
                        continue;
                    }
                    dirs.reverse();
                    let final_s = dist_s[cand_c as usize];
                    let saved = base_actions[aid].clone();
                    base_actions[aid].pop();
                    push_coalesced_act(&mut base_actions[aid], 1, wait - slack);
                    for d_mv in dirs {
                        base_actions[aid].push((0, d_mv));
                    }
                    push_coalesced_act(&mut base_actions[aid], 1, slack - final_s);
                    if let Some(next) = pack_and_pad_plan(
                        &prob.grid,
                        prob.num_agents,
                        prob.day_steps,
                        &prob.agent_cell[..prob.num_agents],
                        &base_actions,
                    ) {
                        let mode_pen = if bridge_mode { 15_000 } else { 0 };
                        single_scored.push((prio - mode_pen, next));
                    }
                    base_actions[aid] = saved;
                }
            }
        }
    }
    single_scored.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    for (_, pl) in single_scored.into_iter().take(8) {
        variants.push(pl);
    }
    variants
}
