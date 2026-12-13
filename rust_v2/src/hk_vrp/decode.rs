use super::*;

pub(super) fn build_candidate_from_snap_ext(
    prob: &SolverProblem,
    snap: &PartitionSnap,
    eod_topup: bool,
    prefer_outer_end: bool,
    scratch: &mut HkScratch,
) -> CandidateState {
    let mut st = CandidateState::default();
    let np = prob.num_patrols;
    let mut total_rf_used = snap.p_need_rf.iter().map(|&r| r as usize).sum::<usize>();
    for p in 0..np {
        let aid = prob.patrol_ids[p];
        let mode_idx = snap.p_modes.get(p).copied().unwrap_or(0) as usize;
        let need_rf_hint = snap.p_need_rf.get(p).copied().unwrap_or(1);
        let (s0, mut tot_f, _end_c, mut ord) =
            solve_patrol_held_karp_ext(prob, aid, &snap.p_spots[p], mode_idx, true, prefer_outer_end, scratch);
        if need_rf_hint == 0 && !ord.is_empty() && (s0 > prob.day_steps || tot_f > prob.agent_fuel[aid]) {
            let start_f = prob.agent_fuel[aid];
            let ds_lim = prob.day_steps;
            let better_fit = |(cs, cf): (i32, i32), (bs, bf): (i32, i32)| -> bool {
                (cs <= ds_lim, -cs, -cf) > (bs <= ds_lim, -bs, -bf)
            };
            let mut best_m: Option<(i32, i32)> = (tot_f <= start_f).then_some((s0, tot_f));
            if let Some(m0) = min_steps_mixed_modes(prob, prob.agent_cell[aid], &ord, 0, start_f) {
                if best_m.is_none_or(|b| better_fit(m0, b)) {
                    best_m = Some(m0);
                }
            }
            if let Some((_, mf0)) = best_m {
                tot_f = mf0;
            }
            let alt_modes: &[usize] = if prob.compact_apsp { &[0, 1] } else { &[0, 1, 3, 2] };
            for &am in alt_modes {
                if am == mode_idx {
                    continue;
                }
                let (sa, fa, _ea, orda) =
                    solve_patrol_held_karp_ext(prob, aid, &snap.p_spots[p], am, true, prefer_outer_end, scratch);
                if !orda.is_empty() {
                    let mut cand_a: Option<(i32, i32)> = (fa <= start_f).then_some((sa, fa));
                    if let Some(ma) = min_steps_mixed_modes(prob, prob.agent_cell[aid], &orda, 0, start_f) {
                        if cand_a.is_none_or(|ca| better_fit(ma, ca)) {
                            cand_a = Some(ma);
                        }
                    }
                    if let Some((msa, mfa)) = cand_a {
                        if best_m.is_none_or(|b| better_fit((msa, mfa), b)) {
                            best_m = Some((msa, mfa));
                            ord = orda;
                            tot_f = mfa;
                        }
                    }
                }
            }
        }
        let k = ord.len().min(MAX_SPOTS);
        st.len[aid] = k as u8;
        for i in 0..k {
            st.route[aid][i] = ord[i] as i16;
        }
        if prob.num_tankers > 0 && k > 0 {
            let start_f = prob.agent_fuel[aid];
            let need_rf = snap.p_need_rf.get(p).copied().unwrap_or(1);
            let mut rf_slot = 0usize;
            if need_rf == 1 {
                let mut cum_s = [0i32; MAX_SPOTS + 1];
                let mut cum_f = [0i32; MAX_SPOTS + 1];
                let mut prev_c = prob.agent_cell[aid];
                for i in 0..k {
                    let sc = prob.spot_cell[ord[i] as usize];
                    let ls = if i == 0 {
                        first_leg_steps(prob, mode_idx, prev_c, sc).max(0)
                    } else {
                        prob.p_steps(mode_idx, prev_c, sc).max(0)
                    };
                    cum_s[i + 1] = cum_s[i].saturating_add(ls);
                    cum_f[i + 1] = cum_f[i].saturating_add(prob.p_fuel(mode_idx, prev_c, sc).max(0));
                    prev_c = sc;
                }
                let mut best_anchor: Option<i16> = None;
                let mut best_cost = i64::MAX;
                for pass in 0..2 {
                    for i in 0..k {
                        let cf = cum_f[i];
                        let rem_need = cum_f[k] - cf;
                        let cell_i = if i == 0 {
                            prob.agent_cell[aid]
                        } else {
                            prob.spot_cell[ord[i - 1] as usize]
                        };
                        let mut pre_s_i = cum_s[i];
                        let mut suf_extra_s = 0i32;
                        let ok = if pass == 0 {
                            if cf <= start_f && rem_need <= prob.fuel_limit {
                                true
                            } else if mode_idx != 1 && cf <= start_f + 16 && rem_need <= prob.fuel_limit + 16 {
                                let po = if cf <= start_f {
                                    Some((cum_s[i], cf))
                                } else {
                                    min_steps_mixed_modes(prob, prob.agent_cell[aid], &ord[..i], mode_idx, start_f)
                                };
                                let so = if rem_need <= prob.fuel_limit {
                                    Some((cum_s[k] - cum_s[i], rem_need))
                                } else {
                                    min_steps_mixed_modes(prob, cell_i, &ord[i..k], mode_idx, prob.fuel_limit)
                                };
                                if let (Some((ps, _)), Some((ss, _))) = (po, so) {
                                    pre_s_i = ps;
                                    suf_extra_s = (ss - (cum_s[k] - cum_s[i])).max(0);
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } else {
                            cf <= start_f + 4 && rem_need <= prob.fuel_limit + 6
                        };
                        if ok {
                            let mut td = INF_DIST;
                            for ti in 0..prob.num_tankers {
                                let d = prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], cell_i);
                                if d < td {
                                    td = d;
                                }
                            }
                            if td < INF_DIST {
                                let t_meet = 1.max(td.max(pre_s_i));
                                let wait_s = ((t_meet - cum_s[i]).max(0) + suf_extra_s) as i64;
                                let road_pen = if prob.fragile_roads
                                    && cell_i >= 0
                                    && prob.grid.is_road[cell_i as usize] != 0
                                {
                                    (wait_s + 1) * 14
                                } else {
                                    0
                                };
                                let cost = wait_s * 120 + (td as i64) * 3 + road_pen - (i as i64) * 2;
                                if cost < best_cost {
                                    best_cost = cost;
                                    best_anchor = Some(i as i16);
                                }
                            }
                        }
                        // Mid-leg `PatrolIntercept` along leg `i` (`anchor = i + 1`, `missing_leg == true`!)
                        let next_cf = cum_f[i + 1];
                        let mid_ok = if pass == 0 {
                            cf < start_f
                                && (rem_need > prob.fuel_limit || next_cf > start_f)
                                && (cum_f[k] - next_cf) <= prob.fuel_limit
                        } else {
                            cf <= start_f + 2 && (cum_f[k] - next_cf) <= prob.fuel_limit + 6
                        };
                        if mid_ok {
                            let c_prev = if i == 0 {
                                prob.agent_cell[aid]
                            } else {
                                prob.spot_cell[ord[i - 1] as usize]
                            };
                            let c_dst = prob.spot_cell[ord[i] as usize];
                            let leg_f = (next_cf - cf).max(1);
                            let leg_s = (cum_s[i + 1] - cum_s[i]).max(1);
                            let f_min = ((cum_f[k] - prob.fuel_limit) - cf).clamp(1, leg_f);
                            let f_max = (start_f - cf).clamp(f_min, leg_f);
                            let mut best_mid: Option<(i64, i32)> = None;
                            for ti in 0..prob.num_tankers {
                                let tc = prob.agent_cell[prob.tanker_ids[ti]];
                                let d1 = prob.t_steps(tc, c_prev);
                                let d2 = prob.t_steps(tc, c_dst);
                                if d1 < INF_DIST && d2 < INF_DIST {
                                    let f_into = if d2 < d1 { f_max } else { f_min };
                                    let t_mid = (cum_s[i] + (leg_s * f_into) / leg_f).max(1);
                                    let dm = ((leg_f - f_into) * d1 + f_into * d2) / leg_f;
                                    let ws = (dm - t_mid).max(0) as i64;
                                    if best_mid.is_none_or(|(ows, odm)| (ws, dm) < (ows, odm)) {
                                        best_mid = Some((ws, dm));
                                    }
                                }
                            }
                            if let Some((wait_s, td)) = best_mid {
                                let cost = wait_s * 120 + (td as i64) * 3 + 6 - (i as i64) * 2;
                                if cost < best_cost {
                                    best_cost = cost;
                                    best_anchor = Some((i + 1) as i16);
                                }
                            }
                        }
                    }
                    if best_anchor.is_some() {
                        break;
                    }
                }
                if let Some(ba) = best_anchor {
                    st.mid_refuel[aid][0] = ba;
                    rf_slot = 1;
                }
            }
            if need_rf > 0 && rf_slot == 0 {
                let mut rem_f = start_f;
                let mut prev_c = prob.agent_cell[aid];
                for i in 0..k {
                    let sc = prob.spot_cell[ord[i] as usize];
                    let leg_f = prob.p_fuel(mode_idx, prev_c, sc).max(0);
                    if rem_f < leg_f + 2 && rf_slot < 2 {
                        st.mid_refuel[aid][rf_slot] = i as i16;
                        rf_slot += 1;
                        rem_f = prob.fuel_limit;
                    }
                    rem_f -= leg_f;
                    prev_c = sc;
                }
            }
            let topup_line = if prob.next_day_steps <= 70 {
                prob.danger_fuel_line.max(40)
            } else {
                prob.danger_fuel_line
            };
            if eod_topup
                && rf_slot == 0
                && total_rf_used <= prob.num_tankers
                && !prob.is_last_day
                && tot_f <= start_f
                && (start_f - tot_f) < topup_line
            {
                let mut cum_s = [0i32; MAX_SPOTS + 1];
                let mut cum_f = [0i32; MAX_SPOTS + 1];
                let mut prev_c = prob.agent_cell[aid];
                for i in 0..k {
                    let sc = prob.spot_cell[ord[i] as usize];
                    let ls = if i == 0 {
                        first_leg_steps(prob, mode_idx, prev_c, sc).max(0)
                    } else {
                        prob.p_steps(mode_idx, prev_c, sc).max(0)
                    };
                    cum_s[i + 1] = cum_s[i].saturating_add(ls);
                    cum_f[i + 1] = cum_f[i].saturating_add(prob.p_fuel(mode_idx, prev_c, sc).max(0));
                    prev_c = sc;
                }
                let mut best_ti: Option<usize> = None;
                let mut best_tcost = i64::MAX;
                for i in 1..=k {
                    let eod_f = prob.fuel_limit - (cum_f[k] - cum_f[i]);
                    if eod_f < topup_line + 12 {
                        continue;
                    }
                    let cell_i = prob.spot_cell[ord[i - 1] as usize];
                    let mut td = INF_DIST;
                    for ti in 0..prob.num_tankers {
                        let d = prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], cell_i);
                        if d < td {
                            td = d;
                        }
                    }
                    let wait_s = (td - cum_s[i]).max(0);
                    if td < INF_DIST && wait_s <= 6 && cum_s[k] + wait_s <= prob.day_steps {
                        let cost = (wait_s as i64) * 100 + (td as i64) * 3 - (eod_f as i64);
                        if cost < best_tcost {
                            best_tcost = cost;
                            best_ti = Some(i);
                        }
                    }
                }
                if let Some(bi) = best_ti {
                    st.mid_refuel[aid][0] = bi as i16;
                    total_rf_used += 1;
                }
            }
            normalize_refuels(&mut st, aid);
        }
    }
    // Exact O(ka * kb) joint 2-patrol rendezvous optimizer for single-Tanker fleets!
    if prob.num_tankers == 1 {
        let mut rf1_ps: Vec<usize> = Vec::with_capacity(4);
        for p in 0..np {
            let aid = prob.patrol_ids[p];
            let has_single_rf = snap.p_need_rf.get(p).copied().unwrap_or(0) == 1
                || (eod_topup && st.mid_refuel[aid][0] >= 0 && st.mid_refuel[aid][1] < 0);
            if has_single_rf && st.len[aid] >= 1 {
                rf1_ps.push(p);
            }
        }
        if rf1_ps.len() == 2 {
            let pa = rf1_ps[0];
            let pb = rf1_ps[1];
            let aid_a = prob.patrol_ids[pa];
            let aid_b = prob.patrol_ids[pb];
            let ma = snap.p_modes.get(pa).copied().unwrap_or(0) as usize;
            let mb = snap.p_modes.get(pb).copied().unwrap_or(0) as usize;
            let ka = st.len[aid_a] as usize;
            let kb = st.len[aid_b] as usize;
            let sfa = prob.agent_fuel[aid_a];
            let sfb = prob.agent_fuel[aid_b];
            let tc0 = prob.agent_cell[prob.tanker_ids[0]];
            let ds = prob.day_steps;

            let mut csa = [0i32; MAX_SPOTS + 1];
            let mut cfa = [0i32; MAX_SPOTS + 1];
            let mut prev = prob.agent_cell[aid_a];
            for i in 0..ka {
                let sc = prob.spot_cell[st.route[aid_a][i] as usize];
                let lsa = if i == 0 {
                    first_leg_steps(prob, ma, prev, sc).max(0)
                } else {
                    prob.p_steps(ma, prev, sc).max(0)
                };
                csa[i + 1] = csa[i].saturating_add(lsa);
                cfa[i + 1] = cfa[i].saturating_add(prob.p_fuel(ma, prev, sc).max(0));
                prev = sc;
            }
            let mut csb = [0i32; MAX_SPOTS + 1];
            let mut cfb = [0i32; MAX_SPOTS + 1];
            prev = prob.agent_cell[aid_b];
            for j in 0..kb {
                let sc = prob.spot_cell[st.route[aid_b][j] as usize];
                let lsb = if j == 0 {
                    first_leg_steps(prob, mb, prev, sc).max(0)
                } else {
                    prob.p_steps(mb, prev, sc).max(0)
                };
                csb[j + 1] = csb[j].saturating_add(lsb);
                cfb[j + 1] = cfb[j].saturating_add(prob.p_fuel(mb, prev, sc).max(0));
                prev = sc;
            }

            let build_anchors = |aid_x: usize, mx: usize, kx: usize, sfx: i32, cs: &[i32], cf: &[i32], pass: usize| {
                let mut ord_u16 = [0u16; MAX_SPOTS];
                for z in 0..kx {
                    ord_u16[z] = st.route[aid_x][z] as u16;
                }
                let mut list: Vec<(i16, i32, i32, i32)> = Vec::with_capacity(kx * 2);
                for i in 0..kx {
                    let cfi = cf[i];
                    let rem_f = cf[kx] - cfi;
                    let c_prev = if i == 0 {
                        prob.agent_cell[aid_x]
                    } else {
                        prob.spot_cell[st.route[aid_x][i - 1] as usize]
                    };
                    let mut pre_s = cs[i];
                    let mut suf_s = cs[kx] - cs[i];
                    let ok_v = if pass == 0 {
                        if cfi <= sfx && rem_f <= prob.fuel_limit {
                            true
                        } else if mx != 1 && cfi <= sfx + 16 && rem_f <= prob.fuel_limit + 16 {
                            let po = if cfi <= sfx {
                                Some((cs[i], cfi))
                            } else {
                                min_steps_mixed_modes(prob, prob.agent_cell[aid_x], &ord_u16[..i], mx, sfx)
                            };
                            let so = if rem_f <= prob.fuel_limit {
                                Some((cs[kx] - cs[i], rem_f))
                            } else {
                                min_steps_mixed_modes(prob, c_prev, &ord_u16[i..kx], mx, prob.fuel_limit)
                            };
                            if let (Some((ps, _)), Some((ss, _))) = (po, so) {
                                pre_s = ps;
                                suf_s = ss;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        cfi <= sfx + 4 && rem_f <= prob.fuel_limit + 6
                    };
                    if ok_v {
                        list.push((i as i16, c_prev, pre_s, suf_s));
                    }
                    let ncf = cf[i + 1];
                    let ok_m = if pass == 0 {
                        cfi < sfx
                            && (rem_f > prob.fuel_limit || ncf > sfx)
                            && (cf[kx] - ncf) <= prob.fuel_limit
                    } else {
                        cfi <= sfx + 2 && (cf[kx] - ncf) <= prob.fuel_limit + 6
                    };
                    if ok_m {
                        let c_dst = prob.spot_cell[st.route[aid_x][i] as usize];
                        let lf = (ncf - cfi).max(1);
                        let ls = (cs[i + 1] - cs[i]).max(1);
                        let f_min = ((cf[kx] - prob.fuel_limit) - cfi).clamp(1, lf);
                        let f_max = (sfx - cfi).clamp(f_min, lf);
                        let d_prev = prob.t_steps(tc0, c_prev);
                        let d_dst = prob.t_steps(tc0, c_dst);
                        let f_in = if d_dst < d_prev { f_max } else { f_min };
                        let t_m = (cs[i] + (ls * f_in) / lf).max(1);
                        let mc = if f_in * 2 >= lf { c_dst } else { c_prev };
                        list.push(((i + 1) as i16, mc, t_m, (cs[kx] - t_m).max(0)));
                    }
                }
                list
            };

            let mut best_pair: Option<(i16, i16)> = None;
            let mut best_key = (i32::MAX, i32::MAX, i32::MAX);
            for pass in 0..2 {
                let cands_a = build_anchors(aid_a, ma, ka, sfa, &csa, &cfa, pass);
                let cands_b = build_anchors(aid_b, mb, kb, sfb, &csb, &cfb, pass);
                for &(anch_a, ca, ta, rem_a) in &cands_a {
                    let da = prob.t_steps(tc0, ca);
                    if da >= INF_DIST {
                        continue;
                    }
                    for &(anch_b, cb, tb, rem_b) in &cands_b {
                        let db = prob.t_steps(tc0, cb);
                        if db >= INF_DIST {
                            continue;
                        }
                        let d_ab = prob.t_steps(ca, cb);
                        let d_ba = prob.t_steps(cb, ca);

                        let mut ov_ab = i32::MAX / 2;
                        let mut ms_ab = i32::MAX / 2;
                        let mut wt_ab = i32::MAX / 2;
                        if d_ab < INF_DIST {
                            let done_a = 1.max(ta.max(da));
                            let fin_a = done_a + rem_a;
                            let fin_b = 1.max(tb.max(done_a + d_ab)) + rem_b;
                            ov_ab = (fin_a - ds).max(0) + (fin_b - ds).max(0);
                            ms_ab = fin_a.max(fin_b);
                            wt_ab = (done_a - ta).max(0) + (done_a + d_ab - tb).max(0);
                        }
                        let mut ov_ba = i32::MAX / 2;
                        let mut ms_ba = i32::MAX / 2;
                        let mut wt_ba = i32::MAX / 2;
                        if d_ba < INF_DIST {
                            let done_b = 1.max(tb.max(db));
                            let fin_b = done_b + rem_b;
                            let fin_a = 1.max(ta.max(done_b + d_ba)) + rem_a;
                            ov_ba = (fin_b - ds).max(0) + (fin_a - ds).max(0);
                            ms_ba = fin_a.max(fin_b);
                            wt_ba = (done_b - tb).max(0) + (done_b + d_ba - ta).max(0);
                        }
                        let key = if (ov_ab, ms_ab, wt_ab) <= (ov_ba, ms_ba, wt_ba) {
                            (ov_ab, ms_ab, wt_ab)
                        } else {
                            (ov_ba, ms_ba, wt_ba)
                        };
                        if key < best_key {
                            best_key = key;
                            best_pair = Some((anch_a, anch_b));
                        }
                    }
                }
                if best_pair.is_some() {
                    break;
                }
            }
            if let Some((bia, bib)) = best_pair {
                st.mid_refuel[aid_a] = [bia, -1];
                st.mid_refuel[aid_b] = [bib, -1];
                normalize_refuels(&mut st, aid_a);
                normalize_refuels(&mut st, aid_b);
            }
        }
    }
    st
}

#[inline]
pub(super) fn plan_signature(plan: &FlatPlan, num_agents: usize) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let na = num_agents.min(MAX_AGENTS);
    for a in 0..na {
        let lo = plan.offsets[a].max(0) as usize;
        let hi = (plan.offsets[a + 1].max(0) as usize).min(plan.total_len).min(plan.kinds.len());
        h ^= (hi.saturating_sub(lo)) as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        for i in lo..hi {
            h ^= ((plan.kinds[i] as u64) << 8) ^ (plan.vals[i] as u16 as u64);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}
