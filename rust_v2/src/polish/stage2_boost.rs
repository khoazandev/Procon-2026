use super::*;

pub(super) fn eval_prefix_tour_to_refuel(
    prob: &SolverProblem,
    start_c: i32,
    start_f: i32,
    t_cap: i32,
    spots: &[usize],
    cell_ref: i32,
) -> Option<(i32, i32, Vec<usize>)> {
    // Evaluate tour start_c -> spots[0] -> ... -> spots[k-1] -> cell_ref within (t_cap, start_f)
    // Prefer mode 0 (Pure Fast) on each leg since fuel resets at t_cap; fall back to mode 2 / 1 if fuel-tight
    let k = spots.len();
    let mut modes = Vec::with_capacity(k + 1);
    let mut cur_c = start_c;
    let mut tot_s = 0i32;
    let mut tot_f = 0i32;
    let hyper_preserve_roads = !prob.is_last_day
        && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
        && prob.horizon_min_steps <= 76
        && prob.day_steps >= 74;

    for i in 0..=k {
        let dst = if i < k {
            prob.spot_cell[spots[i]]
        } else {
            cell_ref
        };
        if cur_c == dst {
            modes.push(0);
            continue;
        }
        let m_order: &[usize] = if hyper_preserve_roads {
            &[3, 1, 2, 0]
        } else if !prob.is_last_day
            && (prob.eve_of_bottleneck
                || prob.fuel_limit < 85
                || (prob.fragile_roads && prob.next_day_steps <= 75))
        {
            &[2, 3, 0, 1]
        } else {
            &[0, 2, 1, 3]
        };
        let mut picked: Option<(usize, i32, i32)> = None;
        for &m in m_order {
            let ds = prob.p_steps(m, cur_c, dst);
            let df = prob.p_fuel(m, cur_c, dst);
            if ds < INF_DIST && tot_s + ds <= t_cap && tot_f + df <= start_f {
                picked = Some((m, ds, df));
                break;
            }
        }
        let Some((pm, ds, df)) = picked else {
            return None;
        };
        modes.push(pm);
        tot_s += ds;
        tot_f += df;
        cur_c = dst;
    }
    Some((tot_s, tot_f, modes))
}

pub(super) fn split_actions_at_aligned_step(
    grid: &GridInfo,
    start_cell: i32,
    actions: &[(i32, i32)],
    target_step: i32,
) -> Option<(Vec<(i32, i32)>, Vec<(i32, i32)>, i32)> {
    // Returns (prefix[0..target_step], suffix[target_step..], cell_at_target_step)
    // ONLY if agent is free or inside a WAIT at target_step (never mid-MOVE!).
    let mut pref = Vec::new();
    let mut suff = Vec::new();
    let mut cur_c = start_cell;
    let mut t = 0i32;
    let mut split_done = false;
    let mut cell_at_split = start_cell;

    for &(k, v) in actions {
        if !split_done && t == target_step {
            split_done = true;
            cell_at_split = cur_c;
        }
        if split_done {
            push_coalesced_act(&mut suff, k, v);
            continue;
        }
        if k == 1 {
            let w = v.max(1);
            if t + w < target_step {
                push_coalesced_act(&mut pref, 1, w);
                t += w;
            } else {
                let w1 = target_step - t;
                let w2 = (t + w) - target_step;
                if w1 > 0 {
                    push_coalesced_act(&mut pref, 1, w1);
                }
                if w2 > 0 {
                    push_coalesced_act(&mut suff, 1, w2);
                }
                t = target_step;
                split_done = true;
                cell_at_split = cur_c;
            }
        } else if k == 0 {
            let cu = cur_c as usize;
            let sc = grid.step_cost[cu] as i32;
            let nb = grid.neigh[cu][v as usize];
            if nb < 0 || t + sc > target_step {
                return None;
            }
            push_coalesced_act(&mut pref, 0, v);
            t += sc;
            cur_c = nb;
            if t == target_step {
                split_done = true;
                cell_at_split = cur_c;
            }
        }
    }
    if !split_done {
        if t <= target_step {
            if t < target_step {
                push_coalesced_act(&mut pref, 1, target_step - t);
            }
            cell_at_split = cur_c;
        } else {
            return None;
        }
    }
    Some((pref, suff, cell_at_split))
}

pub fn stage2_free_fuel_boost(
    prob: &SolverProblem,
    best_plan: &FlatPlan,
    rem_ms: f64,
    seed: u64,
) -> Option<FlatPlan> {
    if rem_ms < 4.0 {
        return None;
    }
    let cutoff = Instant::now()
        + Duration::try_from_secs_f64(rem_ms / 1_000.0).unwrap_or_default();
    stage2_free_fuel_boost_until(prob, best_plan, cutoff, seed)
}

pub(crate) fn stage2_free_fuel_boost_until(
    prob: &SolverProblem,
    best_plan: &FlatPlan,
    cutoff: Instant,
    seed: u64,
) -> Option<FlatPlan> {
    stage2_free_fuel_boost_until_scored(prob, best_plan, cutoff, seed).map(|(p, _, _)| p)
}

pub(super) fn stage2_free_fuel_boost_until_scored(
    prob: &SolverProblem,
    best_plan: &FlatPlan,
    cutoff: Instant,
    seed: u64,
) -> Option<(FlatPlan, i64, Instant)> {
    let t0 = Instant::now();
    let rem_ms = cutoff.saturating_duration_since(t0).as_secs_f64() * 1_000.0;
    if rem_ms < 4.0 {
        return None;
    }
    if prob.num_tankers == 0 || prob.num_patrols == 0 || prob.num_spots == 0 {
        return None;
    }
    let max_s2_ms = stage2_budget_cap_ms_ext(true, true, rem_ms);
    let hard_cutoff = cutoff.min(t0 + Duration::from_micros((max_s2_ms * 1_000.0) as u64));

    let tr0 = simulate_prob_trace(prob, best_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 6 || Instant::now() >= hard_cutoff {
        return None;
    }
    let eff_p = (prob.players.max(1)) as f64;
    let hyper_jam_eve = prob.eve_of_bottleneck && (prob.jam_th * eff_p <= 2.5);
    if !prob.is_last_day && hyper_jam_eve {
        let mut active_ch = BitMask256::default();
        for s in 0..prob.num_spots {
            if prob.spot_stock[s] > 0 {
                active_ch.set(prob.spot_chain[s]);
            }
        }
        if tr0.daily_chains >= active_ch.popcount() {
            return None;
        }
    }

    let eff_rem = hard_cutoff.saturating_duration_since(Instant::now());
    if eff_rem < Duration::from_millis(2) {
        return None;
    }
    let post_reserve = eff_rem
        .mul_f64(0.20)
        .clamp(Duration::from_millis(2), Duration::from_millis(250))
        .min(eff_rem / 2);
    let search_cutoff = hard_cutoff
        .checked_sub(post_reserve)
        .unwrap_or(hard_cutoff);
    let mut rng = SplitMix64::new(seed ^ 0xA5A5_5A5A_F0F0_0F0F);

    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&tr0.end_spot_stocks[..prob.num_spots]);
    let mut cov_chains = tr0.daily_chain_mask;
    let mut all_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(best_plan, a))
        .collect();

    let max_ts = (prob.day_steps as usize).min(tr0.trace_cells.len() - 1);
    let mut any_boosted = false;

    for pi in 0..prob.num_patrols {
        if Instant::now() >= search_cutoff {
            break;
        }
        let aid = prob.patrol_ids[pi];
        let start_c = prob.agent_cell[aid];
        let start_f = prob.agent_fuel[aid];

        // Scan contiguous co-location intervals [t_a, t_b] on the same cell pc and pick the
        // latest action-aligned step ts in each interval (avoids skipping mid-day refuels when
        // patrol departs a step_cost >= 2 cell at t_ref while trace_cells[t_ref + 1] is still pc).
        let mut aligned_intervals: Vec<(i32, Vec<(i32, i32)>, Vec<(i32, i32)>, i32)> = Vec::new();
        let mut t_scan = 1usize;
        while t_scan <= max_ts {
            let pc = tr0.trace_cells[t_scan][aid];
            let has_tk = (0..prob.num_tankers)
                .any(|ti| tr0.trace_cells[t_scan][prob.tanker_ids[ti]] == pc);
            if !has_tk {
                t_scan += 1;
                continue;
            }
            let t_a = t_scan;
            let mut t_b = t_scan;
            while t_b < max_ts {
                let pc_nxt = tr0.trace_cells[t_b + 1][aid];
                let tk_nxt = (0..prob.num_tankers)
                    .any(|ti| tr0.trace_cells[t_b + 1][prob.tanker_ids[ti]] == pc);
                if pc_nxt == pc && tk_nxt {
                    t_b += 1;
                } else {
                    break;
                }
            }
            if t_b >= 6 {
                for ts in (t_a.max(6)..=t_b).rev() {
                    if let Some((pref, suff, c_ref)) =
                        split_actions_at_aligned_step(&prob.grid, start_c, &all_acts[aid], ts as i32)
                    {
                        if c_ref == pc {
                            aligned_intervals.push((ts as i32, pref, suff, c_ref));
                            break;
                        }
                    }
                }
            }
            t_scan = t_b + 1;
        }

        if aligned_intervals.is_empty() {
            continue;
        }

        let extract_pref_spots = |orig_pref: &[(i32, i32)]| -> Vec<usize> {
            let mut p_spots: Vec<usize> = Vec::new();
            let mut p_mask = prob.agent_daily_coll[aid];
            let mut c_walk = start_c;
            let mut t_walk = 0i32;
            for (idx_a, &(k, v)) in orig_pref.iter().enumerate() {
                if k == 1 {
                    if t_walk == 0 && v >= 1 {
                        let sp0 = prob.cell_spot[c_walk as usize];
                        if sp0 >= 0 && !p_mask.get(sp0) && tr0.agent_collected_spots[aid].get(sp0) {
                            p_mask.set(sp0);
                            p_spots.push(sp0 as usize);
                        }
                    }
                    t_walk += v.max(1);
                } else if k == 0 {
                    let cu = c_walk as usize;
                    let sc = prob.grid.step_cost[cu] as i32;
                    if idx_a == 0 && t_walk == 0 && sc >= 2 {
                        let sp0 = prob.cell_spot[cu];
                        if sp0 >= 0 && !p_mask.get(sp0) && tr0.agent_collected_spots[aid].get(sp0) {
                            p_mask.set(sp0);
                            p_spots.push(sp0 as usize);
                        }
                    }
                    let nb = prob.grid.neigh[cu][v as usize];
                    if nb < 0 {
                        break;
                    }
                    t_walk += sc;
                    c_walk = nb;
                    let sp = prob.cell_spot[c_walk as usize];
                    if sp >= 0 && !p_mask.get(sp) && tr0.agent_collected_spots[aid].get(sp) {
                        p_mask.set(sp);
                        p_spots.push(sp as usize);
                    }
                }
            }
            p_spots
        };

        // Spots collected anywhere by this agent today must NOT be stolen into prefix
        let mut forbidden = tr0.agent_collected_spots[aid];
        forbidden.bitor_assign(&prob.agent_daily_coll[aid]);

        let mut chosen: Option<(i32, Vec<(i32, i32)>, i32, Vec<usize>, i32, Vec<usize>)> = None;
        let mut fallback_tight: Option<(i32, Vec<(i32, i32)>, i32, Vec<usize>, i32, Vec<usize>)> =
            None;
        for (t_cand, pref_cand, suff_cand, cref_cand) in aligned_intervals.into_iter().rev() {
            if Instant::now() >= search_cutoff {
                break;
            }
            let p_spots = extract_pref_spots(&pref_cand);
            if let Some((s0, _, m0)) =
                eval_prefix_tour_to_refuel(prob, start_c, start_f, t_cand, &p_spots, cref_cand)
            {
                if s0 < t_cand {
                    chosen = Some((t_cand, suff_cand, cref_cand, p_spots, s0, m0));
                    break;
                } else if fallback_tight.is_none() && p_spots.len() >= 2 {
                    fallback_tight = Some((t_cand, suff_cand, cref_cand, p_spots, s0, m0));
                }
            }
        }

        let Some((t_ref, suff_acts, cell_ref, mut pref_spots, mut cur_s, mut cur_modes)) =
            chosen.or(fallback_tight)
        else {
            continue;
        };
        let orig_pref_count = pref_spots.len();

        // Pre-untangle prefix tour with 2-opt so even tight prefix tours free step slack before Phase 1!
        if pref_spots.len() >= 3 {
            let n_t = pref_spots.len();
            let mut improved = true;
            'untangle: while improved && Instant::now() < search_cutoff {
                improved = false;
                for i in 0..n_t - 1 {
                    if Instant::now() >= search_cutoff {
                        break 'untangle;
                    }
                    for j in i + 1..n_t {
                        let mut cand_t = pref_spots.clone();
                        cand_t[i..=j].reverse();
                        if let Some((ns2, _, nm2)) = eval_prefix_tour_to_refuel(
                            prob, start_c, start_f, t_ref, &cand_t, cell_ref,
                        ) {
                            if ns2 < cur_s {
                                pref_spots = cand_t;
                                cur_s = ns2;
                                cur_modes = nm2;
                                improved = true;
                            }
                        }
                    }
                }
            }
        }

        // Phase 1: Greedy cheapest insertion of unvisited stocked spots into [0 .. t_ref]
        'phase1: loop {
            if cur_s >= t_ref || Instant::now() >= search_cutoff {
                break;
            }
            let mut best_ins: Option<(usize, usize, i32, Vec<usize>)> = None;
            let mut best_val = i64::MIN;
            for s in 0..prob.num_spots {
                if (s & 7) == 0 && Instant::now() >= search_cutoff {
                    break 'phase1;
                }
                if rem_stock[s] <= 0 || forbidden.get(s as i32) {
                    continue;
                }
                let ch = prob.spot_chain[s];
                let hyper_preserve_s2 = !prob.is_last_day
                    && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
                    && prob.horizon_min_steps <= 76
                    && prob.day_steps >= 74;
                if !prob.is_last_day && hyper_preserve_s2 && cov_chains.get(ch) {
                    continue;
                }
                let prize = if !cov_chains.get(ch) {
                    if !prob.match_chain_mask.get(ch) {
                        10_000_000i64
                    } else {
                        1_000_000i64
                    }
                } else {
                    10_000i64
                };
                for pos in 0..=pref_spots.len() {
                    let mut trial = Vec::with_capacity(pref_spots.len() + 1);
                    trial.extend_from_slice(&pref_spots[..pos]);
                    trial.push(s);
                    trial.extend_from_slice(&pref_spots[pos..]);
                    if let Some((ns, _nf, nmodes)) =
                        eval_prefix_tour_to_refuel(prob, start_c, start_f, t_ref, &trial, cell_ref)
                    {
                        let val = prize - (ns - cur_s) as i64 * 25;
                        if val > best_val {
                            best_val = val;
                            best_ins = Some((s, pos, ns, nmodes));
                        }
                    }
                }
            }
            let Some((bs, bpos, bns, bmodes)) = best_ins else {
                break;
            };
            pref_spots.insert(bpos, bs);
            forbidden.set(bs as i32);
            rem_stock[bs] -= 1;
            cov_chains.set(prob.spot_chain[bs]);
            cur_s = bns;
            cur_modes = bmodes;

            // Tighten tour with 2-opt to free even more step slack before t_ref!
            if pref_spots.len() >= 3 {
                let n_t = pref_spots.len();
                for i in 0..n_t - 1 {
                    if Instant::now() >= search_cutoff {
                        break 'phase1;
                    }
                    for j in i + 1..n_t {
                        let mut cand_t = pref_spots.clone();
                        cand_t[i..=j].reverse();
                        if let Some((ns2, _, nm2)) = eval_prefix_tour_to_refuel(
                            prob, start_c, start_f, t_ref, &cand_t, cell_ref,
                        ) {
                            if ns2 < cur_s {
                                pref_spots = cand_t;
                                cur_s = ns2;
                                cur_modes = nm2;
                            }
                        }
                    }
                }
            }
        }

        // Phase 2: Quick randomized relocate/insert polish within search_cutoff
        let max_s2_iters = 16_384;
        let mut iter = 0u32;
        while pref_spots.len() >= 2 && iter < max_s2_iters && Instant::now() < search_cutoff {
            iter += 1;
            let len = pref_spots.len();
            let i = rng.rand_int(len);
            let j = rng.rand_int(len);
            if i == j {
                continue;
            }
            let mut cand_t = pref_spots.clone();
            let sp = cand_t.remove(i);
            cand_t.insert(j, sp);
            if let Some((ns2, _, nm2)) =
                eval_prefix_tour_to_refuel(prob, start_c, start_f, t_ref, &cand_t, cell_ref)
            {
                if ns2 < cur_s {
                    pref_spots = cand_t;
                    cur_s = ns2;
                    cur_modes = nm2;
                    // Try inserting another spot with newly freed steps!
                    for s in 0..prob.num_spots {
                        if (s & 7) == 0 && Instant::now() >= search_cutoff {
                            break;
                        }
                        if rem_stock[s] <= 0 || forbidden.get(s as i32) {
                            continue;
                        }
                        for pos in 0..=pref_spots.len() {
                            let mut tr2 = Vec::with_capacity(pref_spots.len() + 1);
                            tr2.extend_from_slice(&pref_spots[..pos]);
                            tr2.push(s);
                            tr2.extend_from_slice(&pref_spots[pos..]);
                            if let Some((ns3, _, nm3)) = eval_prefix_tour_to_refuel(
                                prob, start_c, start_f, t_ref, &tr2, cell_ref,
                            ) {
                                pref_spots = tr2;
                                forbidden.set(s as i32);
                                rem_stock[s] -= 1;
                                cov_chains.set(prob.spot_chain[s]);
                                cur_s = ns3;
                                cur_modes = nm3;
                                break;
                            }
                        }
                    }
                }
            }
        }

        if pref_spots.len() <= orig_pref_count {
            continue;
        }
        if Instant::now() >= hard_cutoff {
            break;
        }

        // Materialize new prefix [0 .. t_ref] + WAIT(t_ref - t_used) + suff_acts
        let mut new_acts: Vec<(i32, i32)> = Vec::new();
        let mut c_cur = start_c;
        let mut t_cur = 0i32;
        let mut f_cur = start_f;
        let mut dummy_vis = [BitMask256::default(); MAX_AGENTS];
        let mut dummy_stock = [0i32; MAX_SPOTS];
        let mut dummy_cov = BitMask256::default();

        // If first spot is start_c on a smooth road (sc == 1), wait 1 step if budget allows
        let mut start_idx = 0usize;
        if !pref_spots.is_empty() && prob.spot_cell[pref_spots[0]] == start_c {
            if prob.grid.step_cost[start_c as usize] == 1 && cur_s + 1 <= t_ref {
                push_coalesced_act(&mut new_acts, 1, 1);
                t_cur += 1;
            }
            start_idx = 1;
        }

        let mut ok_emit = true;
        for idx in start_idx..=pref_spots.len() {
            let dst = if idx < pref_spots.len() {
                prob.spot_cell[pref_spots[idx]]
            } else {
                cell_ref
            };
            if c_cur == dst {
                continue;
            }
            let m = cur_modes[idx];
            let rc = append_mode_leg_tracked(
                prob,
                aid,
                c_cur,
                dst,
                m,
                &mut t_cur,
                &mut f_cur,
                &mut new_acts,
                &mut dummy_stock,
                &mut dummy_vis,
                &mut dummy_cov,
            );
            if rc != dst || t_cur > t_ref {
                ok_emit = false;
                break;
            }
            c_cur = rc;
        }
        if !ok_emit || c_cur != cell_ref || t_cur > t_ref {
            continue;
        }
        if t_cur < t_ref {
            push_coalesced_act(&mut new_acts, 1, t_ref - t_cur);
        }
        for (k, v) in suff_acts {
            push_coalesced_act(&mut new_acts, k, v);
        }
        all_acts[aid] = new_acts;
        any_boosted = true;
    }

    if !any_boosted || Instant::now() >= hard_cutoff {
        return None;
    }

    let mut boosted = pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &all_acts,
    )?;
    let best_tr = simulate_prob_trace(prob, &boosted);
    let validated_at = Instant::now();
    if !best_tr.valid || validated_at > hard_cutoff {
        return None;
    }
    let mut best_sc = canonical_plan_score(prob, &best_tr);
    let mut best_at = validated_at;
    let mut seeds_post = vec![boosted.clone()];
    if Instant::now() < hard_cutoff {
        for sw in upgrade_tanker_sweep_and_chase_until(prob, &boosted, Some(hard_cutoff)) {
            if Instant::now() >= hard_cutoff {
                break;
            }
            let tr_sw = simulate_prob_trace(prob, &sw);
            let now_sw = Instant::now();
            if now_sw > hard_cutoff {
                break;
            }
            if tr_sw.valid {
                let sc_sw = canonical_plan_score(prob, &tr_sw);
                if sc_sw > best_sc {
                    best_sc = sc_sw;
                    boosted = sw.clone();
                    best_at = now_sw;
                }
                seeds_post.push(sw);
            }
        }
    }

    for sp_c in seeds_post {
        if Instant::now() >= hard_cutoff {
            break;
        }
        if let Some(scav) = scavenge_patrol_tails_until(prob, &sp_c, Some(hard_cutoff)) {
            if Instant::now() >= hard_cutoff {
                break;
            }
            let tr_s = simulate_prob_trace(prob, &scav);
            let now_s = Instant::now();
            if now_s > hard_cutoff {
                break;
            }
            if tr_s.valid {
                let sc_s = canonical_plan_score(prob, &tr_s);
                if sc_s > best_sc {
                    best_sc = sc_s;
                    boosted = scav.clone();
                    best_at = now_s;
                }
                if !prob.is_last_day && Instant::now() < hard_cutoff {
                    if let Some(dec_s) =
                        decongest_roads_for_tomorrow_until(prob, &scav, Some(hard_cutoff))
                    {
                        if Instant::now() >= hard_cutoff {
                            break;
                        }
                        let tr_ds = simulate_prob_trace(prob, &dec_s);
                        let now_ds = Instant::now();
                        if now_ds > hard_cutoff {
                            break;
                        }
                        if tr_ds.valid {
                            let sc_ds = canonical_plan_score(prob, &tr_ds);
                            if sc_ds > best_sc {
                                best_sc = sc_ds;
                                boosted = dec_s;
                                best_at = now_ds;
                            }
                        }
                    }
                }
            }
        }
        if !prob.is_last_day && Instant::now() < hard_cutoff {
            if let Some(dec) =
                decongest_roads_for_tomorrow_until(prob, &sp_c, Some(hard_cutoff))
            {
                if Instant::now() >= hard_cutoff {
                    break;
                }
                let tr_d = simulate_prob_trace(prob, &dec);
                let now_d = Instant::now();
                if now_d > hard_cutoff {
                    break;
                }
                if tr_d.valid {
                    let sc_d = canonical_plan_score(prob, &tr_d);
                    if sc_d > best_sc {
                        best_sc = sc_d;
                        boosted = dec;
                        best_at = now_d;
                    }
                }
            }
        }
    }
    Some((boosted, best_sc, best_at))
}
