use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct RefuelReqSpec {
    pub(super) p_slot: u8,
    pub(super) cell: i32,
    pub(super) earliest_t: i32,
    pub(super) orig_latest_t: i32,
    pub(super) latest_t: i32,
}

#[inline]
pub(super) fn make_refuel_req_spec(prob: &SolverProblem, p_slot: usize, col: &PatrolColumn) -> RefuelReqSpec {
    let orig_lt = col.req_latest_t as i32;
    let eod_slack = (prob.day_steps - col.steps_used as i32).max(0);
    RefuelReqSpec {
        p_slot: p_slot as u8,
        cell: col.req_cell as i32,
        earliest_t: col.req_earliest_t as i32,
        orig_latest_t: orig_lt,
        latest_t: (orig_lt + eod_slack).min(prob.day_steps),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn search_tanker_assignment_dfs(
    prob: &SolverProblem,
    reqs: &[RefuelReqSpec],
    ti: usize,
    cur_c: i32,
    cur_t: i32,
    used_mask: u16,
    full_mask: u16,
    tk_sched_len: &mut [usize; MAX_AGENTS],
    tk_sched: &mut [[(i32, i32); MAX_AGENTS]; MAX_AGENTS],
    req_meet_t: &mut [i32; MAX_AGENTS],
) -> bool {
    if used_mask == full_mask {
        return true;
    }
    if ti >= prob.num_tankers {
        return false;
    }

    let sl = tk_sched_len[ti];
    if sl < MAX_AGENTS {
        let mut cands = [(0usize, 0i32, 0i32); MAX_AGENTS];
        let mut n_cands = 0usize;
        for (ri, req) in reqs.iter().enumerate() {
            if (used_mask & (1u16 << ri)) != 0 {
                continue;
            }
            let d = if prob.tk_steps.is_empty() {
                if cur_c == req.cell { 0 } else { INF_DIST }
            } else {
                prob.t_steps(cur_c, req.cell)
            };
            if d >= INF_DIST {
                continue;
            }
            let arr_tk = cur_t + d;
            let t_meet = 1.max(arr_tk.max(req.earliest_t));
            if t_meet <= req.latest_t && t_meet <= prob.day_steps {
                cands[n_cands] = (ri, t_meet, req.latest_t);
                n_cands += 1;
            }
        }
        for i in 1..n_cands {
            let key = cands[i];
            let mut j = i;
            while j > 0 && (key.1, key.2) < (cands[j - 1].1, cands[j - 1].2) {
                cands[j] = cands[j - 1];
                j -= 1;
            }
            cands[j] = key;
        }

        for &(ri, t_meet, _) in &cands[..n_cands] {
            let req = reqs[ri];
            let mut step_mask = 1u16 << ri;
            req_meet_t[ri] = t_meet;
            for (rj, r2) in reqs.iter().enumerate() {
                if (used_mask & (1u16 << rj)) == 0
                    && rj != ri
                    && r2.cell == req.cell
                    && r2.earliest_t <= t_meet
                    && t_meet <= r2.latest_t
                {
                    step_mask |= 1u16 << rj;
                    req_meet_t[rj] = t_meet;
                }
            }

            tk_sched[ti][sl] = (req.cell, t_meet);
            tk_sched_len[ti] = sl + 1;
            if search_tanker_assignment_dfs(
                prob,
                reqs,
                ti,
                req.cell,
                t_meet,
                used_mask | step_mask,
                full_mask,
                tk_sched_len,
                tk_sched,
                req_meet_t,
            ) {
                return true;
            }
            tk_sched_len[ti] = sl;
        }
    }

    let mut next_ti = ti + 1;
    if sl == 0 {
        while next_ti < prob.num_tankers
            && prob.agent_cell[prob.tanker_ids[next_ti]] == cur_c
        {
            next_ti += 1;
        }
    }
    if next_ti < prob.num_tankers {
        let next_start = prob.agent_cell[prob.tanker_ids[next_ti]];
        if search_tanker_assignment_dfs(
            prob,
            reqs,
            next_ti,
            next_start,
            0,
            used_mask,
            full_mask,
            tk_sched_len,
            tk_sched,
            req_meet_t,
        ) {
            return true;
        }
    }

    false
}

pub(super) fn find_tanker_schedule(
    prob: &SolverProblem,
    reqs: &[RefuelReqSpec],
    out_sched_len: &mut [usize; MAX_AGENTS],
    out_sched: &mut [[(i32, i32); MAX_AGENTS]; MAX_AGENTS],
    out_req_meet_t: &mut [i32; MAX_AGENTS],
) -> bool {
    *out_sched_len = [0usize; MAX_AGENTS];
    *out_req_meet_t = [0i32; MAX_AGENTS];
    if reqs.is_empty() {
        return true;
    }
    if prob.num_tankers == 0 || prob.day_steps <= 0 || reqs.len() > MAX_AGENTS {
        return false;
    }
    let full_mask = (1u16 << reqs.len()) - 1;
    let start_c = prob.agent_cell[prob.tanker_ids[0]];
    search_tanker_assignment_dfs(
        prob,
        reqs,
        0,
        start_c,
        0,
        0,
        full_mask,
        out_sched_len,
        out_sched,
        out_req_meet_t,
    )
}

pub(super) fn check_tankers_feasible(prob: &SolverProblem, reqs: &[RefuelReqSpec]) -> bool {
    let mut out_len = [0usize; MAX_AGENTS];
    let mut out_sched = [[(0i32, 0i32); MAX_AGENTS]; MAX_AGENTS];
    let mut out_meet = [0i32; MAX_AGENTS];
    find_tanker_schedule(prob, reqs, &mut out_len, &mut out_sched, &mut out_meet)
}

pub(super) fn append_tk_shortest_moves_until(
    prob: &SolverProblem,
    start_c: i32,
    target_c: i32,
    deadline_t: i32,
    cur_t: &mut i32,
    kinds: &mut Vec<u8>,
    vals: &mut Vec<i16>,
) -> i32 {
    if prob.tk_dir.is_empty() {
        return start_c;
    }
    let mut cur = start_c;
    let lim_t = deadline_t.min(prob.day_steps);
    let try_offroad = prob.has_tanker_detour_paths()
        && !prob.is_last_day
        && (prob.fragile_roads || prob.eve_of_bottleneck);
    while cur != target_c && kinds.len() + 2 <= ACT_SAFE_CAP {
        let d = if try_offroad && *cur_t + prob.p_steps(3, cur, target_c) <= lim_t {
            prob.p_dir(3, cur, target_c)
        } else {
            prob.t_dir(cur, target_c)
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
        push_col_act(kinds, vals, 0, d as i32);
        *cur_t += sc;
        cur = nb;
    }
    cur
}

pub(super) fn append_tk_shortest_moves(
    prob: &SolverProblem,
    start_c: i32,
    target_c: i32,
    cur_t: &mut i32,
    kinds: &mut Vec<u8>,
    vals: &mut Vec<i16>,
) -> i32 {
    append_tk_shortest_moves_until(prob, start_c, target_c, prob.day_steps, cur_t, kinds, vals)
}

pub(super) fn shift_patrol_column_for_delayed_refuel(
    prob: &SolverProblem,
    p_slot: usize,
    col: &PatrolColumn,
    req: &RefuelReqSpec,
    delta_w: i32,
) -> Option<(Vec<u8>, Vec<i16>)> {
    let su = col.steps_used as i32;
    if delta_w <= 0 || su + delta_w > prob.day_steps {
        return None;
    }
    let aid = prob.patrol_ids[p_slot];
    let mut cur_c = prob.agent_cell[aid];
    let mut t = 0i32;
    let mut inserted = false;
    let mut out_k = Vec::with_capacity(col.acts_kind.len() + 2);
    let mut out_v = Vec::with_capacity(col.acts_val.len() + 2);

    for (&k, &v) in col.acts_kind.iter().zip(col.acts_val.iter()) {
        if !inserted && cur_c == req.cell && t >= req.earliest_t && t <= req.orig_latest_t {
            push_col_act(&mut out_k, &mut out_v, 1, delta_w);
            inserted = true;
        }
        if t >= su {
            break;
        }
        if k == 1 {
            let w = (v as i32).max(1);
            if !inserted
                && cur_c == req.cell
                && t < req.orig_latest_t
                && req.earliest_t <= t + w
            {
                let active_w = w.min((su - t).max(0));
                push_col_act(&mut out_k, &mut out_v, 1, active_w + delta_w);
                inserted = true;
                t += active_w;
            } else {
                let active_w = w.min((su - t).max(0));
                if active_w > 0 {
                    push_col_act(&mut out_k, &mut out_v, 1, active_w);
                    t += active_w;
                }
            }
        } else if k == 0 {
            let cu = cur_c as usize;
            let sc = prob.grid.step_cost[cu] as i32;
            let nb = prob.grid.neigh[cu][v as usize];
            if nb < 0 {
                return None;
            }
            push_col_act(&mut out_k, &mut out_v, 0, v as i32);
            t += sc;
            cur_c = nb;
        }
    }
    if !inserted && cur_c == req.cell && t >= req.earliest_t && t <= req.orig_latest_t {
        push_col_act(&mut out_k, &mut out_v, 1, delta_w);
        inserted = true;
    }
    if !inserted || out_k.len() > ACT_SAFE_CAP {
        return None;
    }
    let rem_tail = prob.day_steps - t - delta_w;
    if rem_tail < 0 {
        return None;
    }
    if rem_tail > 0 {
        push_col_act(&mut out_k, &mut out_v, 1, rem_tail);
    }
    Some((out_k, out_v))
}

pub(super) fn synthesize_stitched_flat_plan(
    prob: &SolverProblem,
    cands: &[Vec<PatrolColumn>],
    sel: &[u16; MAX_AGENTS],
    enable_eod_topup: bool,
) -> Option<FlatPlan> {
    if prob.day_steps == 0 {
        return Some(crate::wire::make_emergency_wait_plan(prob.num_agents, 0));
    }

    let mut reqs = [RefuelReqSpec::default(); MAX_AGENTS];
    let mut req_cnt = 0usize;
    for p in 0..prob.num_patrols {
        let col = &cands[p][sel[p] as usize];
        if col.need_refuel_count > 0 {
            reqs[req_cnt] = make_refuel_req_spec(prob, p, col);
            req_cnt += 1;
        }
    }

    let mut tk_sched_len = [0usize; MAX_AGENTS];
    let mut tk_sched = [[(0i32, 0i32); MAX_AGENTS]; MAX_AGENTS];
    let mut req_meet_t = [0i32; MAX_AGENTS];
    if !find_tanker_schedule(prob, &reqs[..req_cnt], &mut tk_sched_len, &mut tk_sched, &mut req_meet_t) {
        return None;
    }

    let mut shifted_p_acts: Vec<Option<(Vec<u8>, Vec<i16>)>> = vec![None; prob.num_patrols];
    let mut eff_steps_used = [0i32; MAX_AGENTS];
    for p in 0..prob.num_patrols {
        eff_steps_used[p] = cands[p][sel[p] as usize].steps_used as i32;
    }
    for ri in 0..req_cnt {
        let req = &reqs[ri];
        let p = req.p_slot as usize;
        if req_meet_t[ri] > req.orig_latest_t {
            let delta_w = req_meet_t[ri] - req.orig_latest_t;
            let col = &cands[p][sel[p] as usize];
            shifted_p_acts[p] = Some(shift_patrol_column_for_delayed_refuel(prob, p, col, req, delta_w)?);
            eff_steps_used[p] += delta_w;
        }
    }

    let mut tk_acts: Vec<(Vec<u8>, Vec<i16>)> = Vec::with_capacity(prob.num_tankers);
    let mut topped_up = [false; MAX_AGENTS];

    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        let mut cur_c = prob.agent_cell[tid];
        let mut cur_t = 0i32;
        let mut kinds = Vec::with_capacity(64);
        let mut vals = Vec::with_capacity(64);

        for s_idx in 0..tk_sched_len[ti] {
            let (rc, t_meet) = tk_sched[ti][s_idx];
            cur_c = append_tk_shortest_moves(prob, cur_c, rc, &mut cur_t, &mut kinds, &mut vals);
            if cur_c != rc || cur_t > t_meet {
                return None;
            }
            if cur_t < t_meet {
                push_col_act(&mut kinds, &mut vals, 1, t_meet - cur_t);
                cur_t = t_meet;
            }
        }

        if enable_eod_topup && !prob.is_last_day && cur_t < prob.day_steps && !prob.tk_steps.is_empty() {
            // Greedy EOD top-up of hungry parked patrols, or step toward tanker_hub_cell / off-road
            let mut moved_any = false;
            loop {
                let mut best_p = None;
                let mut best_gain = 0i64;
                let mut best_meet = 0i32;
                for p in 0..prob.num_patrols {
                    if topped_up[p] {
                        continue;
                    }
                    let col = &cands[p][sel[p] as usize];
                    let deficit = prob.fuel_limit - col.end_fuel as i32;
                    if deficit <= 4 {
                        continue;
                    }
                    let ec = col.end_cell as i32;
                    let d = prob.t_steps(cur_c, ec);
                    if d >= INF_DIST {
                        continue;
                    }
                    let arr_tk = cur_t + d;
                    let t_meet = 1.max(arr_tk.max(eff_steps_used[p]));
                    if t_meet > prob.day_steps {
                        continue;
                    }
                    let ef = col.end_fuel as i32;
                    let starve_bonus = if !prob.is_last_day && ef < prob.starve_fuel_line {
                        let g = (prob.starve_fuel_line - ef) as i64;
                        g * g * 1_200 + 80_000
                    } else {
                        0
                    };
                    let gain = (deficit as i64) * 1_000 + starve_bonus - (d as i64) * 80;
                    if gain > best_gain {
                        best_gain = gain;
                        best_p = Some((p, ec));
                        best_meet = t_meet;
                    }
                }
                let Some((p_win, ec)) = best_p else {
                    break;
                };
                cur_c = append_tk_shortest_moves(prob, cur_c, ec, &mut cur_t, &mut kinds, &mut vals);
                if cur_c == ec && cur_t <= best_meet {
                    if cur_t < best_meet {
                        push_col_act(&mut kinds, &mut vals, 1, best_meet - cur_t);
                        cur_t = best_meet;
                    }
                    topped_up[p_win] = true;
                    moved_any = true;
                } else {
                    break;
                }
            }

            if !prob.is_last_day && cur_t < prob.day_steps {
                let mut pc_arr = [0i32; MAX_AGENTS];
                let mut pf_arr = [0i32; MAX_AGENTS];
                for p in 0..prob.num_patrols {
                    let col = &cands[p][sel[p] as usize];
                    pc_arr[p] = col.end_cell as i32;
                    pf_arr[p] = if topped_up[p] {
                        prob.fuel_limit
                    } else {
                        col.end_fuel as i32
                    };
                }
                let stg = pick_eod_tanker_stage_target(
                    prob,
                    cur_c,
                    &pc_arr[..prob.num_patrols],
                    &pf_arr[..prob.num_patrols],
                );
                let is_hungry_stg = stg >= 0 && stg != prob.tanker_hub_cell;
                if stg >= 0
                    && stg != cur_c
                    && (is_hungry_stg
                        || (!moved_any
                            && req_cnt == 0
                            && !prob.fragile_roads
                            && !prob.eve_of_bottleneck))
                {
                    let mut c_cur = cur_c;
                    let avoid_roads =
                        !prob.is_last_day && (prob.fragile_roads || prob.eve_of_bottleneck);
                    while c_cur != stg && kinds.len() + 2 <= ACT_SAFE_CAP {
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
                        if nb < 0 || cur_t + sc > prob.day_steps {
                            break;
                        }
                        if prob.grid.is_road[nb as usize] != 0 && cur_t + sc + 4 > prob.day_steps {
                            break;
                        }
                        push_col_act(&mut kinds, &mut vals, 0, d as i32);
                        cur_t += sc;
                        c_cur = nb;
                    }
                    cur_c = c_cur;
                }
            }

            // Step off road at EOD if standing on road
            let cu = cur_c as usize;
            if cu < prob.grid.n && prob.grid.is_road[cu] != 0 && kinds.len() + 2 <= ACT_SAFE_CAP {
                let sc = prob.grid.step_cost[cu] as i32;
                if cur_t + sc <= prob.day_steps {
                    for dir in 0..6 {
                        let nb = prob.grid.neigh[cu][dir];
                        if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                            push_col_act(&mut kinds, &mut vals, 0, dir as i32);
                            cur_t += sc;
                            break;
                        }
                    }
                }
            }
        }

        if cur_t < prob.day_steps {
            push_col_act(&mut kinds, &mut vals, 1, prob.day_steps - cur_t);
        }
        tk_acts.push((kinds, vals));
    }

    // Pack all agents into FlatPlan
    let mut plan = FlatPlan::default();
    let mut p_slot_of = [usize::MAX; MAX_AGENTS];
    for p in 0..prob.num_patrols {
        p_slot_of[prob.patrol_ids[p]] = p;
    }
    let mut tk_slot_of = [usize::MAX; MAX_AGENTS];
    for ti in 0..prob.num_tankers {
        tk_slot_of[prob.tanker_ids[ti]] = ti;
    }

    let mut cursor = 0usize;
    let cap = plan.kinds.len().min(plan.vals.len());
    for a in 0..prob.num_agents {
        plan.offsets[a] = cursor as i32;
        let (ks, vs): (&[u8], &[i16]) = if p_slot_of[a] != usize::MAX {
            let p = p_slot_of[a];
            if let Some((ref sk, ref sv)) = shifted_p_acts[p] {
                (sk.as_slice(), sv.as_slice())
            } else {
                let col = &cands[p][sel[p] as usize];
                (&col.acts_kind, &col.acts_val)
            }
        } else if tk_slot_of[a] != usize::MAX {
            let ti = tk_slot_of[a];
            (&tk_acts[ti].0, &tk_acts[ti].1)
        } else {
            (&[], &[])
        };
        if cursor + ks.len() > cap {
            return None;
        }
        for i in 0..ks.len() {
            plan.kinds[cursor] = ks[i] as i32;
            plan.vals[cursor] = vs[i] as i32;
            cursor += 1;
        }
    }
    plan.offsets[prob.num_agents] = cursor as i32;
    plan.total_len = cursor;
    Some(plan)
}

pub(super) fn build_cell_oracle_table(oracle_bonus: Option<&[(u16, i64)]>) -> [i64; MAX_CELLS] {
    let mut tbl = [0i64; MAX_CELLS];
    let Some(ob) = oracle_bonus else {
        return tbl;
    };
    if ob.is_empty() {
        return tbl;
    }
    let max_abs = ob
        .iter()
        .map(|&(_, v)| v.saturating_abs())
        .max()
        .unwrap_or(0);
    let scale_large = max_abs > 50_000_000;
    let min_v = ob.iter().map(|&(_, v)| v).min().unwrap_or(0);

    for &(cell, raw_v) in ob {
        let cu = cell as usize;
        if cu < MAX_CELLS {
            let adj = if scale_large {
                if ob.len() > 1 {
                    ((raw_v.saturating_sub(min_v)) / 2_000).clamp(0, 40_000_000)
                } else {
                    (raw_v / 2_000).clamp(-40_000_000, 40_000_000)
                }
            } else {
                raw_v
            };
            if adj > tbl[cu] {
                tbl[cu] = adj;
            }
        }
    }
    tbl
}

pub(super) fn compute_trace_oracle_bonus(
    prob: &SolverProblem,
    trace: &SimTraceResult,
    oracle_tbl: &[i64; MAX_CELLS],
    has_oracle: bool,
) -> i64 {
    if !has_oracle || prob.is_last_day {
        return 0;
    }
    let mut seen_cell = [false; MAX_CELLS];
    let mut sum = 0i64;
    for p in 0..prob.num_patrols {
        let aid = prob.patrol_ids[p];
        let c = trace.end_cells[aid];
        if c >= 0 && (c as usize) < MAX_CELLS {
            let cu = c as usize;
            if !seen_cell[cu] {
                seen_cell[cu] = true;
                sum = sum.saturating_add(oracle_tbl[cu]);
            }
        }
    }
    sum
}
