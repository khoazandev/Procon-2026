use super::*;

/// Minimum remaining budget before `scenarios.deadline` required to launch the optional
/// extra slack rollout (whose seeding and strict replay cannot be cancelled mid-flight).
pub(super) const ROBUST_EXTRA_SLACK_MIN_BUDGET: Duration = Duration::from_millis(60);

/// Replay margin reserved inside the optional extra slack rollout before `scenarios.deadline`.
pub(super) const ROBUST_SLACK_REPLAY_RESERVE: Duration = Duration::from_millis(20);

pub(super) fn robust_extra_slack_deadline(now: Instant, rollout_deadline: Instant) -> Option<Instant> {
    if rollout_deadline.saturating_duration_since(now) < ROBUST_EXTRA_SLACK_MIN_BUDGET {
        return None;
    }
    let slack_dl = rollout_deadline
        .checked_sub(ROBUST_SLACK_REPLAY_RESERVE)
        .unwrap_or(rollout_deadline);
    (slack_dl.saturating_duration_since(now) >= Duration::from_millis(8)).then_some(slack_dl)
}

#[inline]
pub(super) fn robust_shortlist_rank_key(
    ev: (i32, i32, i32, i32),
    score: i64,
    udon_aware: bool,
) -> ((i32, i32, i32, i32), i64) {
    if udon_aware {
        ((ev.0, ev.1, ev.2.min(12), ev.3.min(4)), score)
    } else {
        (ev, score)
    }
}

pub(super) fn repack_pool_floors_if_admissible(
    prob: &SolverProblem,
    tr: &crate::sim::SimTraceResult,
    incumbent_daily_chains: i32,
    assigned_spots: &[usize],
    assigned_req_f: &[i32],
    fuel_slack: i32,
    extra_fuel_pad: i32,
) -> Option<[i32; MAX_AGENTS]> {
    if !tr.valid || tr.daily_chains != incumbent_daily_chains {
        return None;
    }
    let np = assigned_spots
        .len()
        .min(assigned_req_f.len())
        .min(prob.num_patrols)
        .min(MAX_AGENTS);
    let mut floors = [0i32; MAX_AGENTS];
    for pi in 0..np {
        let aid = prob.patrol_ids[pi];
        let target_sp = assigned_spots[pi];
        if target_sp >= prob.num_spots {
            return None;
        }
        let target_cell = prob.spot_cell[target_sp];
        if tr.end_cells[aid] != target_cell {
            return None;
        }
        let req_floor = assigned_req_f[pi].max(0).saturating_add(fuel_slack.max(0));
        if req_floor > prob.fuel_limit || tr.end_fuels[aid] < req_floor {
            return None;
        }
        let padded_floor = req_floor
            .saturating_add(extra_fuel_pad.max(0))
            .min(prob.fuel_limit);
        floors[aid] = padded_floor.min(tr.end_fuels[aid]).max(req_floor);
    }
    Some(floors)
}

pub(super) fn repack_strictly_dominates_for_tomorrow(
    prob: &SolverProblem,
    orig: &crate::sim::SimTraceResult,
    repacked: &crate::sim::SimTraceResult,
) -> bool {
    if !repacked.valid || repacked.daily_chain_mask != orig.daily_chain_mask {
        return false;
    }
    for a in 0..prob.num_agents {
        if repacked.end_cells[a] != orig.end_cells[a]
            || repacked.end_fuels[a] < orig.end_fuels[a]
        {
            return false;
        }
    }
    let n = prob.grid.n.min(orig.stays.len()).min(repacked.stays.len());
    for c in 0..n {
        if prob.grid.is_road[c] != 0 && repacked.stays[c] > orig.stays[c] {
            return false;
        }
    }
    true
}

pub(super) fn repack_missing_parent(
    candidates: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    incumbent: &crate::sim::SimTraceResult,
    na: usize,
    selected: &[Option<usize>],
    repack_parents: &[(usize, usize)],
    cand_idx: usize,
) -> Option<usize> {
    for &(rp_idx, orig_idx) in repack_parents {
        if rp_idx != cand_idx || orig_idx >= candidates.len() {
            continue;
        }
        if selected.contains(&Some(orig_idx)) {
            return None;
        }
        let orig_tr = &candidates[orig_idx].2;
        if !orig_tr.valid {
            return None;
        }
        if two_day_end_seen(na, orig_tr, [incumbent])
            && orig_tr.daily_chain_mask == incumbent.daily_chain_mask
            && orig_tr.stays == incumbent.stays
        {
            return None;
        }
        return Some(orig_idx);
    }
    None
}

pub(super) fn preserve_repack_originals_in_shortlist(
    candidates: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    incumbent: &crate::sim::SimTraceResult,
    na: usize,
    selected: &mut Vec<Option<usize>>,
    mut sources: Option<&mut Vec<&'static str>>,
    repack_parents: &[(usize, usize)],
    limit: usize,
) {
    if repack_parents.is_empty() {
        return;
    }
    let is_needed_parent = |sel: &[Option<usize>], slot: usize| -> bool {
        sel[slot].is_some_and(|idx| {
            repack_parents
                .iter()
                .any(|&(rp_idx, o_idx)| o_idx == idx && sel.contains(&Some(rp_idx)))
        })
    };
    let is_repack_child = |sel: &[Option<usize>], slot: usize| -> bool {
        sel[slot].is_some_and(|idx| repack_parents.iter().any(|&(rp_idx, _)| rp_idx == idx))
    };
    let mut pos = 0usize;
    while pos < selected.len() {
        let Some(cand_idx) = selected[pos] else {
            pos += 1;
            continue;
        };
        let Some(orig_idx) = repack_missing_parent(
            candidates,
            incumbent,
            na,
            selected,
            repack_parents,
            cand_idx,
        ) else {
            pos += 1;
            continue;
        };
        if selected.len() < limit {
            selected.push(Some(orig_idx));
            if let Some(ref mut srcs) = sources {
                srcs.push("repack-orig");
            }
        } else {
            let evict = (1..selected.len())
                .rev()
                .find(|&s| {
                    s != pos
                        && !is_needed_parent(selected, s)
                        && !is_repack_child(selected, s)
                        && sources
                            .as_ref()
                            .is_none_or(|srcs| srcs.get(s).copied() == Some("shortlist"))
                })
                .or_else(|| {
                    (1..selected.len()).rev().find(|&s| {
                        s != pos && !is_needed_parent(selected, s) && !is_repack_child(selected, s)
                    })
                })
                .or_else(|| {
                    (1..selected.len())
                        .rev()
                        .find(|&s| s > pos && !is_needed_parent(selected, s))
                });
            if let Some(evict_pos) = evict {
                selected[evict_pos] = Some(orig_idx);
                if let Some(ref mut srcs) = sources {
                    srcs[evict_pos] = "repack-orig";
                }
            } else if pos > 0 {
                selected[pos] = Some(orig_idx);
                if let Some(ref mut srcs) = sources {
                    srcs[pos] = "repack-orig";
                }
            }
        }
        pos += 1;
    }
}

pub(super) fn terminal_udon_preview(
    prob: &mut SolverProblem,
    incumbent: &crate::sim::SimTraceResult,
    deadline: Instant,
    seed: u64,
    threads: usize,
) -> Option<(i64, FlatPlan, crate::sim::SimTraceResult)> {
    let now = Instant::now();
    if deadline.saturating_duration_since(now) < Duration::from_millis(60) {
        return None;
    }
    let search_end = deadline - Duration::from_millis(35);
    let init = route_state_from_trace(prob, incumbent);
    let was_last_day = prob.is_last_day;
    let terminal = prob.akashi_terminal.take();
    prob.is_last_day = true;
    let out = solve_day_core_with_opts(
        prob, None, None, Some(&init), 0.65,
        search_end.saturating_duration_since(Instant::now()).as_secs_f64() * 1_000.0,
        seed ^ 0x5544_4F4E_5245_4649, threads, None,
        CoreSearchOpts {
            udon_ruin_chain_ceiling: Some(incumbent.daily_chains),
            udon_focus_from_incumbent: true,
            abs_deadline: Some(search_end),
            ..CoreSearchOpts::default()
        },
    );
    prob.is_last_day = was_last_day;
    prob.akashi_terminal = terminal;

    let replay = |plan| {
        let trace = crate::polish::simulate_prob_trace(prob, &plan);
        if !trace.valid || trace.udons <= incumbent.udons
            || !trace.daily_chain_mask.contains_all(&incumbent.daily_chain_mask)
        {
            return None;
        }
        Some((crate::polish::canonical_plan_score(prob, &trace), plan, trace))
    };
    let rank = |(score, _, trace): &(i64, FlatPlan, crate::sim::SimTraceResult)| (trace.udons, *score);
    let candidates = std::iter::once(out.plan)
        .chain(out.islands.harvested.into_iter().map(|island| island.plan));
    let best = candidates.take_while(|_| Instant::now() < deadline)
        .filter_map(&replay).max_by_key(&rank)?;
    let refueled = crate::polish::upgrade_tanker_sweep_and_chase_until(prob, &best.1, Some(deadline));
    std::iter::once(best).chain(refueled.into_iter()
        .take_while(|_| Instant::now() < deadline).filter_map(replay)).max_by_key(rank)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RobustPreview {
    pub(super) today_daily: i32,
    pub(super) today_udons: i32,
    pub(super) forecast_daily: i32,
    pub(super) worst_daily: i32,
    pub(super) slack_daily: i32,
    pub(super) pess_brand_slack: i32,
    pub(super) pess_min_fuel: i32,
    pub(super) today_score: i64,
}

pub(super) fn udon_refit_preserves_forecast(base: RobustPreview, candidate: RobustPreview) -> bool {
    candidate.today_udons > base.today_udons
        && candidate.today_daily >= base.today_daily
        && candidate.forecast_daily >= base.forecast_daily
        && candidate.worst_daily >= base.worst_daily
        && candidate.slack_daily >= base.slack_daily
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PreviewFullMetrics {
    pub(super) daily_chains: i32,
    pub(super) brand_slack: i32,
    pub(super) min_patrol_fuel: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RobustScenarioEval {
    pub(super) forecast_daily: i32,
    pub(super) worst_daily: i32,
    pub(super) slack_daily: i32,
    pub(super) pess_brand_slack: i32,
    pub(super) pess_min_fuel: i32,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn assign_rec(
    pi: usize,
    np: usize,
    cost: &[[i32; MAX_AGENTS]; MAX_AGENTS],
    used_mask: usize,
    cur_cost: i32,
    cur_perm: &mut [usize; MAX_AGENTS],
    best_cost: &mut i32,
    best_perm: &mut [usize; MAX_AGENTS],
) {
    if cur_cost >= *best_cost {
        return;
    }
    if pi == np {
        *best_cost = cur_cost;
        *best_perm = *cur_perm;
        return;
    }
    for k in 0..np {
        if (used_mask & (1usize << k)) == 0 {
            cur_perm[pi] = k;
            assign_rec(
                pi + 1,
                np,
                cost,
                used_mask | (1usize << k),
                cur_cost + cost[pi][k],
                cur_perm,
                best_cost,
                best_perm,
            );
        }
    }
}

pub(super) fn assign_targets_min_cost(
    np: usize,
    cost: &[[i32; MAX_AGENTS]; MAX_AGENTS],
) -> [usize; MAX_AGENTS] {
    let mut best_perm = [0usize; MAX_AGENTS];
    for k in 0..np {
        best_perm[k] = k;
    }
    if np <= 1 {
        return best_perm;
    }
    if np <= 5 {
        let mut cur_perm = [0usize; MAX_AGENTS];
        let mut best_cost = i32::MAX;
        assign_rec(0, np, cost, 0, 0, &mut cur_perm, &mut best_cost, &mut best_perm);
        return best_perm;
    }
    let mut used_p = [false; MAX_AGENTS];
    let mut used_k = [false; MAX_AGENTS];
    for _ in 0..np {
        let mut best_pair = (i32::MAX, 0usize, 0usize);
        for pi in 0..np {
            if used_p[pi] {
                continue;
            }
            for k in 0..np {
                if !used_k[k] && cost[pi][k] < best_pair.0 {
                    best_pair = (cost[pi][k], pi, k);
                }
            }
        }
        used_p[best_pair.1] = true;
        used_k[best_pair.2] = true;
        best_perm[best_pair.1] = best_pair.2;
    }
    best_perm
}

pub(super) fn two_opt_fixed_end(
    prob: &SolverProblem,
    state: &mut CandidateState,
    aid: usize,
    deadline: Instant,
) {
    let len = state.len[aid] as usize;
    if len <= 3 || Instant::now() >= deadline {
        return;
    }
    let route_cost = |rt: &[i16]| -> i64 {
        let mut prev = prob.agent_cell[aid];
        let mut total = 0i64;
        for &sp in rt {
            let next = prob.spot_cell[sp as usize];
            total = total.saturating_add(solo_leg_cost(prob, prev, next));
            prev = next;
        }
        total
    };
    let mut cur = route_cost(&state.route[aid][..len]);
    let mut changed = false;
    for _ in 0..12 {
        if Instant::now() >= deadline {
            break;
        }
        let mut improved = false;
        for i in 0..(len - 1) {
            if Instant::now() >= deadline {
                break;
            }
            for j in (i + 1)..(len - 1) {
                state.route[aid][i..=j].reverse();
                let cand = route_cost(&state.route[aid][..len]);
                if cand < cur {
                    cur = cand;
                    improved = true;
                    changed = true;
                } else {
                    state.route[aid][i..=j].reverse();
                }
            }
        }
        if !improved {
            break;
        }
    }
    if changed {
        state.mid_refuel[aid] = [-1, -1];
    }
}

pub(super) fn build_target_endpoint_state(
    prob: &SolverProblem,
    base_st: &CandidateState,
    assigned_spots: &[usize],
    prune_extras: bool,
    deadline: Instant,
) -> CandidateState {
    let np = assigned_spots.len().min(prob.num_patrols).min(MAX_AGENTS);
    let mut cand_st = base_st.clone();
    let mut ch_cnt = [0usize; MAX_CHAINS];
    for pi in 0..np {
        let aid = prob.patrol_ids[pi];
        let len = cand_st.len[aid] as usize;
        for idx in 0..len {
            let sp = cand_st.route[aid][idx] as usize;
            if sp < prob.num_spots {
                let ch = prob.spot_chain[sp];
                if ch >= 0 && (ch as usize) < MAX_CHAINS {
                    ch_cnt[ch as usize] += 1;
                }
            }
        }
    }
    if prune_extras {
        for pi in 0..np {
            let aid = prob.patrol_ids[pi];
            for idx in (0..cand_st.len[aid] as usize).rev() {
                let sp = cand_st.route[aid][idx] as usize;
                if assigned_spots[..np].contains(&sp) || sp >= prob.num_spots {
                    continue;
                }
                let ch = prob.spot_chain[sp];
                if ch >= 0 && (ch as usize) < MAX_CHAINS && ch_cnt[ch as usize] > 1 {
                    cand_st.remove_visit(aid, idx);
                    ch_cnt[ch as usize] -= 1;
                }
            }
        }
    }
    let max_route_len = (MAX_SPOTS - 1).min(u8::MAX as usize);
    for (pi, &t_sp) in assigned_spots[..np].iter().enumerate() {
        let aid = prob.patrol_ids[pi];
        for opi in 0..np {
            let other = prob.patrol_ids[opi];
            if other == aid {
                continue;
            }
            for idx in (0..cand_st.len[other] as usize).rev() {
                if cand_st.route[other][idx] as usize == t_sp {
                    cand_st.remove_visit(other, idx);
                }
            }
        }
        let len = cand_st.len[aid] as usize;
        if let Some(pos) = cand_st.route[aid][..len]
            .iter()
            .position(|&x| x as usize == t_sp)
        {
            if pos + 1 != len {
                cand_st.remove_visit(aid, pos);
                let l = cand_st.len[aid] as usize;
                cand_st.insert_visit(aid, l, t_sp as i16);
            }
        } else if len < max_route_len {
            cand_st.insert_visit(aid, len, t_sp as i16);
        }
    }
    for pi in 0..np {
        if Instant::now() >= deadline {
            break;
        }
        let aid = prob.patrol_ids[pi];
        let len = cand_st.len[aid] as usize;
        if (3..=13).contains(&len) {
            let _ = order_short_solo_route_ext(prob, &mut cand_st, aid, deadline, Some(len - 1));
        } else if len > 13 {
            two_opt_fixed_end(prob, &mut cand_st, aid, deadline);
        }
    }
    cand_st
}

#[allow(clippy::too_many_arguments)]
pub(super) fn eval_trace_robust_oracle(
    cfg: &crate::wire::MatchConfig,
    agent_types: &[i32],
    tr: &crate::sim::SimTraceResult,
    ora_busy: &robust_eod::CongestedNextDayOracle,
    ora_worse: &robust_eod::CongestedNextDayOracle,
    next_ds: i32,
    step_slack: i32,
    fuel_slack: i32,
    deadline: Option<Instant>,
) -> Option<(i32, i32, i32, i32)> {
    if deadline.is_some_and(|dl| Instant::now() >= dl) {
        return None;
    }
    let na = cfg.num_agents.min(agent_types.len()).min(MAX_AGENTS);
    let mut p_cells = [0i32; MAX_AGENTS];
    let mut p_fuels = [0i32; MAX_AGENTS];
    let mut np = 0usize;
    for a in 0..na {
        if agent_types[a] == 0 {
            p_cells[np] = tr.end_cells[a];
            p_fuels[np] = tr.end_fuels[a];
            np += 1;
        }
    }
    if np == 0 {
        return Some((0, 0, 0, 0));
    }
    let w = ora_worse.eval_eod_state_until(&p_cells[..np], &p_fuels[..np], next_ds, fuel_slack, deadline)?;
    let eff_ds = (next_ds - step_slack).max(1);
    let b = ora_busy.eval_eod_state_until(&p_cells[..np], &p_fuels[..np], eff_ds, fuel_slack, deadline)?;
    Some((w.brands, b.brands, b.step_slack + w.step_slack, w.fuel_slack.min(b.fuel_slack)))
}

pub(super) fn sorted_patrol_cells_sig(
    cfg: &crate::wire::MatchConfig,
    agent_types: &[i32],
    tr: &crate::sim::SimTraceResult,
) -> ([i32; MAX_AGENTS], usize) {
    let na = cfg.num_agents.min(agent_types.len()).min(MAX_AGENTS);
    let mut sig = [0i32; MAX_AGENTS];
    let mut np = 0usize;
    for a in 0..na {
        if agent_types[a] == 0 {
            sig[np] = tr.end_cells[a];
            np += 1;
        }
    }
    sig[..np].sort_unstable();
    (sig, np)
}

#[allow(clippy::too_many_arguments, dead_code)]
pub(super) fn two_day_shortlist_robust(
    cfg: &crate::wire::MatchConfig,
    agent_types: &[i32],
    match_chains: &BitMask256,
    incumbent: &crate::sim::SimTraceResult,
    candidates: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    ora_busy: &robust_eod::CongestedNextDayOracle,
    ora_worse: &robust_eod::CongestedNextDayOracle,
    next_ds: i32,
    step_slack: i32,
    fuel_slack: i32,
    limit: usize,
    deadline: Instant,
) -> Vec<Option<usize>> {
    two_day_shortlist_robust_with_opts(
        cfg,
        agent_types,
        match_chains,
        incumbent,
        candidates,
        ora_busy,
        ora_worse,
        next_ds,
        step_slack,
        fuel_slack,
        limit,
        deadline,
        false,
        &[],
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn two_day_shortlist_robust_with_opts(
    cfg: &crate::wire::MatchConfig,
    agent_types: &[i32],
    match_chains: &BitMask256,
    incumbent: &crate::sim::SimTraceResult,
    candidates: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    ora_busy: &robust_eod::CongestedNextDayOracle,
    ora_worse: &robust_eod::CongestedNextDayOracle,
    next_ds: i32,
    step_slack: i32,
    fuel_slack: i32,
    limit: usize,
    deadline: Instant,
    udon_aware: bool,
    repack_parents: &[(usize, usize)],
) -> Vec<Option<usize>> {
    if limit <= 1 || Instant::now() >= deadline {
        return vec![None];
    }
    let na = cfg.num_agents.min(MAX_AGENTS);
    let target = two_day_chain_counts(match_chains, incumbent);
    let is_protected_parent = |idx: usize| -> bool {
        udon_aware && repack_parents.iter().any(|&(_, orig_idx)| orig_idx == idx)
    };

    // Deduplicate exact active `(end_cells, end_fuels)` states before oracle screening,
    // keeping protected repack originals whose repacked child may have worsened road stays.
    let mut by_end: HashMap<([i32; MAX_AGENTS], [i32; MAX_AGENTS]), (usize, i64)> = HashMap::new();
    let mut protected_extra: Vec<(usize, i64)> = Vec::new();
    for (idx, (score, _, tr)) in candidates.iter().enumerate() {
        if !tr.valid || two_day_chain_counts(match_chains, tr) != target {
            continue;
        }
        if two_day_end_seen(na, tr, [incumbent]) {
            continue;
        }
        let mut kc = [0i32; MAX_AGENTS];
        let mut kf = [0i32; MAX_AGENTS];
        kc[..na].copy_from_slice(&tr.end_cells[..na]);
        kf[..na].copy_from_slice(&tr.end_fuels[..na]);
        match by_end.entry((kc, kf)) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert((idx, *score));
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                let cur = *o.get();
                if (*score, std::cmp::Reverse(idx)) > (cur.1, std::cmp::Reverse(cur.0)) {
                    if is_protected_parent(cur.0) {
                        protected_extra.push(cur);
                    }
                    *o.get_mut() = (idx, *score);
                } else if is_protected_parent(idx) {
                    protected_extra.push((idx, *score));
                }
            }
        }
    }
    if by_end.is_empty() || Instant::now() >= deadline {
        return vec![None];
    }

    let Some(inc_ev) = eval_trace_robust_oracle(
        cfg,
        agent_types,
        incumbent,
        ora_busy,
        ora_worse,
        next_ds,
        step_slack,
        fuel_slack,
        Some(deadline),
    ) else {
        return vec![None];
    };
    let inc_sig = sorted_patrol_cells_sig(cfg, agent_types, incumbent);

    let mut deduped: Vec<(usize, i64)> = by_end.into_values().collect();
    deduped.extend(protected_extra);
    deduped.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut scored: Vec<((i32, i32, i32, i32), i64, usize, ([i32; MAX_AGENTS], usize))> =
        Vec::with_capacity(deduped.len());
    for (idx, score) in deduped {
        if Instant::now() >= deadline {
            break;
        }
        let tr = &candidates[idx].2;
        let Some(ev) = eval_trace_robust_oracle(
            cfg,
            agent_types,
            tr,
            ora_busy,
            ora_worse,
            next_ds,
            step_slack,
            fuel_slack,
            Some(deadline),
        ) else {
            break;
        };
        let sig = sorted_patrol_cells_sig(cfg, agent_types, tr);
        scored.push((ev, score, idx, sig));
    }
    if scored.is_empty() {
        return vec![None];
    }
    scored.sort_by(|a, b| {
        (
            robust_shortlist_rank_key(b.0, b.1, udon_aware),
            std::cmp::Reverse(b.2),
        )
            .cmp(&(
                robust_shortlist_rank_key(a.0, a.1, udon_aware),
                std::cmp::Reverse(a.2),
            ))
    });

    let mut selected = vec![None];
    let mut states = vec![incumbent];
    let mut seen_sigs = vec![inc_sig];
    let oracle_quota = if limit >= 4 { limit - 2 } else { limit - 1 };

    // Pass 1: highest-oracle distinct patrol-cell multisets (allow matching incumbent multiset if strictly stronger).
    for &(ev, _, idx, sig) in &scored {
        if selected.len() >= 1 + oracle_quota || Instant::now() >= deadline {
            break;
        }
        if selected.contains(&Some(idx)) {
            continue;
        }
        let tr = &candidates[idx].2;
        if two_day_end_seen(na, tr, states.iter().copied()) {
            continue;
        }
        let fresh_sig = !seen_sigs.contains(&sig);
        if fresh_sig || (sig == inc_sig && ev > inc_ev) {
            let parent_opt = if udon_aware && !repack_parents.is_empty() {
                repack_missing_parent(candidates, incumbent, na, &selected, repack_parents, idx)
            } else {
                None
            };
            if selected.len() + 1 + usize::from(parent_opt.is_some()) > limit {
                continue;
            }
            selected.push(Some(idx));
            states.push(tr);
            if fresh_sig {
                seen_sigs.push(sig);
            }
            if let Some(orig_idx) = parent_opt {
                let orig_tr = &candidates[orig_idx].2;
                selected.push(Some(orig_idx));
                states.push(orig_tr);
                let orig_sig = sorted_patrol_cells_sig(cfg, agent_types, orig_tr);
                if !seen_sigs.contains(&orig_sig) {
                    seen_sigs.push(orig_sig);
                }
            }
        }
    }
    // Pass 1b: fill any remaining oracle quota with next-best distinct states.
    for &(_, _, idx, _) in &scored {
        if selected.len() >= 1 + oracle_quota || Instant::now() >= deadline {
            break;
        }
        if selected.contains(&Some(idx)) {
            continue;
        }
        let tr = &candidates[idx].2;
        if !two_day_end_seen(na, tr, states.iter().copied()) {
            let parent_opt = if udon_aware && !repack_parents.is_empty() {
                repack_missing_parent(candidates, incumbent, na, &selected, repack_parents, idx)
            } else {
                None
            };
            if selected.len() + 1 + usize::from(parent_opt.is_some()) > limit {
                continue;
            }
            selected.push(Some(idx));
            states.push(tr);
            if let Some(orig_idx) = parent_opt {
                selected.push(Some(orig_idx));
                states.push(&candidates[orig_idx].2);
            }
        }
    }
    // Pass 2: guarded farthest-point diversity (never let catastrophic low-brand states steal a slot).
    while selected.len() < limit && Instant::now() < deadline {
        let mut best_guarded = None;
        let mut best_any = None;
        for &(ev, score, idx, _) in &scored {
            if selected.contains(&Some(idx)) {
                continue;
            }
            let parent_opt = if udon_aware && !repack_parents.is_empty() {
                repack_missing_parent(candidates, incumbent, na, &selected, repack_parents, idx)
            } else {
                None
            };
            if selected.len() + 1 + usize::from(parent_opt.is_some()) > limit {
                continue;
            }
            let tr = &candidates[idx].2;
            let separation = states
                .iter()
                .map(|other| {
                    (0..na)
                        .map(|aid| {
                            4 * i64::from(hex_cell_dist(cfg.width, tr.end_cells[aid], other.end_cells[aid]))
                                + (i64::from(tr.end_fuels[aid]) - i64::from(other.end_fuels[aid])).abs()
                        })
                        .sum::<i64>()
                })
                .min()
                .unwrap_or(0);
            if separation <= 0 {
                continue;
            }
            let key = (separation, ev, score, std::cmp::Reverse(idx));
            if ev.0 >= inc_ev.0 - 1 && ev.1 >= inc_ev.1 - 1 && best_guarded.is_none_or(|b| key > b) {
                best_guarded = Some(key);
            }
            if best_any.is_none_or(|b| key > b) {
                best_any = Some(key);
            }
        }
        let Some((_, _, _, std::cmp::Reverse(idx))) = best_guarded.or(best_any) else {
            break;
        };
        let parent_opt = if udon_aware && !repack_parents.is_empty() {
            repack_missing_parent(candidates, incumbent, na, &selected, repack_parents, idx)
        } else {
            None
        };
        selected.push(Some(idx));
        states.push(&candidates[idx].2);
        if let Some(orig_idx) = parent_opt {
            selected.push(Some(orig_idx));
            states.push(&candidates[orig_idx].2);
        }
    }
    if udon_aware && !repack_parents.is_empty() {
        preserve_repack_originals_in_shortlist(
            candidates,
            incumbent,
            na,
            &mut selected,
            None,
            repack_parents,
            limit,
        );
    }
    selected
}

pub(super) fn eod_active_chain_mask(cfg: &crate::wire::MatchConfig) -> BitMask256 {
    let mut mask = BitMask256::default();
    let ns = cfg
        .num_spots
        .min(cfg.spot_cell.len())
        .min(cfg.spot_chain.len())
        .min(cfg.spot_stock.len());
    for s in 0..ns {
        if cfg.spot_stock[s] <= 0 {
            continue;
        }
        let sc = cfg.spot_cell[s];
        let ch = cfg.spot_chain[s];
        if sc >= 0
            && (sc as usize) < cfg.terrain.len()
            && cfg.terrain[sc as usize] != 2
            && ch >= 0
            && (ch as usize) < cfg.num_chains.min(MAX_CHAINS)
        {
            mask.set(ch);
        }
    }
    mask
}

pub(super) fn is_tight_next_day(cfg: &crate::wire::MatchConfig, day: i32) -> bool {
    let next_ds = cfg.day_steps.get(day.max(0) as usize).copied().unwrap_or(0);
    let cap = ((cfg.width + cfg.height) * 3 / 2).min(if cfg.num_chains >= 28 { 96 } else { 76 });
    next_ds > 0 && next_ds <= cap
}

pub(super) fn build_robust_next_day_roads(
    cfg: &crate::wire::MatchConfig,
    previous_stays: &[f64],
    own_today: &[i32],
    rival_stays: &[f64],
    own_previous: &[i32],
    observed_roads: &[i32],
    tight_next: bool,
) -> (Vec<i32>, Vec<i32>) {
    let crowd = classify_two_day_crowd_traffic(cfg, previous_stays, own_today, rival_stays);
    if cfg.players <= 1 {
        return (crowd.clone(), crowd);
    }
    let cal = road_forecast::calibrated(cfg, own_today, own_previous, observed_roads);
    let players = f64::from(cfg.players.max(1));
    let busy_stays = cfg.busy * players;
    let mut forecast = Vec::with_capacity(cfg.num_cells);
    let mut worse = Vec::with_capacity(cfg.num_cells);
    for c in 0..cfg.num_cells {
        if cfg.is_road.get(c).copied().unwrap_or(0) == 0 {
            forecast.push(0);
            worse.push(0);
            continue;
        }
        let obs = observed_roads.get(c).copied().unwrap_or(0).clamp(0, 2);
        let f = crowd[c].max(cal[c]);
        let own = own_today.get(c).copied().unwrap_or(0);
        let rival = rival_stays.get(c).copied().unwrap_or(0.0);
        let is_spot_road = cfg.cell_spot.get(c).copied().unwrap_or(-1) >= 0;
        let mut w = f.max(obs);
        if obs >= 1 && (own > 0 || rival >= 0.65 * busy_stays || (tight_next && cfg.players >= 4 && is_spot_road)) {
            w = 2;
        }
        if tight_next {
            w = w.max(1);
        }
        forecast.push(f);
        worse.push(w);
    }
    (forecast, worse)
}

pub(super) fn compute_brand_step_slack(
    cfg: &crate::wire::MatchConfig,
    agent_types: &[i32],
    next_day_steps: i32,
    trace: &crate::sim::SimTraceResult,
) -> i32 {
    if !trace.valid || next_day_steps <= 0 || trace.daily_chains <= 0 {
        return 0;
    }
    let na = cfg.num_agents.min(agent_types.len()).min(MAX_AGENTS);
    let ns = cfg.num_spots.min(cfg.spot_stock.len()).min(cfg.spot_chain.len());
    let mut stock = cfg.spot_stock[..ns].to_vec();
    let mut agent_coll = [BitMask256::default(); MAX_AGENTS];
    let mut seen_chains = BitMask256::default();
    let mut last_brand_tick = 0i32;
    for (tick, cells) in trace.trace_cells.iter().enumerate().skip(1) {
        let t = tick as i32;
        if t > next_day_steps {
            break;
        }
        for a in 0..na {
            if agent_types[a] != 0 {
                continue;
            }
            let cu = cells[a];
            if cu < 0 || (cu as usize) >= cfg.cell_spot.len() {
                continue;
            }
            let sp = cfg.cell_spot[cu as usize];
            if sp < 0 || (sp as usize) >= ns {
                continue;
            }
            let spu = sp as usize;
            if !agent_coll[a].get(sp) && stock[spu] > 0 {
                stock[spu] -= 1;
                agent_coll[a].set(sp);
                let ch = cfg.spot_chain[spu];
                if ch >= 0 && !seen_chains.get(ch) {
                    seen_chains.set(ch);
                    last_brand_tick = t;
                }
            }
        }
    }
    if last_brand_tick == 0 {
        0
    } else {
        (next_day_steps - last_brand_tick).max(0)
    }
}

/// Trade off residual pessimistic/slack congestion risk against today's udons using
/// `canonical_contest_score` units (1 daily brand = 1,000 udons), without per-map hardcoding:
/// 1. Lexicographically maximize `4 * today_daily + 3 * forecast_daily` so real expected brand
///    risk (e.g. forecast 15 -> 16) always dominates udons.
/// 2. Hard-guard severe worst-case cliffs: when `forecast_daily < ceiling` every worst-case brand
///    matters; when `forecast_daily >= ceiling` any `worst_gap >= 2` collapse is hard-rejected.
/// 3. Among Tier-1/Tier-2 survivors, pick each `(worst_daily, eff_slack_daily)` bucket's best
///    representative by `today_score + slack_cushion`, prune Pareto-dominated buckets on
///    `(worst_daily, eff_slack_daily, today_score)`, and compare the remaining frontier on
///    expected contest score (`today_udons * UDON_VAL - expected_risk_pen + slack_cushion`).
pub(super) fn select_two_day_full_preview_robust_tradeoff(
    previews: &[Option<RobustPreview>],
    tight_next: bool,
    has_step_slack: bool,
    active_chain_ceiling: i32,
    day_udon_potential: i32,
) -> usize {
    if previews.first().is_none_or(Option::is_none) {
        return 0;
    }

    let valid: Vec<(usize, RobustPreview)> = previews
        .iter()
        .enumerate()
        .filter_map(|(idx, &preview)| preview.map(|p| (idx, p)))
        .collect();
    if valid.is_empty() {
        return 0;
    }

    let max_forecast = valid.iter().map(|(_, p)| p.forecast_daily).max().unwrap_or(0);
    let ceiling = active_chain_ceiling.max(max_forecast).max(1);
    let max_today_udons = valid.iter().map(|(_, p)| p.today_udons).max().unwrap_or(0);
    let udon_pot = day_udon_potential.max(max_today_udons).max(1);

    let hard_tier = |p: RobustPreview| -> (i32, i32) {
        let forecast_tier = 4 * p.today_daily + 3 * p.forecast_daily;
        let worst_gap = (ceiling - p.worst_daily).max(0);
        let severe_worst_loss = if p.forecast_daily < ceiling {
            worst_gap
        } else {
            (worst_gap - 1).max(0)
        };
        (forecast_tier, -severe_worst_loss)
    };

    let best_hard = valid
        .iter()
        .map(|&(_, p)| hard_tier(p))
        .max()
        .unwrap_or((0, 0));

    let brand_val = crate::polish::canonical_contest_score(0, 1, 0);
    let udon_val = crate::polish::canonical_contest_score(0, 0, 1);

    let slack_cushion = |p: RobustPreview| -> i64 {
        if tight_next {
            i64::from(p.pess_brand_slack.clamp(0, 12)) * (udon_val / 4)
                + i64::from(p.pess_min_fuel.clamp(0, 16)) * (udon_val / 10)
        } else {
            0
        }
    };
    let eff_slack_daily = |p: RobustPreview| -> i32 {
        if has_step_slack {
            p.slack_daily
        } else {
            p.worst_daily
        }
    };

    let mut buckets: Vec<((i32, i32), usize, RobustPreview, i64)> = Vec::new();
    for &(idx, p) in &valid {
        if hard_tier(p) != best_hard {
            continue;
        }
        let bkey = (p.worst_daily, eff_slack_daily(p));
        let bqual = p.today_score.saturating_add(slack_cushion(p));
        if let Some(entry) = buckets.iter_mut().find(|b| b.0 == bkey) {
            if (bqual, p.today_score, std::cmp::Reverse(idx))
                > (entry.3, entry.2.today_score, std::cmp::Reverse(entry.1))
            {
                *entry = (bkey, idx, p, bqual);
            }
        } else {
            buckets.push((bkey, idx, p, bqual));
        }
    }

    let frontier: Vec<(usize, RobustPreview)> = buckets
        .iter()
        .enumerate()
        .filter(|&(i, &((wi, si), _, pi, _))| {
            !buckets.iter().enumerate().any(|(j, &((wj, sj), _, pj, _))| {
                j != i
                    && wj >= wi
                    && sj >= si
                    && pj.today_score >= pi.today_score
                    && (wj > wi || sj > si || pj.today_score > pi.today_score)
            })
        })
        .map(|(_, &(_, idx, p, _))| (idx, p))
        .collect();
    let pool: Vec<(usize, RobustPreview)> = if frontier.is_empty() {
        buckets.iter().map(|&(_, idx, p, _)| (idx, p)).collect()
    } else {
        frontier
    };

    // Implied tail risk in basis points of `brand_val` (10 bps = 1.0 udon at 1000:1),
    // scaled down on low-potential days so small maps and large maps behave consistently.
    let pot = i64::from(udon_pot);
    let p_worst1_bps = (if tight_next { 100i64 } else { 60i64 }).min((pot * 22) / 10);
    let p_slack1_bps = (if tight_next { 60i64 } else { 30i64 }).min((pot * 18) / 10);
    let p_slack_extra_bps = (if tight_next { 150i64 } else { 80i64 }).min((pot * 25) / 10);

    pool.into_iter()
        .max_by_key(|&(idx, p)| {
            let residual_worst_gap = i64::from(if p.forecast_daily >= ceiling {
                (ceiling - p.worst_daily).clamp(0, 1)
            } else {
                0
            });
            let slack_gap = if has_step_slack {
                i64::from((ceiling - p.slack_daily).max(0))
            } else {
                0
            };
            let slack_gap_first = slack_gap.min(1);
            let slack_gap_extra = (slack_gap - 1).max(0);
            let risk_bps = residual_worst_gap * p_worst1_bps
                + slack_gap_first * p_slack1_bps
                + slack_gap_extra * p_slack_extra_bps;
            let expected_risk_pen = (risk_bps.saturating_mul(brand_val)) / 10_000;
            let expected_score = i64::from(p.today_udons)
                .saturating_mul(udon_val)
                .saturating_sub(expected_risk_pen)
                .saturating_add(slack_cushion(p));
            (expected_score, p.today_score, std::cmp::Reverse(idx))
        })
        .map_or(0, |(idx, _)| idx)
}
