use super::*;

pub(crate) fn two_day_tanker_parking_variants(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    trace: &SimTraceResult,
) -> Vec<FlatPlan> {
    if prob.num_tankers == 0 || prob.num_patrols == 0 {
        return Vec::new();
    }
    let patrols = &prob.patrol_ids[..prob.num_patrols];
    let mut actions: Vec<_> = (0..prob.num_agents)
        .map(|aid| unpack_agent_actions(base_plan, aid))
        .collect();
    let mut patrol_stop = [0; MAX_AGENTS];
    for &aid in patrols {
        patrol_stop[aid] = extract_move_prefix_info(prob, aid, &actions[aid], trace).2;
    }
    let locked_until = required_tanker_prefixes(prob, trace, &patrol_stop);
    let mut variants = Vec::new();
    for (ti, &tid) in prob.tanker_ids[..prob.num_tankers].iter().enumerate() {
        let (prefix, from, step) = extract_step_aligned_prefix(
            &prob.grid, prob.agent_cell[tid], &actions[tid], locked_until[ti],
        );
        let can_park = |cell: i32| prob.t_steps(from, cell) <= prob.day_steps - step;
        let center = (0..prob.grid.n as i32)
            .filter(|&c| prob.grid.is_pond[c as usize] == 0 && can_park(c))
            .min_by_key(|&c| {
                let spread: i32 = patrols.iter()
                    .map(|&aid| hex_cell_dist(prob.grid.w, c, trace.end_cells[aid]))
                    .sum();
                (spread, prob.grid.is_road[c as usize], prob.t_steps(from, c))
            });
        let low_fuel_stop = patrols.iter().copied()
            .filter(|&aid| {
                trace.end_fuels[aid] < prob.fuel_limit && can_park(trace.end_cells[aid])
            })
            .min_by_key(|&aid| (trace.end_fuels[aid], prob.t_steps(from, trace.end_cells[aid])))
            .map(|aid| trace.end_cells[aid]);

        for target in [center, low_fuel_stop].into_iter().flatten() {
            let mut suffix = prefix.clone();
            let mut time = step;
            if append_tk_path_vec(prob, from, target, prob.day_steps, &mut time, &mut suffix)
                != target
            {
                continue;
            }
            let saved = std::mem::replace(&mut actions[tid], suffix);
            variants.extend(pack_and_pad_plan(
                &prob.grid,
                prob.num_agents,
                prob.day_steps,
                &prob.agent_cell[..prob.num_agents],
                &actions,
            ));
            actions[tid] = saved;
        }
    }
    variants
}

pub fn upgrade_tanker_sweep_and_chase(prob: &SolverProblem, base_plan: &FlatPlan) -> Vec<FlatPlan> {
    upgrade_tanker_sweep_and_chase_until(prob, base_plan, None)
}

pub fn upgrade_tanker_sweep_and_chase_until(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    deadline: Option<Instant>,
) -> Vec<FlatPlan> {
    let expired = || deadline.is_some_and(|dl| Instant::now() >= dl);
    if prob.num_tankers == 0 || prob.num_patrols == 0 || expired() {
        return Vec::new();
    }
    let tr0 = simulate_prob_trace(prob, base_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 1 || expired() {
        return Vec::new();
    }

    let base_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(base_plan, a))
        .collect();

    let mut p_moves: Vec<Vec<(i32, i32)>> = vec![Vec::new(); MAX_AGENTS];
    let mut p_end_c = [0i32; MAX_AGENTS];
    let mut p_stop_t = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let (mv, ec, st) = extract_move_prefix_info(prob, aid, &base_acts[aid], &tr0);
        p_moves[aid] = mv;
        p_end_c[aid] = ec;
        p_stop_t[aid] = st;
    }

    let t_lock = required_tanker_prefixes(prob, &tr0, &p_stop_t);

    let mut tk_prefixes = Vec::with_capacity(prob.num_tankers);
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        tk_prefixes.push(extract_step_aligned_prefix(
            &prob.grid,
            prob.agent_cell[tid],
            &base_acts[tid],
            t_lock[ti],
        ));
    }

    let mut p_pre_f = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        p_pre_f[aid] = compute_pre_eod_fuel(prob, aid, &p_moves[aid], p_stop_t[aid], &t_lock, &tr0);
    }

    let mut out_variants = Vec::new();

    // Keep the greedy sweep when testing the joint schedule over parked patrols,
    // plus an off-road-clean EOD sweep (`offroad_only = true`) so fragile-road days never forfeit EOD refuels!
    let compare_joint = prob.num_tankers == 2;
    let try_clean_offroad = prob.has_tanker_detour_paths()
        && !prob.is_last_day
        && (prob.fragile_roads || prob.eve_of_bottleneck);
    let mut sweep_configs: Vec<(bool, bool)> = vec![(false, false)];
    if compare_joint {
        sweep_configs.push((true, false));
    }
    if try_clean_offroad {
        sweep_configs.push((false, true));
    }
    for (joint, offroad_only) in sweep_configs {
        if expired() {
            break;
        }
        let (swept, _) = emit_tanker_eod_sweep_until(
            prob,
            &tk_prefixes,
            &p_end_c,
            &p_stop_t,
            &p_pre_f,
            joint,
            offroad_only,
            deadline,
        );
        if expired() {
            break;
        }
        let mut acts = base_acts.clone();
        for (ti, actions) in swept.into_iter().enumerate() {
            acts[prob.tanker_ids[ti]] = actions;
        }
        if let Some(plan) = pack_and_pad_plan(
            &prob.grid, prob.num_agents, prob.day_steps, &prob.agent_cell[..prob.num_agents], &acts,
        ) {
            if compare_joint && joint {
                if expired() {
                    break;
                }
                let started = trace_joint_eod().then(Instant::now);
                let valid = simulate_prob_trace(prob, &plan).valid;
                if let Some(started) = started {
                    eprintln!(
                        "[tanker-eod] day={} joint={joint} strict_ns={} valid={valid}",
                        prob.current_day,
                        started.elapsed().as_nanos(),
                    );
                }
                if !valid {
                    continue;
                }
            }
            out_variants.push(plan);
        }
    }

    // Variant B: Dynamic in-flight intercept along t = t_lock+1 .. day_steps + post-chase dfs_eod_sweep
    // Precompute cumulative fuel burned by each patrol up to step t along its fixed move prefix
    let ds_u = prob.day_steps as usize;
    let mut rem_burn_after: Vec<Vec<i32>> = vec![Vec::new(); MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let mut burn_at = vec![0i32; ds_u + 1];
        let mut cur_c = prob.agent_cell[aid];
        let mut cur_t = 0i32;
        for &(k, v) in &p_moves[aid] {
            if k == 1 {
                cur_t += v.max(1);
            } else if k == 0 {
                let cu = cur_c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][v as usize];
                if nb < 0 || (cur_t + sc) as usize > ds_u {
                    break;
                }
                cur_t += sc;
                burn_at[cur_t as usize] += fc;
                cur_c = nb;
            }
        }
        for t in (0..ds_u).rev() {
            burn_at[t] += burn_at[t + 1];
        }
        rem_burn_after[aid] = burn_at;
    }

    // Variant B: Exact 2-Stage Non-Jamming Mid-Day Intercept + EOD Sweep Optimizer
    // Evaluates non-road mid-route patrol checkpoints `(aid1, t1, mc1)` -> optional `(aid2, t2, mc2)`
    // COUPLED with the subsequent `dfs_eod_sweep` so a single Tanker refills 1-2 patrols mid-day AND
    // 1-2 patrols at EOD instead of sleeping until EOD and only refueling 1 patrol!
    let mut mid_cands: Vec<(usize, i32, i32, i32)> = Vec::with_capacity(64);
    let strict_no_road_wait = prob.fragile_roads || prob.eve_of_bottleneck;
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let t_hi = (p_stop_t[aid] - 2).min(prob.day_steps - 2);
        if t_hi < 4 || prob.fuel_limit - p_pre_f[aid] <= 6 {
            continue;
        }
        for t in 4..=t_hi {
            let mc = tr0.trace_cells[t as usize][aid];
            let nxt_c = tr0.trace_cells[(t + 1) as usize][aid];
            // Sample departure ticks from each cell (plus periodic ticks during waits)
            if mc == nxt_c && (t & 1) != 0 && t != t_hi {
                continue;
            }
            if strict_no_road_wait
                && prob.grid.is_road[mc as usize] != 0
                && !(prob.matheuristic_mode && prob.day_steps <= 68 && prob.grid.step_cost[mc as usize] == 1)
            {
                continue;
            }
            let eod_f = (prob.fuel_limit - rem_burn_after[aid][t as usize]).max(0);
            if eod_f - p_pre_f[aid] >= 8 {
                mid_cands.push((aid, t, mc, eod_f));
            }
        }
    }

    if !mid_cands.is_empty() && !prob.is_last_day && !expired() {
        let eval_post_sweep_fuels = |tc_cur: i32, tt_cur: i32, base_f: &[i32; MAX_AGENTS]| -> (i64, i32) {
            let mut avail = [0usize; MAX_AGENTS];
            let mut alen = 0usize;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if prob.fuel_limit - base_f[aid] > 2 {
                    avail[alen] = aid;
                    alen += 1;
                }
            }
            let mut b_val = 0i64;
            let mut b_seq = [0usize; MAX_AGENTS];
            let mut b_len = 0usize;
            if tt_cur < prob.day_steps && alen > 0 && alen <= 8 && !expired() {
                let empty_seq = [0usize; MAX_AGENTS];
                dfs_eod_sweep_until(
                    prob,
                    tc_cur,
                    tt_cur,
                    &avail[..alen],
                    &p_end_c,
                    &p_stop_t,
                    base_f,
                    0u8,
                    0i64,
                    &empty_seq,
                    0usize,
                    &mut b_val,
                    &mut b_seq,
                    &mut b_len,
                    deadline,
                );
            }
            let mut end_f = *base_f;
            let mut cur_c = tc_cur;
            let mut cur_t = tt_cur;
            for &aid in &b_seq[..b_len] {
                let dst = p_end_c[aid];
                let d = prob.t_steps(cur_c, dst);
                if d >= INF_DIST {
                    break;
                }
                let tm = 1.max((cur_t + d).max(p_stop_t[aid]));
                if tm > prob.day_steps {
                    break;
                }
                cur_c = dst;
                cur_t = tm;
                for &aj in &avail[..alen] {
                    if p_end_c[aj] == dst && p_stop_t[aj] <= tm {
                        end_f[aj] = prob.fuel_limit;
                    }
                }
            }
            let mut sum_u = 0i64;
            let mut min_f = prob.fuel_limit;
            let tight_auto = prob.current_day >= 2 && prob.horizon_min_steps <= 70 && prob.grid.w >= 24;
            for pi in 0..prob.num_patrols {
                let aid_p = prob.patrol_ids[pi];
                let f = end_f[aid_p];
                if f < min_f {
                    min_f = f;
                }
                let eff_dl = if tight_auto {
                    let d_tk = crate::solver::hex_cell_dist(prob.grid.w, p_end_c[aid_p], cur_c);
                    if d_tk >= 12 {
                        (prob.danger_fuel_line + (d_tk - 10) * 3).min((prob.fuel_limit * 75) / 100)
                    } else {
                        prob.danger_fuel_line
                    }
                } else {
                    prob.danger_fuel_line
                };
                let below_dl = (eff_dl - f).max(0) as i64;
                let below_sl = (prob.safe_fuel_line - f).max(0) as i64;
                sum_u += (f as i64) * 2_400 - below_dl * 28_000 - below_sl * 3_500;
            }
            let hub_pen = if prob.matheuristic_mode
                && prob.num_tankers == 1
                && prob.next_day_steps <= 70
                && prob.grid.w >= 24
                && prob.tanker_hub_cell >= 0
            {
                let d_hub_rem = (crate::solver::hex_cell_dist(prob.grid.w, cur_c, prob.tanker_hub_cell)
                    - (prob.day_steps - cur_t).max(0) / 2)
                    .max(0);
                ((d_hub_rem - prob.grid.w / 5).max(0) as i64) * 38_000
            } else {
                0
            };
            (sum_u + (min_f as i64) * 22_000 - hub_pen, min_f)
        };

        // Optimize per Tanker (exact 1-hit + 2-hit lookahead coupled with EOD sweep)
        for mode_min_f in [false, true] {
            if expired() {
                break;
            }
            let mut cand_prefixes = tk_prefixes.clone();
            let mut cand_pre_f = p_pre_f;
            let mut any_hit = false;

            for ti in 0..prob.num_tankers {
                if expired() {
                    break;
                }
                let (_, tc0, tt0) = cand_prefixes[ti];
                if tt0 >= prob.day_steps - 6 {
                    continue;
                }
                let (base_u, base_min_f) = eval_post_sweep_fuels(tc0, tt0, &cand_pre_f);
                let mut best_plan_hits: Vec<(i32, i32)> = Vec::new();
                let mut best_key = if mode_min_f {
                    (base_min_f as i64, base_u)
                } else {
                    (base_u, base_min_f as i64)
                };
                let mut best_f_after = cand_pre_f;

                let mut top1: Vec<(i64, usize, [i32; MAX_AGENTS])> = Vec::with_capacity(mid_cands.len());
                for (ci, &(aid1, t1, mc1, _)) in mid_cands.iter().enumerate() {
                    if (ci & 7) == 0 && expired() {
                        break;
                    }
                    if t1 <= tt0 {
                        continue;
                    }
                    let dt1 = prob.t_steps(tc0, mc1);
                    if dt1 >= INF_DIST || tt0 + dt1 > t1 {
                        continue;
                    }
                    if prob.grid.is_road[mc1 as usize] != 0 && tt0 + dt1 < t1 {
                        continue;
                    }
                    let mut f1 = cand_pre_f;
                    for pi in 0..prob.num_patrols {
                        let aj = prob.patrol_ids[pi];
                        if tr0.trace_cells[t1 as usize][aj] == mc1 && t1 < p_stop_t[aj] {
                            let nf = (prob.fuel_limit - rem_burn_after[aj][t1 as usize]).max(0);
                            if nf > f1[aj] {
                                f1[aj] = nf;
                            }
                        }
                    }
                    if f1[aid1] <= cand_pre_f[aid1] + 6 {
                        continue;
                    }
                    let (u1, mf1) = eval_post_sweep_fuels(mc1, t1, &f1);
                    let k1 = if mode_min_f { (mf1 as i64, u1) } else { (u1, mf1 as i64) };
                    if k1 > best_key {
                        best_key = k1;
                        best_plan_hits.clear();
                        best_plan_hits.push((t1, mc1));
                        best_f_after = f1;
                    }
                    top1.push((u1, ci, f1));
                }

                top1.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                'top1_b: for &(_, ci1, ref f1) in top1.iter().take(8) {
                    if expired() {
                        break;
                    }
                    let (aid1, t1, mc1, _) = mid_cands[ci1];
                    for (ci2, &(aid2, t2, mc2, _)) in mid_cands.iter().enumerate() {
                        if (ci2 & 7) == 0 && expired() {
                            break 'top1_b;
                        }
                        if aid2 == aid1 || t2 <= t1 + 2 {
                            continue;
                        }
                        let dt2 = prob.t_steps(mc1, mc2);
                        if dt2 >= INF_DIST || t1 + dt2 > t2 {
                            continue;
                        }
                        if prob.grid.is_road[mc2 as usize] != 0 && t1 + dt2 < t2 {
                            continue;
                        }
                        let mut f2 = *f1;
                        for pi in 0..prob.num_patrols {
                            let aj = prob.patrol_ids[pi];
                            if tr0.trace_cells[t2 as usize][aj] == mc2 && t2 < p_stop_t[aj] {
                                let nf = (prob.fuel_limit - rem_burn_after[aj][t2 as usize]).max(0);
                                if nf > f2[aj] {
                                    f2[aj] = nf;
                                }
                            }
                        }
                        if f2[aid2] <= f1[aid2] + 6 {
                            continue;
                        }
                        let (u2, mf2) = eval_post_sweep_fuels(mc2, t2, &f2);
                        let k2 = if mode_min_f { (mf2 as i64, u2) } else { (u2, mf2 as i64) };
                        if k2 > best_key {
                            best_key = k2;
                            best_plan_hits.clear();
                            best_plan_hits.push((t1, mc1));
                            best_plan_hits.push((t2, mc2));
                            best_f_after = f2;
                        }
                    }
                }

                if !best_plan_hits.is_empty() {
                    let (ref mut acts_tk, ref mut tc, ref mut tt) = cand_prefixes[ti];
                    let mut ok = true;
                    for &(t_hit, mc_hit) in &best_plan_hits {
                        *tc = append_tk_path_vec(prob, *tc, mc_hit, t_hit, tt, acts_tk);
                        if *tc != mc_hit || *tt > t_hit {
                            ok = false;
                            break;
                        }
                        if *tt < t_hit {
                            push_coalesced_act(acts_tk, 1, t_hit - *tt);
                            *tt = t_hit;
                        }
                    }
                    if ok {
                        cand_pre_f = best_f_after;
                        any_hit = true;
                    }
                }
            }

            if any_hit && !expired() {
                let (swept_b, _) = run_multi_tanker_eod_sweep_until(
                    prob,
                    &cand_prefixes,
                    &p_end_c,
                    &p_stop_t,
                    &cand_pre_f,
                    deadline,
                );
                let mut acts_b = base_acts.clone();
                for ti in 0..prob.num_tankers {
                    acts_b[prob.tanker_ids[ti]] = swept_b[ti].clone();
                }
                if let Some(plan_b) = pack_and_pad_plan(
                    &prob.grid,
                    prob.num_agents,
                    prob.day_steps,
                    &prob.agent_cell[..prob.num_agents],
                    &acts_b,
                ) {
                    out_variants.push(plan_b);
                }
            }
        }

        // Variant B2: Pre-`t_lock` Free Idle-Window Detour!
        // When a Tanker has a single late mandatory mid-day refuel `(t_req, c_req)` (e.g. t=58 on a 65s day),
        // `t_lock` locks `0..58` even if the Tanker sat idle for 40 steps! Top up 1..2 other patrols EN ROUTE
        // to `(t_req, c_req)` whenever `t_start -> mc_pre -> c_req` still meets `t_req` on time!
        for ti in 0..prob.num_tankers {
            if expired() {
                break;
            }
            let tid = prob.tanker_ids[ti];
            let mut req_evs: Vec<(i32, i32, usize)> = Vec::new();
            for t in 1..tr0.trace_cells.len() {
                for &patrol in &prob.patrol_ids[..prob.num_patrols] {
                    if t as i32 >= p_stop_t[patrol] {
                        continue;
                    }
                    let cell = tr0.trace_cells[t][patrol];
                    let before = tr0.trace_cells[t - 1][patrol];
                    let spent = if cell == before {
                        0
                    } else {
                        i32::from(prob.grid.fuel_cost[before as usize])
                    };
                    if tr0.trace_fuels[t][patrol] > tr0.trace_fuels[t - 1][patrol] - spent
                        && tr0.trace_cells[t][tid] == cell
                    {
                        if req_evs.last().is_none_or(|&(lt, lc, lp)| lc != cell || lp != patrol || t as i32 > lt + 1) {
                            req_evs.push((t as i32, cell, patrol));
                        } else if let Some(last) = req_evs.last_mut() {
                            last.0 = t as i32;
                        }
                    }
                }
            }
            if req_evs.len() == 1 {
                let (t_req, c_req, p_req) = req_evs[0];
                let tc_start = prob.agent_cell[tid];
                if t_req >= 8 {
                    let (base_u, base_mf) = eval_post_sweep_fuels(c_req, t_req, &p_pre_f);
                    let mut best_pre_key = (base_mf as i64, base_u);
                    let mut best_pre_hits: Vec<(i32, i32)> = Vec::new();
                    let mut best_pre_f = p_pre_f;

                    'b2_outer: for (ci1, &(aid1, t1, mc1, _)) in mid_cands.iter().enumerate() {
                        if (ci1 & 7) == 0 && expired() {
                            break;
                        }
                        if aid1 == p_req || t1 >= t_req - 1 {
                            continue;
                        }
                        let dt_to = prob.t_steps(tc_start, mc1);
                        let dt_back = prob.t_steps(mc1, c_req);
                        if dt_to >= INF_DIST || dt_back >= INF_DIST || dt_to > t1 || t1 + dt_back > t_req {
                            continue;
                        }
                        if prob.grid.is_road[mc1 as usize] != 0 && dt_to < t1 {
                            continue;
                        }
                        if strict_no_road_wait
                            && prob.grid.is_road[c_req as usize] != 0
                            && t1 + dt_back < t_req
                        {
                            continue;
                        }
                        let mut f1 = p_pre_f;
                        for pi in 0..prob.num_patrols {
                            let aj = prob.patrol_ids[pi];
                            if aj != p_req && tr0.trace_cells[t1 as usize][aj] == mc1 && t1 < p_stop_t[aj] {
                                let nf = (prob.fuel_limit - rem_burn_after[aj][t1 as usize]).max(0);
                                if nf > f1[aj] {
                                    f1[aj] = nf;
                                }
                            }
                        }
                        if f1[aid1] <= p_pre_f[aid1] + 6 {
                            continue;
                        }
                        let (u1, mf1) = eval_post_sweep_fuels(c_req, t_req, &f1);
                        let k1 = (mf1 as i64, u1);
                        if k1 > best_pre_key {
                            best_pre_key = k1;
                            best_pre_hits.clear();
                            best_pre_hits.push((t1, mc1));
                            best_pre_f = f1;
                        }
                        // Optional 2nd pre-hit before `t_req` when slack permits!
                        for (ci2, &(aid2, t2, mc2, _)) in mid_cands[ci1 + 1..].iter().enumerate() {
                            if (ci2 & 7) == 0 && expired() {
                                break 'b2_outer;
                            }
                            if aid2 == p_req || aid2 == aid1 || t2 <= t1 + 2 || t2 >= t_req - 1 {
                                continue;
                            }
                            let dt12 = prob.t_steps(mc1, mc2);
                            let dt2r = prob.t_steps(mc2, c_req);
                            if dt12 >= INF_DIST || dt2r >= INF_DIST || t1 + dt12 > t2 || t2 + dt2r > t_req {
                                continue;
                            }
                            if prob.grid.is_road[mc2 as usize] != 0 && t1 + dt12 < t2 {
                                continue;
                            }
                            if strict_no_road_wait
                                && prob.grid.is_road[c_req as usize] != 0
                                && t2 + dt2r < t_req
                            {
                                continue;
                            }
                            let mut f2 = f1;
                            for pi in 0..prob.num_patrols {
                                let aj = prob.patrol_ids[pi];
                                if aj != p_req && tr0.trace_cells[t2 as usize][aj] == mc2 && t2 < p_stop_t[aj] {
                                    let nf = (prob.fuel_limit - rem_burn_after[aj][t2 as usize]).max(0);
                                    if nf > f2[aj] {
                                        f2[aj] = nf;
                                    }
                                }
                            }
                            if f2[aid2] <= f1[aid2] + 6 {
                                continue;
                            }
                            let (u2, mf2) = eval_post_sweep_fuels(c_req, t_req, &f2);
                            let k2 = (mf2 as i64, u2);
                            if k2 > best_pre_key {
                                best_pre_key = k2;
                                best_pre_hits.clear();
                                best_pre_hits.push((t1, mc1));
                                best_pre_hits.push((t2, mc2));
                                best_pre_f = f2;
                            }
                        }
                    }

                    if !best_pre_hits.is_empty() {
                        let mut acts_pre: Vec<(i32, i32)> = Vec::new();
                        let mut tc_p = tc_start;
                        let mut tt_p = 0i32;
                        let mut ok_p = true;
                        best_pre_hits.push((t_req, c_req));
                        for &(th, mch) in &best_pre_hits {
                            tc_p = append_tk_path_vec(prob, tc_p, mch, th, &mut tt_p, &mut acts_pre);
                            if tc_p != mch || tt_p > th {
                                ok_p = false;
                                break;
                            }
                            if tt_p < th {
                                push_coalesced_act(&mut acts_pre, 1, th - tt_p);
                                tt_p = th;
                            }
                        }
                        if ok_p && !expired() {
                            let mut mod_pref = tk_prefixes.clone();
                            mod_pref[ti] = (acts_pre, tc_p, tt_p);
                            for &off_r in if try_clean_offroad { &[false, true][..] } else { &[false][..] } {
                                if expired() {
                                    break;
                                }
                                let (swept_p, _) = emit_tanker_eod_sweep_until(
                                    prob,
                                    &mod_pref,
                                    &p_end_c,
                                    &p_stop_t,
                                    &best_pre_f,
                                    false,
                                    off_r,
                                    deadline,
                                );
                                if expired() {
                                    break;
                                }
                                let mut acts_out = base_acts.clone();
                                for tk_i in 0..prob.num_tankers {
                                    acts_out[prob.tanker_ids[tk_i]] = swept_p[tk_i].clone();
                                }
                                if let Some(pl_pre) = pack_and_pad_plan(
                                    &prob.grid,
                                    prob.num_agents,
                                    prob.day_steps,
                                    &prob.agent_cell[..prob.num_agents],
                                    &acts_out,
                                ) {
                                    if !expired() && simulate_prob_trace(prob, &pl_pre).valid {
                                        out_variants.push(pl_pre);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Variant C: Bidirectional halfway rescue for any starving patrol with EOD wait slack
    if !prob.is_last_day && !expired() {
        let mut hw_p_moves = p_moves.clone();
        let mut hw_p_end_c = p_end_c;
        let mut hw_p_stop_t = p_stop_t;
        let mut hw_p_pre_f = p_pre_f;
        let mut hw_tk_pref = tk_prefixes.clone();
        let mut did_hw = false;

        for ti in 0..prob.num_tankers {
            if expired() {
                break;
            }
            let (_acts_tk_chk, tc0, tt0) = &hw_tk_pref[ti];
            let rem_tk = prob.day_steps - *tt0;
            if rem_tk <= 0 {
                continue;
            }
            let mut best_hw: Option<(usize, i32, usize)> = None;
            let mut best_gain = 0i64;
            for pi in 0..prob.num_patrols {
                if expired() {
                    break;
                }
                let aid = prob.patrol_ids[pi];
                if hw_p_pre_f[aid] >= prob.danger_fuel_line {
                    continue;
                }
                let d_direct = prob.t_steps(*tc0, hw_p_end_c[aid]);
                if d_direct < INF_DIST && *tt0 + d_direct <= prob.day_steps {
                    continue;
                }
                let rem_p = prob.day_steps - hw_p_stop_t[aid];
                if rem_p <= 0 || hw_p_moves[aid].len() >= ACT_SAFE_CAP - 8 {
                    continue;
                }
                for s in 0..prob.num_spots + prob.relay_cnt {
                    let mc = if s < prob.num_spots {
                        prob.spot_cell[s]
                    } else {
                        prob.relay_cells[s - prob.num_spots]
                    };
                    if prob.grid.is_road[mc as usize] != 0 {
                        continue;
                    }
                    let dt = prob.t_steps(*tc0, mc);
                    if dt > rem_tk {
                        continue;
                    }
                    for &pm in &[1usize, 3, 0] {
                        let dp = prob.p_steps(pm, hw_p_end_c[aid], mc);
                        let df = prob.p_fuel(pm, hw_p_end_c[aid], mc);
                        if dp < 0 || dp > rem_p || df > hw_p_pre_f[aid] {
                            continue;
                        }
                        let gain = (prob.fuel_limit - hw_p_pre_f[aid]) as i64 * 1_800
                            - (dt as i64) * 20
                            - (dp as i64) * 20
                            - (if pm == 0 { 150 } else { 0 });
                        if gain > best_gain {
                            best_gain = gain;
                            best_hw = Some((aid, mc, pm));
                        }
                    }
                }
            }
            if let Some((hw_aid, hw_mc, hw_pm)) = best_hw {
                let mut cur_p = hw_p_end_c[hw_aid];
                while cur_p != hw_mc && hw_p_moves[hw_aid].len() < ACT_SAFE_CAP {
                    let d = prob.p_dir(hw_pm, cur_p, hw_mc);
                    if d < 0 {
                        break;
                    }
                    let cu = cur_p as usize;
                    let sc = prob.grid.step_cost[cu] as i32;
                    let fc = prob.grid.fuel_cost[cu] as i32;
                    let nb = prob.grid.neigh[cu][d as usize];
                    if nb < 0 || hw_p_stop_t[hw_aid] + sc > prob.day_steps || hw_p_pre_f[hw_aid] < fc {
                        break;
                    }
                    hw_p_moves[hw_aid].push((0, d as i32));
                    hw_p_stop_t[hw_aid] += sc;
                    hw_p_pre_f[hw_aid] -= fc;
                    cur_p = nb;
                }
                let (ref mut acts_tk, ref mut tc, ref mut tt) = hw_tk_pref[ti];
                let hw_dl = hw_p_stop_t[hw_aid]
                    .max(*tt + prob.t_steps(*tc, hw_mc))
                    .min(prob.day_steps);
                *tc = append_tk_path_vec(prob, *tc, hw_mc, hw_dl, tt, acts_tk);
                if cur_p == hw_mc && *tc == hw_mc {
                    let t_meet = 1.max(hw_p_stop_t[hw_aid].max(*tt));
                    if t_meet <= prob.day_steps {
                        if *tt < t_meet {
                            push_coalesced_act(acts_tk, 1, t_meet - *tt);
                            *tt = t_meet;
                        }
                        hw_p_end_c[hw_aid] = hw_mc;
                        hw_p_pre_f[hw_aid] = prob.fuel_limit;
                        did_hw = true;
                    }
                }
            }
        }

        if did_hw && !expired() {
            let (swept_c, _) = run_multi_tanker_eod_sweep_until(
                prob,
                &hw_tk_pref,
                &hw_p_end_c,
                &hw_p_stop_t,
                &hw_p_pre_f,
                deadline,
            );
            let mut acts_c = base_acts;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                acts_c[aid] = hw_p_moves[aid].clone();
            }
            for ti in 0..prob.num_tankers {
                acts_c[prob.tanker_ids[ti]] = swept_c[ti].clone();
            }
            if let Some(plan_c) = pack_and_pad_plan(
                &prob.grid,
                prob.num_agents,
                prob.day_steps,
                &prob.agent_cell[..prob.num_agents],
                &acts_c,
            ) {
                out_variants.push(plan_c);
            }
        }
    }

    out_variants
}
