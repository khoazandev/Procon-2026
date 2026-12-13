use super::*;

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
                let estimate = |rq: &RefuelReq, ti: usize| {
                    let travel = prob.t_steps(tk_cell[ti], rq.meet_cell);
                    (travel, 1.max((tk_t[ti] + travel).max(rq.patrol_arr_t)))
                };
                let (d00, m00) = estimate(r0, 0);
                let (d01, m01) = estimate(r0, 1);
                let (d10, m10) = estimate(r1, 0);
                let (d11, m11) = estimate(r1, 1);
                if d00 < d01 && d11 >= INF_DIST && d10 < INF_DIST && d01 < INF_DIST {
                    order.swap(0, 1);
                } else if d00 < INF_DIST && d01 < INF_DIST && d10 < INF_DIST && d11 < INF_DIST {
                    let m_keep = m00 + m11;
                    let m_swap = m01 + m10;
                    if d00 <= d01 && m_swap < m_keep {
                        order.swap(0, 1);
                    }
                }
            }
            if prob.num_tankers == 1 && (2..=4).contains(&req_cnt) {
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
                        let cell = rq_i.meet_cell;
                        let d = prob.t_steps(cur_c, cell);
                        if d >= INF_DIST {
                            if must_rf[ri] {
                                tot_ov += 60;
                            }
                            continue;
                        }
                        let patrol_arrival = rq_i.patrol_arr_t;
                        let t_m = 1.max((cur_t + d).max(patrol_arrival));
                        if t_m <= prob.day_steps {
                            let wait = (t_m - patrol_arrival).max(0);
                            let fin_t = t_m.saturating_add(suf_steps[ri]);
                            if !must_rf[ri] && rq_i.seg_len > 0 && rq_i.rem_fuel >= 18 {
                                let max_tol = ((prob.day_steps - patrol_arrival) / 2).max(12);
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
                            cur_c = cell;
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
                                if sc_val < best_score || (sc_val == best_score && slack < best_slack) {
                                    best_score = sc_val;
                                    best_meet_t = t_meet;
                                    best_slack = slack;
                                    best_mc = rq.meet_cell;
                                    best_ti = Some(ti);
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
                let suffix = &st.route[aid][rq.target_idx..st.len[aid] as usize];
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

                if best_ti.is_some()
                    && skip_long_refuel(prob, rq, suffix, rq.meet_cell, best_meet_t, rq.patrol_arr_t)
                {
                    best_ti = None;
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
        let lowfuel_scav_floor = if tight_horizon {
            crate::polish::capped_min_ef_line_with_flags(
                false,
                prob.fuel_limit,
                prob.danger_fuel_line,
                prob.next_day_steps,
                true,
                prob.num_tankers > 0,
                prob.num_tankers > 0,
            )
        } else {
            i32::MAX
        };
        let udon_scav_w = if prob.fragile_roads {
            if prob.next_day_steps <= 75 { 38_000i64 } else { 62_000i64 }
        } else if tight_horizon {
            crate::polish::lowfuel_tight_udon_w(false, true)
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
            let lock_ep = ws.lock_exact_endpoints
                || (ws.preserve_route_endpoints
                    && cur_sp >= 0
                    && prob.grid.is_road[cur as usize] == 0);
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
                    if prob.fragile_roads
                        && !is_new_daily
                        && !cur_tk_reach
                    {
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
                        let mode_cand: &[usize] = if is_new_daily {
                            &[3usize, 1, 2, 0]
                        } else {
                            scav_modes
                        };
                        let new_ch_floor = 6.max(prob.starve_fuel_line - 3);
                        for &mm in mode_cand {
                            let ds = prob.p_steps(mm, cur, dst1);
                            let df = prob.p_fuel(mm, cur, dst1);
                            if tight_horizon
                                && !is_new_daily
                                && !dst1_tk_reach
                                && (cf - df) < lowfuel_scav_floor
                            {
                                continue;
                            }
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
                        && (!tight_horizon
                            || is_new_daily
                            || cur_tk_reach
                            || cf > lowfuel_scav_floor)
                        && rem >= 4
                    {
                        let loop_modes: &[usize] =
                            if prob.fragile_roads { &[3usize, 1usize] } else { &[0usize, 2usize, 1usize] };
                        let loop_floor = if tight_horizon && !is_new_daily {
                            prob.danger_fuel_line.max(lowfuel_scav_floor)
                        } else {
                            prob.danger_fuel_line
                        };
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
                                && (((cf - df_tot) >= loop_floor && df_tot <= 8)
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
                        if tight_horizon
                            && !unparked_ch
                            && cov_chains.get(ch_i)
                            && !tanker_reachable
                            && (cf - df) < lowfuel_scav_floor
                        {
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
            if !ws.lock_exact_endpoints
                && (!moved_to_spot || prob.grid.is_road[cur_after as usize] != 0)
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

    replay_and_score(prob, ws, plan, metrics, rescue_cnt);
}
