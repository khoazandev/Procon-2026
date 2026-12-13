use super::*;

pub(crate) fn find_outlier_spots(prob: &SolverProblem) -> Vec<usize> {
    if !prob.matheuristic_mode {
        return Vec::new();
    }
    let gw = prob.grid.w.max(1);
    let mut outliers: Vec<(i32, usize)> = Vec::new();
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] <= 0 {
            continue;
        }
        let sc = prob.spot_cell[s];
        let mut min_d2 = i32::MAX;
        for s2 in 0..prob.num_spots {
            if s2 == s || prob.spot_stock[s2] <= 0 {
                continue;
            }
            let sc2 = prob.spot_cell[s2];
            let mut d2 = hex_cell_dist(gw, sc, sc2) * 2;
            if !prob.apsp_steps.is_empty() {
                let ps = prob.p_steps(0, sc, sc2);
                if ps > 0 && ps < INF_DIST && ps > d2 {
                    d2 = ps;
                }
            }
            if d2 < min_d2 {
                min_d2 = d2;
            }
        }
        if min_d2 < i32::MAX && min_d2 >= 20 {
            outliers.push((min_d2, s));
        }
    }
    outliers.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    outliers.into_iter().map(|(_, s)| s).collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn push_outlier_endpoint_cands(
    prob: &SolverProblem,
    fixes: SoloFlankFixes,
    src_st: &CandidateState,
    orig_best_trace: &crate::sim::SimTraceResult,
    outlier_spots: &[usize],
    match_collected_chains: &BitMask256,
    current_daily: i32,
    current_new: i32,
    ep_deadline: Instant,
    search_deadline: Instant,
    ws_ep: &mut DecodeWorkspace,
    pl_ep: &mut FlatPlan,
    mt_ep: &mut DecodedMetrics,
    best_score: &mut i64,
    best_plan: &mut FlatPlan,
    best_trace: &mut crate::sim::SimTraceResult,
    ep_cands: &mut Vec<(i64, FlatPlan, crate::sim::SimTraceResult)>,
) {
    if !prob.matheuristic_mode
        || !fixes.outlier_park
        || prob.is_last_day
        || prob.day_steps < 78
        || prob.next_day_steps <= 0
        || prob.next_day_steps > fixes.tight_reserve_cap()
        || prob.num_patrols < 3
        || outlier_spots.is_empty()
    {
        return;
    }
    let gw = prob.grid.w.max(1);
    ws_ep.preserve_route_endpoints = true;
    for &s_out in outlier_spots {
        if Instant::now() >= ep_deadline || Instant::now() >= search_deadline {
            break;
        }
        let out_c = prob.spot_cell[s_out];
        if prob.patrol_ids[..prob.num_patrols].iter().any(|&p| {
            orig_best_trace.end_cells[p] >= 0
                && hex_cell_dist(gw, orig_best_trace.end_cells[p], out_c) <= 6
        }) {
            continue;
        }
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if Instant::now() >= ep_deadline || Instant::now() >= search_deadline {
                break;
            }
            let mut cand_st = src_st.clone();
            for &p_own in &prob.patrol_ids[..prob.num_patrols] {
                if p_own == aid || out_c != prob.agent_cell[p_own] {
                    for idx in (0..cand_st.len[p_own] as usize).rev() {
                        if cand_st.route[p_own][idx] as usize == s_out {
                            cand_st.remove_visit(p_own, idx);
                        }
                    }
                }
            }
            let len_aid = cand_st.len[aid] as usize;
            if len_aid >= MAX_SPOTS {
                continue;
            }
            cand_st.insert_visit(aid, len_aid, s_out as i16);
            let target_len = cand_st.len[aid];
            decode_and_score(prob, &cand_st, ws_ep, pl_ep, mt_ep);
            if (!mt_ep.valid
                || mt_ep.daily_chains < current_daily
                || mt_ep.reached_len[aid] < target_len)
                && (3..=13).contains(&(target_len as usize))
                && Instant::now() < ep_deadline
            {
                let mut ord_st = cand_st.clone();
                if order_short_solo_route_ext(
                    prob,
                    &mut ord_st,
                    aid,
                    ep_deadline,
                    Some(target_len as usize - 1),
                ) {
                    cand_st = ord_st;
                    decode_and_score(prob, &cand_st, ws_ep, pl_ep, mt_ep);
                }
            }
            let mut eval_sts = Vec::with_capacity(3);
            if mt_ep.valid
                && mt_ep.daily_chains >= current_daily
                && mt_ep.reached_len[aid] == target_len
            {
                eval_sts.push(cand_st.clone());
            }
            if prob.num_tankers > 0 {
                for anchor in [(target_len - 1).max(1), (target_len / 2).max(1)] {
                    let mut rf_st = cand_st.clone();
                    let mut changed_rf = false;
                    for &p in &prob.patrol_ids[..prob.num_patrols] {
                        let req_len = rf_st.len[p];
                        if p == aid && req_len >= 2 {
                            let r_pos = anchor.min(req_len) as i16;
                            if rf_st.mid_refuel[p][0] != r_pos && rf_st.mid_refuel[p][1] != r_pos {
                                if rf_st.mid_refuel[p][0] < 0 {
                                    rf_st.mid_refuel[p][0] = r_pos;
                                } else {
                                    rf_st.mid_refuel[p][1] = r_pos;
                                }
                                normalize_refuels(&mut rf_st, p);
                                changed_rf = true;
                            }
                        } else if mt_ep.reached_len[p] < req_len && req_len >= 1 {
                            let r_pos = (req_len / 2).max(1) as i16;
                            if rf_st.mid_refuel[p][0] < 0 {
                                rf_st.mid_refuel[p][0] = r_pos;
                            } else {
                                rf_st.mid_refuel[p][1] = r_pos;
                            }
                            normalize_refuels(&mut rf_st, p);
                            changed_rf = true;
                        }
                    }
                    if changed_rf {
                        eval_sts.push(rf_st);
                    }
                }
            }
            let mut check_plans = Vec::new();
            for try_st in eval_sts {
                decode_and_score(prob, &try_st, ws_ep, pl_ep, mt_ep);
                if !mt_ep.valid
                    || mt_ep.daily_chains < current_daily
                    || mt_ep.reached_len[aid] < target_len
                {
                    continue;
                }
                check_plans.push(pl_ep.clone());
                if !prob.is_last_day {
                    if let Some(dec_p0) = crate::polish::decongest_roads_for_tomorrow(prob, pl_ep) {
                        check_plans.push(dec_p0);
                    }
                }
                let sw_list = crate::polish::upgrade_tanker_sweep_and_chase(prob, pl_ep);
                if !prob.is_last_day {
                    if let Some(sw0) = sw_list.first() {
                        if let Some(dec_s) = crate::polish::decongest_roads_for_tomorrow(prob, sw0) {
                            check_plans.push(dec_s);
                        }
                    }
                }
                for sw in sw_list {
                    check_plans.push(sw);
                }
            }
            let mut best_out_item: Option<(i64, i64, FlatPlan, crate::sim::SimTraceResult)> = None;
            for cp in check_plans {
                let tr_ep = crate::polish::simulate_prob_trace(prob, &cp);
                if tr_ep.valid
                    && tr_ep.daily_chains == current_daily
                    && tr_ep.daily_chain_mask.popcount_andnot(match_collected_chains) == current_new
                    && prob.patrol_ids[..prob.num_patrols].iter().any(|&p| {
                        tr_ep.end_cells[p] >= 0 && hex_cell_dist(gw, tr_ep.end_cells[p], out_c) <= 6
                    })
                {
                    let sc_ep = crate::polish::canonical_plan_score(prob, &tr_ep);
                    if sc_ep > *best_score {
                        *best_score = sc_ep;
                        *best_trace = tr_ep.clone();
                        *best_plan = cp.clone();
                    }
                    let hub_pen_ep = if prob.num_tankers == 1
                        && prob.next_day_steps <= fixes.tight_flank_cap()
                        && prob.tanker_hub_cell >= 0
                    {
                        let tc_ep = tr_ep.end_cells[prob.tanker_ids[0]].max(0);
                        (hex_cell_dist(gw, tc_ep, prob.tanker_hub_cell) - gw / 4).max(0) as i64
                            * 180_000
                    } else {
                        0
                    };
                    let ep_rank_sc = sc_ep - hub_pen_ep;
                    if best_out_item.as_ref().is_none_or(|b| ep_rank_sc > b.0) {
                        best_out_item = Some((ep_rank_sc, sc_ep, cp, tr_ep));
                    }
                }
            }
            if let Some((_, sc_item, cp_item, tr_item)) = best_out_item {
                ep_cands.push((sc_item, cp_item, tr_item));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
pub(crate) fn solo_lookahead_hk_jam_score(
    matheuristic_mode: bool,
    fixes: SoloFlankFixes,
    current_day_1idx: i32,
    day_steps: i32,
    next_day_steps: i32,
    d2_steps: i32,
    double_bottleneck: bool,
    active_chain_ceiling: i32,
    daily_c: i32,
    hk_feas: i32,
    hk_neg_ov: i32,
    jams_next: i32,
    persistent_jams: i32,
    today_road_cells: i32,
    busy_next: i32,
) -> i32 {
    let hk_jam_guard = matheuristic_mode
        && fixes.hk_jam_guard
        && next_day_steps > 0
        && next_day_steps <= 68;
    let hk_w = if hk_jam_guard { 22 } else { 10 };
    let jam_w_68 = if hk_jam_guard { 3 } else { 2 };
    let ceil_bonus = if hk_feas >= active_chain_ceiling && hk_neg_ov == 0 {
        14
    } else {
        0
    };
    let base_hk = if hk_neg_ov <= -900 {
        daily_c * 9 - 35
    } else {
        hk_feas * hk_w
            + ceil_bonus
            + hk_neg_ov.max(-45)
            + ((hk_neg_ov + 45).min(0) / 3).max(-25)
    };
    let jam_cost = if current_day_1idx == 1 {
        jams_next * 4 + persistent_jams * 4 + busy_next / 12
    } else if double_bottleneck {
        if day_steps >= 84 {
            jams_next * 2 + persistent_jams * 2 + today_road_cells / 3 + busy_next / 4
        } else {
            jams_next + persistent_jams * 2 + today_road_cells / 4 + busy_next / 8
        }
    } else if next_day_steps <= 68 && d2_steps >= 90 {
        jams_next * jam_w_68 + persistent_jams + busy_next / 10
    } else if next_day_steps <= 68 {
        jams_next * jam_w_68 + persistent_jams + busy_next / 8
    } else {
        jams_next + busy_next / 12
    };
    base_hk - jam_cost
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_solo_eod_lookahead_stage(
    cfg: &crate::wire::MatchConfig,
    prob: &SolverProblem,
    road_state: &[i32],
    prev_road_stays: Option<&[i32]>,
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    agent_cells: &[i32],
    agent_fuels: &[i32],
    current_day_1idx: i32,
    seed: u64,
    threads: usize,
    trace_phases: bool,
    phase_deadline: Instant,
    search_deadline: Instant,
    active_chain_mask: BitMask256,
    active_chain_ceiling: i32,
    solo_fixes: SoloFlankFixes,
    w1_metrics: &DecodedMetrics,
    w1_st: &CandidateState,
    mut valid_cands: &mut Vec<(i64, FlatPlan, crate::sim::SimTraceResult)>,
    mut best_score: i64,
    mut best_plan: FlatPlan,
    mut best_trace: crate::sim::SimTraceResult,
) -> (i64, FlatPlan, crate::sim::SimTraceResult) {
    let remaining_ms = || phase_deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
    let current_new = best_trace.daily_chain_mask.popcount_andnot(match_collected_chains);
    let current_daily = best_trace.daily_chains;
    valid_cands.sort_unstable_by_key(|(score, _, _)| std::cmp::Reverse(*score));

    let outlier_spots = if prob.matheuristic_mode
        && solo_fixes.outlier_park
        && !prob.is_last_day
        && prob.next_day_steps > 0
        && prob.next_day_steps <= solo_fixes.tight_reserve_cap()
    {
        find_outlier_spots(&prob)
    } else {
        Vec::new()
    };

    // Generate Endpoint-Anchored Open-TSP EOD Variants into a dedicated priority queue so they are
    // ALWAYS evaluated in lookahead (never buried behind 14 interior-ending clones)!
    let mut ep_cands: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> = Vec::new();
    let d2_steps_ep = cfg
        .day_steps
        .get(current_day_1idx as usize + 1)
        .copied()
        .unwrap_or(999);
    if (prob.next_day_steps <= 76 || (prob.horizon_min_steps <= 70 && d2_steps_ep <= 72))
        && current_daily >= (active_chain_ceiling - 3).max(1)
        && remaining_ms() >= 40.0
    {
        let mut base_states = vec![route_state_from_trace(&prob, &best_trace)];
        if w1_metrics.valid
            && w1_metrics.daily_chains == current_daily
            && w1_st.basin_signature(prob.num_agents) != base_states[0].basin_signature(prob.num_agents)
        {
            base_states.push(w1_st.clone());
        }
        for (_, _, tr_alt) in valid_cands.iter().skip(1).take(6) {
            if base_states.len() >= 3 {
                break;
            }
            if tr_alt.daily_chains == current_daily {
                let st_alt = route_state_from_trace(&prob, tr_alt);
                let sig_alt = st_alt.basin_signature(prob.num_agents);
                if base_states.iter().all(|b| b.basin_signature(prob.num_agents) != sig_alt) {
                    base_states.push(st_alt);
                }
            }
        }
        let mut ws_ep = DecodeWorkspace::new();
        ws_ep.preserve_route_endpoints = true;
        let mut pl_ep = FlatPlan::default();
        let mut mt_ep = DecodedMetrics::default();
        let ep_ms = if prob.next_day_steps <= 72 {
            (remaining_ms() * 0.24).clamp(35.0, 135.0)
        } else {
            (remaining_ms() * 0.18).clamp(28.0, 95.0)
        } as u64;
        let ep_deadline = (Instant::now() + Duration::from_millis(ep_ms)).min(search_deadline);
        let gw = prob.grid.w.max(1);
        let gh = (prob.grid.n as i32 / gw).max(1);
        let center_cell = (gh / 2) * gw + (gw / 2);
        if solo_fixes.outlier_park {
            let orig_best_trace = best_trace.clone();
            push_outlier_endpoint_cands(
                &prob,
                solo_fixes,
                &base_states[0],
                &orig_best_trace,
                &outlier_spots,
                match_collected_chains,
                current_daily,
                current_new,
                ep_deadline,
                search_deadline,
                &mut ws_ep,
                &mut pl_ep,
                &mut mt_ep,
                &mut best_score,
                &mut best_plan,
                &mut best_trace,
                &mut ep_cands,
            );
        }
        for base_st in &base_states {
            if Instant::now() >= ep_deadline {
                break;
            }
            let mut ep_pair = [(usize::MAX, usize::MAX); MAX_AGENTS];
            let mut ep_opts = [[usize::MAX; 5]; MAX_AGENTS];
            let mut ep_opt_len = [0usize; MAX_AGENTS];
            let mut ep_cached_rt = [[[0i16; MAX_SPOTS]; 5]; MAX_AGENTS];
            let mut ep_cached_rf = [[[-1i16; 2]; 5]; MAX_AGENTS];
            let mut ep_cached_ok = [[false; 5]; MAX_AGENTS];
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                let len = base_st.len[aid] as usize;
                if !(3..=13).contains(&len) {
                    continue;
                }
                // Pick original feasible endpoint + cluster diameter endpoints + directional corner extremes (`<= 5` spots/patrol)
                let mut ep0 = 0usize;
                let mut best_iso = i32::MIN;
                let mut min_xy = (i32::MAX, 0usize);
                let mut max_xy = (i32::MIN, 0usize);
                let mut min_yx = (i32::MAX, 0usize);
                let mut max_yx = (i32::MIN, 0usize);
                for i in 0..len {
                    let sp = base_st.route[aid][i] as usize;
                    let sc_i = prob.spot_cell[sp];
                    let sx = sc_i % gw;
                    let sy = sc_i / gw;
                    if sx + sy < min_xy.0 {
                        min_xy = (sx + sy, i);
                    }
                    if sx + sy > max_xy.0 {
                        max_xy = (sx + sy, i);
                    }
                    if sx - sy < min_yx.0 {
                        min_yx = (sx - sy, i);
                    }
                    if sx - sy > max_yx.0 {
                        max_yx = (sx - sy, i);
                    }
                    let ch = prob.spot_chain[sp].max(0) as usize;
                    let mut iso = 255i32;
                    for &other in &prob.patrol_ids[..prob.num_patrols] {
                        if other != aid {
                            let oc = best_trace.end_cells[other].max(0) as usize;
                            let d = prob
                                .base_chain_dist
                                .get(oc * prob.num_chains + ch)
                                .copied()
                                .unwrap_or(255) as i32;
                            if d < iso {
                                iso = d;
                            }
                        }
                    }
                    let rad = hex_cell_dist(gw, center_cell, sc_i);
                    let score_i = iso * 3 + rad * 2;
                    if score_i > best_iso {
                        best_iso = score_i;
                        ep0 = i;
                    }
                }
                let c0 = prob.spot_cell[base_st.route[aid][ep0] as usize];
                let mut ep1 = ep0;
                let mut best_span = -1i32;
                for j in 0..len {
                    let cj = prob.spot_cell[base_st.route[aid][j] as usize];
                    let spn = prob.p_steps(0, c0, cj);
                    if spn < INF_DIST && spn > best_span {
                        best_span = spn;
                        ep1 = j;
                    }
                }
                ep_pair[aid] = (ep0, ep1);
                let mut cand_indices = [usize::MAX; MAX_SPOTS];
                let mut cand_cnt = 0usize;
                for cand_idx in [len - 1, ep0, ep1, min_xy.1, max_xy.1, min_yx.1, max_yx.1] {
                    if cand_idx < len && cand_cnt < 5 && !cand_indices[..cand_cnt].contains(&cand_idx) {
                        cand_indices[cand_cnt] = cand_idx;
                        cand_cnt += 1;
                    }
                }
                for cand_idx in (0..len).rev() {
                    if cand_cnt >= 5 {
                        break;
                    }
                    if !cand_indices[..cand_cnt].contains(&cand_idx) {
                        cand_indices[cand_cnt] = cand_idx;
                        cand_cnt += 1;
                    }
                }
                for &cand_idx in &cand_indices[..cand_cnt] {
                    let slot = ep_opt_len[aid];
                    ep_opts[aid][slot] = cand_idx;
                    ep_opt_len[aid] += 1;
                    if cand_idx + 1 == len {
                        ep_cached_rt[aid][slot] = base_st.route[aid];
                        ep_cached_rf[aid][slot] = base_st.mid_refuel[aid];
                        ep_cached_ok[aid][slot] = true;
                    } else if Instant::now() < ep_deadline {
                        let mut tmp_st = base_st.clone();
                        if order_short_solo_route_ext(
                            &prob,
                            &mut tmp_st,
                            aid,
                            ep_deadline,
                            Some(cand_idx),
                        ) {
                            ep_cached_rt[aid][slot] = tmp_st.route[aid];
                            ep_cached_rf[aid][slot] = tmp_st.mid_refuel[aid];
                            ep_cached_ok[aid][slot] = true;
                        }
                    }
                }
            }

            // Rank up to 5^np (`<= 625`) cluster-extreme endpoint combinations (`< 0.12ms`!)
            // by exact EOD dispersion + strict 4-quadrant & plain-step corner coverage!
            let np_ep = prob.num_patrols.min(6);
            let tight_tomorrow = prob.next_day_steps <= solo_fixes.tight_flank_cap();
            let endpoint_flank_map = (np_ep >= 4 && gw >= 24 && gh >= 24 && tight_tomorrow)
                .then(|| {
                    SoloSpotFlankMap::build(
                        gw, gh, prob.num_spots, &prob.spot_cell, &prob.spot_stock, solo_fixes,
                    )
                });
            let use_quad_grid = np_ep <= 4 && tight_tomorrow;
            let mut total_combos = 1usize;
            let mut radices = [1usize; 6];
            for pi in 0..np_ep {
                let aid = prob.patrol_ids[pi];
                let r = if use_quad_grid {
                    ep_opt_len[aid].max(1)
                } else {
                    ep_opt_len[aid].clamp(1, 2)
                };
                radices[pi] = r;
                total_combos *= r;
            }
            let mut mask_list: Vec<(i64, [usize; 6])> = Vec::with_capacity(total_combos);
            let full_f = [prob.fuel_limit; MAX_AGENTS];
            for combo in 0..total_combos {
                if Instant::now() >= ep_deadline {
                    break;
                }
                let mut rem_c = combo;
                let mut picks = [usize::MAX; 6];
                let mut pc_try = [0i32; MAX_AGENTS];
                for pi in 0..np_ep {
                    let aid = prob.patrol_ids[pi];
                    let len = base_st.len[aid] as usize;
                    let slot = rem_c % radices[pi];
                    rem_c /= radices[pi];
                    let pick = if slot < ep_opt_len[aid] {
                        ep_opts[aid][slot]
                    } else {
                        usize::MAX
                    };
                    picks[pi] = pick;
                    pc_try[pi] = if pick < len {
                        prob.spot_cell[base_st.route[aid][pick] as usize]
                    } else {
                        best_trace.end_cells[aid]
                    };
                }
                let mut dpen = compute_eod_dispersion_pen(
                    &prob.base_chain_dist,
                    &prob.spot_cell[..prob.num_spots],
                    &prob.spot_chain[..prob.num_spots],
                    prob.num_spots,
                    gw,
                    prob.grid.n,
                    prob.num_chains,
                    prob.current_day.max(2),
                    prob.danger_fuel_line,
                    prob.horizon_min_steps,
                    prob.next_day_steps,
                    match_collected_chains,
                    &best_trace.daily_chain_mask,
                    &pc_try[..np_ep],
                    &full_f[..np_ep],
                );
                if let Some(spots) = &endpoint_flank_map {
                    let patrols = eval_patrol_flank_state(
                        gw, gh, prob.grid.n, prob.num_spots, &prob.spot_cell, &prob.spot_stock,
                        &pc_try[..np_ep],
                        |pc, sc| hex_cell_dist(gw, pc, sc) * 2,
                    );
                    dpen += endpoint_flank_rank_penalty(spots, &patrols, solo_fixes);
                }
                mask_list.push((dpen, picks));
            }
            mask_list.sort_unstable();
            mask_list.truncate(10);

            let mut base_pc = [0i32; MAX_AGENTS];
            for pi in 0..np_ep {
                base_pc[pi] = best_trace.end_cells[prob.patrol_ids[pi]];
            }
            let base_ep_dpen = compute_eod_dispersion_pen(
                &prob.base_chain_dist,
                &prob.spot_cell[..prob.num_spots],
                &prob.spot_chain[..prob.num_spots],
                prob.num_spots,
                gw,
                prob.grid.n,
                prob.num_chains,
                prob.current_day.max(2),
                prob.danger_fuel_line,
                prob.horizon_min_steps,
                prob.next_day_steps,
                match_collected_chains,
                &best_trace.daily_chain_mask,
                &base_pc[..np_ep],
                &full_f[..np_ep],
            );
            let total_modes = mask_list.len() + prob.num_patrols * 2;
            for vmode in 0..total_modes {
                if Instant::now() >= ep_deadline || Instant::now() >= search_deadline {
                    break;
                }
                let mut cand_st = base_st.clone();
                let mut changed = false;
                if vmode < mask_list.len() {
                    let picks = mask_list[vmode].1;
                    let mut valid_combo = true;
                    for pi in 0..np_ep {
                        let aid = prob.patrol_ids[pi];
                        let len_a = base_st.len[aid] as usize;
                        let target_e = picks[pi];
                        if let Some(slot) = ep_opts[aid][..ep_opt_len[aid]]
                            .iter()
                            .position(|&x| x == target_e)
                        {
                            if ep_cached_ok[aid][slot] {
                                cand_st.route[aid] = ep_cached_rt[aid][slot];
                                cand_st.mid_refuel[aid] = ep_cached_rf[aid][slot];
                                if len_a > 0 {
                                    let tgt_c = prob.spot_cell[cand_st.route[aid][len_a - 1] as usize];
                                    if cand_st.route[aid][..len_a] != base_st.route[aid][..len_a]
                                        || best_trace.end_cells[aid] != tgt_c
                                    {
                                        changed = true;
                                    }
                                }
                            } else {
                                valid_combo = false;
                            }
                        }
                    }
                    if !valid_combo {
                        continue;
                    }
                } else {
                    let rem_v = vmode - mask_list.len();
                    let pi = rem_v / 2;
                    let side = rem_v & 1;
                    let aid = prob.patrol_ids[pi];
                    let len_a = base_st.len[aid] as usize;
                    let (e0, e1) = ep_pair[aid];
                    let target_e = if side == 0 { e0 } else { e1 };
                    if let Some(slot) = ep_opts[aid][..ep_opt_len[aid]]
                        .iter()
                        .position(|&x| x == target_e)
                    {
                        if ep_cached_ok[aid][slot] && len_a > 0 {
                            cand_st.route[aid] = ep_cached_rt[aid][slot];
                            cand_st.mid_refuel[aid] = ep_cached_rf[aid][slot];
                            let tgt_c = prob.spot_cell[cand_st.route[aid][len_a - 1] as usize];
                            if cand_st.route[aid][..len_a] != base_st.route[aid][..len_a]
                                || best_trace.end_cells[aid] != tgt_c
                            {
                                changed = true;
                            }
                        }
                    }
                }
                if !changed {
                    continue;
                }
                let unrescued_st = cand_st.clone();
                decode_and_score(&prob, &cand_st, &mut ws_ep, &mut pl_ep, &mut mt_ep);
                let first_reached = mt_ep.reached_len;
                if (!mt_ep.valid || mt_ep.daily_chains < current_daily) && prob.num_tankers > 0 {
                    let mut rescued = false;
                    for &aid in &prob.patrol_ids[..prob.num_patrols] {
                        if mt_ep.reached_len[aid] < cand_st.len[aid] && cand_st.len[aid] >= 2 {
                            cand_st.mid_refuel[aid][0] = (cand_st.len[aid] / 2).max(1) as i16;
                            normalize_refuels(&mut cand_st, aid);
                            rescued = true;
                        }
                    }
                    if rescued {
                        decode_and_score(&prob, &cand_st, &mut ws_ep, &mut pl_ep, &mut mt_ep);
                    }
                }
                if (!mt_ep.valid || mt_ep.daily_chains < current_daily) && vmode < mask_list.len() {
                    // Partial-patrol fallback using uncorrupted `first_reached`: revert only truncated patrols!
                    cand_st = unrescued_st;
                    let mut reverted_any = false;
                    let mut kept_any = false;
                    let mut rev_pc = [0i32; MAX_AGENTS];
                    for pi in 0..np_ep {
                        let aid = prob.patrol_ids[pi];
                        let len_a = cand_st.len[aid] as usize;
                        if first_reached[aid] < cand_st.len[aid] {
                            cand_st.route[aid] = base_st.route[aid];
                            cand_st.mid_refuel[aid] = base_st.mid_refuel[aid];
                            reverted_any = true;
                        } else if len_a > 0 {
                            let tgt_c = prob.spot_cell[cand_st.route[aid][len_a - 1] as usize];
                            if cand_st.route[aid][..len_a] != base_st.route[aid][..len_a]
                                || best_trace.end_cells[aid] != tgt_c
                            {
                                kept_any = true;
                            }
                        }
                        rev_pc[pi] = if len_a > 0 {
                            prob.spot_cell[cand_st.route[aid][len_a - 1] as usize]
                        } else {
                            best_trace.end_cells[aid]
                        };
                    }
                    if reverted_any && kept_any {
                        let rev_dpen = compute_eod_dispersion_pen(
                            &prob.base_chain_dist,
                            &prob.spot_cell[..prob.num_spots],
                            &prob.spot_chain[..prob.num_spots],
                            prob.num_spots,
                            gw,
                            prob.grid.n,
                            prob.num_chains,
                            prob.current_day.max(2),
                            prob.danger_fuel_line,
                            prob.horizon_min_steps,
                            prob.next_day_steps,
                            match_collected_chains,
                            &best_trace.daily_chain_mask,
                            &rev_pc[..np_ep],
                            &full_f[..np_ep],
                        );
                        if rev_dpen <= base_ep_dpen + 380_000 {
                            decode_and_score(&prob, &cand_st, &mut ws_ep, &mut pl_ep, &mut mt_ep);
                        }
                    }
                }
                if !mt_ep.valid || mt_ep.daily_chains < current_daily {
                    continue;
                }
                let mut best_ep_item: Option<(i64, i64, FlatPlan, crate::sim::SimTraceResult)> = None;
                let mut best_fuel_ep_item: Option<(i32, i64, FlatPlan, crate::sim::SimTraceResult)> = None;
                let mut check_plans = vec![pl_ep.clone()];
                let sw_list = crate::polish::upgrade_tanker_sweep_and_chase(&prob, &pl_ep);
                if !prob.is_last_day {
                    let dec_src = sw_list.first().unwrap_or(&pl_ep);
                    if let Some(dec_s) = crate::polish::decongest_roads_for_tomorrow(&prob, dec_src) {
                        check_plans.push(dec_s);
                    }
                }
                for sw in sw_list {
                    check_plans.push(sw);
                }
                for cp in check_plans {
                    let tr_ep = crate::polish::simulate_prob_trace(&prob, &cp);
                    if tr_ep.valid
                        && tr_ep.daily_chains == current_daily
                        && tr_ep.daily_chain_mask.popcount_andnot(match_collected_chains) == current_new
                    {
                        let sc_ep = crate::polish::canonical_plan_score(&prob, &tr_ep);
                        if sc_ep > best_score {
                            best_score = sc_ep;
                            best_trace = tr_ep.clone();
                            best_plan = cp.clone();
                        }
                        let hub_pen_ep = if prob.num_tankers == 1
                            && prob.next_day_steps <= 72
                            && prob.tanker_hub_cell >= 0
                        {
                            let tc_ep = tr_ep.end_cells[prob.tanker_ids[0]].max(0);
                            (hex_cell_dist(gw, tc_ep, prob.tanker_hub_cell) - gw / 4).max(0) as i64 * 180_000
                        } else {
                            0
                        };
                        let ep_rank_sc = sc_ep - hub_pen_ep;
                        let sum_pf: i32 = prob.patrol_ids[..prob.num_patrols]
                            .iter()
                            .map(|&a| tr_ep.end_fuels[a])
                            .sum();
                        if best_fuel_ep_item
                            .as_ref()
                            .is_none_or(|b| (sum_pf, ep_rank_sc) > (b.0, b.1))
                        {
                            best_fuel_ep_item = Some((sum_pf, ep_rank_sc, cp.clone(), tr_ep.clone()));
                        }
                        if best_ep_item.as_ref().is_none_or(|b| ep_rank_sc > b.0) {
                            best_ep_item = Some((ep_rank_sc, sc_ep, cp, tr_ep));
                        }
                    }
                }
                if let Some((_, sc_item, cp_item, tr_item)) = best_ep_item {
                    let base_pf: i32 = prob.patrol_ids[..prob.num_patrols]
                        .iter()
                        .map(|&a| tr_item.end_fuels[a])
                        .sum();
                    ep_cands.push((sc_item, cp_item, tr_item));
                    if let Some((f_pf, f_sc, f_cp, f_tr)) = best_fuel_ep_item {
                        let tk_border_stranded = prob.num_tankers == 1 && {
                            let tc_e = f_tr.end_cells[prob.tanker_ids[0]].max(0);
                            let tx = tc_e % gw;
                            let ty = tc_e / gw;
                            tx <= 2
                                || tx >= gw - 3
                                || ty <= 2
                                || ty >= gh - 3
                                || hex_cell_dist(gw, tc_e, center_cell) >= (gw * 2) / 5
                        };
                        let min_f_gain = if prob.next_day_steps <= 70 { 18 } else { 35 };
                        if f_pf >= base_pf + min_f_gain && !(tk_border_stranded && base_pf >= 255) {
                            ep_cands.push((f_sc, f_cp, f_tr));
                        }
                    }
                }
            }
        }
        let max_ep_keep = if prob.next_day_steps <= 72 { 6 } else { 4 };
        ep_cands.sort_unstable_by_key(|(sc, _, _)| std::cmp::Reverse(*sc));
        let mut dedup_ep: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> =
            Vec::with_capacity(max_ep_keep + 2);
        let mut ep_sectors: Vec<[i32; MAX_AGENTS]> = Vec::with_capacity(max_ep_keep + 2);
        let gw_ep = cfg.width.max(1);
        let mut leftover_ep: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> = Vec::new();
        for item in ep_cands {
            let mut sec = [-1i32; MAX_AGENTS];
            for pi in 0..prob.num_patrols {
                let ec = item.2.end_cells[prob.patrol_ids[pi]].max(0);
                sec[pi] = ((ec / gw_ep) / 4) * 16 + ((ec % gw_ep) / 4);
            }
            sec[..prob.num_patrols].sort_unstable();
            if dedup_ep.len() < max_ep_keep && !ep_sectors.contains(&sec) {
                ep_sectors.push(sec);
                dedup_ep.push(item);
            } else if !outlier_spots.is_empty() {
                leftover_ep.push(item);
            } else if dedup_ep.len() >= max_ep_keep {
                break;
            }
        }
        for &s_out in &outlier_spots {
            let out_c = prob.spot_cell[s_out];
            let covered_in_dedup = dedup_ep.iter().any(|(_, _, tr)| {
                prob.patrol_ids[..prob.num_patrols]
                    .iter()
                    .any(|&p| tr.end_cells[p] >= 0 && hex_cell_dist(gw_ep, tr.end_cells[p], out_c) <= 6)
            });
            if !covered_in_dedup {
                if let Some(pos) = leftover_ep.iter().position(|(_, _, tr)| {
                    prob.patrol_ids[..prob.num_patrols]
                        .iter()
                        .any(|&p| tr.end_cells[p] >= 0 && hex_cell_dist(gw_ep, tr.end_cells[p], out_c) <= 6)
                }) {
                    dedup_ep.push(leftover_ep.remove(pos));
                }
            }
        }
        ep_cands = dedup_ep;
    }
    let mut ordered_cands: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> =
        Vec::with_capacity(valid_cands.len() + ep_cands.len());
    let head_n = valid_cands.len().min(4);
    ordered_cands.extend(valid_cands.drain(..head_n));
    ordered_cands.extend(ep_cands);
    ordered_cands.append(&mut valid_cands);

    let na = cfg.num_agents;
    let use_hk_probe = prob.num_patrols >= 2 && prob.next_day_steps <= 76;
    let mut next_prob_opt = use_hk_probe.then(|| {
        let mut np_prob = SolverProblem::from_config(
            cfg,
            road_state,
            None,
            spot_stocks,
            match_collected_chains,
            agent_types,
            agent_cells,
            agent_fuels,
            current_day_1idx + 1,
            0,
        );
        np_prob.matheuristic_mode = true;
        np_prob
    });
    let mut forecast_grid: Option<(Vec<i32>, Box<GridInfo>)> = None;
    let mut forecast = |trace: &crate::sim::SimTraceResult, tag: u64, until: Instant| {
        let next_stocks = spot_stocks;
        let mut traffic = vec![0; cfg.num_cells];
        let mut persistent_jams = 0i32;
        let mut today_road_cells = 0i32;
        let mut jams_next = 0i32;
        let mut busy_next = 0i32;
        let eff_pl = (prob.players.max(1)) as f64;
        for (cell, status) in traffic.iter_mut().enumerate() {
            if cfg.is_road[cell] != 0 {
                let previous = prev_road_stays.and_then(|stays| stays.get(cell)).copied().unwrap_or(0);
                let cur_s = trace.stays.get(cell).copied().unwrap_or(0);
                if cur_s > 0 {
                    today_road_cells += 1;
                }
                if (cur_s as f64) / eff_pl >= prob.jam_th {
                    persistent_jams += 1;
                }
                let flow = ((previous + cur_s) as f64) / eff_pl;
                let st_v = if flow < prob.busy_th { 0 } else if flow < prob.jam_th { 1 } else { 2 };
                if st_v == 2 {
                    jams_next += 1;
                } else if st_v == 1 {
                    busy_next += 1;
                }
                *status = st_v;
            }
        }
        let mut pc_end = [0i32; MAX_AGENTS];
        let mut pf_end = [0i32; MAX_AGENTS];
        let mut starve_pen = 0i32;
        let mut low_tom_cnt = 0i32;
        let mut sum_pf_end = 0i32;
        let tom_auto_line = ((prob.next_day_steps * 62) / 100).clamp(32, 42);
        for (pi, &a) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
            pc_end[pi] = trace.end_cells[a];
            pf_end[pi] = trace.end_fuels[a];
            sum_pf_end += pf_end[pi];
            let mut min_td = 999i32;
            for ti in 0..prob.num_tankers {
                let td = hex_cell_dist(cfg.width, trace.end_cells[a], trace.end_cells[prob.tanker_ids[ti]]);
                if td < min_td {
                    min_td = td;
                }
            }
            if pf_end[pi] < tom_auto_line && min_td > 3 {
                low_tom_cnt += 1;
            }
            if pf_end[pi] < 28 && min_td >= 7 {
                starve_pen += (28 - pf_end[pi]) * 3 + if pf_end[pi] <= 18 { 18 } else { 0 };
            } else if pf_end[pi] <= 12 && min_td >= 14 {
                starve_pen += 25;
            }
            if pf_end[pi] < 32 && min_td >= 12 {
                starve_pen += (32 - pf_end[pi]) * 2 + (min_td - 11) * 2;
            }
            if pf_end[pi] < 14 && (min_td > 5 || prob.next_day_steps <= 76) {
                // Never immobilize a patrol at < 14 fuel entering a tight day or far from the Tanker!
                starve_pen += (14 - pf_end[pi]) * 3;
            }
            if pf_end[pi] < 24 && (min_td > 5 || prob.next_day_steps <= 76) {
                starve_pen += (24 - pf_end[pi]) / 2;
            }
            let eff_dl = if prob.num_tankers == 1 && prob.next_day_steps <= 70 {
                prob.danger_fuel_line.max(36)
            } else {
                prob.danger_fuel_line
            };
            if pf_end[pi] < eff_dl && min_td > 6 {
                starve_pen += (eff_dl - pf_end[pi]) / 3;
                if pf_end[pi] < 22 {
                    starve_pen += (22 - pf_end[pi]) / 2;
                }
                let tk_eta = (min_td * 3) / 2;
                let auto_s = pf_end[pi] + pf_end[pi] / 2;
                if tk_eta > auto_s {
                    starve_pen += (tk_eta - auto_s) * 2;
                }
            }
            if prob.num_tankers == 1 && prob.next_day_steps <= 68 && pf_end[pi] < 52 && min_td > 15 {
                starve_pen += (min_td - 15) * 2 + (52 - pf_end[pi]) / 3;
            }
        }
        if prob.num_tankers == 1 && prob.next_day_steps <= 70 && low_tom_cnt >= 2 {
            starve_pen += (low_tom_cnt - 1) * 12 + if low_tom_cnt >= 3 { 10 } else { 0 };
        }
        let disp_pen = compute_eod_dispersion_pen(
            &prob.base_chain_dist,
            &prob.spot_cell[..prob.num_spots],
            &prob.spot_chain[..prob.num_spots],
            prob.num_spots,
            cfg.width,
            prob.grid.n,
            prob.num_chains,
            prob.current_day.max(2),
            prob.danger_fuel_line,
            prob.horizon_min_steps,
            prob.next_day_steps,
            match_collected_chains,
            &trace.daily_chain_mask,
            &pc_end[..prob.num_patrols],
            &pf_end[..prob.num_patrols],
        );
        let mut tk_end_look = [0i32; MAX_AGENTS];
        for ti in 0..prob.num_tankers {
            tk_end_look[ti] = trace.end_cells[prob.tanker_ids[ti]];
        }
        let tk_eod_pen = compute_tanker_patrol_eod_pen(
            prob.is_last_day,
            cfg.width,
            prob.current_day.max(2),
            prob.horizon_min_steps,
            prob.danger_fuel_line,
            &pc_end[..prob.num_patrols],
            &pf_end[..prob.num_patrols],
            &tk_end_look[..prob.num_tankers],
        );
        let mut next_chains = *match_collected_chains;
        next_chains.bitor_assign(&trace.daily_chain_mask);
        if forecast_grid.as_ref().is_none_or(|(road, _)| *road != traffic) {
            forecast_grid = Some((
                traffic.clone(), Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &traffic)),
            ));
        }
        let (_, grid) = forecast_grid.as_ref().unwrap();
        let mut best: Option<((i32, i32), BitMask256)> = None;
        let try_both_styles = !use_hk_probe
            || until.saturating_duration_since(Instant::now()) >= Duration::from_millis(110);
        let styles: &[crate::seeder::TacticalStyle] = if try_both_styles {
            &[crate::seeder::TacticalStyle::Blitz, crate::seeder::TacticalStyle::Balanced]
        } else {
            &[crate::seeder::TacticalStyle::Blitz]
        };
        for &style in styles {
            if Instant::now() >= until {
                break;
            }
            let preview = crate::seeder::seed_day_fast(
                cfg, &traffic, next_stocks, &next_chains, agent_types,
                &trace.end_cells[..na], &trace.end_fuels[..na], current_day_1idx + 1, style,
            );
            let next = crate::sim::simulate_day_trace(
                grid, prob.next_day_steps, cfg.fuel_limit, cfg.num_spots, na,
                &cfg.cell_spot, &cfg.spot_chain, next_stocks, agent_types,
                &trace.end_cells[..na], &trace.end_fuels[..na], None, &preview.plan, true,
            );
            if next.valid {
                let key = (
                    next.daily_chain_mask.popcount_andnot(&next_chains),
                    next.daily_chains,
                );
                if best.as_ref().is_none_or(|(old, _)| key > *old) {
                    best = Some((key, next.daily_chain_mask));
                }
                if next.daily_chains >= active_chain_ceiling {
                    break;
                }
            }
        }
        let ((new_c, daily_c), next_mask) = best?;
        let (mut hk_feas, mut hk_neg_ov) = (0i32, -999i32);
        let mut apsp_ready = false;
        if let Some(ref mut next_prob) = next_prob_opt {
            if Instant::now() + Duration::from_millis(5) < until {
                next_prob.grid = (**grid).clone();
                let cn = cfg.num_cells.min(trace.stays.len());
                next_prob.prev_road_stays[..cn].copy_from_slice(&trace.stays[..cn]);
                next_prob.spot_stock[..cfg.num_spots].copy_from_slice(next_stocks);
                next_prob.match_chain_mask = next_chains;
                next_prob.agent_cell[..na].copy_from_slice(&trace.end_cells[..na]);
                next_prob.agent_fuel[..na].copy_from_slice(&trace.end_fuels[..na]);
                next_prob.road_pen[..cfg.num_cells].fill(0);
                next_prob.spot_bonus[..cfg.num_cells].fill(0);
                if let Some(rows_built) = next_prob.precompute_sources_apsp_until(Some(until)) {
                    if trace_phases {
                        eprintln!("[solo-lookahead-paths] day={current_day_1idx} tag={tag} rows_built={rows_built}");
                    }
                    apsp_ready = true;
                    let today_st = route_state_from_trace(&prob, trace);
                    let rem_u = until.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
                    let hk_ms = solo_hk_probe_budget_ms(rem_u, prob.next_day_steps);
                    if hk_ms > 1.0 {
                        let (fc, nov) = crate::hk_vrp::eval_next_day_hk_feasibility(
                            next_prob,
                            Some(&today_st),
                            hk_ms,
                            seed ^ 0x4C4F_4F4B,
                            threads.min(8),
                        );
                        hk_feas = fc;
                        hk_neg_ov = nov;
                    }
                }
            }
        }
        let d2_steps = cfg
            .day_steps
            .get(current_day_1idx as usize + 1)
            .copied()
            .unwrap_or(999);
        let double_bottleneck = d2_steps <= 72 && !prob.is_last_day;
        if prob.next_day_steps > 76 {
            // Easy tomorrow (`>= 77s`): preserve roads (heal busy roads & avoid persistent jams)
            // AND keep 4-quadrant pendulum balance for upcoming bottleneck days (`d2_steps <= 72`)!
            let heal_disp = if double_bottleneck {
                (disp_pen / 120_000).min(42) as i32
            } else {
                0
            };
            let heal_tk_pen = if double_bottleneck && prob.num_tankers == 1 && prob.tanker_hub_cell >= 0 {
                let tk_c = trace.end_cells[prob.tanker_ids[0]].max(0);
                (hex_cell_dist(cfg.width, tk_c, prob.tanker_hub_cell) - (cfg.width * 3) / 10).max(0) * 3
            } else {
                0
            };
            let heal_sc = if double_bottleneck {
                daily_c.min(active_chain_ceiling - 2) * 8
                    + daily_c * 2
                    - persistent_jams * 12
                    - today_road_cells * 3
                    - jams_next * 5
                    - busy_next / 2
                    - starve_pen
                    - heal_disp
                    - heal_tk_pen
            } else {
                daily_c * 8 - persistent_jams * 9 - jams_next * 5 - busy_next / 2 - starve_pen
            };
            let clean_ceil = i32::from(
                daily_c >= active_chain_ceiling
                    && persistent_jams == 0
                    && starve_pen <= 6
                    && (!double_bottleneck || today_road_cells <= 12),
            );
            if trace_phases {
                eprintln!(
                    "[solo-lookahead-heal] day={current_day_1idx} tag={tag} seed_c={daily_c} rd0={today_road_cells} jam1={jams_next} busy1={busy_next} pj={persistent_jams} hsc={heal_sc}"
                );
            }
            return Some((
                (
                    new_c,
                    clean_ceil,
                    heal_sc,
                    -persistent_jams,
                    -today_road_cells,
                    -jams_next,
                    -(busy_next / 3),
                    daily_c - starve_pen,
                ),
                next_mask,
            ));
        }
        let hk_jam_net = solo_lookahead_hk_jam_score(
            prob.matheuristic_mode,
            solo_fixes,
            current_day_1idx,
            prob.day_steps,
            prob.next_day_steps,
            d2_steps,
            double_bottleneck,
            active_chain_ceiling,
            daily_c,
            hk_feas,
            hk_neg_ov,
            jams_next,
            persistent_jams,
            today_road_cells,
            busy_next,
        );
        let disp_bkt = (disp_pen / 85_000).min(96) as i32;
        let tk_pen_bkt = (tk_eod_pen / 90_000).min(28) as i32;
        let hub_tk_pen = if prob.num_tankers == 1
            && prob.next_day_steps <= solo_fixes.tight_flank_cap()
            && prob.tanker_hub_cell >= 0
        {
            let tk_c = trace.end_cells[prob.tanker_ids[0]].max(0);
            let mut ref_hub = prob.tanker_hub_cell;
            if prob.matheuristic_mode && current_day_1idx >= 2 {
                let mut hungry_cnt = 0usize;
                let mut sole_pc = -1i32;
                let mut others_rich = true;
                for pi in 0..prob.num_patrols {
                    if pf_end[pi] < 52 {
                        hungry_cnt += 1;
                        sole_pc = pc_end[pi];
                    } else if pf_end[pi] < 58 {
                        others_rich = false;
                    }
                }
                if hungry_cnt == 1 && others_rich && sole_pc >= 0 {
                    ref_hub = sole_pc;
                }
            }
            let d_ref = hex_cell_dist(cfg.width, tk_c, prob.tanker_hub_cell)
                .min(hex_cell_dist(cfg.width, tk_c, ref_hub));
            (d_ref - cfg.width / 5).max(0) * 4
        } else {
            0
        };
        let flank_pen = if prob.num_patrols >= 4
            && cfg.width >= 24
            && cfg.height >= 24
            && prob.next_day_steps <= solo_fixes.tight_flank_cap()
        {
            compute_solo_lookahead_flank_pen(
                cfg.width,
                cfg.height,
                prob.grid.n,
                cfg.num_spots,
                &cfg.spot_cell,
                next_stocks,
                &pc_end[..prob.num_patrols],
                apsp_ready.then_some(next_prob_opt.as_deref()).flatten(),
                solo_fixes,
            )
        } else {
            0
        };
        let reserve_pen = if (prob.next_day_steps <= solo_fixes.tight_reserve_cap() || double_bottleneck)
            && prob.num_tankers == 1
            && prob.num_patrols >= 4
        {
            (305 - sum_pf_end).max(0) / 6
        } else {
            0
        };
        let look_score = hk_jam_net
            - starve_pen
            - reserve_pen
            - disp_bkt
            - tk_pen_bkt
            - hub_tk_pen
            - flank_pen;
        let max_clean_jams = if current_day_1idx == 1 { 2 } else { 20 };
        let max_clean_hub = if current_day_1idx == 1 || hk_neg_ov == 0 {
            28
        } else {
            12
        };
        let clean_ceil = i32::from(
            hk_feas >= active_chain_ceiling
                && jams_next <= max_clean_jams
                && persistent_jams <= 4
                && flank_pen <= 16
                && hub_tk_pen <= max_clean_hub
                && starve_pen <= 12,
        );
        if trace_phases {
            eprintln!(
                "[solo-lookahead] day={current_day_1idx} tag={tag} cells={:?} fuels={:?} seed_c={daily_c} hk_feas={hk_feas} nov={hk_neg_ov} rd0={today_road_cells} jam1={jams_next} pj={persistent_jams} lsc={look_score}",
                &trace.end_cells[..na],
                &trace.end_fuels[..na],
            );
        }
        Some(((new_c, clean_ceil, look_score, hk_feas, hk_neg_ov, -jams_next, -persistent_jams, -(busy_next / 4)), next_mask))
    };
    let reserve_terminal_window =
        solo_reserve_terminal_window(prob.fragile_roads, prob.next_day_steps)
            || !outlier_spots.is_empty();
    let first_window = if reserve_terminal_window
        && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(300)
    {
        search_deadline.checked_sub(Duration::from_millis(165)).unwrap_or(search_deadline)
    } else if reserve_terminal_window
        && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(180)
    {
        search_deadline.checked_sub(Duration::from_millis(115)).unwrap_or(search_deadline)
    } else if reserve_terminal_window
        && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(120)
    {
        search_deadline.checked_sub(Duration::from_millis(75)).unwrap_or(search_deadline)
    } else if reserve_terminal_window
        && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(75)
    {
        search_deadline.checked_sub(Duration::from_millis(45)).unwrap_or(search_deadline)
    } else {
        search_deadline
    };
    let max_evals = if prob.day_steps >= 76 { 20usize } else { 12usize };
    let cand_eval_ms = 42u64;
    let mut seen = std::collections::HashSet::new();
    let mut chosen = None;
    let gw_dedup = cfg.width.max(1);
    for (mut score, mut plan, mut trace) in ordered_cands {
        if Instant::now() >= first_window || seen.len() >= max_evals {
            break;
        }
        if trace.daily_chains != current_daily
            || trace.daily_chain_mask.popcount_andnot(match_collected_chains) != current_new
        {
            continue;
        }
        let mut coarse_p = [-1i32; MAX_AGENTS];
        let mut min_pf_bkt = 99i32;
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let ec = trace.end_cells[aid].max(0);
            coarse_p[pi] = ((ec / gw_dedup) / 2) * 32 + ((ec % gw_dedup) / 2);
            min_pf_bkt = min_pf_bkt.min(trace.end_fuels[aid] / 16);
        }
        if !seen.insert((trace.daily_chain_mask.w, coarse_p, min_pf_bkt)) {
            continue;
        }
        if prob.fragile_roads && !prob.is_last_day {
            if let Some(dec_p) = crate::polish::decongest_roads_for_tomorrow(&prob, &plan) {
                let dec_tr = crate::polish::simulate_prob_trace(&prob, &dec_p);
                if dec_tr.valid && dec_tr.daily_chain_mask == trace.daily_chain_mask {
                    let dec_sc = crate::polish::canonical_plan_score(&prob, &dec_tr);
                    if dec_sc >= score {
                        score = dec_sc;
                        plan = dec_p;
                        trace = dec_tr;
                    }
                }
            }
        }
        let cand_until = (Instant::now() + Duration::from_millis(cand_eval_ms)).min(search_deadline);
        if let Some((predicted, next_mask)) = forecast(&trace, seen.len() as u64, cand_until) {
            let key = (predicted, score);
            if chosen.as_ref().is_none_or(|(old, _, _, _): &(((i32, i32, i32, i32, i32, i32, i32, i32), i64), _, _, _)| key > *old) {
                chosen = Some((key, plan, trace, next_mask));
            }
        }
    }
    if let Some((mut key, mut plan, mut trace, mut next_mask)) = chosen {
        let allow_terminal_moves = solo_allow_terminal_post_loop(
            prob.fragile_roads,
            prob.next_day_steps,
            key.0.1,
            solo_fixes,
        ) || !outlier_spots.is_empty();
        if allow_terminal_moves && Instant::now() < search_deadline {
            // Up to 3 greedy composition rounds so multiple patrols simultaneously pre-position
            // onto tomorrow's missing/peripheral corner sectors!
            for round in 0..3usize {
                if key.0.1 >= 1 || Instant::now() >= search_deadline {
                    break;
                }
                let missing = BitMask256 {
                    w: std::array::from_fn(|i| active_chain_mask.w[i] & !next_mask.w[i]),
                };
                let mut round_improved = false;
                let term_variants = crate::polish::solo_terminal_variants_until(
                    &prob,
                    &plan,
                    &trace,
                    &missing,
                    None,
                );
                for (ti, trial) in term_variants.into_iter().enumerate() {
                    if Instant::now() >= search_deadline {
                        break;
                    }
                    let verified = crate::polish::simulate_prob_trace(&prob, &trial);
                    if verified.valid
                        && verified.daily_chains >= trace.daily_chains
                        && verified.daily_chain_mask.popcount_andnot(match_collected_chains) >= current_new
                    {
                        let score = crate::polish::canonical_plan_score(&prob, &verified);
                        let tag_id = 100 + (round as u64) * 50 + ti as u64;
                        let cand_until = (Instant::now() + Duration::from_millis(cand_eval_ms)).min(search_deadline);
                        if let Some((predicted, cand_mask)) = forecast(&verified, tag_id, cand_until) {
                            let trial_key = (predicted, score);
                            if trial_key > key {
                                key = trial_key;
                                plan = trial;
                                trace = verified;
                                next_mask = cand_mask;
                                round_improved = true;
                            }
                        }
                    }
                }
                if !round_improved {
                    break;
                }
            }
        }
        best_score = key.1;
        best_plan = plan;
        best_trace = trace;
    }
    (best_score, best_plan, best_trace)
}
