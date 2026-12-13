use super::*;

/// Fast next-day Held-Karp feasibility probe for solo 2-day rolling-horizon lookahead.
/// Returns `(max_feasible_chains, neg_min_full_step_overflow)` without `decode_and_score` overhead.
pub fn eval_next_day_hk_feasibility(
    prob: &SolverProblem,
    init_state_opt: Option<&CandidateState>,
    budget_ms: f64,
    seed: u64,
    threads: usize,
) -> (i32, i32) {
    if prob.num_patrols < 2 || prob.day_steps <= 0 || prob.apsp_steps.is_empty() || budget_ms <= 1.0
    {
        return (0, -999);
    }
    let view = ActiveProblemView::build(prob);
    if view.nc == 0 {
        return (0, 0);
    }

    let nt = threads.clamp(1, 8);
    let np = prob.num_patrols;
    let nc = view.nc;
    let ds = prob.day_steps;
    let refuel_overhead = if prob.num_tankers == 0 {
        0
    } else if prob.num_tankers == 1 {
        9
    } else {
        6
    };
    let rf_cap = if prob.num_tankers == 0 {
        0
    } else {
        (prob.num_tankers as i32) * ((ds / 15).clamp(2, 6))
    };
    let deadline = Instant::now() + Duration::from_secs_f64(budget_ms / 1000.0);
    let mut results = vec![(0i32, -999i32); nt];

    thread::scope(|scope| {
        for (tid, slot) in results.iter_mut().enumerate() {
            let view_ref = &view;
            scope.spawn(move || {
                let mut rng = SplitMix64::new(
                    seed ^ 0x4C4F_4F4B_484B_3236u64
                        ^ ((tid as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                );
                let mut scratch = HkScratch::new();
                let mode_idx = if prob.num_tankers == 0 {
                    tid & 1
                } else if tid % 4 == 3 {
                    1usize
                } else {
                    0usize
                };
                let seed_tid = match tid % 4 {
                    0 => 0usize,
                    1 => 6usize,
                    2 => 3usize,
                    _ => 1usize,
                };
                let mut st = init_partition_worker(
                    prob,
                    view_ref,
                    init_state_opt,
                    None,
                    seed_tid,
                    mode_idx,
                    refuel_overhead,
                    &mut rng,
                    &mut scratch,
                );
                let (mut cur_sc, s_ov0, f_ov0, rf_ov0, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                let mut best_feas_c = if s_ov0 == 0 && f_ov0 == 0 && rf_ov0 == 0 {
                    st.cov_cnt
                } else {
                    0
                };
                let mut min_full_ov = if st.cov_cnt == nc as i32 {
                    s_ov0 + f_ov0 + rf_ov0 * 16
                } else {
                    999
                };
                let mut best_full_spots: Vec<Vec<u16>> = if st.cov_cnt == nc as i32 {
                    st.p_spots.clone()
                } else {
                    Vec::new()
                };

                let t_start = 180_000.0f64;
                let t_end = 1_500.0f64;
                let mut temp = t_start;
                let start_inst = Instant::now();
                let mut iter = 0u64;

                while best_feas_c < nc as i32 {
                    if (iter & 31) == 0 {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        let frac = (now.duration_since(start_inst).as_secs_f64()
                            / (budget_ms / 1000.0))
                            .clamp(0.0, 1.0);
                        temp = t_start * (t_end / t_start).powf(frac);
                    }
                    iter += 1;

                    let mut ov_ps = [0usize; MAX_AGENTS];
                    let mut ov_cnt = 0usize;
                    for p in 0..np {
                        if st.p_eval[p].eff_steps > ds && !st.p_chains[p].is_empty() {
                            ov_ps[ov_cnt] = p;
                            ov_cnt += 1;
                        }
                    }

                    let roll = rng.rand_int(100);
                    let moved = if roll < 45 {
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 75 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        if st.p_chains[p1].is_empty() {
                            false
                        } else {
                            let mut p2 = rng.rand_int(np - 1);
                            if p2 >= p1 {
                                p2 += 1;
                            }
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let cidx = st.p_chains[p1][pos1];
                            let old_sp = st.p_spots[p1][pos1];
                            let new_sp = best_spot_for_patrol(
                                prob,
                                view_ref,
                                cidx,
                                prob.patrol_ids[p2],
                                &st.p_spots[p2],
                                mode_idx,
                            );
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];
                            st.remove_chain_at(view_ref, p1, pos1);
                            st.add_chain(view_ref, p2, cidx, new_sp);
                            st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, &mut scratch);
                            st.p_eval[p2] = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, &mut scratch);
                            let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                            if new_sc >= cur_sc || rng.rand_f64() < (((new_sc - cur_sc) as f64) / temp).exp() {
                                cur_sc = new_sc;
                                if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                    best_feas_c = st.cov_cnt;
                                }
                                if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                    min_full_ov = s_ov + f_ov + rf_ov * 16;
                                    best_full_spots = st.p_spots.clone();
                                }
                                true
                            } else {
                                let last2 = st.p_chains[p2].len() - 1;
                                st.remove_chain_at(view_ref, p2, last2);
                                st.add_chain(view_ref, p1, cidx, old_sp);
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                false
                            }
                        }
                    } else if roll < 68 {
                        if let Some((s_ov, f_ov, rf_ov)) = try_two_patrol_repartition(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            true,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        ) {
                            if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                best_feas_c = st.cov_cnt;
                            }
                            if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                min_full_ov = s_ov + f_ov + rf_ov * 16;
                                best_full_spots = st.p_spots.clone();
                            }
                            true
                        } else {
                            false
                        }
                    } else if roll < 86 {
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 70 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        let mut p2 = rng.rand_int(np - 1);
                        if p2 >= p1 {
                            p2 += 1;
                        }
                        if st.p_chains[p1].is_empty() || st.p_chains[p2].is_empty() {
                            false
                        } else {
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let pos2 = rng.rand_int(st.p_chains[p2].len());
                            let c1 = st.p_chains[p1][pos1];
                            let s1_old = st.p_spots[p1][pos1];
                            let c2 = st.p_chains[p2][pos2];
                            let s2_old = st.p_spots[p2][pos2];
                            let s1_new = best_spot_for_patrol(prob, view_ref, c1, prob.patrol_ids[p2], &st.p_spots[p2], mode_idx);
                            let s2_new = best_spot_for_patrol(prob, view_ref, c2, prob.patrol_ids[p1], &st.p_spots[p1], mode_idx);
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];
                            st.p_chains[p1][pos1] = c2;
                            st.p_spots[p1][pos1] = s2_new;
                            st.assign_p[c2] = p1 as i8;
                            st.assign_s[c2] = s2_new;
                            st.p_chains[p2][pos2] = c1;
                            st.p_spots[p2][pos2] = s1_new;
                            st.assign_p[c1] = p2 as i8;
                            st.assign_s[c1] = s1_new;
                            st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, &mut scratch);
                            st.p_eval[p2] = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, &mut scratch);
                            let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                            if new_sc >= cur_sc || rng.rand_f64() < (((new_sc - cur_sc) as f64) / temp).exp() {
                                cur_sc = new_sc;
                                if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                    best_feas_c = st.cov_cnt;
                                }
                                if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                    min_full_ov = s_ov + f_ov + rf_ov * 16;
                                    best_full_spots = st.p_spots.clone();
                                }
                                true
                            } else {
                                st.p_chains[p1][pos1] = c1;
                                st.p_spots[p1][pos1] = s1_old;
                                st.assign_p[c1] = p1 as i8;
                                st.assign_s[c1] = s1_old;
                                st.p_chains[p2][pos2] = c2;
                                st.p_spots[p2][pos2] = s2_old;
                                st.assign_p[c2] = p2 as i8;
                                st.assign_s[c2] = s2_old;
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                false
                            }
                        }
                    } else if np >= 3 {
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 75 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        let mut p2 = rng.rand_int(np - 1);
                        if p2 >= p1 {
                            p2 += 1;
                        }
                        let mut p3 = rng.rand_int(np - 2);
                        let (lo, hi) = if p1 < p2 { (p1, p2) } else { (p2, p1) };
                        if p3 >= lo {
                            p3 += 1;
                        }
                        if p3 >= hi {
                            p3 += 1;
                        }
                        if st.p_chains[p1].is_empty() || st.p_chains[p2].is_empty() {
                            false
                        } else {
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let pos2 = rng.rand_int(st.p_chains[p2].len());
                            let c1 = st.p_chains[p1][pos1];
                            let s1_old = st.p_spots[p1][pos1];
                            let c2 = st.p_chains[p2][pos2];
                            let s2_old = st.p_spots[p2][pos2];
                            let s1_new = best_spot_for_patrol(prob, view_ref, c1, prob.patrol_ids[p2], &st.p_spots[p2], mode_idx);
                            let s2_new = best_spot_for_patrol(prob, view_ref, c2, prob.patrol_ids[p3], &st.p_spots[p3], mode_idx);
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];
                            let old_ev3 = st.p_eval[p3];
                            st.remove_chain_at(view_ref, p1, pos1);
                            st.p_chains[p2][pos2] = c1;
                            st.p_spots[p2][pos2] = s1_new;
                            st.assign_p[c1] = p2 as i8;
                            st.assign_s[c1] = s1_new;
                            st.assign_p[c2] = -1;
                            st.cov_cnt -= 1;
                            if view_ref.is_new_match[c2] { st.new_match_cnt -= 1; }
                            st.add_chain(view_ref, p3, c2, s2_new);
                            st.cov_cnt += 1;
                            if view_ref.is_new_match[c1] { st.new_match_cnt += 1; }
                            st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, &mut scratch);
                            st.p_eval[p2] = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, &mut scratch);
                            st.p_eval[p3] = eval_patrol_hk(prob, p3, &st.p_spots[p3], mode_idx, refuel_overhead, &mut scratch);
                            let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                            if new_sc >= cur_sc || rng.rand_f64() < (((new_sc - cur_sc) as f64) / temp).exp() {
                                cur_sc = new_sc;
                                if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                    best_feas_c = st.cov_cnt;
                                }
                                if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                    min_full_ov = s_ov + f_ov + rf_ov * 16;
                                    best_full_spots = st.p_spots.clone();
                                }
                                true
                            } else {
                                let last3 = st.p_chains[p3].len() - 1;
                                st.remove_chain_at(view_ref, p3, last3);
                                st.p_chains[p2][pos2] = c2;
                                st.p_spots[p2][pos2] = s2_old;
                                st.assign_p[c2] = p2 as i8;
                                st.assign_s[c2] = s2_old;
                                st.cov_cnt += 1;
                                if view_ref.is_new_match[c2] { st.new_match_cnt += 1; }
                                st.assign_p[c1] = -1;
                                st.cov_cnt -= 1;
                                if view_ref.is_new_match[c1] { st.new_match_cnt -= 1; }
                                st.add_chain(view_ref, p1, c1, s1_old);
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                st.p_eval[p3] = old_ev3;
                                false
                            }
                        }
                    } else if rng.rand_int(100) < 35 {
                        if let Some((s_ov, f_ov, rf_ov)) = try_two_patrol_repartition(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            true,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        ) {
                            if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                best_feas_c = st.cov_cnt;
                            }
                            if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                min_full_ov = s_ov + f_ov + rf_ov * 16;
                                best_full_spots = st.p_spots.clone();
                            }
                            true
                        } else {
                            false
                        }
                    } else if let Some((s_ov, f_ov, rf_ov)) = try_spatial_boundary_move(
                        prob,
                        view_ref,
                        &mut st,
                        &ov_ps,
                        ov_cnt,
                        mode_idx,
                        refuel_overhead,
                        ds,
                        rf_cap,
                        true,
                        temp,
                        &mut cur_sc,
                        &mut rng,
                        &mut scratch,
                    ) {
                        if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                            best_feas_c = st.cov_cnt;
                        }
                        if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                            min_full_ov = s_ov + f_ov + rf_ov * 16;
                            best_full_spots = st.p_spots.clone();
                        }
                        true
                    } else {
                        false
                    };
                    let _ = moved;
                }
                if best_feas_c < nc as i32 && !best_full_spots.is_empty() {
                    st.p_spots = best_full_spots;
                    st.cov_cnt = st.p_spots.iter().map(|v| v.len() as i32).sum();
                    for p in 0..np {
                        st.p_eval[p] = eval_patrol_hk(prob, p, &st.p_spots[p], mode_idx, refuel_overhead, &mut scratch);
                    }
                    for _ in 0..10 {
                        let (_, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, false);
                        let cur_tot = s_ov + f_ov + rf_ov * 16;
                        if cur_tot == 0 {
                            if st.cov_cnt > best_feas_c {
                                best_feas_c = st.cov_cnt;
                            }
                            break;
                        }
                        let mut best_drop: Option<(i32, usize, usize, PatrolEval)> = None;
                        for p in 0..np {
                            let old_ev = st.p_eval[p];
                            if old_ev.eff_steps <= ds && old_ev.f_over == 0 && (rf_ov == 0 || old_ev.need_rf == 0) {
                                continue;
                            }
                            for pos in 0..st.p_spots[p].len() {
                                let sp_saved = st.p_spots[p].swap_remove(pos);
                                let ev = eval_patrol_hk(prob, p, &st.p_spots[p], mode_idx, refuel_overhead, &mut scratch);
                                if pos < st.p_spots[p].len() {
                                    let last = st.p_spots[p][pos];
                                    st.p_spots[p][pos] = sp_saved;
                                    st.p_spots[p].push(last);
                                } else {
                                    st.p_spots[p].push(sp_saved);
                                }
                                st.p_eval[p] = ev;
                                let (_, ns, nf, nr, _, _, _) = st.score(view_ref, ds, rf_cap, false);
                                st.p_eval[p] = old_ev;
                                let gain = (cur_tot - (ns + nf + nr * 16)) * 100 + (old_ev.eff_steps - ev.eff_steps);
                                if best_drop.as_ref().is_none_or(|b| gain > b.0) {
                                    best_drop = Some((gain, p, pos, ev));
                                }
                            }
                        }
                        if let Some((_, dp, dpos, dev)) = best_drop {
                            st.p_spots[dp].swap_remove(dpos);
                            st.p_eval[dp] = dev;
                            st.cov_cnt -= 1;
                        } else {
                            break;
                        }
                    }
                    let (_, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, false);
                    if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                        best_feas_c = st.cov_cnt;
                    }
                }
                *slot = (best_feas_c, -min_full_ov);
            });
        }
    });

    results.into_iter().max().unwrap_or((0, -999))
}
