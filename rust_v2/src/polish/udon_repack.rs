use super::*;

pub fn patrol_udon_beam_polish(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    rem_ms: f64,
) -> Option<FlatPlan> {
    patrol_udon_beam_polish_ext(
        prob,
        base_plan,
        rem_ms,
        UdonBeamOpts {
            seed: 0,
            deep: false,
            lock_eod: false,
            min_end_fuels: None,
            lock_tanker_cell: true,
            check_roads: true,
        },
    )
}

pub(crate) fn patrol_udon_beam_polish_ext(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    rem_ms: f64,
    opts: UdonBeamOpts,
) -> Option<FlatPlan> {
    // ponytail: u64 bitmasks cap the beam at <= 64 spots and <= 64 chains;
    // VN contest maps have <= 32 spots/chains — widen to BitMask256 if maps grow past 64.
    if rem_ms < 4.0 || !udon_beam_ready(prob) {
        return None;
    }
    let t0 = Instant::now();
    let cap_ms = if opts.deep { 15_000.0 } else { 2_500.0 };
    let frac = if opts.deep { 0.94 } else { 0.92 };
    let deadline =
        t0 + Duration::from_micros(((rem_ms * frac).clamp(2.0, cap_ms) * 1_000.0) as u64);
    let legs = build_udon_beam_legs(prob, deadline)?;
    patrol_udon_beam_polish_with_legs(prob, &legs, base_plan, deadline, opts, None).map(|(p, _)| p)
}

pub(super) fn patrol_udon_beam_polish_with_legs(
    prob: &SolverProblem,
    legs: &UdonBeamLegTable,
    base_plan: &FlatPlan,
    deadline: Instant,
    opts: UdonBeamOpts,
    rival_stays: Option<&[f32]>,
) -> Option<(FlatPlan, Instant)> {
    patrol_udon_beam_polish_with_legs_trace(prob, legs, base_plan, deadline, opts, rival_stays)
        .map(|(plan, _, at)| (plan, at))
}

pub(super) fn patrol_udon_beam_polish_with_legs_trace(
    prob: &SolverProblem,
    legs: &UdonBeamLegTable,
    base_plan: &FlatPlan,
    deadline: Instant,
    opts: UdonBeamOpts,
    rival_stays: Option<&[f32]>,
) -> Option<(FlatPlan, SimTraceResult, Instant)> {
    let t0 = Instant::now();
    if deadline.saturating_duration_since(t0) < Duration::from_millis(2) || !udon_beam_ready(prob) {
        return None;
    }
    let mut cur_tr = simulate_prob_trace(prob, base_plan);
    if !cur_tr.valid || Instant::now() >= deadline {
        return None;
    }
    let orig_tr = cur_tr.clone();

    let cap_ms = if opts.deep { 30_000.0 } else { 10_000.0 };
    let eff_deadline = (t0 + Duration::from_secs_f64(cap_ms / 1_000.0)).min(deadline);
    let rem_eff = eff_deadline.saturating_duration_since(Instant::now());
    if rem_eff < Duration::from_millis(2) {
        return None;
    }
    let rem_ms = rem_eff.as_secs_f64() * 1_000.0;
    let cleanup_reserve = Duration::from_millis(4).min(rem_eff / 5);
    let search_deadline = eff_deadline
        .checked_sub(cleanup_reserve)
        .unwrap_or(eff_deadline);

    let n_spots = prob.num_spots;
    let n_chains = prob.num_chains;
    let n_patrols = prob.num_patrols;
    let n_cells = prob.grid.n;

    let mut spot_chain_bit = [0u64; 64];
    let mut active_chains = 0u64;
    for s in 0..n_spots {
        let cb = udon_chain_bit(prob.spot_chain[s]);
        spot_chain_bit[s] = cb;
        if prob.spot_stock[s] > 0 {
            active_chains |= cb;
        }
    }
    let match_chains = prob.match_chain_mask.w[0];

    let road_w: i64 = if prob.is_last_day {
        0
    } else if prob.jam_th * (prob.players.max(1) as f64) <= 2.5 {
        4_500
    } else if prob.fragile_roads || prob.eve_of_bottleneck {
        1_500
    } else {
        120
    };
    let beam_w = udon_beam_width_ext(rem_ms, opts.deep, true);
    let profiles: &[(i64, i64)] = if opts.deep && rem_ms >= 150.0 {
        &[
            (16_000, 220_000),
            (7_500, 450_000),
            (26_000, 140_000),
            (3_500, 700_000),
            (38_000, 90_000),
        ]
    } else if rem_ms >= 90.0 || n_spots <= 24 {
        &[(16_000, 220_000), (7_500, 450_000), (26_000, 140_000)]
    } else {
        &[(16_000, 220_000), (7_500, 450_000)]
    };
    let max_rounds: usize = if opts.deep {
        if n_patrols <= 1 {
            2
        } else if rem_ms < 40.0 {
            2
        } else if rem_ms < 300.0 {
            4
        } else if rem_ms >= 1_000.0 {
            10
        } else {
            6
        }
    } else if n_patrols <= 1 {
        1
    } else if rem_ms < 25.0 {
        2
    } else {
        3
    };

    let mut cur_plan = base_plan.clone();
    let mut cur_score = canonical_plan_score(prob, &cur_tr);
    let mut cur_new = cur_tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
    let mut cur_daily = cur_tr.daily_chains;
    let mut cur_udons = cur_tr.udons;
    let mut cur_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(&cur_plan, a))
        .collect();
    let mut any_improved = false;
    let mut last_improve_at = t0;

    let better_cand = |tr_new: i32,
                       tr_daily: i32,
                       tr_udons: i32,
                       sc: i64,
                       best_new: i32,
                       best_daily: i32,
                       best_udons: i32,
                       best_sc: i64|
     -> bool {
        if opts.lock_eod {
            (tr_new, tr_daily, tr_udons, sc) > (best_new, best_daily, best_udons, best_sc)
        } else {
            sc > best_sc
        }
    };

    let mut arena: Vec<UdonBeamStep> = Vec::with_capacity(beam_w * 20);
    let mut frontier: Vec<UdonBeamNode> = Vec::with_capacity(beam_w);
    let mut next_raw: Vec<UdonBeamNode> = Vec::with_capacity(beam_w * 16);
    let mut undom: Vec<UdonBeamNode> = Vec::with_capacity(beam_w * 8);

    for round in 0..max_rounds {
        if Instant::now() >= search_deadline {
            break;
        }
        let mut round_improved = false;
        let mut p_order: Vec<(i32, usize, usize)> = (0..n_patrols)
            .map(|pi| {
                let aid = prob.patrol_ids[pi];
                (cur_tr.agent_collected_spots[aid].popcount(), pi, aid)
            })
            .collect();
        if opts.seed == 0 {
            if round % 2 == 0 {
                p_order.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            } else {
                p_order.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            }
        } else if round == 0 && (opts.seed & 3) == 0 {
            p_order.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        } else if round == 0 && (opts.seed & 3) == 1 {
            p_order.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        } else if round == 0 && (opts.seed & 3) == 2 && !p_order.is_empty() {
            let rot = ((opts.seed >> 2) as usize) % p_order.len();
            p_order.rotate_left(rot);
        } else {
            let mut prng =
                SplitMix64::new(opts.seed ^ ((round as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
            for i in (1..p_order.len()).rev() {
                let j = prng.rand_int(i + 1);
                p_order.swap(i, j);
            }
        }

        for &(_, pi, aid) in &p_order {
            if Instant::now() >= search_deadline {
                break;
            }
            let mut avail_mask = 0u64;
            for s in 0..n_spots {
                let si = s as i32;
                let aid_took = cur_tr.agent_collected_spots[aid].get(si)
                    && !prob.agent_daily_coll[aid].get(si);
                let end_st = cur_tr.end_spot_stocks.get(s).copied().unwrap_or(0);
                if end_st + i32::from(aid_took) > 0 && !prob.agent_daily_coll[aid].get(si) {
                    avail_mask |= 1u64 << (s as u32);
                }
            }
            if avail_mask == 0 {
                continue;
            }

            let mut other_chain_cnt = [0u8; 64];
            let mut other_parked_chains = 0u64;
            let mut other_min_ef = prob.fuel_limit;
            for opi in 0..n_patrols {
                let oa = prob.patrol_ids[opi];
                if oa == aid {
                    continue;
                }
                if cur_tr.end_fuels[oa] < other_min_ef {
                    other_min_ef = cur_tr.end_fuels[oa];
                }
                let ec = cur_tr.end_cells[oa];
                if ec >= 0 && (ec as usize) < n_cells && cur_tr.end_fuels[oa] >= 1 {
                    let esp = prob.cell_spot[ec as usize];
                    if esp >= 0 && (esp as usize) < n_spots {
                        other_parked_chains |= spot_chain_bit[esp as usize];
                    }
                }
                let mut oa_ch = 0u64;
                for s in 0..n_spots {
                    let si = s as i32;
                    if cur_tr.agent_collected_spots[oa].get(si)
                        && !prob.agent_daily_coll[oa].get(si)
                    {
                        oa_ch |= spot_chain_bit[s];
                    }
                }
                let mut tmp = oa_ch;
                while tmp != 0 {
                    let c = tmp.trailing_zeros() as usize;
                    tmp &= tmp - 1;
                    other_chain_cnt[c] = other_chain_cnt[c].saturating_add(1);
                }
            }
            let mut other_chains = 0u64;
            let mut single_other_chains = 0u64;
            for c in 0..n_chains {
                if other_chain_cnt[c] > 0 {
                    other_chains |= 1u64 << (c as u32);
                    if other_chain_cnt[c] == 1 {
                        single_other_chains |= 1u64 << (c as u32);
                    }
                }
            }
            let cur_all_chains = cur_tr.daily_chain_mask.w[0];
            let req_chains = cur_all_chains & !other_chains;
            let missing_chains = active_chains & !cur_all_chains;
            let missing_new_chains = missing_chains & !match_chains;
            let (tk_times, tk_end_cells) = build_tk_times_and_end_cells(prob, &cur_tr);
            let cur_end_cell = cur_tr.end_cells[aid];
            let cur_end_fuel = cur_tr.end_fuels[aid];
            let locked_end = (opts.lock_eod && !prob.is_last_day).then_some(orig_tr.end_cells[aid]);

            let cand_slots = run_single_patrol_udon_beam(
                prob,
                legs,
                &spot_chain_bit,
                road_w,
                beam_w,
                profiles,
                pi,
                aid,
                avail_mask,
                req_chains,
                0,
                missing_chains,
                missing_new_chains,
                single_other_chains,
                other_parked_chains,
                other_min_ef,
                &tk_times,
                &tk_end_cells,
                cur_end_cell,
                if opts.lock_eod {
                    opts.min_end_fuels
                        .map_or(orig_tr.end_fuels[aid], |floors| floors[aid])
                } else {
                    cur_end_fuel
                },
                locked_end,
                search_deadline,
                &mut arena,
                &mut frontier,
                &mut next_raw,
                &mut undom,
            );

            let mut best_new = cur_new;
            let mut best_daily = cur_daily;
            let mut best_udons = cur_udons;
            let mut best_sc = cur_score;
            let mut best_cand: Option<(i64, i32, i32, i32, FlatPlan, SimTraceResult)> = None;
            let mut top_udon_cands: Vec<(i32, i64, FlatPlan)> = Vec::new();

            for slot in cand_slots {
                if Instant::now() >= search_deadline {
                    break;
                }
                let Some(new_acts) =
                    reconstruct_udon_beam_actions(prob, aid, &arena, slot.arena_idx, locked_end)
                else {
                    continue;
                };
                let saved = std::mem::replace(&mut cur_acts[aid], new_acts);
                let packed = pack_and_pad_plan(
                    &prob.grid,
                    prob.num_agents,
                    prob.day_steps,
                    &prob.agent_cell[..prob.num_agents],
                    &cur_acts,
                );
                cur_acts[aid] = saved;
                let Some(cand_plan) = packed else {
                    continue;
                };
                let tr = simulate_prob_trace(prob, &cand_plan);
                if !tr.valid {
                    continue;
                }
                let tr_new = tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
                if tr_new < cur_new
                    || tr.daily_chains < cur_daily
                    || (opts.lock_eod && !tr.daily_chain_mask.contains_all(&orig_tr.daily_chain_mask))
                {
                    continue;
                }
                let sc = canonical_plan_score(prob, &tr);
                if !prob.is_last_day
                    && prob.num_tankers > 0
                    && (tr.udons > cur_tr.udons
                        || tr.daily_chains > cur_daily
                        || tr_new > cur_new)
                {
                    top_udon_cands.push((tr.udons, sc, cand_plan.clone()));
                }
                if opts.lock_eod
                    && !lock_eod_preserved_with_floors(
                        prob,
                        &orig_tr,
                        &tr,
                        rival_stays,
                        opts.min_end_fuels.as_ref(),
                        opts.lock_tanker_cell,
                        opts.check_roads,
                    )
                {
                    continue;
                }
                if better_cand(
                    tr_new,
                    tr.daily_chains,
                    tr.udons,
                    sc,
                    best_new,
                    best_daily,
                    best_udons,
                    best_sc,
                ) {
                    best_new = tr_new;
                    best_daily = tr.daily_chains;
                    best_udons = tr.udons;
                    best_sc = sc;
                    best_cand = Some((sc, tr_new, tr.daily_chains, tr.udons, cand_plan, tr));
                }
            }

            if !prob.is_last_day
                && prob.num_tankers > 0
                && !top_udon_cands.is_empty()
                && search_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(2)
            {
                top_udon_cands
                    .sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
                for (_, _, u_plan) in top_udon_cands.into_iter().take(2) {
                    if search_deadline.saturating_duration_since(Instant::now())
                        < Duration::from_millis(2)
                    {
                        break;
                    }
                    for sw in upgrade_tanker_sweep_and_chase_until(prob, &u_plan, Some(search_deadline)) {
                        if Instant::now() >= search_deadline {
                            break;
                        }
                        let tr_sw = simulate_prob_trace(prob, &sw);
                        if !tr_sw.valid {
                            continue;
                        }
                        let tr_sw_new =
                            tr_sw.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
                        if tr_sw_new < cur_new || tr_sw.daily_chains < cur_daily {
                            continue;
                        }
                        if opts.lock_eod
                            && !lock_eod_preserved_with_floors(
                                prob,
                                &orig_tr,
                                &tr_sw,
                                rival_stays,
                                opts.min_end_fuels.as_ref(),
                                opts.lock_tanker_cell,
                                opts.check_roads,
                            )
                        {
                            continue;
                        }
                        let sc_sw = canonical_plan_score(prob, &tr_sw);
                        if better_cand(
                            tr_sw_new,
                            tr_sw.daily_chains,
                            tr_sw.udons,
                            sc_sw,
                            best_new,
                            best_daily,
                            best_udons,
                            best_sc,
                        ) {
                            best_new = tr_sw_new;
                            best_daily = tr_sw.daily_chains;
                            best_udons = tr_sw.udons;
                            best_sc = sc_sw;
                            best_cand = Some((
                                sc_sw,
                                tr_sw_new,
                                tr_sw.daily_chains,
                                tr_sw.udons,
                                sw,
                                tr_sw,
                            ));
                        }
                    }
                }
            }

            if let Some((n_sc, n_new, n_daily, n_udons, n_plan, n_tr)) = best_cand {
                cur_score = n_sc;
                cur_new = n_new;
                cur_daily = n_daily;
                cur_udons = n_udons;
                cur_plan = n_plan;
                cur_tr = n_tr;
                for a in 0..prob.num_agents {
                    cur_acts[a] = unpack_agent_actions(&cur_plan, a);
                }
                round_improved = true;
                any_improved = true;
                last_improve_at = Instant::now();
            }
        }

        // Pairwise 2-patrol brand-release & joint beam repack: escapes 1-patrol Nash equilibria
        // where patrol A holds a unique brand that patrol B can absorb to free A for denser udons.
        if opts.deep && n_patrols >= 2 && Instant::now() < search_deadline {
            let pair_beam_w = (beam_w / 2).clamp(96, 512);
            let pair_profiles = &profiles[..profiles.len().min(3)];
            let mut pairs: Vec<(usize, usize)> = Vec::with_capacity(n_patrols * (n_patrols - 1));
            for pi_a in 0..n_patrols {
                for pi_b in 0..n_patrols {
                    if pi_a != pi_b {
                        pairs.push((pi_a, pi_b));
                    }
                }
            }
            if opts.seed != 0 && pairs.len() > 1 {
                let mut prng = SplitMix64::new(
                    opts.seed ^ ((round as u64 + 1).wrapping_mul(0x517C_C1B7_2722_0A95)),
                );
                for i in (1..pairs.len()).rev() {
                    let j = prng.rand_int(i + 1);
                    pairs.swap(i, j);
                }
            }

            for &(pi_a, pi_b) in &pairs {
                if Instant::now() >= search_deadline {
                    break;
                }
                let aid_a = prob.patrol_ids[pi_a];
                let aid_b = prob.patrol_ids[pi_b];
                let mut base_stock = [0i32; 64];
                let mut avail_a_pair = 0u64;
                for s in 0..n_spots {
                    let si = s as i32;
                    let a_took = cur_tr.agent_collected_spots[aid_a].get(si)
                        && !prob.agent_daily_coll[aid_a].get(si);
                    let b_took = cur_tr.agent_collected_spots[aid_b].get(si)
                        && !prob.agent_daily_coll[aid_b].get(si);
                    let st_s = cur_tr.end_spot_stocks.get(s).copied().unwrap_or(0)
                        + i32::from(a_took)
                        + i32::from(b_took);
                    base_stock[s] = st_s;
                    if st_s > 0 && !prob.agent_daily_coll[aid_a].get(si) {
                        avail_a_pair |= 1u64 << (s as u32);
                    }
                }
                if avail_a_pair == 0 {
                    continue;
                }

                let mut other_excl_ab = 0u64;
                let mut other_parked_ab = 0u64;
                let mut other_min_ef_ab = prob.fuel_limit;
                for opi in 0..n_patrols {
                    let oa = prob.patrol_ids[opi];
                    if oa == aid_a || oa == aid_b {
                        continue;
                    }
                    if cur_tr.end_fuels[oa] < other_min_ef_ab {
                        other_min_ef_ab = cur_tr.end_fuels[oa];
                    }
                    let ec = cur_tr.end_cells[oa];
                    if ec >= 0 && (ec as usize) < n_cells && cur_tr.end_fuels[oa] >= 1 {
                        let esp = prob.cell_spot[ec as usize];
                        if esp >= 0 && (esp as usize) < n_spots {
                            other_parked_ab |= spot_chain_bit[esp as usize];
                        }
                    }
                    for s in 0..n_spots {
                        let si = s as i32;
                        if cur_tr.agent_collected_spots[oa].get(si)
                            && !prob.agent_daily_coll[oa].get(si)
                        {
                            other_excl_ab |= spot_chain_bit[s];
                        }
                    }
                }
                let cur_all_chains = cur_tr.daily_chain_mask.w[0];
                let pair_req = cur_all_chains & !other_excl_ab;
                let missing_chains = active_chains & !cur_all_chains;
                let missing_new_chains = missing_chains & !match_chains;
                let lock_a = (opts.lock_eod && !prob.is_last_day).then_some(orig_tr.end_cells[aid_a]);
                let lock_b = (opts.lock_eod && !prob.is_last_day).then_some(orig_tr.end_cells[aid_b]);

                // Any required brand unreachable by patrol B must stay required on patrol A.
                let start_b_node = n_spots + pi_b;
                let start_b_cell = prob.agent_cell[aid_b];
                let mut must_a = 0u64;
                let mut tmp_req = pair_req;
                while tmp_req != 0 {
                    let c = tmp_req.trailing_zeros() as usize;
                    tmp_req &= tmp_req - 1;
                    let mut b_can_reach = false;
                    for s in 0..n_spots {
                        if prob.spot_chain[s] != c as i32
                            || base_stock[s] <= 0
                            || prob.agent_daily_coll[aid_b].get(s as i32)
                        {
                            continue;
                        }
                        let d_go = if prob.spot_cell[s] == start_b_cell {
                            0
                        } else {
                            legs.min_step(start_b_node, s)
                        };
                        let d_ret = match lock_b {
                            Some(ec) if prob.spot_cell[s] != ec => prob.p_steps(0, prob.spot_cell[s], ec),
                            _ => 0,
                        };
                        if d_go < INF_DIST
                            && d_ret < INF_DIST
                            && d_go.saturating_add(d_ret) <= prob.day_steps
                        {
                            b_can_reach = true;
                            break;
                        }
                    }
                    if !b_can_reach {
                        must_a |= 1u64 << (c as u32);
                    }
                }
                let soft_a = pair_req & !must_a;
                let (tk_times, tk_end_cells) = build_tk_times_and_end_cells(prob, &cur_tr);

                let slots_a = run_single_patrol_udon_beam(
                    prob,
                    legs,
                    &spot_chain_bit,
                    road_w,
                    pair_beam_w,
                    pair_profiles,
                    pi_a,
                    aid_a,
                    avail_a_pair,
                    must_a,
                    soft_a,
                    missing_chains,
                    missing_new_chains,
                    0,
                    other_parked_ab,
                    other_min_ef_ab.min(cur_tr.end_fuels[aid_b]),
                    &tk_times,
                    &tk_end_cells,
                    cur_tr.end_cells[aid_a],
                    if opts.lock_eod {
                        opts.min_end_fuels
                            .map_or(orig_tr.end_fuels[aid_a], |floors| floors[aid_a])
                    } else {
                        cur_tr.end_fuels[aid_a]
                    },
                    lock_a,
                    search_deadline,
                    &mut arena,
                    &mut frontier,
                    &mut next_raw,
                    &mut undom,
                );

                // Reconstruct up to 4 diverse A candidates before B reuses `arena`.
                let mut built_a: Vec<(Vec<(i32, i32)>, u64, u64)> = Vec::with_capacity(4);
                for sa in slots_a {
                    if built_a.len() >= 4 {
                        break;
                    }
                    if built_a
                        .iter()
                        .any(|(_, sm, cm)| *sm == sa.spot_mask && *cm == sa.chain_mask)
                    {
                        continue;
                    }
                    if let Some(acts_a) =
                        reconstruct_udon_beam_actions(prob, aid_a, &arena, sa.arena_idx, lock_a)
                    {
                        built_a.push((acts_a, sa.spot_mask, sa.chain_mask));
                    }
                }

                let mut best_new = cur_new;
                let mut best_daily = cur_daily;
                let mut best_udons = cur_udons;
                let mut best_sc = cur_score;
                let mut best_cand: Option<(i64, i32, i32, i32, FlatPlan, SimTraceResult)> = None;
                let mut top_udon_cands: Vec<(i32, i64, FlatPlan)> = Vec::new();

                for (acts_a, sm_a, cm_a) in &built_a {
                    if Instant::now() >= search_deadline {
                        break;
                    }
                    let mut avail_b = 0u64;
                    for s in 0..n_spots {
                        let rem_s = base_stock[s] - i32::from((*sm_a & (1u64 << (s as u32))) != 0);
                        if rem_s > 0 && !prob.agent_daily_coll[aid_b].get(s as i32) {
                            avail_b |= 1u64 << (s as u32);
                        }
                    }
                    if avail_b == 0 {
                        continue;
                    }
                    let req_b = pair_req & !*cm_a;
                    let slots_b = run_single_patrol_udon_beam(
                        prob,
                        legs,
                        &spot_chain_bit,
                        road_w,
                        pair_beam_w,
                        pair_profiles,
                        pi_b,
                        aid_b,
                        avail_b,
                        req_b,
                        0,
                        missing_chains & !*cm_a,
                        missing_new_chains & !*cm_a,
                        0,
                        other_parked_ab,
                        other_min_ef_ab.min(cur_tr.end_fuels[aid_a]),
                        &tk_times,
                        &tk_end_cells,
                        cur_tr.end_cells[aid_b],
                        if opts.lock_eod {
                            opts.min_end_fuels
                                .map_or(orig_tr.end_fuels[aid_b], |floors| floors[aid_b])
                        } else {
                            cur_tr.end_fuels[aid_b]
                        },
                        lock_b,
                        search_deadline,
                        &mut arena,
                        &mut frontier,
                        &mut next_raw,
                        &mut undom,
                    );
                    for sb in slots_b.into_iter().take(3) {
                        if Instant::now() >= search_deadline {
                            break;
                        }
                        let Some(acts_b) = reconstruct_udon_beam_actions(
                            prob,
                            aid_b,
                            &arena,
                            sb.arena_idx,
                            lock_b,
                        ) else {
                            continue;
                        };
                        let saved_a = std::mem::replace(&mut cur_acts[aid_a], acts_a.clone());
                        let saved_b = std::mem::replace(&mut cur_acts[aid_b], acts_b);
                        let packed = pack_and_pad_plan(
                            &prob.grid,
                            prob.num_agents,
                            prob.day_steps,
                            &prob.agent_cell[..prob.num_agents],
                            &cur_acts,
                        );
                        cur_acts[aid_b] = saved_b;
                        cur_acts[aid_a] = saved_a;
                        let Some(cand_plan) = packed else {
                            continue;
                        };
                        let tr = simulate_prob_trace(prob, &cand_plan);
                        if !tr.valid {
                            continue;
                        }
                        let tr_new = tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
                        if tr_new < cur_new
                            || tr.daily_chains < cur_daily
                            || (opts.lock_eod
                                && !tr.daily_chain_mask.contains_all(&orig_tr.daily_chain_mask))
                        {
                            continue;
                        }
                        let sc = canonical_plan_score(prob, &tr);
                        if !prob.is_last_day
                            && prob.num_tankers > 0
                            && (tr.udons > cur_tr.udons
                                || tr.daily_chains > cur_daily
                                || tr_new > cur_new)
                        {
                            top_udon_cands.push((tr.udons, sc, cand_plan.clone()));
                        }
                        if opts.lock_eod
                            && !lock_eod_preserved_with_floors(
                                prob,
                                &orig_tr,
                                &tr,
                                rival_stays,
                                opts.min_end_fuels.as_ref(),
                                opts.lock_tanker_cell,
                                opts.check_roads,
                            )
                        {
                            continue;
                        }
                        if better_cand(
                            tr_new,
                            tr.daily_chains,
                            tr.udons,
                            sc,
                            best_new,
                            best_daily,
                            best_udons,
                            best_sc,
                        ) {
                            best_new = tr_new;
                            best_daily = tr.daily_chains;
                            best_udons = tr.udons;
                            best_sc = sc;
                            best_cand = Some((sc, tr_new, tr.daily_chains, tr.udons, cand_plan, tr));
                        }
                    }
                }

                if !prob.is_last_day
                    && prob.num_tankers > 0
                    && !top_udon_cands.is_empty()
                    && search_deadline.saturating_duration_since(Instant::now())
                        >= Duration::from_millis(2)
                {
                    top_udon_cands
                        .sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
                    for (_, _, u_plan) in top_udon_cands.into_iter().take(2) {
                        if search_deadline.saturating_duration_since(Instant::now())
                            < Duration::from_millis(2)
                        {
                            break;
                        }
                        for sw in upgrade_tanker_sweep_and_chase_until(prob, &u_plan, Some(search_deadline)) {
                            if Instant::now() >= search_deadline {
                                break;
                            }
                            let tr_sw = simulate_prob_trace(prob, &sw);
                            if !tr_sw.valid {
                                continue;
                            }
                            let tr_sw_new =
                                tr_sw.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
                            if tr_sw_new < cur_new || tr_sw.daily_chains < cur_daily {
                                continue;
                            }
                            if opts.lock_eod
                                && !lock_eod_preserved_with_floors(
                                    prob,
                                    &orig_tr,
                                    &tr_sw,
                                    rival_stays,
                                    opts.min_end_fuels.as_ref(),
                                    opts.lock_tanker_cell,
                                    opts.check_roads,
                                )
                            {
                                continue;
                            }
                            let sc_sw = canonical_plan_score(prob, &tr_sw);
                            if better_cand(
                                tr_sw_new,
                                tr_sw.daily_chains,
                                tr_sw.udons,
                                sc_sw,
                                best_new,
                                best_daily,
                                best_udons,
                                best_sc,
                            ) {
                                best_new = tr_sw_new;
                                best_daily = tr_sw.daily_chains;
                                best_udons = tr_sw.udons;
                                best_sc = sc_sw;
                                best_cand = Some((
                                    sc_sw,
                                    tr_sw_new,
                                    tr_sw.daily_chains,
                                    tr_sw.udons,
                                    sw,
                                    tr_sw,
                                ));
                            }
                        }
                    }
                }

                if let Some((n_sc, n_new, n_daily, n_udons, n_plan, n_tr)) = best_cand {
                    cur_score = n_sc;
                    cur_new = n_new;
                    cur_daily = n_daily;
                    cur_udons = n_udons;
                    cur_plan = n_plan;
                    cur_tr = n_tr;
                    for a in 0..prob.num_agents {
                        cur_acts[a] = unpack_agent_actions(&cur_plan, a);
                    }
                    round_improved = true;
                    any_improved = true;
                    last_improve_at = Instant::now();
                }
            }
        }

        if !round_improved {
            break;
        }
    }

    if any_improved
        && eff_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(2)
    {
        if let Some(scav) = scavenge_patrol_tails_until(prob, &cur_plan, Some(eff_deadline)) {
            if Instant::now() < eff_deadline {
                let tr_s = simulate_prob_trace(prob, &scav);
                if tr_s.valid
                    && (!opts.lock_eod
                        || lock_eod_preserved_with_floors(
                            prob,
                            &orig_tr,
                            &tr_s,
                            rival_stays,
                            opts.min_end_fuels.as_ref(),
                            opts.lock_tanker_cell,
                            opts.check_roads,
                        ))
                {
                    let tr_s_new = tr_s.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
                    if tr_s_new >= cur_new && tr_s.daily_chains >= cur_daily {
                        let sc_s = canonical_plan_score(prob, &tr_s);
                        if better_cand(
                            tr_s_new,
                            tr_s.daily_chains,
                            tr_s.udons,
                            sc_s,
                            cur_new,
                            cur_daily,
                            cur_udons,
                            cur_score,
                        ) {
                            cur_score = sc_s;
                            cur_new = tr_s_new;
                            cur_daily = tr_s.daily_chains;
                            cur_udons = tr_s.udons;
                            cur_plan = scav;
                            cur_tr = tr_s;
                            last_improve_at = Instant::now();
                        }
                    }
                }
            }
        }
        if !prob.is_last_day
            && eff_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(2)
        {
            if let Some(dec) =
                decongest_roads_for_tomorrow_until(prob, &cur_plan, Some(eff_deadline))
            {
                if Instant::now() < eff_deadline {
                    let tr_d = simulate_prob_trace(prob, &dec);
                    if tr_d.valid
                        && (!opts.lock_eod
                            || lock_eod_preserved_with_floors(
                                prob,
                                &orig_tr,
                                &tr_d,
                                rival_stays,
                                opts.min_end_fuels.as_ref(),
                                opts.lock_tanker_cell,
                                opts.check_roads,
                            ))
                    {
                        let tr_d_new =
                            tr_d.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
                        if tr_d_new >= cur_new && tr_d.daily_chains >= cur_daily {
                            let sc_d = canonical_plan_score(prob, &tr_d);
                            if better_cand(
                                tr_d_new,
                                tr_d.daily_chains,
                                tr_d.udons,
                                sc_d,
                                cur_new,
                                cur_daily,
                                cur_udons,
                                cur_score,
                            ) {
                                cur_plan = dec;
                                cur_tr = tr_d;
                                last_improve_at = Instant::now();
                            }
                        }
                    }
                }
            }
        }
    }

    any_improved.then_some((cur_plan, cur_tr, last_improve_at))
}

#[allow(dead_code)]
pub(crate) fn polish_post_lookahead_udon_locked(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    rem_ms: f64,
    seed: u64,
    num_threads: usize,
) -> Option<FlatPlan> {
    if rem_ms < 8.0 {
        return None;
    }
    let deadline =
        Instant::now() + Duration::try_from_secs_f64(rem_ms.max(0.0) / 1_000.0).unwrap_or_default();
    polish_post_lookahead_udon_locked_timed(prob, base_plan, deadline, seed, num_threads, None)
        .map(|(p, _)| p)
}

pub(crate) fn polish_post_lookahead_udon_locked_timed(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    deadline: Instant,
    seed: u64,
    num_threads: usize,
    rival_stays: Option<&[f32]>,
) -> Option<(FlatPlan, Instant)> {
    let t0 = Instant::now();
    let max_cap = Duration::from_secs(30);
    let eff_deadline = deadline.min(t0 + max_cap);
    if eff_deadline.saturating_duration_since(t0) < Duration::from_millis(8)
        || !udon_beam_ready(prob)
    {
        return None;
    }
    let orig_tr = simulate_prob_trace(prob, base_plan);
    if !orig_tr.valid || Instant::now() >= eff_deadline {
        return None;
    }
    let orig_new = orig_tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
    let orig_score = canonical_plan_score(prob, &orig_tr);
    let mut best_key = (orig_new, orig_tr.daily_chains, orig_tr.udons, orig_score);
    let mut best_plan: Option<(FlatPlan, Instant)> = None;

    let legs = build_udon_beam_legs(prob, eff_deadline)?;
    if eff_deadline.saturating_duration_since(Instant::now()) < Duration::from_millis(2) {
        return None;
    }
    let n_workers = if cfg!(test) {
        1usize
    } else {
        num_threads.clamp(1, 16)
    };
    if n_workers <= 1 {
        let opts = UdonBeamOpts {
            seed: seed | 1,
            deep: true,
            lock_eod: true,
            min_end_fuels: None,
            lock_tanker_cell: true,
            check_roads: true,
        };
        if let Some((repacked, at)) = patrol_udon_beam_polish_with_legs(
            prob,
            &legs,
            base_plan,
            eff_deadline,
            opts,
            rival_stays,
        ) {
            let tr = simulate_prob_trace(prob, &repacked);
            if tr.daily_chain_mask.contains_all(&orig_tr.daily_chain_mask)
                && lock_eod_preserved_with_rivals(prob, &orig_tr, &tr, rival_stays)
            {
                let key = (
                    tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask),
                    tr.daily_chains,
                    tr.udons,
                    canonical_plan_score(prob, &tr),
                );
                if key > best_key {
                    best_plan = Some((repacked, at));
                }
            }
        }
        return best_plan;
    }

    let outs: Vec<Mutex<Option<((i32, i32, i32, i64), FlatPlan, Instant)>>> =
        (0..n_workers).map(|_| Mutex::new(None)).collect();
    let legs_ref = &legs;
    let orig_ref = &orig_tr;
    thread::scope(|scope| {
        for (wi, slot) in outs.iter().enumerate() {
            let w_seed = (seed ^ ((wi as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))) | 1;
            scope.spawn(move || {
                let opts = UdonBeamOpts {
                    seed: w_seed,
                    deep: true,
                    lock_eod: true,
                    min_end_fuels: None,
                    lock_tanker_cell: true,
                    check_roads: true,
                };
                if let Some((repacked, at)) = patrol_udon_beam_polish_with_legs(
                    prob,
                    legs_ref,
                    base_plan,
                    eff_deadline,
                    opts,
                    rival_stays,
                ) {
                    let tr = simulate_prob_trace(prob, &repacked);
                    if tr.daily_chain_mask.contains_all(&orig_ref.daily_chain_mask)
                        && lock_eod_preserved_with_rivals(prob, orig_ref, &tr, rival_stays)
                    {
                        let key = (
                            tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask),
                            tr.daily_chains,
                            tr.udons,
                            canonical_plan_score(prob, &tr),
                        );
                        *slot.lock().unwrap() = Some((key, repacked, at));
                    }
                }
            });
        }
    });
    for slot in outs {
        if let Some((key, repacked, at)) = slot.into_inner().unwrap() {
            if key > best_key {
                best_key = key;
                best_plan = Some((repacked, at));
            } else if key == best_key {
                if let Some((_, ref mut prev_at)) = best_plan {
                    if at < *prev_at {
                        *prev_at = at;
                    }
                }
            }
        }
    }
    best_plan
}

pub(crate) fn repack_locked_eod_target_candidates(
    prob: &SolverProblem,
    items: &[(FlatPlan, [i32; MAX_AGENTS])],
    deadline: Instant,
    seed: u64,
    num_threads: usize,
    rival_stays: Option<&[f32]>,
) -> Vec<(usize, FlatPlan, SimTraceResult, i64)> {
    let t0 = Instant::now();
    let rem = deadline.saturating_duration_since(t0);
    if items.is_empty() || rem < Duration::from_millis(8) || !udon_beam_ready(prob) {
        return Vec::new();
    }
    let collect_reserve = Duration::from_millis(6).min(rem / 4);
    let worker_deadline = deadline.checked_sub(collect_reserve).unwrap_or(t0);
    let Some(legs) = build_udon_beam_legs(prob, worker_deadline) else {
        return Vec::new();
    };
    if worker_deadline.saturating_duration_since(Instant::now()) < Duration::from_millis(2) {
        return Vec::new();
    }
    let repack_one =
        |base_plan: &FlatPlan, floors: &[i32; MAX_AGENTS], w_seed: u64|
         -> Option<(FlatPlan, SimTraceResult, i64)> {
            if Instant::now() >= worker_deadline {
                return None;
            }
            let orig_tr = simulate_prob_trace(prob, base_plan);
            if !orig_tr.valid || Instant::now() >= worker_deadline {
                return None;
            }
            let opts = UdonBeamOpts {
                seed: w_seed | 1,
                deep: false,
                lock_eod: true,
                min_end_fuels: Some(*floors),
                lock_tanker_cell: false,
                check_roads: false,
            };
            let (repacked, tr, _) = patrol_udon_beam_polish_with_legs_trace(
                prob,
                &legs,
                base_plan,
                worker_deadline,
                opts,
                rival_stays,
            )?;
            if Instant::now() > deadline {
                return None;
            }
            if tr.valid
                && tr.udons > orig_tr.udons
                && tr.daily_chains >= orig_tr.daily_chains
                && tr.daily_chain_mask.contains_all(&orig_tr.daily_chain_mask)
                && lock_eod_preserved_with_floors(
                    prob,
                    &orig_tr,
                    &tr,
                    rival_stays,
                    Some(floors),
                    false,
                    false,
                )
            {
                let sc = canonical_plan_score(prob, &tr);
                (Instant::now() <= deadline).then_some((repacked, tr, sc))
            } else {
                None
            }
        };

    let n_workers = if cfg!(test) {
        1usize
    } else {
        num_threads.clamp(1, items.len().min(16))
    };
    if n_workers <= 1 || items.len() <= 1 {
        let mut out = Vec::new();
        for (idx, (pl, floors)) in items.iter().enumerate() {
            if Instant::now() >= worker_deadline {
                break;
            }
            let w_seed = seed ^ ((idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            if let Some((rp, tr, sc)) = repack_one(pl, floors, w_seed) {
                out.push((idx, rp, tr, sc));
            }
        }
        return out;
    }

    let next_idx = AtomicUsize::new(0);
    let outs: Vec<Mutex<Vec<(usize, FlatPlan, SimTraceResult, i64)>>> =
        (0..n_workers).map(|_| Mutex::new(Vec::new())).collect();
    thread::scope(|scope| {
        for slot in &outs {
            let next_ref = &next_idx;
            let repack_ref = &repack_one;
            scope.spawn(move || {
                let mut local = Vec::new();
                loop {
                    if Instant::now() >= worker_deadline {
                        break;
                    }
                    let idx = next_ref.fetch_add(1, AtomicOrd::Relaxed);
                    if idx >= items.len() {
                        break;
                    }
                    let (ref pl, ref floors) = items[idx];
                    let w_seed = seed ^ ((idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    if let Some((rp, tr, sc)) = repack_ref(pl, floors, w_seed) {
                        local.push((idx, rp, tr, sc));
                    }
                }
                *slot.lock().unwrap() = local;
            });
        }
    });
    let mut gathered: Vec<(usize, FlatPlan, SimTraceResult, i64)> = Vec::new();
    for slot in outs {
        gathered.extend(slot.into_inner().unwrap());
    }
    gathered.sort_unstable_by_key(|x| x.0);
    gathered
}
