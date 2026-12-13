use super::*;

pub(super) fn path_touches_road(prob: &SolverProblem, mode: usize, start_c: i32, target_c: i32) -> bool {
    let mut cur = start_c;
    let mut guard = 0usize;
    while cur != target_c && guard < prob.grid.n {
        guard += 1;
        let d = prob.p_dir(mode, cur, target_c);
        if d < 0 {
            return true;
        }
        let nb = prob.grid.neigh[cur as usize][d as usize];
        if nb < 0 {
            return true;
        }
        if prob.grid.is_road[nb as usize] != 0 {
            return true;
        }
        cur = nb;
    }
    cur != target_c
}

pub(super) fn path_jams_any_road(
    prob: &SolverProblem,
    mode: usize,
    start_c: i32,
    target_c: i32,
    cur_stays: &[i32],
) -> bool {
    let eff_players = (prob.players.max(1)) as f64;
    let mut cur = start_c;
    let mut guard = 0usize;
    while cur != target_c && guard < prob.grid.n {
        guard += 1;
        let d = prob.p_dir(mode, cur, target_c);
        if d < 0 {
            return true;
        }
        let nb = prob.grid.neigh[cur as usize][d as usize];
        if nb < 0 {
            return true;
        }
        let nbu = nb as usize;
        if prob.grid.is_road[nbu] != 0 {
            let prev_c = if prob.current_day >= 2 {
                prob.prev_road_stays[nbu]
            } else {
                0
            };
            let stay_c = cur_stays.get(nbu).copied().unwrap_or(0);
            let add_c = (prob.grid.step_cost[nbu] as i32).max(1);
            if ((prev_c + stay_c + add_c) as f64) / eff_players >= prob.jam_th {
                return true;
            }
        }
        cur = nb;
    }
    cur != target_c
}

pub(super) fn record_path_road_stays(
    prob: &SolverProblem,
    mode: usize,
    start_c: i32,
    target_c: i32,
    cur_stays: &mut [i32],
) {
    let mut cur = start_c;
    let mut guard = 0usize;
    while cur != target_c && guard < prob.grid.n {
        guard += 1;
        let d = prob.p_dir(mode, cur, target_c);
        if d < 0 {
            break;
        }
        let nb = prob.grid.neigh[cur as usize][d as usize];
        if nb < 0 {
            break;
        }
        let nbu = nb as usize;
        if nbu < cur_stays.len() && prob.grid.is_road[nbu] != 0 {
            cur_stays[nbu] += (prob.grid.step_cost[nbu] as i32).max(1);
        }
        cur = nb;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_mode_leg_tracked(
    prob: &SolverProblem,
    aid: usize,
    start_c: i32,
    target_c: i32,
    mode: usize,
    cur_t: &mut i32,
    cur_f: &mut i32,
    acts: &mut Vec<(i32, i32)>,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
) -> i32 {
    let mut cur = start_c;
    while cur != target_c && acts.len() < ACT_SAFE_CAP {
        let d = prob.p_dir(mode, cur, target_c);
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let fc = prob.grid.fuel_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps || *cur_f < fc {
            break;
        }
        if acts.is_empty() && *cur_t == 0 && sc >= 2 {
            let sp0 = prob.cell_spot[cu];
            if sp0 >= 0 && !agent_vis[aid].get(sp0) && rem_stock[sp0 as usize] > 0 {
                rem_stock[sp0 as usize] -= 1;
                agent_vis[aid].set(sp0);
                cov_chains.set(prob.spot_chain[sp0 as usize]);
            }
        }
        acts.push((0, d as i32));
        *cur_t += sc;
        *cur_f -= fc;
        cur = nb;
        let sp = prob.cell_spot[cur as usize];
        if sp >= 0 && !agent_vis[aid].get(sp) && rem_stock[sp as usize] > 0 {
            rem_stock[sp as usize] -= 1;
            agent_vis[aid].set(sp);
            cov_chains.set(prob.spot_chain[sp as usize]);
        }
    }
    cur
}

pub fn scavenge_patrol_tails(prob: &SolverProblem, base_plan: &FlatPlan) -> Option<FlatPlan> {
    scavenge_patrol_tails_until(prob, base_plan, None)
}

pub(super) fn scavenge_patrol_tails_until(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    deadline: Option<Instant>,
) -> Option<FlatPlan> {
    if prob.num_patrols == 0
        || prob.num_spots == 0
        || deadline.is_some_and(|dl| Instant::now() >= dl)
    {
        return None;
    }
    let tr0 = simulate_prob_trace(prob, base_plan);
    if !tr0.valid {
        return None;
    }

    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&tr0.end_spot_stocks[..prob.num_spots]);
    let mut agent_vis = tr0.agent_collected_spots;
    let mut cov_chains = tr0.daily_chain_mask;
    let mut cur_stays = tr0.stays.clone();

    let mut base_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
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

    let mut changed = false;

    if prob.is_last_day {
        if prob.num_tankers > 0 && tr0.trace_cells.len() > 1 {
            let max_ts = (prob.day_steps - 1).max(0) as usize;
            let lim_ts = max_ts.min(tr0.trace_cells.len() - 1);
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let ec = p_end_c[aid];
                let st = p_stop_t[aid];
                if p_pre_f[aid] >= prob.fuel_limit || (st as usize) > lim_ts {
                    continue;
                }
                let start_scan = (st.max(1)) as usize;
                for ts in start_scan..=lim_ts {
                    let met = (0..prob.num_tankers)
                        .any(|ti| tr0.trace_cells[ts][prob.tanker_ids[ti]] == ec);
                    if met {
                        let t_meet = ts as i32;
                        let post_budget = (prob.day_steps - t_meet).min(prob.fuel_limit);
                        if post_budget > p_pre_f[aid] {
                            if t_meet > st {
                                push_coalesced_act(&mut p_moves[aid], 1, t_meet - st);
                                p_stop_t[aid] = t_meet;
                            }
                            p_pre_f[aid] = prob.fuel_limit;
                        }
                        break;
                    }
                }
            }
        }
        loop {
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                return None;
            }
            let mut round_changed = false;
            for pi in 0..prob.num_patrols {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return None;
                }
                let aid = prob.patrol_ids[pi];
                loop {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        return None;
                    }
                    let rem_s = prob.day_steps - p_stop_t[aid];
                    let rem_f = p_pre_f[aid];
                    if rem_s < 1 || rem_f < 1 || p_moves[aid].len() >= ACT_SAFE_CAP - 8 {
                        break;
                    }
                    let cur = p_end_c[aid];
                    let mut best_ext: Option<(usize, usize)> = None;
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
                        let new_ch = if !cov_chains.get(ch) { 1 } else { 0 };
                        let new_all = if new_ch == 1 && !prob.match_chain_mask.get(ch) {
                            1
                        } else {
                            0
                        };
                        for m in [0usize, 2, 1, 3] {
                            let ds = prob.p_steps(m, cur, dst);
                            let df = prob.p_fuel(m, cur, dst);
                            if ds < INF_DIST && ds <= rem_s && df <= rem_f {
                                let key = (new_all, new_ch, -ds, -df);
                                if key > best_key {
                                    best_key = key;
                                    best_ext = Some((s, m));
                                }
                            }
                        }
                    }
                    let Some((bs, bm)) = best_ext else {
                        break;
                    };
                    let dst = prob.spot_cell[bs];
                    let rc = append_mode_leg_tracked(
                        prob,
                        aid,
                        cur,
                        dst,
                        bm,
                        &mut p_stop_t[aid],
                        &mut p_pre_f[aid],
                        &mut p_moves[aid],
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    if rc == cur {
                        break;
                    }
                    p_end_c[aid] = rc;
                    changed = true;
                    round_changed = true;
                }
            }
            if !round_changed {
                break;
            }
        }
    } else {
        let (_, orig_claimed) = if prob.num_tankers > 0 {
            run_multi_tanker_eod_sweep_until(
                prob,
                &tk_prefixes,
                &p_end_c,
                &p_stop_t,
                &p_pre_f,
                deadline,
            )
        } else {
            (Vec::new(), [false; MAX_AGENTS])
        };
        let keep_thresh = prob.danger_fuel_line.max((prob.fuel_limit * 58) / 100);
        let mut must_keep_claimed = [false; MAX_AGENTS];
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            if orig_claimed[aid] && p_pre_f[aid] < keep_thresh {
                must_keep_claimed[aid] = true;
            }
        }

        let tight_horizon = prob.fuel_limit < 85;
        let lowfuel_scav_floor = if tight_horizon {
            capped_min_ef_line_with_flags(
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
        let max_rounds = if prob.day_steps >= 120 {
            12
        } else if prob.day_steps >= 76 {
            8
        } else {
            4
        };
        let eff_p_scav = (prob.players.max(1)) as f64;
        let udon_scav_w = if prob.eve_of_bottleneck && (prob.jam_th * eff_p_scav <= 2.5) {
            6_000i64
        } else if prob.fragile_roads {
            if prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75 {
                18_000i64
            } else if tight_horizon {
                lowfuel_tight_udon_w(true, true)
            } else {
                85_000i64
            }
        } else if tight_horizon {
            lowfuel_tight_udon_w(true, true)
        } else {
            90_000i64
        };

        for _round in 0..max_rounds {
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                return None;
            }
            let mut round_changed = false;
            for pi in 0..prob.num_patrols {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return None;
                }
                let aid = prob.patrol_ids[pi];
                let rem_s = prob.day_steps - p_stop_t[aid];
                let rem_f = p_pre_f[aid];
                if rem_s < 2 || rem_f < 2 || p_moves[aid].len() >= ACT_SAFE_CAP - 12 {
                    continue;
                }
                let cur_c = p_end_c[aid];
                let mut other_parked_chains = BitMask256::default();
                for qj in 0..prob.num_patrols {
                    let qid = prob.patrol_ids[qj];
                    if qid != aid {
                        let qsp = prob.cell_spot[p_end_c[qid] as usize];
                        if qsp >= 0 {
                            other_parked_chains.set(prob.spot_chain[qsp as usize]);
                        }
                    }
                }
                let cur_sp = prob.cell_spot[cur_c as usize];
                let orig_has_unique_park = cur_sp >= 0
                    && !other_parked_chains.get(prob.spot_chain[cur_sp as usize]);

                // Gather up to 24 nearest stocked spots + any uncovered-chain spots
                let mut s1_cands = Vec::with_capacity(32);
                let near_lim = prob.num_spots.min(24);
                for rk in 0..near_lim {
                    let s = prob.near_spot(cur_c, rk);
                    if rem_stock[s] > 0 && !agent_vis[aid].get(s as i32) && prob.spot_cell[s] != cur_c {
                        s1_cands.push(s);
                    }
                }
                for s in 0..prob.num_spots {
                    if rem_stock[s] > 0
                        && !agent_vis[aid].get(s as i32)
                        && !cov_chains.get(prob.spot_chain[s])
                        && prob.spot_cell[s] != cur_c
                        && !s1_cands.contains(&s)
                    {
                        s1_cands.push(s);
                    }
                }

                // Best move: (s1_cell, spk_cell, m1, m2, is_two_leg)
                let mut best_loop: Option<(i32, i32, usize, usize, bool)> = None;
                let mut best_gain = 0i64;

                for &s1 in &s1_cands {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        return None;
                    }
                    let s1_cell = prob.spot_cell[s1];
                    let s1_chain = prob.spot_chain[s1];

                    let mut park_cells = Vec::with_capacity(14);
                    park_cells.push((s1_cell, s1_chain));
                    if cur_sp >= 0 && cur_c != s1_cell {
                        park_cells.push((cur_c, prob.spot_chain[cur_sp as usize]));
                    }
                    let near_pk_lim = prob.num_spots.min(12);
                    for rk in 0..near_pk_lim {
                        let sp_n = prob.near_spot(s1_cell, rk);
                        let sp_c = prob.spot_cell[sp_n];
                        let sp_ch = prob.spot_chain[sp_n];
                        if !other_parked_chains.get(sp_ch)
                            && !park_cells.iter().any(|&(c, _)| c == sp_c)
                        {
                            park_cells.push((sp_c, sp_ch));
                        }
                    }

                    for &(spk_cell, spk_chain) in &park_cells {
                        let new_has_unique_park = !other_parked_chains.get(spk_chain);
                        if orig_has_unique_park && !new_has_unique_park {
                            continue;
                        }
                        let two_leg = spk_cell != s1_cell;
                        let new_chain_bonus = if !cov_chains.get(s1_chain) {
                            if !prob.match_chain_mask.get(s1_chain) {
                                1_000_000_000i64
                            } else {
                                100_000_000i64
                            }
                        } else {
                            0i64
                        };
                        let is_park_upgrade = new_has_unique_park && !orig_has_unique_park;
                        let eff_p = (prob.players.max(1)) as f64;
                        let hyper_preserve_roads = !prob.is_last_day
                            && (prob.jam_th * eff_p <= 2.5)
                            && prob.horizon_min_steps <= 76
                            && prob.day_steps >= 74;
                        let force_offroad = ((prob.eve_of_bottleneck && (prob.jam_th * eff_p <= 5.2))
                            || hyper_preserve_roads)
                            && new_chain_bonus == 0;
                        let forbid_jam_road = !force_offroad
                            && (prob.fragile_roads || prob.eve_of_bottleneck)
                            && new_chain_bonus == 0
                            && !is_park_upgrade;
                        if forbid_jam_road && prob.grid.is_road[spk_cell as usize] != 0 {
                            continue;
                        }

                        let mode_list: &[usize] = if force_offroad {
                            &[1, 3]
                        } else if forbid_jam_road {
                            &[2, 3, 1, 0]
                        } else {
                            &[0, 2, 1, 3]
                        };

                        // Pick lowest-fuel feasible mode combination (tie-breaking on fewer steps)
                        let mut chosen_leg: Option<(usize, usize, i32, i32)> = None;
                        for &m1 in mode_list {
                            let ds1 = prob.p_steps(m1, cur_c, s1_cell);
                            let df1 = prob.p_fuel(m1, cur_c, s1_cell);
                            if ds1 >= INF_DIST || ds1 > rem_s || df1 > rem_f {
                                continue;
                            }
                            if force_offroad && path_touches_road(prob, m1, cur_c, s1_cell) {
                                continue;
                            }
                            if forbid_jam_road
                                && path_jams_any_road(prob, m1, cur_c, s1_cell, &cur_stays)
                            {
                                continue;
                            }
                            if !two_leg {
                                if chosen_leg.map_or(true, |(_, _, bs, bf)| {
                                    (df1, ds1) < (bf, bs)
                                }) {
                                    chosen_leg = Some((m1, 0, ds1, df1));
                                }
                            } else {
                                for &m2 in mode_list {
                                    let ds2 = prob.p_steps(m2, s1_cell, spk_cell);
                                    let df2 = prob.p_fuel(m2, s1_cell, spk_cell);
                                    if ds2 >= INF_DIST {
                                        continue;
                                    }
                                    let ds_tot = ds1 + ds2;
                                    let df_tot = df1 + df2;
                                    if ds_tot > rem_s || df_tot > rem_f {
                                        continue;
                                    }
                                    if force_offroad
                                        && path_touches_road(prob, m2, s1_cell, spk_cell)
                                    {
                                        continue;
                                    }
                                    if forbid_jam_road
                                        && path_jams_any_road(
                                            prob, m2, s1_cell, spk_cell, &cur_stays,
                                        )
                                    {
                                        continue;
                                    }
                                    if chosen_leg.map_or(true, |(_, _, bs, bf)| {
                                        (df_tot, ds_tot) < (bf, bs)
                                    }) {
                                        chosen_leg = Some((m1, m2, ds_tot, df_tot));
                                    }
                                }
                            }
                        }

                        let Some((m1, m2, ds, df)) = chosen_leg else {
                            continue;
                        };
                        let after_f = rem_f - df;

                        let mut can_eod_refuel = false;
                        if prob.num_tankers > 0 {
                            let mut trial_c = p_end_c;
                            let mut trial_t = p_stop_t;
                            let mut trial_f = p_pre_f;
                            trial_c[aid] = spk_cell;
                            trial_t[aid] = p_stop_t[aid] + ds;
                            trial_f[aid] = after_f;
                            let (_, claimed_try) = run_multi_tanker_eod_sweep_until(
                                prob,
                                &tk_prefixes,
                                &trial_c,
                                &trial_t,
                                &trial_f,
                                deadline,
                            );
                            let mut keep_ok = true;
                            for qj in 0..prob.num_patrols {
                                let qid = prob.patrol_ids[qj];
                                if qid != aid
                                    && must_keep_claimed[qid]
                                    && !(claimed_try[qid] || trial_f[qid] >= prob.fuel_limit)
                                {
                                    keep_ok = false;
                                    break;
                                }
                            }
                            if !keep_ok {
                                continue;
                            }
                            if claimed_try[aid] || after_f >= prob.fuel_limit {
                                can_eod_refuel = true;
                            } else if must_keep_claimed[aid] && after_f < keep_thresh {
                                continue;
                            }
                        }

                        if !can_eod_refuel {
                            if new_chain_bonus > 0 {
                                let chain_floor = 6.max(prob.starve_fuel_line - 3);
                                if after_f < chain_floor || df > 28 {
                                    continue;
                                }
                            } else {
                                let max_df = if force_offroad { 8 } else { 10 };
                                if after_f < 4.max(prob.danger_fuel_line) || df > max_df {
                                    continue;
                                }
                                if tight_horizon
                                    && !(is_park_upgrade && df <= 3)
                                    && after_f < lowfuel_scav_floor
                                {
                                    continue;
                                }
                            }
                        }

                        let mut extra_udons = 1i64;
                        if two_leg {
                            let spk_sp = prob.cell_spot[spk_cell as usize];
                            if spk_sp >= 0
                                && rem_stock[spk_sp as usize] > 0
                                && !agent_vis[aid].get(spk_sp)
                            {
                                extra_udons += 1;
                            }
                        }
                        let park_upgrade = if is_park_upgrade { 135_000i64 } else { 0 };
                        let fuel_pen = if can_eod_refuel {
                            0i64
                        } else {
                            (df as i64) * if tight_horizon { 5_000 } else { 3_500 }
                        };
                        let gain = new_chain_bonus
                            + extra_udons * udon_scav_w
                            + park_upgrade
                            - fuel_pen
                            - (ds as i64) * 20;
                        if gain > best_gain {
                            best_gain = gain;
                            best_loop = Some((s1_cell, spk_cell, m1, m2, two_leg));
                        }
                    }
                }

                if let Some((s1_cell, spk_cell, m1, m2, two_leg)) = best_loop {
                    record_path_road_stays(prob, m1, cur_c, s1_cell, &mut cur_stays);
                    let rc1 = append_mode_leg_tracked(
                        prob,
                        aid,
                        cur_c,
                        s1_cell,
                        m1,
                        &mut p_stop_t[aid],
                        &mut p_pre_f[aid],
                        &mut p_moves[aid],
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    let final_c = if two_leg && rc1 == s1_cell {
                        record_path_road_stays(prob, m2, rc1, spk_cell, &mut cur_stays);
                        append_mode_leg_tracked(
                            prob,
                            aid,
                            rc1,
                            spk_cell,
                            m2,
                            &mut p_stop_t[aid],
                            &mut p_pre_f[aid],
                            &mut p_moves[aid],
                            &mut rem_stock,
                            &mut agent_vis,
                            &mut cov_chains,
                        )
                    } else {
                        rc1
                    };
                    p_end_c[aid] = final_c;
                    changed = true;
                    round_changed = true;
                }
            }
            if !round_changed {
                break;
            }
        }

        // EOD spatial dispersion staging: drift healthy slack patrols onto uncovered corner spots
        if !prob.base_chain_dist.is_empty() && prob.num_chains > 0 {
            let mut pc_arr = [0i32; MAX_AGENTS];
            let mut pf_arr = [0i32; MAX_AGENTS];
            for k in 0..prob.num_patrols {
                let ak = prob.patrol_ids[k];
                pc_arr[k] = p_end_c[ak];
                pf_arr[k] = p_pre_f[ak];
            }
            let mut cur_disp = compute_eod_dispersion_pen(
                &prob.base_chain_dist,
                &prob.spot_cell[..prob.num_spots],
                &prob.spot_chain[..prob.num_spots],
                prob.num_spots,
                prob.grid.w,
                prob.grid.n,
                prob.num_chains,
                prob.current_day,
                prob.danger_fuel_line,
                prob.horizon_min_steps,
                prob.next_day_steps,
                &prob.match_chain_mask,
                &cov_chains,
                &pc_arr[..prob.num_patrols],
                &pf_arr[..prob.num_patrols],
            );
            let tight_eve = prob.horizon_min_steps <= 76 || prob.next_day_steps <= 76;
            let pref_mode = if prob.fragile_roads || prob.eve_of_bottleneck { 3 } else { 2 };
            let min_keep_f = if tight_eve {
                (prob.danger_fuel_line + 4).min(42)
            } else {
                prob.safe_fuel_line.min(68).max(prob.danger_fuel_line + 12)
            };
            let min_net_gain = if tight_eve { 18_000i64 } else { 45_000i64 };
            for pi in 0..prob.num_patrols {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return None;
                }
                let aid = prob.patrol_ids[pi];
                let rem_s = prob.day_steps - p_stop_t[aid];
                let got_eod_tanker = tr0.end_fuels[aid] > p_pre_f[aid] + 2;
                if rem_s < 2
                    || got_eod_tanker
                    || p_pre_f[aid] < min_keep_f
                    || p_moves[aid].len() >= ACT_SAFE_CAP - 16
                {
                    continue;
                }
                let mut best_sp: Option<(i32, usize, i64)> = None;
                for sp in 0..prob.num_spots {
                    let dst = prob.spot_cell[sp];
                    if dst == p_end_c[aid] || prob.grid.is_road[dst as usize] != 0 {
                        continue;
                    }
                    let m_use = if prob.p_steps(pref_mode, p_end_c[aid], dst) <= rem_s {
                        pref_mode
                    } else if prob.p_steps(1, p_end_c[aid], dst) <= rem_s {
                        1
                    } else if !prob.fragile_roads && prob.p_steps(2, p_end_c[aid], dst) <= rem_s {
                        2
                    } else {
                        continue;
                    };
                    let ds = prob.p_steps(m_use, p_end_c[aid], dst);
                    let df = prob.p_fuel(m_use, p_end_c[aid], dst);
                    if ds > rem_s || p_pre_f[aid] - df < (min_keep_f - 6).max(prob.starve_fuel_line) {
                        continue;
                    }
                    if (prob.fragile_roads || prob.eve_of_bottleneck)
                        && path_jams_any_road(prob, m_use, p_end_c[aid], dst, &cur_stays)
                    {
                        continue;
                    }
                    let mut cand_pc = pc_arr;
                    let mut cand_pf = pf_arr;
                    cand_pc[pi] = dst;
                    cand_pf[pi] = p_pre_f[aid] - df;
                    let new_disp = compute_eod_dispersion_pen(
                        &prob.base_chain_dist,
                        &prob.spot_cell[..prob.num_spots],
                        &prob.spot_chain[..prob.num_spots],
                        prob.num_spots,
                        prob.grid.w,
                        prob.grid.n,
                        prob.num_chains,
                        prob.current_day,
                        prob.danger_fuel_line,
                        prob.horizon_min_steps,
                        prob.next_day_steps,
                        &prob.match_chain_mask,
                        &cov_chains,
                        &cand_pc[..prob.num_patrols],
                        &cand_pf[..prob.num_patrols],
                    );
                    let net_gain = (cur_disp - new_disp) - (df as i64) * 3_800;
                    if net_gain >= min_net_gain {
                        if best_sp.map_or(true, |(_, _, bg)| net_gain > bg) {
                            best_sp = Some((dst, m_use, net_gain));
                        }
                    }
                }
                if let Some((dst, m_use, _)) = best_sp {
                    let c0 = p_end_c[aid];
                    record_path_road_stays(prob, m_use, c0, dst, &mut cur_stays);
                    let rc = append_mode_leg_tracked(
                        prob,
                        aid,
                        c0,
                        dst,
                        m_use,
                        &mut p_stop_t[aid],
                        &mut p_pre_f[aid],
                        &mut p_moves[aid],
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    p_end_c[aid] = rc;
                    pc_arr[pi] = rc;
                    pf_arr[pi] = p_pre_f[aid];
                    cur_disp = compute_eod_dispersion_pen(
                        &prob.base_chain_dist,
                        &prob.spot_cell[..prob.num_spots],
                        &prob.spot_chain[..prob.num_spots],
                        prob.num_spots,
                        prob.grid.w,
                        prob.grid.n,
                        prob.num_chains,
                        prob.current_day,
                        prob.danger_fuel_line,
                        prob.horizon_min_steps,
                        prob.next_day_steps,
                        &prob.match_chain_mask,
                        &cov_chains,
                        &pc_arr[..prob.num_patrols],
                        &pf_arr[..prob.num_patrols],
                    );
                    changed = true;
                }
            }
        }

        // Step off any non-spot road cell at EOD if spare step & fuel exist
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let cu = p_end_c[aid] as usize;
            if prob.grid.is_road[cu] != 0
                && prob.cell_spot[cu] < 0
                && p_stop_t[aid] + (prob.grid.step_cost[cu] as i32) <= prob.day_steps
                && p_pre_f[aid] >= (prob.grid.fuel_cost[cu] as i32).max(2)
                && p_moves[aid].len() < ACT_SAFE_CAP
            {
                for d in 0..6 {
                    let nb = prob.grid.neigh[cu][d];
                    if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                        let sc = prob.grid.step_cost[cu] as i32;
                        let fc = prob.grid.fuel_cost[cu] as i32;
                        p_moves[aid].push((0, d as i32));
                        p_stop_t[aid] += sc;
                        p_pre_f[aid] -= fc;
                        p_end_c[aid] = nb;
                        changed = true;
                        break;
                    }
                }
            }
        }
    }

    if !changed {
        return None;
    }

    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        base_acts[aid] = p_moves[aid].clone();
    }
    if prob.num_tankers > 0 && !prob.is_last_day {
        let (swept_final, _) = run_multi_tanker_eod_sweep_until(
            prob,
            &tk_prefixes,
            &p_end_c,
            &p_stop_t,
            &p_pre_f,
            deadline,
        );
        for ti in 0..prob.num_tankers {
            base_acts[prob.tanker_ids[ti]] = swept_final[ti].clone();
        }
    }

    pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &base_acts,
    )
}

pub fn decongest_roads_for_tomorrow(prob: &SolverProblem, base_plan: &FlatPlan) -> Option<FlatPlan> {
    decongest_roads_for_tomorrow_until(prob, base_plan, None)
}

pub(super) fn decongest_roads_for_tomorrow_until(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    deadline: Option<Instant>,
) -> Option<FlatPlan> {
    if prob.is_last_day || deadline.is_some_and(|dl| Instant::now() >= dl) {
        return None;
    }
    let tr0 = simulate_prob_trace(prob, base_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 1 {
        return None;
    }

    let n = prob.grid.n;
    let eff_players = (prob.players.max(1)) as f64;
    let mut road_risk = vec![0i32; n];
    let mut any_risky = false;
    for cid in 0..n {
        if prob.grid.is_road[cid] != 0 {
            let cnt = tr0.stays.get(cid).copied().unwrap_or(0);
            let prev_c = if prob.current_day >= 2 {
                prob.prev_road_stays[cid]
            } else {
                0
            };
            let sc_c = prob.grid.step_cost[cid] as i32;
            let marg_flow = ((prev_c + sc_c) as f64) / eff_players;
            let cur_flow = ((prev_c + cnt) as f64) / eff_players;
            if marg_flow >= prob.jam_th || (cnt > 0 && cur_flow >= prob.jam_th) {
                road_risk[cid] = 10;
            } else if marg_flow >= prob.busy_th || (cnt > 0 && cur_flow >= prob.busy_th) {
                road_risk[cid] = 2;
            } else {
                road_risk[cid] = 1;
            }
            if cnt > 0 && cur_flow >= prob.busy_th {
                any_risky = true;
            }
        }
    }
    if !any_risky {
        return None;
    }

    let max_ts = (prob.day_steps as usize).min(tr0.trace_cells.len() - 1);
    let all_orig_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(base_plan, a))
        .collect();
    let hyper_preserve_roads_top = !prob.is_last_day
        && prob.current_day >= 2
        && (prob.jam_th * eff_players <= 2.5)
        && prob.horizon_min_steps <= 76
        && prob.day_steps >= 74;
    let mut aligned: Vec<Vec<bool>> = vec![vec![false; max_ts + 1]; prob.num_agents];
    for a in 0..prob.num_agents {
        aligned[a][0] = true;
        let mut t = 0i32;
        let mut c = prob.agent_cell[a];
        for &(k, v) in &all_orig_acts[a] {
            if k == 1 {
                let w = v.max(1);
                for dt in 1..=w {
                    let tu = (t + dt) as usize;
                    if tu <= max_ts {
                        aligned[a][tu] = true;
                    }
                }
                t += w;
            } else if k == 0 {
                let cu = c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][v as usize];
                if nb < 0 {
                    break;
                }
                t += sc;
                if (t as usize) <= max_ts {
                    aligned[a][t as usize] = true;
                }
                c = nb;
            }
        }
    }

    let mut sync_steps: Vec<Vec<i32>> = vec![Vec::new(); prob.num_agents];
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        for pi in 0..prob.num_patrols {
            let pid = prob.patrol_ids[pi];
            let mut ts = 1usize;
            while ts <= max_ts {
                let rc = tr0.trace_cells[ts][tid];
                if tr0.trace_cells[ts][pid] != rc {
                    ts += 1;
                    continue;
                }
                let t_a = ts;
                while ts < max_ts
                    && tr0.trace_cells[ts + 1][tid] == rc
                    && tr0.trace_cells[ts + 1][pid] == rc
                {
                    ts += 1;
                }
                let t_b = ts;
                if let Some(t_sync) = (t_a..=t_b)
                    .rev()
                    .find(|&t| aligned[pid][t] && aligned[tid][t])
                {
                    sync_steps[pid].push(t_sync as i32);
                    sync_steps[tid].push(t_sync as i32);
                } else {
                    if let Some(tp_lo) = (1..=t_b).rev().find(|&t| aligned[pid][t]) {
                        sync_steps[pid].push(tp_lo as i32);
                    }
                    if let Some(tp_hi) = (t_a..=max_ts).find(|&t| aligned[pid][t]) {
                        sync_steps[pid].push(tp_hi as i32);
                    }
                    if let Some(tt_lo) = (1..=t_b).rev().find(|&t| aligned[tid][t]) {
                        sync_steps[tid].push(tt_lo as i32);
                    }
                    if let Some(tt_hi) = (t_a..=max_ts).find(|&t| aligned[tid][t]) {
                        sync_steps[tid].push(tt_hi as i32);
                    }
                }
                ts += 1;
            }
        }
    }
    for s_vec in &mut sync_steps {
        s_vec.sort_unstable();
        s_vec.dedup();
    }

    struct SubLeg {
        u: i32,
        v: i32,
        orig_s: i32,
        orig_f: i32,
        orig_rs: i32,
        orig_rc: i32,
        orig_acts: Vec<(i32, i32)>,
    }
    struct Segment {
        t_beg: i32,
        t_end: i32,
        legs: Vec<SubLeg>,
        wait_slack: i32,
        ends_at_refuel: bool,
    }

    let mut live_stays: Vec<i32> = (0..n)
        .map(|c| tr0.stays.get(c).copied().unwrap_or(0))
        .collect();
    let mut dij_dist = vec![u64::MAX; n];
    let mut dij_par = vec![(usize::MAX, -1i8); n];
    let mut dij_heap: std::collections::BinaryHeap<std::cmp::Reverse<(u64, usize)>> =
        std::collections::BinaryHeap::with_capacity(256);

    let mut rebuilt_all: Vec<Vec<(i32, i32)>> = Vec::with_capacity(prob.num_agents);
    let mut any_swapped = false;

    for aid in 0..prob.num_agents {
        if deadline.is_some_and(|dl| Instant::now() >= dl) {
            return None;
        }
        let is_tk = prob.agent_type[aid] == 1;
        let orig_acts = &all_orig_acts[aid];
        let syncs = &sync_steps[aid];

        // Split WAITs cleanly at sync boundaries
        let mut expanded = Vec::with_capacity(orig_acts.len() + syncs.len());
        let mut t_scan = 0i32;
        let mut c_scan = prob.agent_cell[aid];
        for &(k, v) in orig_acts {
            if k == 1 {
                let mut rem_n = v.max(1);
                while rem_n > 0 {
                    let nxt_sync = syncs
                        .iter()
                        .copied()
                        .find(|&s| s > t_scan && s <= t_scan + rem_n);
                    if let Some(s_cut) = nxt_sync {
                        let cut = s_cut - t_scan;
                        expanded.push((1, cut));
                        t_scan += cut;
                        rem_n -= cut;
                    } else {
                        expanded.push((1, rem_n));
                        t_scan += rem_n;
                        rem_n = 0;
                    }
                }
            } else if k == 0 {
                expanded.push((0, v));
                let cu = c_scan as usize;
                t_scan += prob.grid.step_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][v as usize];
                if nb >= 0 {
                    c_scan = nb;
                }
            }
        }

        let mut seen_spots = prob.agent_daily_coll[aid];
        let sp0 = prob.cell_spot[prob.agent_cell[aid] as usize];
        if !is_tk && sp0 >= 0 && tr0.agent_collected_spots[aid].get(sp0) {
            // If collected at start cell (via t=0 >=2s move or t=0 wait), preserve t=0 if smooth road wait
            seen_spots.set(sp0);
        }
        let hyper_preserve_roads = !prob.is_last_day
            && (prob.jam_th * eff_players <= 2.5)
            && prob.horizon_min_steps <= 76
            && prob.day_steps >= 74;
        let mut other_covered_chains = BitMask256::default();
        if !is_tk && hyper_preserve_roads {
            for &qa in &prob.patrol_ids[..prob.num_patrols] {
                if qa != aid {
                    for s_i in 0..prob.num_spots {
                        if tr0.agent_collected_spots[qa].get(s_i as i32) {
                            other_covered_chains.set(prob.spot_chain[s_i]);
                        }
                    }
                }
            }
        }

        let mut segments: Vec<Segment> = Vec::new();
        let mut seg_start_t = 0i32;
        let mut sublegs: Vec<SubLeg> = Vec::new();
        let mut cur_c = prob.agent_cell[aid];
        let mut cur_t = 0i32;
        let mut leg_u = cur_c;
        let mut leg_s = 0i32;
        let mut leg_f = 0i32;
        let mut leg_rs = 0i32;
        let mut leg_rc = 0i32;
        let mut leg_acts: Vec<(i32, i32)> = Vec::new();
        let mut trailing_wait = 0i32;

        for &(k, v) in &expanded {
            if k == 1 {
                let w = v.max(1);
                trailing_wait += w;
                cur_t += w;
            } else if k == 0 {
                if trailing_wait > 0 {
                    if !leg_acts.is_empty() {
                        sublegs.push(SubLeg {
                            u: leg_u,
                            v: cur_c,
                            orig_s: leg_s,
                            orig_f: leg_f,
                            orig_rs: leg_rs,
                            orig_rc: leg_rc,
                            orig_acts: std::mem::take(&mut leg_acts),
                        });
                        leg_u = cur_c;
                        leg_s = 0;
                        leg_f = 0;
                        leg_rs = 0;
                        leg_rc = 0;
                    }
                    segments.push(Segment {
                        t_beg: seg_start_t,
                        t_end: cur_t,
                        legs: std::mem::take(&mut sublegs),
                        wait_slack: trailing_wait,
                        ends_at_refuel: false,
                    });
                    seg_start_t = cur_t;
                    trailing_wait = 0;
                }
                let cu = cur_c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][v as usize];
                if nb < 0 {
                    break;
                }
                // Protect t=0 standing harvest on a PLAIN/MOUNTAIN start spot
                let t0_spot_lock = cur_t == 0 && sp0 >= 0 && tr0.agent_collected_spots[aid].get(sp0) && sc >= 2;
                leg_acts.push((0, v));
                leg_s += sc;
                if !is_tk {
                    leg_f += fc;
                }
                if prob.grid.is_road[nb as usize] != 0 {
                    leg_rc += 1;
                    leg_rs += road_risk[nb as usize] * (prob.grid.step_cost[nb as usize] as i32);
                }
                cur_t += sc;
                cur_c = nb;
                if t0_spot_lock {
                    sublegs.push(SubLeg {
                        u: leg_u,
                        v: cur_c,
                        orig_s: leg_s,
                        orig_f: leg_f,
                        orig_rs: 0, // lock first step so t=1 standing harvest never shifts onto 1-step road!
                        orig_rc: leg_rc,
                        orig_acts: std::mem::take(&mut leg_acts),
                    });
                    leg_u = cur_c;
                    leg_s = 0;
                    leg_f = 0;
                    leg_rs = 0;
                    leg_rc = 0;
                } else if !is_tk {
                    let sp = prob.cell_spot[cur_c as usize];
                    if sp >= 0 && tr0.agent_collected_spots[aid].get(sp) && !seen_spots.get(sp) {
                        seen_spots.set(sp);
                        let skip_dup_road_spot = hyper_preserve_roads
                            && prob.grid.is_road[cur_c as usize] != 0
                            && other_covered_chains.get(prob.spot_chain[sp as usize]);
                        if !skip_dup_road_spot {
                            sublegs.push(SubLeg {
                                u: leg_u,
                                v: cur_c,
                                orig_s: leg_s,
                                orig_f: leg_f,
                                orig_rs: leg_rs,
                                orig_rc: leg_rc,
                                orig_acts: std::mem::take(&mut leg_acts),
                            });
                            leg_u = cur_c;
                            leg_s = 0;
                            leg_f = 0;
                            leg_rs = 0;
                            leg_rc = 0;
                        }
                    }
                }
            }

            if syncs.binary_search(&cur_t).is_ok() {
                if !leg_acts.is_empty() {
                    sublegs.push(SubLeg {
                        u: leg_u,
                        v: cur_c,
                        orig_s: leg_s,
                        orig_f: leg_f,
                        orig_rs: leg_rs,
                        orig_rc: leg_rc,
                        orig_acts: std::mem::take(&mut leg_acts),
                    });
                    leg_u = cur_c;
                    leg_s = 0;
                    leg_f = 0;
                    leg_rs = 0;
                    leg_rc = 0;
                }
                segments.push(Segment {
                    t_beg: seg_start_t,
                    t_end: cur_t,
                    legs: std::mem::take(&mut sublegs),
                    wait_slack: trailing_wait,
                    ends_at_refuel: true,
                });
                seg_start_t = cur_t;
                trailing_wait = 0;
            }
        }

        if seg_start_t < prob.day_steps || !sublegs.is_empty() || !leg_acts.is_empty() || trailing_wait > 0 {
            if !leg_acts.is_empty() {
                sublegs.push(SubLeg {
                    u: leg_u,
                    v: cur_c,
                    orig_s: leg_s,
                    orig_f: leg_f,
                    orig_rs: leg_rs,
                    orig_rc: leg_rc,
                    orig_acts: std::mem::take(&mut leg_acts),
                });
            }
            segments.push(Segment {
                t_beg: seg_start_t,
                t_end: prob.day_steps,
                legs: sublegs,
                wait_slack: trailing_wait,
                ends_at_refuel: false,
            });
        }

        let mut rebuilt: Vec<(i32, i32)> = Vec::new();
        let mut rem_eod_fuel_slack = if is_tk {
            999_999
        } else {
            (tr0.end_fuels[aid] - 4.max(prob.danger_fuel_line)).max(0)
        };

        for seg in segments {
            let mut cur_step_slack = seg.wait_slack;
            let mut seg_fuel_slack = rem_eod_fuel_slack;
            if !is_tk && seg.ends_at_refuel && seg.t_beg < seg.t_end {
                let start_f_seg = if seg.t_beg == 0 {
                    prob.agent_fuel[aid]
                } else {
                    tr0.trace_fuels[seg.t_beg as usize][aid]
                };
                let orig_f_sum: i32 = seg.legs.iter().map(|l| l.orig_f).sum();
                seg_fuel_slack = (start_f_seg - orig_f_sum).max(0);
            }

            let mut chosen_legs: Vec<Vec<(i32, i32)>> =
                seg.legs.iter().map(|l| l.orig_acts.clone()).collect();

            if cur_step_slack > 0 && !seg.legs.is_empty() {
                let mut swaps: Vec<(i32, usize, i32, i32, Vec<(i32, i32)>, Vec<(usize, i32)>, Vec<(usize, i32)>)> = Vec::new();
                for (idx_l, l) in seg.legs.iter().enumerate() {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        return None;
                    }
                    if l.orig_rs <= 0 || l.u == l.v || l.orig_rc < 0 {
                        continue;
                    }
                    // Compute this leg's own road stays and live risk against `live_stays`
                    let mut own_rd: Vec<(usize, i32)> = Vec::new();
                    let mut cw = l.u as usize;
                    for &(ak, av) in &l.orig_acts {
                        if ak == 0 {
                            let nb = prob.grid.neigh[cw][av as usize];
                            if nb < 0 {
                                break;
                            }
                            let nbu = nb as usize;
                            if prob.grid.is_road[nbu] != 0 {
                                let sc_nb = prob.grid.step_cost[nbu] as i32;
                                if let Some(ent) = own_rd.iter_mut().find(|x| x.0 == nbu) {
                                    ent.1 += sc_nb;
                                } else {
                                    own_rd.push((nbu, sc_nb));
                                }
                            }
                            cw = nbu;
                        }
                    }
                    let cell_live_risk = |nbu: usize, stays_ref: &[i32]| -> i32 {
                        if prob.grid.is_road[nbu] == 0 {
                            return 0;
                        }
                        let own_s = own_rd.iter().find(|x| x.0 == nbu).map_or(0, |x| x.1);
                        let rem_s = (stays_ref[nbu] - own_s).max(0);
                        let prev_c = if prob.current_day >= 2 { prob.prev_road_stays[nbu] } else { 0 };
                        let sc_nb = prob.grid.step_cost[nbu] as i32;
                        let tot_flow = ((prev_c + rem_s + sc_nb) as f64) / eff_players;
                        let self_flow = ((rem_s + sc_nb) as f64) / eff_players;
                        if tot_flow >= prob.jam_th || self_flow >= prob.jam_th {
                            12 * sc_nb
                        } else if tot_flow >= prob.busy_th {
                            2 * sc_nb
                        } else {
                            sc_nb
                        }
                    };
                    let mut orig_live_rs = 0i32;
                    for &(nbu, _) in &own_rd {
                        orig_live_rs += cell_live_risk(nbu, &live_stays);
                    }
                    if orig_live_rs <= 0 {
                        continue;
                    }

                    let mut best_cand: Option<(i32, i32, i32, i32, Vec<(i32, i32)>, Vec<(usize, i32)>)> = None;
                    let src_u = l.u as usize;
                    let dst_u = l.v as usize;
                    // Run 2-tier live collision-aware Dijkstra: Tier 0 = avoid JAM + BUSY; Tier 1 = avoid JAM only (tight slack!)
                    for tier in [0u8, 1u8] {
                        dij_dist.fill(u64::MAX);
                        dij_heap.clear();
                        dij_dist[src_u] = 0;
                        dij_par[src_u] = (usize::MAX, -1);
                        dij_heap.push(std::cmp::Reverse((0u64, src_u)));
                        while let Some(std::cmp::Reverse((d_cur, u_node))) = dij_heap.pop() {
                            if d_cur > dij_dist[u_node] {
                                continue;
                            }
                            if u_node == dst_u {
                                break;
                            }
                            let sc_u = prob.grid.step_cost[u_node] as u64;
                            let fc_u = if is_tk { 0u64 } else { prob.grid.fuel_cost[u_node] as u64 };
                            for dir in 0..6usize {
                                let nb = prob.grid.neigh[u_node][dir];
                                if nb < 0 {
                                    continue;
                                }
                                let nbu = nb as usize;
                                if prob.grid.is_pond[nbu] != 0 {
                                    continue;
                                }
                                let rk = cell_live_risk(nbu, &live_stays);
                                let r_pen = if rk >= 12 {
                                    650_000u64
                                } else if rk >= 2 {
                                    if tier == 0 {
                                        if hyper_preserve_roads_top { 380_000u64 } else { 135_000u64 }
                                    } else {
                                        9_000u64
                                    }
                                } else if rk > 0 {
                                    if tier == 0 { 35_000u64 } else { 2_000u64 }
                                } else {
                                    0u64
                                };
                                let nd = d_cur + sc_u * 10_000 + fc_u * 2_500 + r_pen;
                                if nd < dij_dist[nbu] {
                                    dij_dist[nbu] = nd;
                                    dij_par[nbu] = (u_node, dir as i8);
                                    dij_heap.push(std::cmp::Reverse((nd, nbu)));
                                }
                            }
                        }
                        if dij_dist[dst_u] == u64::MAX {
                            continue;
                        }
                        let mut rev_dirs: Vec<i8> = Vec::with_capacity(32);
                        let mut cur_n = dst_u;
                        let mut ok_p = true;
                        while cur_n != src_u {
                            let (pu, pd) = dij_par[cur_n];
                            if pu == usize::MAX || pd < 0 || rev_dirs.len() >= ACT_SAFE_CAP {
                                ok_p = false;
                                break;
                            }
                            rev_dirs.push(pd);
                            cur_n = pu;
                        }
                        if !ok_p || rev_dirs.is_empty() {
                            continue;
                        }
                        rev_dirs.reverse();
                        let mut ns = 0i32;
                        let mut nf = 0i32;
                        let mut nrs = 0i32;
                        let mut nrc = 0i32;
                        let mut acts = Vec::with_capacity(rev_dirs.len());
                        let mut new_rd: Vec<(usize, i32)> = Vec::new();
                        let mut wk = src_u;
                        for &d_i8 in &rev_dirs {
                            ns += prob.grid.step_cost[wk] as i32;
                            if !is_tk {
                                nf += prob.grid.fuel_cost[wk] as i32;
                            }
                            let nbu = prob.grid.neigh[wk][d_i8 as usize] as usize;
                            if prob.grid.is_road[nbu] != 0 {
                                nrc += 1;
                                nrs += cell_live_risk(nbu, &live_stays);
                                let sc_nb = prob.grid.step_cost[nbu] as i32;
                                if let Some(ent) = new_rd.iter_mut().find(|x| x.0 == nbu) {
                                    ent.1 += sc_nb;
                                } else {
                                    new_rd.push((nbu, sc_nb));
                                }
                            }
                            acts.push((0, d_i8 as i32));
                            wk = nbu;
                        }
                        let ds_try = ns - l.orig_s;
                        let df_try = (nf - l.orig_f).max(0);
                        if nrs < orig_live_rs && ds_try <= cur_step_slack && df_try <= seg_fuel_slack {
                            if best_cand.as_ref().map_or(true, |(bs, bf, brs, brc, _, _)| {
                                (nrs, nrc, ns, nf) < (*brs, *brc, *bs, *bf)
                            }) {
                                best_cand = Some((ns, nf, nrs, nrc, acts, new_rd));
                            }
                        }
                    }

                    let Some((ns, nf, nrs, _, new_acts, new_rd)) = best_cand else {
                        continue;
                    };
                    let ds = ns - l.orig_s;
                    let df = (nf - l.orig_f).max(0);
                    let prio = (orig_live_rs - nrs) * 16 - ds.max(0);
                    swaps.push((prio, idx_l, ds, df, new_acts, own_rd, new_rd));
                }
                swaps.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                for (_, idx_l, ds, df, new_acts, own_rd, new_rd) in swaps {
                    if ds <= cur_step_slack && df <= seg_fuel_slack {
                        for (nbu, os) in own_rd {
                            live_stays[nbu] = (live_stays[nbu] - os).max(0);
                        }
                        for (nbu, ns_add) in new_rd {
                            live_stays[nbu] += ns_add;
                        }
                        chosen_legs[idx_l] = new_acts;
                        cur_step_slack -= ds;
                        seg_fuel_slack -= df;
                        if !seg.ends_at_refuel && !is_tk {
                            rem_eod_fuel_slack = (rem_eod_fuel_slack - df).max(0);
                        }
                        any_swapped = true;
                    }
                }
            }

            for leg_a in chosen_legs {
                for (k, v) in leg_a {
                    push_coalesced_act(&mut rebuilt, k, v);
                }
            }
            if cur_step_slack > 0 {
                push_coalesced_act(&mut rebuilt, 1, cur_step_slack);
            }
        }
        rebuilt_all.push(rebuilt);
    }

    if !any_swapped {
        return None;
    }

    let cand = pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &rebuilt_all,
    )?;
    let tr_new = simulate_prob_trace(prob, &cand);
    let hyper_preserve_roads_end = !prob.is_last_day
        && (prob.jam_th * eff_players <= 2.5)
        && prob.horizon_min_steps <= 76
        && prob.day_steps >= 74;
    if !tr_new.valid
        || tr_new.daily_chains < tr0.daily_chains
        || (hyper_preserve_roads_end && tr_new.daily_chain_mask != tr0.daily_chain_mask)
        || (!hyper_preserve_roads_end && tr_new.udons < tr0.udons)
    {
        return None;
    }
    Some(cand)
}
