use super::*;

pub fn mutate_candidate(
    prob: &SolverProblem,
    src: &CandidateState,
    dst: &mut CandidateState,
    op_type: usize,
    rng: &mut SplitMix64,
) -> bool {
    dst.copy_active_from(src, prob.num_agents);
    if prob.num_patrols == 0 || prob.num_spots == 0 {
        return false;
    }

    let mut assigned_cnt = [0i32; MAX_SPOTS];
    let mut total_assigned = 0usize;
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        for i in 0..dst.len[aid] as usize {
            assigned_cnt[dst.route[aid][i] as usize] += 1;
            total_assigned += 1;
        }
    }

    let has_spot = |st: &CandidateState, aid: usize, s: usize| -> bool {
        for i in 0..st.len[aid] as usize {
            if st.route[aid][i] as usize == s {
                return true;
            }
        }
        false
    };

    if op_type == 0 {
        let mut aid = prob.patrol_ids[rng.rand_int(prob.num_patrols)];
        let len_a = dst.len[aid] as usize;
        let anchor_cell = if len_a > 0 {
            let pick_i = rng.rand_int(len_a + 1);
            if pick_i == 0 {
                prob.agent_cell[aid]
            } else {
                prob.spot_cell[dst.route[aid][pick_i - 1] as usize]
            }
        } else {
            prob.agent_cell[aid]
        };

        let mut chosen_s: Option<usize> = None;
        if rng.rand_f64() < 0.72 {
            let mut near_cands = [0usize; 8];
            let mut ncc = 0usize;
            for rk in 0..prob.num_spots {
                let s = prob.near_spot(anchor_cell, rk);
                if assigned_cnt[s] < prob.spot_stock[s]
                    && !has_spot(dst, aid, s)
                    && !prob.agent_daily_coll[aid].get(s as i32)
                {
                    near_cands[ncc] = s;
                    ncc += 1;
                    if ncc >= 6 {
                        break;
                    }
                }
            }
            if ncc > 0 {
                chosen_s = Some(near_cands[rng.rand_int(ncc)]);
            }
        }

        if chosen_s.is_none() {
            let mut cands = [0usize; MAX_SPOTS];
            let mut cc = 0usize;
            for s in 0..prob.num_spots {
                if assigned_cnt[s] < prob.spot_stock[s] {
                    cands[cc] = s;
                    cc += 1;
                }
            }
            if cc == 0 {
                return false;
            }
            let s = cands[rng.rand_int(cc)];
            if has_spot(dst, aid, s) || prob.agent_daily_coll[aid].get(s as i32) {
                let mut ok = false;
                for &cand_id in &prob.patrol_ids[..prob.num_patrols] {
                    if !has_spot(dst, cand_id, s) && !prob.agent_daily_coll[cand_id].get(s as i32) {
                        aid = cand_id;
                        ok = true;
                        break;
                    }
                }
                if !ok {
                    return false;
                }
            }
            chosen_s = Some(s);
        }

        let s = chosen_s.unwrap();
        let len = dst.len[aid] as usize;
        if len >= MAX_SPOTS - 1 {
            return false;
        }
        let mut best_pos = rng.rand_int(len + 1);
        if len > 0 && rng.rand_f64() < 0.80 {
            let sc = prob.spot_cell[s];
            let mut best_delta = INF_DIST;
            for pos in 0..=len {
                let prev_c = if pos == 0 {
                    prob.agent_cell[aid]
                } else {
                    prob.spot_cell[dst.route[aid][pos - 1] as usize]
                };
                let mut delta = prob.p_steps(0, prev_c, sc);
                if pos < len {
                    let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                    delta += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if delta < best_delta {
                    best_delta = delta;
                    best_pos = pos;
                }
            }
        }
        dst.insert_visit(aid, best_pos, s as i16);
        return true;
    }

    if op_type == 1 {
        let mut nonempty = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                nonempty[nc] = aid;
                nc += 1;
            }
        }
        if nc == 0 {
            return false;
        }
        let aid = nonempty[rng.rand_int(nc)];
        let len = dst.len[aid] as usize;
        let pos = rng.rand_int(len);
        dst.remove_visit(aid, pos);
        return true;
    }

    if op_type == 2 {
        let mut cand = [0usize; MAX_AGENTS];
        let mut cc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] >= 2 {
                cand[cc] = aid;
                cc += 1;
            }
        }
        if cc == 0 {
            return false;
        }
        let aid = cand[rng.rand_int(cc)];
        let len = dst.len[aid] as usize;
        if len >= 3 && rng.rand_f64() < 0.25 {
            let before = dst.route[aid];
            shorten_solo_route(prob, dst, aid);
            if dst.route[aid][..len] != before[..len] {
                return true;
            }
        }
        let mut i = rng.rand_int(len);
        let mut j = rng.rand_int(len);
        if i == j {
            j = (i + 1) % len;
        }
        if i > j {
            std::mem::swap(&mut i, &mut j);
        }
        if rng.rand_f64() < 0.5 {
            dst.reverse_visits(aid, i, j);
        } else {
            dst.rotate_visits(aid, i, j);
        }
        return true;
    }

    if op_type == 3 && prob.num_patrols >= 2 {
        let mut nonempty = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                nonempty[nc] = aid;
                nc += 1;
            }
        }
        if nc == 0 {
            return false;
        }
        let aid_a = nonempty[rng.rand_int(nc)];
        let pos_a = rng.rand_int(dst.len[aid_a] as usize);
        let s = dst.route[aid_a][pos_a];
        let su = s as usize;
        let mut aid_b = prob.patrol_ids[rng.rand_int(prob.num_patrols)];
        if aid_b == aid_a {
            aid_b = prob.patrol_ids[(rng.rand_int(prob.num_patrols - 1) + 1) % prob.num_patrols];
            if aid_b == aid_a {
                return false;
            }
        }
        if has_spot(dst, aid_b, su) || prob.agent_daily_coll[aid_b].get(s as i32) {
            return false;
        }
        dst.remove_visit(aid_a, pos_a);

        let lb = dst.len[aid_b] as usize;
        let mut best_pos = 0usize;
        if lb > 0 {
            let sc = prob.spot_cell[su];
            let mut best_d = INF_DIST;
            for pos in 0..=lb {
                let prev_c = if pos == 0 {
                    prob.agent_cell[aid_b]
                } else {
                    prob.spot_cell[dst.route[aid_b][pos - 1] as usize]
                };
                let mut d = prob.p_steps(0, prev_c, sc);
                if pos < lb {
                    let nxt_c = prob.spot_cell[dst.route[aid_b][pos] as usize];
                    d += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if d < best_d {
                    best_d = d;
                    best_pos = pos;
                }
            }
        }
        dst.insert_visit(aid_b, best_pos, s);
        return true;
    }

    if op_type == 4 && prob.num_patrols >= 2 {
        let mut nonempty = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                nonempty[nc] = aid;
                nc += 1;
            }
        }
        if nc < 2 {
            return false;
        }
        let idx_a = rng.rand_int(nc);
        let idx_b = (idx_a + 1 + rng.rand_int(nc - 1)) % nc;
        let aid_a = nonempty[idx_a];
        let aid_b = nonempty[idx_b];
        let pa = rng.rand_int(dst.len[aid_a] as usize);
        let pb = rng.rand_int(dst.len[aid_b] as usize);
        let sa = dst.route[aid_a][pa];
        let sb = dst.route[aid_b][pb];
        if sa == sb {
            return false;
        }
        if has_spot(dst, aid_a, sb as usize) || has_spot(dst, aid_b, sa as usize) {
            return false;
        }
        if prob.agent_daily_coll[aid_a].get(sb as i32)
            || prob.agent_daily_coll[aid_b].get(sa as i32)
        {
            return false;
        }
        if rng.rand_f64() < 0.65 {
            dst.remove_visit(aid_a, pa);
            let rla = dst.len[aid_a] as usize;
            let mut bpa = 0usize;
            let mut bda = INF_DIST;
            let sc_b = prob.spot_cell[sb as usize];
            for pos in 0..=rla {
                let prev_c = if pos == 0 {
                    prob.agent_cell[aid_a]
                } else {
                    prob.spot_cell[dst.route[aid_a][pos - 1] as usize]
                };
                let mut d = prob.p_steps(0, prev_c, sc_b);
                if pos < rla {
                    let nxt_c = prob.spot_cell[dst.route[aid_a][pos] as usize];
                    d += prob.p_steps(0, sc_b, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if d < bda {
                    bda = d;
                    bpa = pos;
                }
            }
            dst.insert_visit(aid_a, bpa, sb);

            dst.remove_visit(aid_b, pb);
            let rlb = dst.len[aid_b] as usize;
            let mut bpb = 0usize;
            let mut bdb = INF_DIST;
            let sc_a = prob.spot_cell[sa as usize];
            for pos in 0..=rlb {
                let prev_c = if pos == 0 {
                    prob.agent_cell[aid_b]
                } else {
                    prob.spot_cell[dst.route[aid_b][pos - 1] as usize]
                };
                let mut d = prob.p_steps(0, prev_c, sc_a);
                if pos < rlb {
                    let nxt_c = prob.spot_cell[dst.route[aid_b][pos] as usize];
                    d += prob.p_steps(0, sc_a, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                }
                if d < bdb {
                    bdb = d;
                    bpb = pos;
                }
            }
            dst.insert_visit(aid_b, bpb, sa);
        } else {
            dst.replace_visit(aid_a, pa, sb);
            dst.replace_visit(aid_b, pb, sa);
        }
        return true;
    }

    if op_type == 5 {
        let mut used_chains = BitMask256::default();
        let mut chain_cnt = [0i32; MAX_CHAINS];
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            for i in 0..dst.len[aid] as usize {
                let ch = prob.spot_chain[dst.route[aid][i] as usize];
                used_chains.set(ch);
                let chu = ch as usize;
                if chu < MAX_CHAINS {
                    chain_cnt[chu] += 1;
                }
            }
        }
        let mut uncov_new = [0usize; MAX_SPOTS];
        let mut uc_new = 0usize;
        let mut uncov_daily = [0usize; MAX_SPOTS];
        let mut uc_daily = 0usize;
        let mut uncov_any = [0usize; MAX_SPOTS];
        let mut uc_any = 0usize;
        for s in 0..prob.num_spots {
            if assigned_cnt[s] < prob.spot_stock[s] {
                let ch = prob.spot_chain[s];
                uncov_any[uc_any] = s;
                uc_any += 1;
                if !used_chains.get(ch) {
                    uncov_daily[uc_daily] = s;
                    uc_daily += 1;
                    if !prob.match_chain_mask.get(ch) || prob.rescue_priority_mask.get(ch) {
                        uncov_new[uc_new] = s;
                        uc_new += 1;
                    }
                }
            }
        }
        let new_s = if uc_new > 0 && (uc_daily == 0 || rng.rand_f64() < 0.75) {
            uncov_new[rng.rand_int(uc_new)]
        } else if uc_daily > 0 {
            uncov_daily[rng.rand_int(uc_daily)]
        } else if uc_any > 0 {
            uncov_any[rng.rand_int(uc_any)]
        } else {
            return false;
        };
        let mut est_t = [0i32; MAX_AGENTS];
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            est_t[aid] = approx_route_steps(prob, dst, aid);
        }
        let mut elig = [0usize; MAX_AGENTS];
        let mut ec = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if !has_spot(dst, aid, new_s) && !prob.agent_daily_coll[aid].get(new_s as i32) {
                elig[ec] = aid;
                ec += 1;
            }
        }
        if ec == 0 {
            return false;
        }

        let mut best_aid = elig[rng.rand_int(ec)];
        if rng.rand_f64() < 0.65 {
            let mut best_cost = INF_DIST;
            for &aid in &elig[..ec] {
                let mut d = prob.p_steps(0, prob.agent_cell[aid], prob.spot_cell[new_s]);
                for i in 0..dst.len[aid] as usize {
                    d = d.min(prob.p_steps(
                        0,
                        prob.spot_cell[dst.route[aid][i] as usize],
                        prob.spot_cell[new_s],
                    ));
                }
                let over = (est_t[aid] + d - prob.day_steps).max(0);
                let cost = d + over * 12;
                if cost < best_cost {
                    best_cost = cost;
                    best_aid = aid;
                }
            }
        }

        let len = dst.len[best_aid] as usize;
        let mut bpos = 0usize;
        let mut bdel = INF_DIST;
        let sc = prob.spot_cell[new_s];
        for pos in 0..=len {
            let prev_c = if pos == 0 {
                prob.agent_cell[best_aid]
            } else {
                prob.spot_cell[dst.route[best_aid][pos - 1] as usize]
            };
            let mut d = prob.p_steps(0, prev_c, sc);
            if pos < len {
                let nxt_c = prob.spot_cell[dst.route[best_aid][pos] as usize];
                d += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
            }
            if d < bdel {
                bdel = d;
                bpos = pos;
            }
        }

        let mut dup_pos = [0usize; MAX_SPOTS];
        let mut dc = 0usize;
        for i in 0..len {
            let chu = prob.spot_chain[dst.route[best_aid][i] as usize] as usize;
            if chu < MAX_CHAINS && chain_cnt[chu] >= 2 {
                dup_pos[dc] = i;
                dc += 1;
            }
        }
        let mut rel_aid_opt: Option<usize> = None;
        if dc > 0 && len > 0 && (uc_daily > 0) && rng.rand_f64() < 0.70 {
            dst.replace_visit(best_aid, dup_pos[rng.rand_int(dc)], new_s as i16);
        } else if est_t[best_aid] + bdel <= prob.day_steps + 2 && len < MAX_SPOTS - 1 {
            dst.insert_visit(best_aid, bpos, new_s as i16);
        } else if len > 0 {
            let rpos = if dc > 0 { dup_pos[rng.rand_int(dc)] } else { rng.rand_int(len) };
            let evicted_s = dst.route[best_aid][rpos] as usize;
            dst.replace_visit(best_aid, rpos, new_s as i16);
            // Ejection chain: if we evicted a unique chain spot, relocate it to another patrol!
            let ev_ch = prob.spot_chain[evicted_s] as usize;
            if uc_daily > 0 && ev_ch < MAX_CHAINS && chain_cnt[ev_ch] <= 1 && prob.num_patrols >= 2 {
                let ev_cell = prob.spot_cell[evicted_s];
                let mut best_rel: Option<(usize, usize)> = None;
                let mut best_rel_cost = INF_DIST;
                for &aid2 in &prob.patrol_ids[..prob.num_patrols] {
                    if aid2 == best_aid
                        || has_spot(dst, aid2, evicted_s)
                        || prob.agent_daily_coll[aid2].get(evicted_s as i32)
                        || (dst.len[aid2] as usize) >= MAX_SPOTS - 1
                    {
                        continue;
                    }
                    let l2 = dst.len[aid2] as usize;
                    for p2 in 0..=l2 {
                        let prev2 = if p2 == 0 {
                            prob.agent_cell[aid2]
                        } else {
                            prob.spot_cell[dst.route[aid2][p2 - 1] as usize]
                        };
                        let mut d2 = prob.p_steps(0, prev2, ev_cell);
                        if d2 >= INF_DIST {
                            continue;
                        }
                        if p2 < l2 {
                            let nxt2 = prob.spot_cell[dst.route[aid2][p2] as usize];
                            let dn = prob.p_steps(0, ev_cell, nxt2);
                            let do_ = prob.p_steps(0, prev2, nxt2);
                            if dn >= INF_DIST || do_ >= INF_DIST {
                                continue;
                            }
                            d2 += dn - do_;
                        }
                        let over2 = (est_t[aid2] + d2 - prob.day_steps).max(0);
                        let c2 = d2 + over2 * 14;
                        if c2 < best_rel_cost {
                            best_rel_cost = c2;
                            best_rel = Some((aid2, p2));
                        }
                    }
                }
                if let Some((aid2, p2)) = best_rel {
                    dst.insert_visit(aid2, p2, evicted_s as i16);
                    rel_aid_opt = Some(aid2);
                }
            }
        } else if len < MAX_SPOTS - 1 {
            dst.insert_visit(best_aid, 0, new_s as i16);
        } else {
            return false;
        }
        if prob.num_tankers > 0 {
            let mut chk_aids = [best_aid, 0];
            let chk_cnt = if let Some(a2) = rel_aid_opt {
                chk_aids[1] = a2;
                2
            } else {
                1
            };
            for &chk_aid in &chk_aids[..chk_cnt] {
                let l_chk = dst.len[chk_aid] as usize;
                if l_chk >= 2 && dst.mid_refuel[chk_aid][0] < 0 {
                    let mut ef_need = 0i32;
                    let mut cur_c = prob.agent_cell[chk_aid];
                    for idx in 0..l_chk {
                        let sc_i = prob.spot_cell[dst.route[chk_aid][idx] as usize];
                        ef_need = ef_need.saturating_add(prob.p_fuel(0, cur_c, sc_i));
                        cur_c = sc_i;
                    }
                    if ef_need > prob.agent_fuel[chk_aid] {
                        dst.mid_refuel[chk_aid][0] = ((l_chk / 2) as i16).max(1);
                        normalize_refuels(dst, chk_aid);
                    }
                }
            }
        }
        return true;
    }

    if op_type == 6 && prob.num_patrols >= 2 {
        let aid_a = prob.patrol_ids[rng.rand_int(prob.num_patrols)];
        let mut aid_b =
            prob.patrol_ids[(rng.rand_int(prob.num_patrols - 1) + 1) % prob.num_patrols];
        if aid_a == aid_b {
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                if aid != aid_a {
                    aid_b = aid;
                    break;
                }
            }
        }
        let la = dst.len[aid_a] as usize;
        let lb = dst.len[aid_b] as usize;
        let pa = rng.rand_int(la + 1);
        let pb = rng.rand_int(lb + 1);
        let mut tmp_a = [0i16; MAX_SPOTS];
        let mut tmp_b = [0i16; MAX_SPOTS];
        let mut na = pa;
        let mut nb = pb;
        tmp_a[..pa].copy_from_slice(&dst.route[aid_a][..pa]);
        for i in pb..lb {
            let s = dst.route[aid_b][i];
            if !tmp_a[..na].contains(&s) && !prob.agent_daily_coll[aid_a].get(s as i32) {
                if na == u8::MAX as usize {
                    return false;
                }
                tmp_a[na] = s;
                na += 1;
            }
        }
        tmp_b[..pb].copy_from_slice(&dst.route[aid_b][..pb]);
        for i in pa..la {
            let s = dst.route[aid_a][i];
            if !tmp_b[..nb].contains(&s) && !prob.agent_daily_coll[aid_b].get(s as i32) {
                if nb == u8::MAX as usize {
                    return false;
                }
                tmp_b[nb] = s;
                nb += 1;
            }
        }
        dst.len[aid_a] = na as u8;
        dst.route[aid_a][..na].copy_from_slice(&tmp_a[..na]);
        dst.len[aid_b] = nb as u8;
        dst.route[aid_b][..nb].copy_from_slice(&tmp_b[..nb]);
        dst.remap_anchors(aid_a, |i| (i < pa).then_some(i));
        dst.remap_anchors(aid_b, |i| (i < pb).then_some(i));
        return true;
    }

    if op_type == 7 && prob.num_tankers > 0 {
        let mut pri = [0usize; MAX_AGENTS];
        let mut pc = 0usize;
        for &ca in &prob.patrol_ids[..prob.num_patrols] {
            if prob.agent_fuel[ca] < prob.today_refuel_line || dst.len[ca] >= 3 {
                pri[pc] = ca;
                pc += 1;
            }
        }
        let aid = if pc > 0 && rng.rand_f64() < 0.45 {
            pri[rng.rand_int(pc)]
        } else {
            prob.patrol_ids[rng.rand_int(prob.num_patrols)]
        };
        let len = dst.len[aid] as usize;
        let slot = if dst.mid_refuel[aid][0] >= 0 && len >= 2 && rng.rand_f64() < 0.45 {
            1
        } else {
            0
        };
        if dst.mid_refuel[aid][slot] >= 0 && rng.rand_f64() < 0.40 {
            dst.mid_refuel[aid][slot] = -1;
        } else {
            dst.mid_refuel[aid][slot] = rng.rand_int(len + 1) as i16;
        }
        normalize_refuels(dst, aid);

        if dst.mid_refuel[aid][0] >= 0
            && (dst.len[aid] as usize) < MAX_SPOTS - 1
            && (prob.agent_fuel[aid] < prob.today_refuel_line || rng.rand_f64() < 0.70)
        {
            let mut used_ch = BitMask256::default();
            for &pa in &prob.patrol_ids[..prob.num_patrols] {
                for i in 0..dst.len[pa] as usize {
                    used_ch.set(prob.spot_chain[dst.route[pa][i] as usize]);
                }
            }
            let max_burst = if prob.agent_fuel[aid] < prob.today_refuel_line { 4 } else { 2 };
            let mut est_steps = approx_route_steps(prob, dst, aid);
            for _ in 0..max_burst {
                let alen = dst.len[aid] as usize;
                if alen >= MAX_SPOTS - 1 {
                    break;
                }
                let mut bval = -1.0f64;
                let mut bs: Option<usize> = None;
                let mut bp = 0usize;
                let mut bdel = 0i32;
                for s in 0..prob.num_spots {
                    let ch = prob.spot_chain[s];
                    if assigned_cnt[s] >= prob.spot_stock[s] || used_ch.get(ch) {
                        continue;
                    }
                    if has_spot(dst, aid, s) || prob.agent_daily_coll[aid].get(s as i32) {
                        continue;
                    }
                    let prize =
                        if !prob.match_chain_mask.get(ch) || prob.rescue_priority_mask.get(ch) {
                            12_000.0
                        } else {
                            3_500.0
                        };
                    let sc = prob.spot_cell[s];
                    for pos in 0..=alen {
                        let prev_c = if pos == 0 {
                            prob.agent_cell[aid]
                        } else {
                            prob.spot_cell[dst.route[aid][pos - 1] as usize]
                        };
                        let mut d = prob.p_steps(0, prev_c, sc);
                        if d >= INF_DIST {
                            continue;
                        }
                        if pos < alen {
                            let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                            d += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                        }
                        if est_steps + d > prob.day_steps + 4 {
                            continue;
                        }
                        let v = prize / (d as f64).max(1.0);
                        if v > bval {
                            bval = v;
                            bs = Some(s);
                            bp = pos;
                            bdel = d;
                        }
                    }
                }
                if let Some(s_ins) = bs {
                    dst.insert_visit(aid, bp, s_ins as i16);
                    assigned_cnt[s_ins] += 1;
                    used_ch.set(prob.spot_chain[s_ins]);
                    est_steps += bdel;
                } else {
                    break;
                }
            }
        }
        return true;
    }

    if op_type == 9 {
        // Op 9: Cross-Patrol GTSP Same-Chain Branch Transfer + Freed-Budget Insertion
        if !prob.has_multi_spot_chains {
            return false;
        }
        let has_alt_branch_any = |st: &CandidateState, src_aid: usize, s_old: usize| -> bool {
            let ch = prob.spot_chain[s_old];
            for s_alt in 0..prob.num_spots {
                if s_alt != s_old
                    && prob.spot_chain[s_alt] == ch
                    && assigned_cnt[s_alt] < prob.spot_stock[s_alt]
                {
                    for &ab in &prob.patrol_ids[..prob.num_patrols] {
                        if !has_spot(st, ab, s_alt)
                            && !prob.agent_daily_coll[ab].get(s_alt as i32)
                            && (ab == src_aid || (st.len[ab] as usize) < MAX_SPOTS - 1)
                        {
                            return true;
                        }
                    }
                }
            }
            false
        };

        let mut elig_cnt = 0usize;
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let len = dst.len[aid] as usize;
            for pos in 0..len {
                let s_old = dst.route[aid][pos] as usize;
                if has_alt_branch_any(dst, aid, s_old) {
                    elig_cnt += 1;
                }
            }
        }
        if elig_cnt == 0 {
            return false;
        }

        let pick = rng.rand_int(elig_cnt);
        let mut chosen_aid = 0usize;
        let mut chosen_pos = 0usize;
        let mut cur_idx = 0usize;
        'find_elig: for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let len = dst.len[aid] as usize;
            for pos in 0..len {
                let s_old = dst.route[aid][pos] as usize;
                if has_alt_branch_any(dst, aid, s_old) {
                    if cur_idx == pick {
                        chosen_aid = aid;
                        chosen_pos = pos;
                        break 'find_elig;
                    }
                    cur_idx += 1;
                }
            }
        }

        let s_old = dst.route[chosen_aid][chosen_pos] as usize;
        let ch = prob.spot_chain[s_old];
        dst.remove_visit(chosen_aid, chosen_pos);
        assigned_cnt[s_old] -= 1;

        let allow_cross = prob.num_patrols >= 2 && rng.rand_f64() < 0.70;
        let mut best_choice: Option<(usize, usize, usize)> = None;
        let mut best_cost = (i32::MAX, i32::MAX);

        for &aid_b in &prob.patrol_ids[..prob.num_patrols] {
            if !allow_cross && aid_b != chosen_aid {
                continue;
            }
            let rem_len = dst.len[aid_b] as usize;
            if rem_len >= MAX_SPOTS - 1 {
                continue;
            }
            let cur_est_b = approx_route_steps(prob, dst, aid_b);
            let leg_m = if prob.agent_fuel[aid_b] < prob.today_refuel_line && dst.mid_refuel[aid_b][0] < 0 {
                1usize
            } else {
                0usize
            };
            for s_alt in 0..prob.num_spots {
                if s_alt == s_old
                    || prob.spot_chain[s_alt] != ch
                    || assigned_cnt[s_alt] >= prob.spot_stock[s_alt]
                    || has_spot(dst, aid_b, s_alt)
                    || prob.agent_daily_coll[aid_b].get(s_alt as i32)
                {
                    continue;
                }
                let sc = prob.spot_cell[s_alt];
                for ins_pos in 0..=rem_len {
                    let prev = if ins_pos == 0 {
                        prob.agent_cell[aid_b]
                    } else {
                        prob.spot_cell[dst.route[aid_b][ins_pos - 1] as usize]
                    };
                    let ds1 = prob.p_steps(leg_m, prev, sc);
                    let df1 = prob.p_fuel(leg_m, prev, sc);
                    if ds1 >= INF_DIST {
                        continue;
                    }
                    let (d_step, d_fuel) = if ins_pos < rem_len {
                        let nxt = prob.spot_cell[dst.route[aid_b][ins_pos] as usize];
                        let ds2 = prob.p_steps(leg_m, sc, nxt);
                        let df2 = prob.p_fuel(leg_m, sc, nxt);
                        let ds_old = prob.p_steps(leg_m, prev, nxt);
                        let df_old = prob.p_fuel(leg_m, prev, nxt);
                        if ds2 >= INF_DIST || ds_old >= INF_DIST {
                            continue;
                        }
                        (ds1 + ds2 - ds_old, df1 + df2 - df_old)
                    } else {
                        (ds1, df1)
                    };
                    let over_b = (cur_est_b + d_step - prob.day_steps).max(0);
                    let cost = (d_step + over_b * 12, d_fuel);
                    if cost < best_cost {
                        best_cost = cost;
                        best_choice = Some((aid_b, s_alt, ins_pos));
                    }
                }
            }
        }

        let Some((best_aid_b, best_alt, best_pos)) = best_choice else {
            return false;
        };
        dst.insert_visit(best_aid_b, best_pos, best_alt as i16);
        assigned_cnt[best_alt] += 1;

        // If cross-patrol transfer freed step budget on chosen_aid, try inserting an uncovered chain!
        if best_aid_b != chosen_aid && (dst.len[chosen_aid] as usize) < MAX_SPOTS - 1 {
            let mut cov_now = BitMask256::default();
            for &pa in &prob.patrol_ids[..prob.num_patrols] {
                for i in 0..dst.len[pa] as usize {
                    cov_now.set(prob.spot_chain[dst.route[pa][i] as usize]);
                }
            }
            let est_a = approx_route_steps(prob, dst, chosen_aid);
            let a_len = dst.len[chosen_aid] as usize;
            let mut best_u: Option<(usize, usize)> = None;
            let mut best_u_d = INF_DIST;
            for su in 0..prob.num_spots {
                let chu = prob.spot_chain[su];
                if cov_now.get(chu)
                    || assigned_cnt[su] >= prob.spot_stock[su]
                    || has_spot(dst, chosen_aid, su)
                    || prob.agent_daily_coll[chosen_aid].get(su as i32)
                {
                    continue;
                }
                let scu = prob.spot_cell[su];
                for pos in 0..=a_len {
                    let prev = if pos == 0 {
                        prob.agent_cell[chosen_aid]
                    } else {
                        prob.spot_cell[dst.route[chosen_aid][pos - 1] as usize]
                    };
                    let mut d = prob.p_steps(0, prev, scu);
                    if d >= INF_DIST {
                        continue;
                    }
                    if pos < a_len {
                        let nxt = prob.spot_cell[dst.route[chosen_aid][pos] as usize];
                        d += prob.p_steps(0, scu, nxt) - prob.p_steps(0, prev, nxt);
                    }
                    if est_a + d <= prob.day_steps + 2 && d < best_u_d {
                        best_u_d = d;
                        best_u = Some((su, pos));
                    }
                }
            }
            if let Some((su, pos)) = best_u {
                dst.insert_visit(chosen_aid, pos, su as i16);
            }
        }
        return true;
    }

    if op_type == OP_UDON_RUIN_REPAIR {
        return mutate_udon_ruin_repair(prob, dst, &mut assigned_cnt, total_assigned, rng);
    }

    if op_type != 8 {
        return false;
    }

    // Op 8: Uncovered-Anchor Spatial (Shaw) Ruin + Fuel/Refuel-Aware Regret-2 GTSP Repair
    let mut ch_cnt = [0i32; MAX_CHAINS];
    let mut pre_cov = BitMask256::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for i in 0..dst.len[aid] as usize {
            let spu = dst.route[aid][i] as usize;
            let chu = prob.spot_chain[spu] as usize;
            pre_cov.set(chu as i32);
            if chu < MAX_CHAINS {
                ch_cnt[chu] += 1;
            }
        }
    }
    let mut anchor_cell = -1i32;
    if rng.rand_f64() < 0.60 {
        let mut uncov_s = [0usize; MAX_SPOTS];
        let mut usc = 0usize;
        for s in 0..prob.num_spots {
            if assigned_cnt[s] < prob.spot_stock[s] && !pre_cov.get(prob.spot_chain[s]) {
                uncov_s[usc] = s;
                usc += 1;
            }
        }
        if usc > 0 {
            anchor_cell = prob.spot_cell[uncov_s[rng.rand_int(usc)]];
        }
    }

    let k_rm = total_assigned.min(2 + rng.rand_int(5));
    for _ in 0..k_rm {
        if anchor_cell >= 0 && rng.rand_f64() < 0.75 {
            let mut b_rm: Option<(usize, usize)> = None;
            let mut b_dist = INF_DIST;
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                for i in 0..dst.len[aid] as usize {
                    let spu = dst.route[aid][i] as usize;
                    let chu = prob.spot_chain[spu] as usize;
                    let mut d = prob.p_steps(0, anchor_cell, prob.spot_cell[spu]);
                    if chu < MAX_CHAINS && ch_cnt[chu] >= 2 {
                        d -= 8;
                    }
                    d += rng.rand_int(5) as i32;
                    if d < b_dist {
                        b_dist = d;
                        b_rm = Some((aid, i));
                    }
                }
            }
            if let Some((aid, pos)) = b_rm {
                let rm_s = dst.route[aid][pos] as usize;
                assigned_cnt[rm_s] -= 1;
                let chu = prob.spot_chain[rm_s] as usize;
                if chu < MAX_CHAINS {
                    ch_cnt[chu] -= 1;
                }
                dst.remove_visit(aid, pos);
                continue;
            }
        }
        let mut ne = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                ne[nc] = aid;
                nc += 1;
            }
        }
        if nc == 0 {
            break;
        }
        let aid = ne[rng.rand_int(nc)];
        let len = dst.len[aid] as usize;
        let mut dpos = [0usize; MAX_SPOTS];
        let mut dc = 0usize;
        for i in 0..len {
            let chu = prob.spot_chain[dst.route[aid][i] as usize] as usize;
            if chu < MAX_CHAINS && ch_cnt[chu] >= 2 {
                dpos[dc] = i;
                dc += 1;
            }
        }
        let pos = if dc > 0 && rng.rand_f64() < 0.50 {
            dpos[rng.rand_int(dc)]
        } else {
            rng.rand_int(len)
        };
        let rm_s = dst.route[aid][pos] as usize;
        assigned_cnt[rm_s] -= 1;
        let chu = prob.spot_chain[rm_s] as usize;
        if chu < MAX_CHAINS {
            ch_cnt[chu] -= 1;
        }
        dst.remove_visit(aid, pos);
    }

    let mut est_t = [0i32; MAX_AGENTS];
    let mut est_f = [0i32; MAX_AGENTS];
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        est_t[aid] = approx_route_steps(prob, dst, aid);
        if dst.mid_refuel[aid][0] >= 0 && prob.num_tankers > 0 {
            est_f[aid] = prob.fuel_limit;
        } else {
            let mut burn = 0i32;
            let mut prev = prob.agent_cell[aid];
            for i in 0..dst.len[aid] as usize {
                let sc = prob.spot_cell[dst.route[aid][i] as usize];
                let bf = prob.p_fuel(1, prev, sc);
                if bf < INF_DIST {
                    burn += bf;
                }
                prev = sc;
            }
            est_f[aid] = (prob.agent_fuel[aid] - burn).max(0);
        }
    }

    let mut cov_ch = BitMask256::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for i in 0..dst.len[aid] as usize {
            cov_ch.set(prob.spot_chain[dst.route[aid][i] as usize]);
        }
    }
    let use_regret = rng.rand_f64() < 0.65;
    for _ in 0..=k_rm + 2 {
        let mut best_score = -1.0f64;
        let mut b_aid: Option<usize> = None;
        let mut b_s = 0usize;
        let mut b_pos = 0usize;
        let mut b_d = 0i32;
        let mut b_df = 0i32;

        if use_regret {
            let mut best_regret = i32::MIN;
            for ch in 0..prob.num_chains {
                if cov_ch.get(ch as i32) {
                    continue;
                }
                let mut best1 = INF_DIST;
                let mut best2 = INF_DIST;
                let mut c1: Option<(usize, usize, usize, i32, i32)> = None;
                let mut best1_aid = usize::MAX;
                for s in 0..prob.num_spots {
                    if prob.spot_chain[s] != ch as i32 || assigned_cnt[s] >= prob.spot_stock[s] {
                        continue;
                    }
                    let sc = prob.spot_cell[s];
                    for &aid in &prob.patrol_ids[..prob.num_patrols] {
                        if has_spot(dst, aid, s)
                            || prob.agent_daily_coll[aid].get(s as i32)
                            || dst.len[aid] as usize >= MAX_SPOTS - 1
                        {
                            continue;
                        }
                        let len = dst.len[aid] as usize;
                        let mut aid_best = INF_DIST;
                        let mut aid_cand: Option<(usize, i32, i32)> = None;
                        for pos in 0..=len {
                            let prev_c = if pos == 0 {
                                prob.agent_cell[aid]
                            } else {
                                prob.spot_cell[dst.route[aid][pos - 1] as usize]
                            };
                            let m_use = if est_f[aid] < 16 { 1 } else { 0 };
                            let mut d = prob.p_steps(m_use, prev_c, sc);
                            let mut df = prob.p_fuel(m_use, prev_c, sc);
                            if d >= INF_DIST {
                                continue;
                            }
                            if pos < len {
                                let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                                d += prob.p_steps(m_use, sc, nxt_c)
                                    - prob.p_steps(m_use, prev_c, nxt_c);
                                df += prob.p_fuel(m_use, sc, nxt_c)
                                    - prob.p_fuel(m_use, prev_c, nxt_c);
                            }
                            if df > est_f[aid] && prob.num_tankers == 0 {
                                continue;
                            }
                            let ref_pen = if df > est_f[aid] { 8 } else { 0 };
                            let over = (est_t[aid] + d + ref_pen - prob.day_steps).max(0);
                            if over > 6 {
                                continue;
                            }
                            let eff_c = d + ref_pen + over * 14;
                            if eff_c < aid_best {
                                aid_best = eff_c;
                                aid_cand = Some((pos, d, df.max(0)));
                            }
                        }
                        if let Some((pos, d, df)) = aid_cand {
                            if aid_best < best1 {
                                if best1_aid != aid {
                                    best2 = best1;
                                }
                                best1 = aid_best;
                                best1_aid = aid;
                                c1 = Some((aid, s, pos, d, df));
                            } else if aid != best1_aid && aid_best < best2 {
                                best2 = aid_best;
                            }
                        }
                    }
                }
                if let Some((aid, s, pos, d, df)) = c1 {
                    let new_b = if !prob.match_chain_mask.get(ch as i32)
                        || prob.rescue_priority_mask.get(ch as i32)
                    {
                        500
                    } else {
                        0
                    };
                    let reg = (best2.min(180) - best1) * 4 - best1 + new_b + rng.rand_int(5) as i32;
                    if reg > best_regret {
                        best_regret = reg;
                        b_aid = Some(aid);
                        b_s = s;
                        b_pos = pos;
                        b_d = d;
                        b_df = df;
                    }
                }
            }
        }

        if b_aid.is_none() {
            for s in 0..prob.num_spots {
                if assigned_cnt[s] >= prob.spot_stock[s] {
                    continue;
                }
                let ch = prob.spot_chain[s];
                let prize = if !cov_ch.get(ch) {
                    if !prob.match_chain_mask.get(ch) || prob.rescue_priority_mask.get(ch) {
                        40_000.0
                    } else {
                        8_000.0
                    }
                } else {
                    14.0
                };
                let sc = prob.spot_cell[s];
                for &aid in &prob.patrol_ids[..prob.num_patrols] {
                    if has_spot(dst, aid, s)
                        || prob.agent_daily_coll[aid].get(s as i32)
                        || dst.len[aid] as usize >= MAX_SPOTS - 1
                    {
                        continue;
                    }
                    let len = dst.len[aid] as usize;
                    let m_use = if est_f[aid] < 16 { 1 } else { 0 };
                    for pos in 0..=len {
                        let prev_c = if pos == 0 {
                            prob.agent_cell[aid]
                        } else {
                            prob.spot_cell[dst.route[aid][pos - 1] as usize]
                        };
                        let mut d = prob.p_steps(m_use, prev_c, sc);
                        let mut df = prob.p_fuel(m_use, prev_c, sc);
                        if d >= INF_DIST {
                            continue;
                        }
                        if pos < len {
                            let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                            d += prob.p_steps(m_use, sc, nxt_c)
                                - prob.p_steps(m_use, prev_c, nxt_c);
                            df += prob.p_fuel(m_use, sc, nxt_c)
                                - prob.p_fuel(m_use, prev_c, nxt_c);
                        }
                        if df > est_f[aid] && prob.num_tankers == 0 {
                            continue;
                        }
                        let over = (est_t[aid] + d - prob.day_steps).max(0);
                        if over > 8 {
                            continue;
                        }
                        let val = prize / ((d + over * 12) as f64 + rng.rand_f64() * 0.5).max(1.0);
                        if val > best_score {
                            best_score = val;
                            b_aid = Some(aid);
                            b_s = s;
                            b_pos = pos;
                            b_d = d;
                            b_df = df.max(0);
                        }
                    }
                }
            }
        }

        if let Some(aid) = b_aid {
            dst.insert_visit(aid, b_pos, b_s as i16);
            est_t[aid] += b_d;
            if b_df > est_f[aid] && prob.num_tankers > 0 {
                if dst.mid_refuel[aid][0] < 0 {
                    dst.mid_refuel[aid][0] = 0;
                    normalize_refuels(dst, aid);
                }
                est_f[aid] = (prob.fuel_limit - b_df).max(0);
            } else {
                est_f[aid] = (est_f[aid] - b_df).max(0);
            }
            assigned_cnt[b_s] += 1;
            cov_ch.set(prob.spot_chain[b_s]);
        } else {
            break;
        }
    }
    true
}

pub(crate) const OP_UDON_RUIN_REPAIR: usize = 13;

/// Brand-preserving multi-spot udon ruin/repair operator for Stage-1 SA once `daily_chains == ceiling`.
/// Ruins 3..=8 visits (spatial cluster around uncollected stock, worst-detour spokes, or patrol segment),
/// restores every previously covered brand via Regret-2 GTSP + 2-opt shortening, then greedily packs
/// highest-density udon spots into the freed step/fuel slack.
pub(super) fn mutate_udon_ruin_repair(
    prob: &SolverProblem,
    dst: &mut CandidateState,
    assigned_cnt: &mut [i32; MAX_SPOTS],
    total_assigned: usize,
    rng: &mut SplitMix64,
) -> bool {
    if prob.num_patrols == 0 || prob.num_spots == 0 || total_assigned == 0 {
        return false;
    }

    let has_spot = |st: &CandidateState, aid: usize, s: usize| -> bool {
        for i in 0..st.len[aid] as usize {
            if st.route[aid][i] as usize == s {
                return true;
            }
        }
        false
    };

    let mut ch_cnt = [0i32; MAX_CHAINS];
    let mut pre_cov = BitMask256::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for i in 0..dst.len[aid] as usize {
            let spu = dst.route[aid][i] as usize;
            let ch = prob.spot_chain[spu];
            pre_cov.set(ch);
            if ch >= 0 && (ch as usize) < MAX_CHAINS {
                ch_cnt[ch as usize] += 1;
            }
        }
    }

    let ruin_pick = rng.rand_int(20);
    let mut removed_cnt = 0usize;

    let mut used_cluster_ruin = false;
    if ruin_pick < 9 {
        let mut uncoll = [0usize; MAX_SPOTS];
        let mut uc = 0usize;
        for s in 0..prob.num_spots {
            if assigned_cnt[s] < prob.spot_stock[s]
                && prob.patrol_ids[..prob.num_patrols].iter().any(|&aid| {
                    !prob.agent_daily_coll[aid].get(s as i32) && !has_spot(dst, aid, s)
                })
            {
                uncoll[uc] = s;
                uc += 1;
            }
        }
        if uc > 0 {
            used_cluster_ruin = true;
            let anchor_cell = prob.spot_cell[uncoll[rng.rand_int(uc)]];
            let k_rm = total_assigned.min(3 + rng.rand_int(6));
            for _ in 0..k_rm {
                let mut b_rm: Option<(usize, usize)> = None;
                let mut b_dist = INF_DIST;
                for &aid in &prob.patrol_ids[..prob.num_patrols] {
                    for i in 0..dst.len[aid] as usize {
                        let spu = dst.route[aid][i] as usize;
                        let chu = prob.spot_chain[spu] as usize;
                        let mut d = prob.p_steps(0, anchor_cell, prob.spot_cell[spu]);
                        if d >= INF_DIST {
                            d = 400;
                        }
                        if chu < MAX_CHAINS && ch_cnt[chu] >= 2 {
                            d -= 6;
                        }
                        d += rng.rand_int(4) as i32;
                        if d < b_dist {
                            b_dist = d;
                            b_rm = Some((aid, i));
                        }
                    }
                }
                if let Some((aid, pos)) = b_rm {
                    let rm_s = dst.route[aid][pos] as usize;
                    assigned_cnt[rm_s] -= 1;
                    let chu = prob.spot_chain[rm_s] as usize;
                    if chu < MAX_CHAINS {
                        ch_cnt[chu] -= 1;
                    }
                    dst.remove_visit(aid, pos);
                    removed_cnt += 1;
                } else {
                    break;
                }
            }
        }
    }

    if !used_cluster_ruin && ruin_pick < 16 {
        let k_rm = total_assigned.min(3 + rng.rand_int(5));
        for _ in 0..k_rm {
            let mut b_rm: Option<(usize, usize)> = None;
            let mut b_detour = i32::MIN;
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                let len = dst.len[aid] as usize;
                for i in 0..len {
                    let spu = dst.route[aid][i] as usize;
                    let sc = prob.spot_cell[spu];
                    let prev_c = if i == 0 {
                        prob.agent_cell[aid]
                    } else {
                        prob.spot_cell[dst.route[aid][i - 1] as usize]
                    };
                    let mut detour = prob.p_steps(0, prev_c, sc);
                    if detour >= INF_DIST {
                        detour = 500;
                    } else if i + 1 < len {
                        let nxt_c = prob.spot_cell[dst.route[aid][i + 1] as usize];
                        let d_sn = prob.p_steps(0, sc, nxt_c);
                        let d_pn = prob.p_steps(0, prev_c, nxt_c);
                        if d_sn < INF_DIST && d_pn < INF_DIST {
                            detour += d_sn - d_pn;
                        }
                    }
                    let chu = prob.spot_chain[spu] as usize;
                    if chu < MAX_CHAINS && ch_cnt[chu] >= 2 {
                        detour += 8;
                    }
                    detour += rng.rand_int(4) as i32;
                    if detour > b_detour {
                        b_detour = detour;
                        b_rm = Some((aid, i));
                    }
                }
            }
            if let Some((aid, pos)) = b_rm {
                let rm_s = dst.route[aid][pos] as usize;
                assigned_cnt[rm_s] -= 1;
                let chu = prob.spot_chain[rm_s] as usize;
                if chu < MAX_CHAINS {
                    ch_cnt[chu] -= 1;
                }
                dst.remove_visit(aid, pos);
                removed_cnt += 1;
            } else {
                break;
            }
        }
    } else if !used_cluster_ruin {
        let mut ne = [0usize; MAX_AGENTS];
        let mut nc = 0usize;
        for &aid in &prob.patrol_ids[..prob.num_patrols] {
            if dst.len[aid] > 0 {
                ne[nc] = aid;
                nc += 1;
            }
        }
        if nc == 0 {
            return false;
        }
        let n_pick = if nc >= 2 && rng.rand_f64() < 0.45 { 2 } else { 1 };
        let i0 = rng.rand_int(nc);
        let picked = if n_pick == 2 {
            let i1 = (i0 + 1 + rng.rand_int(nc - 1)) % nc;
            [ne[i0], ne[i1]]
        } else {
            [ne[i0], ne[i0]]
        };
        for &aid in &picked[..n_pick] {
            let len = dst.len[aid] as usize;
            if len == 0 {
                continue;
            }
            let seg = if n_pick == 1 {
                len.min(3 + rng.rand_int(5))
            } else {
                len.min(2 + rng.rand_int(4))
            };
            let start = rng.rand_int(len - seg + 1);
            for _ in 0..seg {
                let rm_s = dst.route[aid][start] as usize;
                assigned_cnt[rm_s] -= 1;
                let chu = prob.spot_chain[rm_s] as usize;
                if chu < MAX_CHAINS {
                    ch_cnt[chu] -= 1;
                }
                dst.remove_visit(aid, start);
                removed_cnt += 1;
            }
        }
    }

    if removed_cnt == 0 {
        return false;
    }

    let eval_patrol_slack = |st: &CandidateState, aid: usize| -> (i32, i32, i32) {
        let len = st.len[aid] as usize;
        let r0 = st.mid_refuel[aid][0];
        let r1 = st.mid_refuel[aid][1];
        let has_tk = prob.num_tankers > 0;
        let mut t = 0i32;
        let mut f = prob.agent_fuel[aid];
        let mut pre_f_slack = prob.fuel_limit;
        let mut prev = prob.agent_cell[aid];
        for i in 0..len {
            if has_tk && (i as i16 == r0 || i as i16 == r1) {
                pre_f_slack = pre_f_slack.min(f);
                t += 6;
                f = prob.fuel_limit;
            }
            let sc = prob.spot_cell[st.route[aid][i] as usize];
            let m = if f < 16 { 1 } else { 0 };
            let ds = prob.p_steps(m, prev, sc);
            let df = prob.p_fuel(m, prev, sc);
            t += if ds >= INF_DIST { 100 } else { ds };
            if df < INF_DIST {
                f = (f - df).max(0);
            }
            prev = sc;
        }
        if has_tk && (len as i16 == r0 || len as i16 == r1) {
            pre_f_slack = pre_f_slack.min(f);
            t += 6;
            f = prob.fuel_limit;
        }
        (t, f, pre_f_slack)
    };

    let mut est_t = [0i32; MAX_AGENTS];
    let mut est_f = [0i32; MAX_AGENTS];
    let mut est_pre_f = [0i32; MAX_AGENTS];
    let mut cov_ch = BitMask256::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        let (t_a, f_a, pf_a) = eval_patrol_slack(dst, aid);
        est_t[aid] = t_a;
        est_f[aid] = f_a;
        est_pre_f[aid] = pf_a;
        for i in 0..dst.len[aid] as usize {
            cov_ch.set(prob.spot_chain[dst.route[aid][i] as usize]);
        }
    }

    // Phase 2a: Restore every brand from `pre_cov` via Regret-2 GTSP across all patrols and branches.
    for _ in 0..prob.num_chains {
        let mut any_missing = false;
        for k in 0..4 {
            if (pre_cov.w[k] & !cov_ch.w[k]) != 0 {
                any_missing = true;
                break;
            }
        }
        if !any_missing {
            break;
        }
        let mut b_pick: Option<(usize, usize, usize, i32)> = None;
        for relax_over in [false, true] {
            let mut best_regret = i32::MIN;
            for ch in 0..prob.num_chains {
                let chi = ch as i32;
                if !pre_cov.get(chi) || cov_ch.get(chi) {
                    continue;
                }
                let mut best1 = INF_DIST;
                let mut best2 = INF_DIST;
                let mut c1: Option<(usize, usize, usize, i32)> = None;
                let mut best1_aid = usize::MAX;
                for s in 0..prob.num_spots {
                    if prob.spot_chain[s] != chi || assigned_cnt[s] >= prob.spot_stock[s] {
                        continue;
                    }
                    let sc = prob.spot_cell[s];
                    for &aid in &prob.patrol_ids[..prob.num_patrols] {
                        if has_spot(dst, aid, s)
                            || prob.agent_daily_coll[aid].get(s as i32)
                            || dst.len[aid] as usize >= MAX_SPOTS - 1
                        {
                            continue;
                        }
                        let len = dst.len[aid] as usize;
                        let m_use = if est_f[aid] < 16 { 1 } else { 0 };
                        let mut aid_best = INF_DIST;
                        let mut aid_cand: Option<(usize, i32)> = None;
                        for pos in 0..=len {
                            let prev_c = if pos == 0 {
                                prob.agent_cell[aid]
                            } else {
                                prob.spot_cell[dst.route[aid][pos - 1] as usize]
                            };
                            let ds1 = prob.p_steps(m_use, prev_c, sc);
                            let df1 = prob.p_fuel(m_use, prev_c, sc);
                            if ds1 >= INF_DIST || df1 >= INF_DIST {
                                continue;
                            }
                            let (d, df) = if pos < len {
                                let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                                let ds2 = prob.p_steps(m_use, sc, nxt_c);
                                let dso = prob.p_steps(m_use, prev_c, nxt_c);
                                let df2 = prob.p_fuel(m_use, sc, nxt_c);
                                let dfo = prob.p_fuel(m_use, prev_c, nxt_c);
                                if ds2 >= INF_DIST
                                    || dso >= INF_DIST
                                    || df2 >= INF_DIST
                                    || dfo >= INF_DIST
                                {
                                    continue;
                                }
                                (ds1 + ds2 - dso, df1 + df2 - dfo)
                            } else {
                                (ds1, df1)
                            };
                            if df > est_f[aid] && prob.num_tankers == 0 {
                                continue;
                            }
                            let ref_pen = if df > est_f[aid] { 8 } else { 0 };
                            let over = (est_t[aid] + d + ref_pen - prob.day_steps).max(0);
                            if !relax_over && over > 8 {
                                continue;
                            }
                            let eff_c = d + ref_pen + over * 16 + df.max(0) / 4;
                            if eff_c < aid_best {
                                aid_best = eff_c;
                                aid_cand = Some((pos, df.max(0)));
                            }
                        }
                        if let Some((pos, df)) = aid_cand {
                            if aid_best < best1 {
                                if best1_aid != aid {
                                    best2 = best1;
                                }
                                best1 = aid_best;
                                best1_aid = aid;
                                c1 = Some((aid, s, pos, df));
                            } else if aid != best1_aid && aid_best < best2 {
                                best2 = aid_best;
                            }
                        }
                    }
                }
                if let Some((aid, s, pos, df)) = c1 {
                    let reg = (best2.min(180) - best1) * 4 - best1 + rng.rand_int(3) as i32;
                    if reg > best_regret {
                        best_regret = reg;
                        b_pick = Some((aid, s, pos, df));
                    }
                }
            }
            if b_pick.is_some() {
                break;
            }
        }
        let Some((b_aid, b_s, b_pos, b_df)) = b_pick else {
            return false;
        };
        dst.insert_visit(b_aid, b_pos, b_s as i16);
        assigned_cnt[b_s] += 1;
        cov_ch.set(prob.spot_chain[b_s]);
        if b_df > est_f[b_aid] && prob.num_tankers > 0 && dst.mid_refuel[b_aid][0] < 0 {
            dst.mid_refuel[b_aid][0] = if prob.agent_fuel[b_aid] < prob.today_refuel_line {
                0
            } else {
                (dst.len[b_aid] / 2).max(1) as i16
            };
            normalize_refuels(dst, b_aid);
        }
        let (t_a, f_a, pf_a) = eval_patrol_slack(dst, b_aid);
        est_t[b_aid] = t_a;
        est_f[b_aid] = f_a;
        est_pre_f[b_aid] = pf_a;
    }

    for k in 0..4 {
        if (pre_cov.w[k] & !cov_ch.w[k]) != 0 {
            return false;
        }
    }

    // 2-opt shorten restored brand routes before packing udons into the newly freed step slack.
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        if dst.len[aid] >= 3 {
            shorten_solo_route(prob, dst, aid);
        }
        let (t_a, f_a, pf_a) = eval_patrol_slack(dst, aid);
        est_t[aid] = t_a;
        est_f[aid] = f_a;
        est_pre_f[aid] = pf_a;
    }

    // Phase 2b: Greedy multi-spot udon-density packing within strict step/fuel slack.
    let max_pack = (removed_cnt + 8).min(24);
    let mut packed_patrol = [false; MAX_AGENTS];
    for _ in 0..max_pack {
        let mut best_cost = i32::MAX;
        let mut best_ins: Option<(usize, usize, usize, bool)> = None;
        for s in 0..prob.num_spots {
            if assigned_cnt[s] >= prob.spot_stock[s] {
                continue;
            }
            let sc = prob.spot_cell[s];
            let uncov_bonus = if !cov_ch.get(prob.spot_chain[s]) { -10_000 } else { 0 };
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                if est_t[aid] > prob.day_steps
                    || has_spot(dst, aid, s)
                    || prob.agent_daily_coll[aid].get(s as i32)
                    || dst.len[aid] as usize >= MAX_SPOTS - 1
                {
                    continue;
                }
                let len = dst.len[aid] as usize;
                let m_use = if est_f[aid] < 16 { 1 } else { 0 };
                let r_last = dst.mid_refuel[aid][1].max(dst.mid_refuel[aid][0]);
                for pos in 0..=len {
                    let prev_c = if pos == 0 {
                        prob.agent_cell[aid]
                    } else {
                        prob.spot_cell[dst.route[aid][pos - 1] as usize]
                    };
                    let ds1 = prob.p_steps(m_use, prev_c, sc);
                    let df1 = prob.p_fuel(m_use, prev_c, sc);
                    if ds1 >= INF_DIST || df1 >= INF_DIST {
                        continue;
                    }
                    let (d_step, d_fuel) = if pos < len {
                        let nxt_c = prob.spot_cell[dst.route[aid][pos] as usize];
                        let ds2 = prob.p_steps(m_use, sc, nxt_c);
                        let dso = prob.p_steps(m_use, prev_c, nxt_c);
                        let df2 = prob.p_fuel(m_use, sc, nxt_c);
                        let dfo = prob.p_fuel(m_use, prev_c, nxt_c);
                        if ds2 >= INF_DIST
                            || dso >= INF_DIST
                            || df2 >= INF_DIST
                            || dfo >= INF_DIST
                        {
                            continue;
                        }
                        (ds1 + ds2 - dso, df1 + df2 - dfo)
                    } else {
                        (ds1, df1)
                    };
                    let pre_refuel_free =
                        prob.num_tankers > 0 && r_last >= 0 && (pos as i16) <= r_last;
                    let (ref_pen, eff_df, needs_ref) = if pre_refuel_free {
                        if d_fuel > est_pre_f[aid] {
                            continue;
                        }
                        (0, 0, false)
                    } else if d_fuel <= est_f[aid] {
                        (0, d_fuel.max(0), false)
                    } else if prob.num_tankers > 0 && dst.mid_refuel[aid][0] < 0 {
                        (8, 0, true)
                    } else {
                        continue;
                    };
                    if est_t[aid] + d_step + ref_pen > prob.day_steps {
                        continue;
                    }
                    let cost = uncov_bonus
                        + (d_step + ref_pen) * 4
                        + eff_df
                        + rng.rand_int(3) as i32;
                    if cost < best_cost {
                        best_cost = cost;
                        best_ins = Some((aid, s, pos, needs_ref));
                    }
                }
            }
        }
        let Some((b_aid, b_s, b_pos, needs_ref)) = best_ins else {
            break;
        };
        dst.insert_visit(b_aid, b_pos, b_s as i16);
        assigned_cnt[b_s] += 1;
        cov_ch.set(prob.spot_chain[b_s]);
        if needs_ref && prob.num_tankers > 0 && dst.mid_refuel[b_aid][0] < 0 {
            dst.mid_refuel[b_aid][0] = (dst.len[b_aid] / 2).max(1) as i16;
            normalize_refuels(dst, b_aid);
        }
        let (t_a, f_a, pf_a) = eval_patrol_slack(dst, b_aid);
        est_t[b_aid] = t_a;
        est_f[b_aid] = f_a;
        est_pre_f[b_aid] = pf_a;
        packed_patrol[b_aid] = true;
    }

    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        if packed_patrol[aid] && dst.len[aid] >= 3 {
            shorten_solo_route(prob, dst, aid);
        }
    }
    true
}
