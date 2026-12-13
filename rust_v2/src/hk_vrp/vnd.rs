use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn try_spatial_boundary_move(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    ov_ps: &[usize],
    ov_cnt: usize,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    only_full_bonus: bool,
    temp: f64,
    cur_sc: &mut i64,
    rng: &mut SplitMix64,
    scratch: &mut HkScratch,
) -> Option<(i32, i32, i32)> {
    let np = prob.num_patrols;
    let p1 = if ov_cnt > 0 && rng.rand_int(100) < 80 {
        ov_ps[rng.rand_int(ov_cnt)]
    } else {
        rng.rand_int(np)
    };
    if st.p_chains[p1].is_empty() {
        return None;
    }
    let pos1 = rng.rand_int(st.p_chains[p1].len());
    let c1 = st.p_chains[p1][pos1];
    let s1_old = st.p_spots[p1][pos1];
    let cell1 = prob.spot_cell[s1_old as usize];
    let mut best_p2 = usize::MAX;
    let mut best_pos2 = 0usize;
    let mut best_d = INF_DIST;
    for cand_p in 0..np {
        if cand_p == p1 {
            continue;
        }
        if st.p_spots[cand_p].is_empty() {
            let d = prob.p_steps(mode_idx, prob.agent_cell[prob.patrol_ids[cand_p]], cell1);
            if d < best_d {
                best_d = d;
                best_p2 = cand_p;
                best_pos2 = 0;
            }
        } else {
            for (j, &sp2) in st.p_spots[cand_p].iter().enumerate() {
                let sc2 = prob.spot_cell[sp2 as usize];
                let d = prob
                    .p_steps(mode_idx, cell1, sc2)
                    .min(prob.p_steps(mode_idx, sc2, cell1));
                if d < best_d {
                    best_d = d;
                    best_p2 = cand_p;
                    best_pos2 = j;
                }
            }
        }
    }
    if best_p2 >= np {
        return None;
    }
    if st.p_chains[best_p2].is_empty() || rng.rand_int(100) < 55 {
        let new_sp = best_spot_for_patrol(
            prob,
            view,
            c1,
            prob.patrol_ids[best_p2],
            &st.p_spots[best_p2],
            mode_idx,
        );
        let old_ev1 = st.p_eval[p1];
        let old_ev2 = st.p_eval[best_p2];
        st.remove_chain_at(view, p1, pos1);
        st.add_chain(view, best_p2, c1, new_sp);
        st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
        st.p_eval[best_p2] = eval_patrol_hk(prob, best_p2, &st.p_spots[best_p2], mode_idx, refuel_overhead, scratch);
        let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view, ds, rf_cap, only_full_bonus);
        let delta = new_sc - *cur_sc;
        if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
            *cur_sc = new_sc;
            Some((s_ov, f_ov, rf_ov))
        } else {
            let last2 = st.p_chains[best_p2].len() - 1;
            st.remove_chain_at(view, best_p2, last2);
            st.add_chain(view, p1, c1, s1_old);
            st.p_eval[p1] = old_ev1;
            st.p_eval[best_p2] = old_ev2;
            None
        }
    } else {
        let c2 = st.p_chains[best_p2][best_pos2];
        let s2_old = st.p_spots[best_p2][best_pos2];
        let s1_new = best_spot_for_patrol(
            prob,
            view,
            c1,
            prob.patrol_ids[best_p2],
            &st.p_spots[best_p2],
            mode_idx,
        );
        let s2_new = best_spot_for_patrol(
            prob,
            view,
            c2,
            prob.patrol_ids[p1],
            &st.p_spots[p1],
            mode_idx,
        );
        let old_ev1 = st.p_eval[p1];
        let old_ev2 = st.p_eval[best_p2];
        st.p_chains[p1][pos1] = c2;
        st.p_spots[p1][pos1] = s2_new;
        st.assign_p[c2] = p1 as i8;
        st.assign_s[c2] = s2_new;
        st.p_chains[best_p2][best_pos2] = c1;
        st.p_spots[best_p2][best_pos2] = s1_new;
        st.assign_p[c1] = best_p2 as i8;
        st.assign_s[c1] = s1_new;
        st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
        st.p_eval[best_p2] = eval_patrol_hk(prob, best_p2, &st.p_spots[best_p2], mode_idx, refuel_overhead, scratch);
        let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view, ds, rf_cap, only_full_bonus);
        let delta = new_sc - *cur_sc;
        if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
            *cur_sc = new_sc;
            Some((s_ov, f_ov, rf_ov))
        } else {
            st.p_chains[p1][pos1] = c1;
            st.p_spots[p1][pos1] = s1_old;
            st.assign_p[c1] = p1 as i8;
            st.assign_s[c1] = s1_old;
            st.p_chains[best_p2][best_pos2] = c2;
            st.p_spots[best_p2][best_pos2] = s2_old;
            st.assign_p[c2] = best_p2 as i8;
            st.assign_s[c2] = s2_old;
            st.p_eval[p1] = old_ev1;
            st.p_eval[best_p2] = old_ev2;
            None
        }
    }
}

/// 2-Patrol Adjacent Sector Ruin-and-Regret-Reinsert:
/// Pools all chains assigned to `(p1, p2)` and re-partitions them from highest anchor-regret
/// down to boundary chains using exact Held-Karp `eval_patrol_hk` marginal cost, untangling
/// crossed sectors in a single move!
#[allow(clippy::too_many_arguments)]
pub(super) fn try_two_patrol_repartition(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    ov_ps: &[usize],
    ov_cnt: usize,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    only_full_bonus: bool,
    temp: f64,
    cur_sc: &mut i64,
    rng: &mut SplitMix64,
    scratch: &mut HkScratch,
) -> Option<(i32, i32, i32)> {
    let np = prob.num_patrols;
    if np < 2 {
        return None;
    }
    let p1 = if ov_cnt > 0 && rng.rand_int(100) < 82 {
        ov_ps[rng.rand_int(ov_cnt)]
    } else {
        rng.rand_int(np)
    };
    if st.p_chains[p1].is_empty() {
        return None;
    }
    let c1_start = prob.agent_cell[prob.patrol_ids[p1]];
    let p2 = if rng.rand_int(100) < 68 {
        let mut bp = usize::MAX;
        let mut bd = i32::MAX;
        for cand_p in 0..np {
            if cand_p == p1 {
                continue;
            }
            let d = hex_cell_dist(
                prob.grid.w,
                c1_start,
                prob.agent_cell[prob.patrol_ids[cand_p]],
            );
            if d < bd {
                bd = d;
                bp = cand_p;
            }
        }
        if bp < np {
            bp
        } else {
            let mut rp = rng.rand_int(np - 1);
            if rp >= p1 {
                rp += 1;
            }
            rp
        }
    } else {
        let mut rp = rng.rand_int(np - 1);
        if rp >= p1 {
            rp += 1;
        }
        rp
    };
    let n1 = st.p_chains[p1].len();
    let n2 = st.p_chains[p2].len();
    if n1 + n2 < 3 || n1 + n2 > 22 {
        return None;
    }

    let mut saved1 = [(0usize, 0u16); 24];
    let mut saved2 = [(0usize, 0u16); 24];
    let mut pooled = [(0i32, 0usize); 24];
    let mut pcnt = 0usize;
    let aid1 = prob.patrol_ids[p1];
    let aid2 = prob.patrol_ids[p2];
    let old_ev1 = st.p_eval[p1];
    let old_ev2 = st.p_eval[p2];

    for i in 0..n1 {
        saved1[i] = (st.p_chains[p1][i], st.p_spots[p1][i]);
    }
    for i in 0..n2 {
        saved2[i] = (st.p_chains[p2][i], st.p_spots[p2][i]);
    }
    while !st.p_chains[p1].is_empty() {
        let (cidx, _) = st.remove_chain_at(view, p1, st.p_chains[p1].len() - 1);
        let sp0 = view.chain_spots[cidx][0] as usize;
        let d1 = prob.p_steps(mode_idx, prob.agent_cell[aid1], prob.spot_cell[sp0]).min(200);
        let d2 = prob.p_steps(mode_idx, prob.agent_cell[aid2], prob.spot_cell[sp0]).min(200);
        let reg = (d1 - d2).abs() * 4 + (rng.rand_int(7) as i32);
        pooled[pcnt] = (-reg, cidx);
        pcnt += 1;
    }
    while !st.p_chains[p2].is_empty() {
        let (cidx, _) = st.remove_chain_at(view, p2, st.p_chains[p2].len() - 1);
        let sp0 = view.chain_spots[cidx][0] as usize;
        let d1 = prob.p_steps(mode_idx, prob.agent_cell[aid1], prob.spot_cell[sp0]).min(200);
        let d2 = prob.p_steps(mode_idx, prob.agent_cell[aid2], prob.spot_cell[sp0]).min(200);
        let reg = (d1 - d2).abs() * 4 + (rng.rand_int(7) as i32);
        pooled[pcnt] = (-reg, cidx);
        pcnt += 1;
    }
    pooled[..pcnt].sort_unstable();

    st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
    st.p_eval[p2] = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, scratch);

    for &(_, cidx) in &pooled[..pcnt] {
        let sp1 = best_spot_for_patrol(prob, view, cidx, aid1, &st.p_spots[p1], mode_idx);
        st.p_spots[p1].push(sp1);
        let ev1 = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
        st.p_spots[p1].pop();

        let sp2 = best_spot_for_patrol(prob, view, cidx, aid2, &st.p_spots[p2], mode_idx);
        st.p_spots[p2].push(sp2);
        let ev2 = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, scratch);
        st.p_spots[p2].pop();

        let ov1 = (ev1.eff_steps - ds).max(0) as i64 + (st.p_eval[p2].eff_steps - ds).max(0) as i64;
        let ov2 = (st.p_eval[p1].eff_steps - ds).max(0) as i64 + (ev2.eff_steps - ds).max(0) as i64;
        let c1_val = ov1 * 12_000
            + (ev1.f_over as i64) * 14_000
            + (ev1.eff_steps.max(st.p_eval[p2].eff_steps) as i64) * 28
            + ((ev1.eff_steps + st.p_eval[p2].eff_steps) as i64) * 12;
        let c2_val = ov2 * 12_000
            + (ev2.f_over as i64) * 14_000
            + (st.p_eval[p1].eff_steps.max(ev2.eff_steps) as i64) * 28
            + ((st.p_eval[p1].eff_steps + ev2.eff_steps) as i64) * 12;
        if c1_val <= c2_val {
            st.add_chain(view, p1, cidx, sp1);
            st.p_eval[p1] = ev1;
        } else {
            st.add_chain(view, p2, cidx, sp2);
            st.p_eval[p2] = ev2;
        }
    }

    let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view, ds, rf_cap, only_full_bonus);
    let delta = new_sc - *cur_sc;
    if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
        *cur_sc = new_sc;
        Some((s_ov, f_ov, rf_ov))
    } else {
        while !st.p_chains[p1].is_empty() {
            st.remove_chain_at(view, p1, st.p_chains[p1].len() - 1);
        }
        while !st.p_chains[p2].is_empty() {
            st.remove_chain_at(view, p2, st.p_chains[p2].len() - 1);
        }
        for &(cidx, sp) in &saved1[..n1] {
            st.add_chain(view, p1, cidx, sp);
        }
        for &(cidx, sp) in &saved2[..n2] {
            st.add_chain(view, p2, cidx, sp);
        }
        st.p_eval[p1] = old_ev1;
        st.p_eval[p2] = old_ev2;
        None
    }
}

/// Guided 3-Patrol Cascading Boundary Ejection (`p1 --c1--> p2 --c2--> p3`):
/// Moves a spot `c1` off an overloaded patrol `p1` onto its nearest neighbor `p2`, and deterministically
/// evaluates top spatial boundary handoffs `c2` from `p2` to `p3 != p1, p2` using exact cached Held-Karp!
#[allow(clippy::too_many_arguments)]
pub(super) fn try_guided_ejection_chain(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    ov_ps: &[usize],
    ov_cnt: usize,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    only_full_bonus: bool,
    temp: f64,
    cur_sc: &mut i64,
    rng: &mut SplitMix64,
    scratch: &mut HkScratch,
) -> bool {
    let np = prob.num_patrols;
    if np < 3 || ov_cnt == 0 {
        return false;
    }
    let p1 = ov_ps[rng.rand_int(ov_cnt)];
    if st.p_chains[p1].is_empty() {
        return false;
    }
    let pos1 = rng.rand_int(st.p_chains[p1].len());
    let c1 = st.p_chains[p1][pos1];
    let sp1_old = st.p_spots[p1][pos1];
    let sc1_cell = prob.spot_cell[sp1_old as usize];

    // Pick neighbor patrol `p2 != p1` closest to `sc1_cell` (with slight randomized tie-break)
    let mut p2 = usize::MAX;
    let mut best_d2 = INF_DIST;
    for cand_p in 0..np {
        if cand_p == p1 {
            continue;
        }
        let aid_c = prob.patrol_ids[cand_p];
        let mut d = prob.p_steps(mode_idx, prob.agent_cell[aid_c], sc1_cell);
        for &ex_sp in &st.p_spots[cand_p] {
            let de = prob.p_steps(mode_idx, prob.spot_cell[ex_sp as usize], sc1_cell);
            if de < d {
                d = de;
            }
        }
        let noisy_d = d.saturating_add(rng.rand_int(5) as i32);
        if noisy_d < best_d2 {
            best_d2 = noisy_d;
            p2 = cand_p;
        }
    }
    if p2 >= np || st.p_chains[p2].is_empty() {
        return false;
    }
    let orig_len2 = st.p_chains[p2].len();
    let old_ev1 = st.p_eval[p1];
    let old_ev2 = st.p_eval[p2];

    let s1_on_p2 = best_spot_for_patrol(prob, view, c1, prob.patrol_ids[p2], &st.p_spots[p2], mode_idx);
    st.remove_chain_at(view, p1, pos1);
    st.add_chain(view, p2, c1, s1_on_p2);
    st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
    let mid_ev2 = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, scratch);
    st.p_eval[p2] = mid_ev2;

    if mid_ev2.eff_steps <= ds {
        let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
        let delta = new_sc - *cur_sc;
        if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
            *cur_sc = new_sc;
            return true;
        }
    }

    // Rank original `(pos2, p3)` boundary candidates by spatial proximity to `p3` (`<= 6` top pairs)
    let mut cands: [(i32, usize, usize); 32] = [(INF_DIST, 0, 0); 32];
    let mut c_len = 0usize;
    for pos2 in 0..orig_len2 {
        let sp2 = st.p_spots[p2][pos2];
        let sc2_cell = prob.spot_cell[sp2 as usize];
        for p3 in 0..np {
            if p3 == p1 || p3 == p2 {
                continue;
            }
            let aid3 = prob.patrol_ids[p3];
            let mut d3 = prob.p_steps(mode_idx, prob.agent_cell[aid3], sc2_cell);
            for &ex_sp in &st.p_spots[p3] {
                let de = prob.p_steps(mode_idx, prob.spot_cell[ex_sp as usize], sc2_cell);
                if de < d3 {
                    d3 = de;
                }
            }
            if c_len < cands.len() {
                cands[c_len] = (d3, pos2, p3);
                c_len += 1;
            }
        }
    }
    if c_len == 0 {
        let last2 = st.p_chains[p2].len() - 1;
        st.remove_chain_at(view, p2, last2);
        st.add_chain(view, p1, c1, sp1_old);
        st.p_eval[p1] = old_ev1;
        st.p_eval[p2] = old_ev2;
        return false;
    }
    cands[..c_len].sort_unstable_by_key(|x| x.0);
    let eval_lim = c_len.min(3);

    let mut best_choice: Option<(i64, usize, usize, u16, PatrolEval, PatrolEval)> = None;
    for &(_, pos2, p3) in &cands[..eval_lim] {
        let c2 = st.p_chains[p2][pos2];
        let sp2_old = st.p_spots[p2][pos2];
        let old_ev3 = st.p_eval[p3];
        let s2_on_p3 = best_spot_for_patrol(prob, view, c2, prob.patrol_ids[p3], &st.p_spots[p3], mode_idx);

        // Temporarily swap-remove pos2 from p2 (note: newly added c1 at orig_len2 moves into pos2!)
        st.remove_chain_at(view, p2, pos2);
        st.add_chain(view, p3, c2, s2_on_p3);
        let ev2_try = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, scratch);
        let ev3_try = eval_patrol_hk(prob, p3, &st.p_spots[p3], mode_idx, refuel_overhead, scratch);
        st.p_eval[p2] = ev2_try;
        st.p_eval[p3] = ev3_try;
        let sc_try = st.score(view, ds, rf_cap, only_full_bonus).0;

        if best_choice.as_ref().is_none_or(|b| sc_try > b.0) {
            best_choice = Some((sc_try, pos2, p3, s2_on_p3, ev2_try, ev3_try));
        }

        // Restore p3 and p2 (`pos2` currently holds `c1` unless `pos2 == st.p_chains[p2].len()`)
        let last3 = st.p_chains[p3].len() - 1;
        st.remove_chain_at(view, p3, last3);
        st.add_chain(view, p2, c2, sp2_old);
        let end2 = st.p_chains[p2].len() - 1;
        if pos2 < end2 {
            st.p_chains[p2].swap(pos2, end2);
            st.p_spots[p2].swap(pos2, end2);
        }
        st.p_eval[p2] = mid_ev2;
        st.p_eval[p3] = old_ev3;
    }

    if let Some((best_sc_try, pos2, p3, s2_on_p3, ev2_best, ev3_best)) = best_choice {
        let delta = best_sc_try - *cur_sc;
        if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
            let (c2, _) = st.remove_chain_at(view, p2, pos2);
            st.add_chain(view, p3, c2, s2_on_p3);
            st.p_eval[p2] = ev2_best;
            st.p_eval[p3] = ev3_best;
            *cur_sc = best_sc_try;
            return true;
        }
    }

    let last2 = st.p_chains[p2].len() - 1;
    st.remove_chain_at(view, p2, last2);
    st.add_chain(view, p1, c1, sp1_old);
    st.p_eval[p1] = old_ev1;
    st.p_eval[p2] = old_ev2;
    false
}

#[inline]
pub(super) fn adapt_spot_vnd(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    sp: u16,
    target_p: usize,
    mode_idx: usize,
    cur_spots: &[u16],
) -> u16 {
    if !prob.has_multi_spot_chains {
        return sp;
    }
    let cidx = view.spot_to_cidx.get(sp as usize).copied().unwrap_or(-1);
    if cidx >= 0 {
        best_spot_for_patrol(prob, view, cidx as usize, prob.patrol_ids[target_p], cur_spots, mode_idx)
    } else {
        sp
    }
}

/// Exact Deterministic Multi-Neighborhood VND Polisher:
/// Runs steepest-descent over:
///   1. All-pairs 1-Relocate & 2-Swap from overloaded patrols
///   2. Exact `2^8` Boundary Set-Partitioning between overloaded `p1` and each `p2`
///   3. All-triples 2-Hop Cascading Path (`p1 -> p2 -> p3`) & Boundary 3-Cycle (`p1 -> p2 -> p3 -> p1`)
/// Operates directly on `st.p_spots` + `st.p_eval` using `HkScratch` bitmask memoization (`< 1.5ms`)!
#[allow(clippy::too_many_arguments)]
pub(super) fn polish_spots_vnd_ext(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    max_passes: usize,
    allow_single_ov_split: bool,
    deadline: Instant,
    scratch: &mut HkScratch,
) -> bool {
    let np = prob.num_patrols;
    if np < 2 {
        return false;
    }
    let vnd_key = |s: &PartitionState| -> (i32, i32, i32, i32, i32) {
        let (_, s_ov, f_ov, rf_ov, ms, ss, _) = s.score(view, ds, rf_cap, false);
        (s_ov + f_ov * 2 + rf_ov * 14, s_ov, f_ov + rf_ov, ms, ss)
    };
    let mut improved_any = false;
    for _pass in 0..max_passes {
        if Instant::now() >= deadline {
            break;
        }
        let cur_key = vnd_key(st);
        if cur_key.0 == 0 {
            break;
        }
        let mut is_ov = [false; MAX_AGENTS];
        for p in 0..np.min(MAX_AGENTS) {
            if st.p_eval[p].eff_steps > ds
                || st.p_eval[p].f_over > 0
                || (cur_key.2 > 0 && st.p_eval[p].need_rf > 0)
            {
                is_ov[p] = true;
            }
        }

        // Pass 1: Exact All-Pairs 1-Relocate & 2-Swap
        let mut best_12: Option<(
            (i32, i32, i32, i32, i32),
            usize,
            usize,
            Vec<u16>,
            Vec<u16>,
            PatrolEval,
            PatrolEval,
        )> = None;
        for p1 in 0..np.min(MAX_AGENTS) {
            if !is_ov[p1] || st.p_spots[p1].is_empty() {
                continue;
            }
            let orig1 = st.p_spots[p1].clone();
            let oev1 = st.p_eval[p1];
            for p2 in 0..np {
                if p2 == p1 {
                    continue;
                }
                if Instant::now() >= deadline {
                    break;
                }
                let orig2 = st.p_spots[p2].clone();
                let oev2 = st.p_eval[p2];

                // 1a. All 1-Relocates p1[i] -> p2 (staying within fast bitmask HK cache VND_HK_MAX_K)
                if orig2.len() < VND_HK_MAX_K {
                    for i in 0..orig1.len() {
                        let mut n1 = orig1.clone();
                        let sp_i = n1.swap_remove(i);
                        let sp_i2 = adapt_spot_vnd(prob, view, sp_i, p2, mode_idx, &orig2);
                        let mut n2 = orig2.clone();
                        n2.push(sp_i2);
                        let ev1 = eval_patrol_hk(prob, p1, &n1, mode_idx, refuel_overhead, scratch);
                        let ev2 = eval_patrol_hk(prob, p2, &n2, mode_idx, refuel_overhead, scratch);
                        st.p_eval[p1] = ev1;
                        st.p_eval[p2] = ev2;
                        let k = vnd_key(st);
                        if k < cur_key && best_12.as_ref().is_none_or(|b| k < b.0) {
                            best_12 = Some((k, p1, p2, n1, n2, ev1, ev2));
                        }
                    }
                }

                // 1b. All 2-Swaps p1[i] <-> p2[j]
                if orig1.len() <= 14 && orig2.len() <= VND_HK_MAX_K {
                    for i in 0..orig1.len() {
                        for j in 0..orig2.len() {
                            let mut n1 = orig1.clone();
                            let mut n2 = orig2.clone();
                            let sp_i = n1[i];
                            let sp_j = n2[j];
                            n1[i] = sp_j;
                            n2[j] = sp_i;
                            if prob.has_multi_spot_chains {
                                let a_j = adapt_spot_vnd(prob, view, sp_j, p1, mode_idx, &orig1);
                                let a_i = adapt_spot_vnd(prob, view, sp_i, p2, mode_idx, &orig2);
                                n1[i] = a_j;
                                n2[j] = a_i;
                            }
                            let ev1 = eval_patrol_hk(prob, p1, &n1, mode_idx, refuel_overhead, scratch);
                            let ev2 = eval_patrol_hk(prob, p2, &n2, mode_idx, refuel_overhead, scratch);
                            st.p_eval[p1] = ev1;
                            st.p_eval[p2] = ev2;
                            let k = vnd_key(st);
                            if k < cur_key && best_12.as_ref().is_none_or(|b| k < b.0) {
                                best_12 = Some((k, p1, p2, n1, n2, ev1, ev2));
                            }
                        }
                    }
                }

                st.p_eval[p1] = oev1;
                st.p_eval[p2] = oev2;
            }
        }
        if let Some((_, p1, p2, n1, n2, ev1, ev2)) = best_12 {
            st.p_spots[p1] = n1;
            st.p_spots[p2] = n2;
            st.p_eval[p1] = ev1;
            st.p_eval[p2] = ev2;
            improved_any = true;
            continue;
        }

        if Instant::now() >= deadline {
            break;
        }

        // Pass 2: Exact `2^8` Pairwise Boundary Set-Partitioning
        let mut best_bip: Option<(
            (i32, i32, i32, i32, i32),
            usize,
            usize,
            Vec<u16>,
            Vec<u16>,
            PatrolEval,
            PatrolEval,
        )> = None;
        for p1 in 0..np.min(MAX_AGENTS) {
            if !is_ov[p1] || st.p_spots[p1].is_empty() {
                continue;
            }
            let aid1 = prob.patrol_ids[p1];
            let oev1 = st.p_eval[p1];
            for p2 in 0..np {
                if p2 == p1 || st.p_spots[p2].is_empty() {
                    continue;
                }
                if Instant::now() >= deadline {
                    break;
                }
                let n_tot = st.p_spots[p1].len() + st.p_spots[p2].len();
                if !(4..=20).contains(&n_tot) {
                    continue;
                }
                let aid2 = prob.patrol_ids[p2];
                let oev2 = st.p_eval[p2];
                let mut pooled: [(i32, i32, u16); 24] = [(0, 0, 0); 24];
                let mut cnt = 0usize;
                for &sp in st.p_spots[p1].iter().chain(st.p_spots[p2].iter()) {
                    let sc = prob.spot_cell[sp as usize];
                    let d1 = prob.p_steps(mode_idx, prob.agent_cell[aid1], sc).min(200);
                    let d2 = prob.p_steps(mode_idx, prob.agent_cell[aid2], sc).min(200);
                    let diff = d1 - d2;
                    pooled[cnt] = (-diff.abs(), diff, sp);
                    cnt += 1;
                }
                pooled[..cnt].sort_unstable();
                let b_cnt = cnt.min(7);
                let core_cnt = cnt - b_cnt;
                let max_per = ((cnt + 1) / 2 + 2).min(VND_HK_MAX_K);
                let mut core1: Vec<u16> = Vec::with_capacity(12);
                let mut core2: Vec<u16> = Vec::with_capacity(12);
                for &(_, diff, sp) in &pooled[..core_cnt] {
                    if (diff <= 0 && core1.len() < max_per.saturating_sub(1))
                        || core2.len() >= max_per.saturating_sub(1)
                    {
                        core1.push(adapt_spot_vnd(prob, view, sp, p1, mode_idx, &core1));
                    } else {
                        core2.push(adapt_spot_vnd(prob, view, sp, p2, mode_idx, &core2));
                    }
                }
                let boundary = &pooled[core_cnt..cnt];
                let mut try1 = Vec::with_capacity(12);
                let mut try2 = Vec::with_capacity(12);
                for mask in 0..(1usize << b_cnt) {
                    if (mask & 15) == 0 && Instant::now() >= deadline {
                        break;
                    }
                    let add1 = mask.count_ones() as usize;
                    let add2 = b_cnt - add1;
                    if core1.len() + add1 > max_per || core2.len() + add2 > max_per {
                        continue;
                    }
                    try1.clear();
                    try1.extend_from_slice(&core1);
                    try2.clear();
                    try2.extend_from_slice(&core2);
                    for (bi, &(_, _, sp)) in boundary.iter().enumerate() {
                        if ((mask >> bi) & 1) == 0 {
                            let s_a = adapt_spot_vnd(prob, view, sp, p1, mode_idx, &try1);
                            try1.push(s_a);
                        } else {
                            let s_b = adapt_spot_vnd(prob, view, sp, p2, mode_idx, &try2);
                            try2.push(s_b);
                        }
                    }
                    let ev1 = eval_patrol_hk(prob, p1, &try1, mode_idx, refuel_overhead, scratch);
                    let ev2 = eval_patrol_hk(prob, p2, &try2, mode_idx, refuel_overhead, scratch);
                    st.p_eval[p1] = ev1;
                    st.p_eval[p2] = ev2;
                    let k = vnd_key(st);
                    if k < cur_key && best_bip.as_ref().is_none_or(|b| k < b.0) {
                        best_bip = Some((k, p1, p2, try1.clone(), try2.clone(), ev1, ev2));
                    }
                }
                st.p_eval[p1] = oev1;
                st.p_eval[p2] = oev2;
            }
        }
        if let Some((_, p1, p2, n1, n2, ev1, ev2)) = best_bip {
            st.p_spots[p1] = n1;
            st.p_spots[p2] = n2;
            st.p_eval[p1] = ev1;
            st.p_eval[p2] = ev2;
            improved_any = true;
            continue;
        }

        if np < 3 || Instant::now() >= deadline {
            break;
        }

        // Pass 3: Exact Boundary 2-Hop Path (`p1 -> p2 -> p3`) & 3-Cycle (`p1 -> p2 -> p3 -> p1`)
        let mut best_3: Option<(
            (i32, i32, i32, i32, i32),
            usize,
            usize,
            usize,
            Vec<u16>,
            Vec<u16>,
            Vec<u16>,
            PatrolEval,
            PatrolEval,
            PatrolEval,
        )> = None;
        let spot_dist_to_p = |sp: u16, target_p: usize, spots_t: &[u16]| -> i32 {
            let sc = prob.spot_cell[sp as usize];
            let mut d = prob.p_steps(mode_idx, prob.agent_cell[prob.patrol_ids[target_p]], sc);
            for &ex in spots_t {
                let de = prob.p_steps(mode_idx, prob.spot_cell[ex as usize], sc);
                if de < d {
                    d = de;
                }
            }
            d
        };
        for p1 in 0..np.min(MAX_AGENTS) {
            if !is_ov[p1] || st.p_spots[p1].is_empty() {
                continue;
            }
            let orig1 = st.p_spots[p1].clone();
            if orig1.len() > VND_HK_MAX_K + 1 {
                continue;
            }
            let oev1 = st.p_eval[p1];
            for p2 in 0..np {
                if p2 == p1 || st.p_spots[p2].is_empty() || st.p_spots[p2].len() > VND_HK_MAX_K {
                    continue;
                }
                if Instant::now() >= deadline {
                    break;
                }
                let orig2 = st.p_spots[p2].clone();
                let oev2 = st.p_eval[p2];
                let mut ord_i: Vec<(i32, usize)> = (0..orig1.len())
                    .map(|i| (spot_dist_to_p(orig1[i], p2, &orig2), i))
                    .collect();
                ord_i.sort_unstable();
                ord_i.truncate(3);

                for p3 in 0..np {
                    if p3 == p1 || p3 == p2 || st.p_spots[p3].len() > VND_HK_MAX_K {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    let orig3 = st.p_spots[p3].clone();
                    let oev3 = st.p_eval[p3];
                    let mut ord_j: Vec<(i32, usize)> = (0..orig2.len())
                        .map(|j| (spot_dist_to_p(orig2[j], p3, &orig3), j))
                        .collect();
                    ord_j.sort_unstable();
                    ord_j.truncate(3);

                    let mut ord_k: Vec<(i32, usize)> = (0..orig3.len())
                        .map(|k_idx| (spot_dist_to_p(orig3[k_idx], p1, &orig1), k_idx))
                        .collect();
                    ord_k.sort_unstable();
                    ord_k.truncate(2);

                    for &(_, i) in &ord_i {
                        let mut mid1 = orig1.clone();
                        let sp_i = mid1.swap_remove(i);
                        if mid1.len() > VND_HK_MAX_K {
                            continue;
                        }
                        let sp_i2 = adapt_spot_vnd(prob, view, sp_i, p2, mode_idx, &orig2);
                        let ev1_path = eval_patrol_hk(prob, p1, &mid1, mode_idx, refuel_overhead, scratch);

                        for &(_, j) in &ord_j {
                            let mut n2 = orig2.clone();
                            let sp_j = n2[j];
                            n2[j] = sp_i2;
                            let ev2_new = eval_patrol_hk(prob, p2, &n2, mode_idx, refuel_overhead, scratch);

                            // 3a. 2-Hop Path: p1[i] -> p2, p2[j] -> p3
                            let sp_j3 = adapt_spot_vnd(prob, view, sp_j, p3, mode_idx, &orig3);
                            if orig3.len() < VND_HK_MAX_K {
                                let mut n3_path = orig3.clone();
                                n3_path.push(sp_j3);
                                let ev3_path = eval_patrol_hk(prob, p3, &n3_path, mode_idx, refuel_overhead, scratch);
                                st.p_eval[p1] = ev1_path;
                                st.p_eval[p2] = ev2_new;
                                st.p_eval[p3] = ev3_path;
                                let k_path = vnd_key(st);
                                if k_path < cur_key && best_3.as_ref().is_none_or(|b| k_path < b.0) {
                                    best_3 = Some((
                                        k_path,
                                        p1,
                                        p2,
                                        p3,
                                        mid1.clone(),
                                        n2.clone(),
                                        n3_path,
                                        ev1_path,
                                        ev2_new,
                                        ev3_path,
                                    ));
                                }
                            }

                            // 3b. 3-Cycle: p1[i] -> p2, p2[j] -> p3, p3[k] -> p1
                            if mid1.len() < SA_HK_MAX_K {
                                for &(_, k_idx) in &ord_k {
                                    let mut n3_cyc = orig3.clone();
                                    let sp_k = n3_cyc[k_idx];
                                    n3_cyc[k_idx] = sp_j3;
                                    let sp_k1 = adapt_spot_vnd(prob, view, sp_k, p1, mode_idx, &mid1);
                                    let mut n1_cyc = mid1.clone();
                                    n1_cyc.push(sp_k1);
                                    let ev1_cyc = eval_patrol_hk(prob, p1, &n1_cyc, mode_idx, refuel_overhead, scratch);
                                    let ev3_cyc = eval_patrol_hk(prob, p3, &n3_cyc, mode_idx, refuel_overhead, scratch);
                                    st.p_eval[p1] = ev1_cyc;
                                    st.p_eval[p2] = ev2_new;
                                    st.p_eval[p3] = ev3_cyc;
                                    let k_cyc = vnd_key(st);
                                    if k_cyc < cur_key && best_3.as_ref().is_none_or(|b| k_cyc < b.0) {
                                        best_3 = Some((
                                            k_cyc,
                                            p1,
                                            p2,
                                            p3,
                                            n1_cyc,
                                            n2.clone(),
                                            n3_cyc,
                                            ev1_cyc,
                                            ev2_new,
                                            ev3_cyc,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    st.p_eval[p1] = oev1;
                    st.p_eval[p2] = oev2;
                    st.p_eval[p3] = oev3;
                }
            }
        }
        if let Some((_, p1, p2, p3, n1, n2, n3, ev1, ev2, ev3)) = best_3 {
            st.p_spots[p1] = n1;
            st.p_spots[p2] = n2;
            st.p_spots[p3] = n3;
            st.p_eval[p1] = ev1;
            st.p_eval[p2] = ev2;
            st.p_eval[p3] = ev3;
            improved_any = true;
            continue;
        }

        // Pass 4: Single-Overload Split-2-Spot Ejection, 3-Hop Chain & Coupled 2-Hop+1-Hop Relief
        if allow_single_ov_split
            && Instant::now() < deadline
            && try_single_overload_vnd_pass(
                prob,
                view,
                st,
                mode_idx,
                refuel_overhead,
                ds,
                rf_cap,
                deadline,
                scratch,
            )
        {
            improved_any = true;
            continue;
        }
        break;
    }
    improved_any
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_single_overload_vnd_pass(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    deadline: Instant,
    scratch: &mut HkScratch,
) -> bool {
    let np = prob.num_patrols.min(MAX_AGENTS);
    if !prob.matheuristic_mode || np < 3 || Instant::now() >= deadline {
        return false;
    }
    let vnd_key = |s: &PartitionState| -> (i32, i32, i32, i32, i32) {
        let (_, s_ov, f_ov, rf_ov, ms, ss, _) = s.score(view, ds, rf_cap, false);
        (s_ov + f_ov * 2 + rf_ov * 14, s_ov, f_ov + rf_ov, ms, ss)
    };
    let cur_key = vnd_key(st);
    if cur_key.0 == 0 {
        return false;
    }
    let (_, _, _, _, _, _, _, _, eff_s_rf) = st.resolve_rf_plan(view, ds, rf_cap);
    let mut eff_load = [0i32; MAX_AGENTS];
    let mut ov_cnt = 0usize;
    let mut p_ov = usize::MAX;
    let mut best_ov_amt = (0i32, 0i32);
    for p in 0..np {
        eff_load[p] = eff_s_rf[p].max(st.p_eval[p].eff_steps);
        if eff_load[p] > ds && !st.p_spots[p].is_empty() {
            ov_cnt += 1;
            let amt = (eff_load[p] - ds, st.p_eval[p].f_over);
            if p_ov == usize::MAX || amt > best_ov_amt {
                best_ov_amt = amt;
                p_ov = p;
            }
        }
    }
    if ov_cnt == 0 || p_ov == usize::MAX {
        return false;
    }

    let spot_dist_to_p = |sp: u16, target_p: usize, spots_t: &[u16]| -> i32 {
        let sc = prob.spot_cell[sp as usize];
        let mut d = prob.p_steps(mode_idx, prob.agent_cell[prob.patrol_ids[target_p]], sc);
        for &ex in spots_t {
            let de = prob.p_steps(mode_idx, prob.spot_cell[ex as usize], sc);
            if de < d {
                d = de;
            }
        }
        d
    };

    let orig_ov = st.p_spots[p_ov].clone();
    let oev_ov = st.p_eval[p_ov];
    let len_ov = orig_ov.len();

    // Move A: Split 2-Spot Ejection from `p_ov` (`p_ov` sheds `(s1, s2)` to `(p_a, p_b)`, `p_a != p_b`)
    if (2..=VND_HK_MAX_K).contains(&len_ov) {
        let mut rec_p = [[usize::MAX; 2]; VND_HK_MAX_K];
        let mut rec_cnt = [0usize; VND_HK_MAX_K];
        let mut rec_spots: [[Vec<u16>; 2]; VND_HK_MAX_K] = Default::default();
        let mut rec_eval = [[PatrolEval::default(); 2]; VND_HK_MAX_K];

        for idx in 0..len_ov {
            let mut cands = [(i32::MAX, usize::MAX); MAX_AGENTS];
            let mut cc = 0usize;
            for p in 0..np {
                if p != p_ov && st.p_spots[p].len() < VND_HK_MAX_K {
                    cands[cc] = (spot_dist_to_p(orig_ov[idx], p, &st.p_spots[p]), p);
                    cc += 1;
                }
            }
            cands[..cc].sort_unstable();
            let take = cc.min(2);
            rec_cnt[idx] = take;
            for slot in 0..take {
                let p = cands[slot].1;
                let sp_ad = adapt_spot_vnd(prob, view, orig_ov[idx], p, mode_idx, &st.p_spots[p]);
                let mut np_vec = st.p_spots[p].clone();
                np_vec.push(sp_ad);
                let ev_p = eval_patrol_hk(prob, p, &np_vec, mode_idx, refuel_overhead, scratch);
                rec_p[idx][slot] = p;
                rec_spots[idx][slot] = np_vec;
                rec_eval[idx][slot] = ev_p;
            }
        }

        let mut best_a: Option<(
            (i32, i32, i32, i32, i32),
            usize,
            usize,
            Vec<u16>,
            Vec<u16>,
            Vec<u16>,
            PatrolEval,
            PatrolEval,
            PatrolEval,
        )> = None;

        for idx1 in 0..len_ov {
            if rec_cnt[idx1] == 0 {
                continue;
            }
            if Instant::now() >= deadline {
                break;
            }
            for idx2 in (idx1 + 1)..len_ov {
                if rec_cnt[idx2] == 0 {
                    continue;
                }
                let mut n_ov = orig_ov.clone();
                n_ov.swap_remove(idx2);
                n_ov.swap_remove(idx1);
                let ev_ov = eval_patrol_hk(prob, p_ov, &n_ov, mode_idx, refuel_overhead, scratch);
                st.p_eval[p_ov] = ev_ov;
                for sa in 0..rec_cnt[idx1] {
                    let p_a = rec_p[idx1][sa];
                    let oev_a = st.p_eval[p_a];
                    st.p_eval[p_a] = rec_eval[idx1][sa];
                    for sb in 0..rec_cnt[idx2] {
                        let p_b = rec_p[idx2][sb];
                        if p_b == p_a {
                            continue;
                        }
                        let oev_b = st.p_eval[p_b];
                        st.p_eval[p_b] = rec_eval[idx2][sb];
                        let k = vnd_key(st);
                        st.p_eval[p_b] = oev_b;
                        if k < cur_key && best_a.as_ref().is_none_or(|b| k < b.0) {
                            best_a = Some((
                                k,
                                p_a,
                                p_b,
                                n_ov.clone(),
                                rec_spots[idx1][sa].clone(),
                                rec_spots[idx2][sb].clone(),
                                ev_ov,
                                rec_eval[idx1][sa],
                                rec_eval[idx2][sb],
                            ));
                        }
                    }
                    st.p_eval[p_a] = oev_a;
                }
                st.p_eval[p_ov] = oev_ov;
            }
        }

        if let Some((_, p_a, p_b, n_ov, n_a, n_b, ev_ov, ev_a, ev_b)) = best_a {
            st.p_spots[p_ov] = n_ov;
            st.p_spots[p_a] = n_a;
            st.p_spots[p_b] = n_b;
            st.p_eval[p_ov] = ev_ov;
            st.p_eval[p_a] = ev_a;
            st.p_eval[p_b] = ev_b;
            return true;
        }
    }

    if np < 4 || Instant::now() >= deadline {
        return false;
    }

    // Move B: 3-Hop Chain (`p_ov -> p_m1 -> p_m2 -> p_sl`) & Coupled `(p_ov -s1-> p_mid -s2-> p_a) + (p_ov -s3-> p_b)`
    let mut slack_ps = [0usize; MAX_AGENTS];
    let mut slack_cnt = 0usize;
    for p in 0..np {
        if p != p_ov && eff_load[p] < ds && st.p_spots[p].len() < VND_HK_MAX_K {
            slack_ps[slack_cnt] = p;
            slack_cnt += 1;
        }
    }
    if slack_cnt == 0 {
        return false;
    }

    let mut best_b: Option<(
        (i32, i32, i32, i32, i32),
        [(usize, Vec<u16>, PatrolEval); 4],
    )> = None;

    // Move B1: 3-Hop Chain (`p_ov -s1-> p_m1 -s2-> p_m2 -s3-> p_sl`)
    if len_ov <= VND_HK_MAX_K + 1 {
        for idx1 in 0..len_ov {
            if Instant::now() >= deadline {
                break;
            }
            let mut n_ov = orig_ov.clone();
            let s1 = n_ov.swap_remove(idx1);
            if n_ov.len() > VND_HK_MAX_K {
                continue;
            }
            let ev_ov = eval_patrol_hk(prob, p_ov, &n_ov, mode_idx, refuel_overhead, scratch);

            let mut m1_cands = [(i32::MAX, usize::MAX); MAX_AGENTS];
            let mut m1_cnt = 0usize;
            for p in 0..np {
                if p != p_ov && !st.p_spots[p].is_empty() && st.p_spots[p].len() <= VND_HK_MAX_K {
                    m1_cands[m1_cnt] = (spot_dist_to_p(s1, p, &st.p_spots[p]), p);
                    m1_cnt += 1;
                }
            }
            m1_cands[..m1_cnt].sort_unstable();

            for &(_, p_m1) in &m1_cands[..m1_cnt.min(2)] {
                let orig_m1 = st.p_spots[p_m1].clone();
                let oev_m1 = st.p_eval[p_m1];
                let s1_m1 = adapt_spot_vnd(prob, view, s1, p_m1, mode_idx, &orig_m1);

                let mut m2_cands = [(i32::MAX, usize::MAX); MAX_AGENTS];
                let mut m2_cnt = 0usize;
                for p in 0..np {
                    if p != p_ov
                        && p != p_m1
                        && !st.p_spots[p].is_empty()
                        && st.p_spots[p].len() <= VND_HK_MAX_K
                    {
                        let mut best_d = i32::MAX;
                        for &sp_m1 in &orig_m1 {
                            let d = spot_dist_to_p(sp_m1, p, &st.p_spots[p]);
                            if d < best_d {
                                best_d = d;
                            }
                        }
                        m2_cands[m2_cnt] = (best_d, p);
                        m2_cnt += 1;
                    }
                }
                m2_cands[..m2_cnt].sort_unstable();

                for &(_, p_m2) in &m2_cands[..m2_cnt.min(2)] {
                    if Instant::now() >= deadline {
                        break;
                    }
                    let orig_m2 = st.p_spots[p_m2].clone();
                    let oev_m2 = st.p_eval[p_m2];

                    let mut ord_j = [(i32::MAX, 0usize); VND_HK_MAX_K + 1];
                    let m1_len = orig_m1.len();
                    for j in 0..m1_len {
                        ord_j[j] = (spot_dist_to_p(orig_m1[j], p_m2, &orig_m2), j);
                    }
                    ord_j[..m1_len].sort_unstable();

                    for &(_, idx2) in &ord_j[..m1_len.min(2)] {
                        let s2 = orig_m1[idx2];
                        let mut n_m1 = orig_m1.clone();
                        n_m1[idx2] = s1_m1;
                        let ev_m1 = eval_patrol_hk(prob, p_m1, &n_m1, mode_idx, refuel_overhead, scratch);
                        let s2_m2 = adapt_spot_vnd(prob, view, s2, p_m2, mode_idx, &orig_m2);

                        for &p_sl in &slack_ps[..slack_cnt] {
                            if p_sl == p_m1 || p_sl == p_m2 {
                                continue;
                            }
                            let orig_sl = st.p_spots[p_sl].clone();
                            let oev_sl = st.p_eval[p_sl];

                            let mut ord_k = [(i32::MAX, 0usize); VND_HK_MAX_K + 1];
                            let m2_len = orig_m2.len();
                            for k_i in 0..m2_len {
                                ord_k[k_i] = (spot_dist_to_p(orig_m2[k_i], p_sl, &orig_sl), k_i);
                            }
                            ord_k[..m2_len].sort_unstable();

                            for &(_, idx3) in &ord_k[..m2_len.min(2)] {
                                let s3 = orig_m2[idx3];
                                let mut n_m2 = orig_m2.clone();
                                n_m2[idx3] = s2_m2;
                                let ev_m2 = eval_patrol_hk(prob, p_m2, &n_m2, mode_idx, refuel_overhead, scratch);
                                let s3_sl = adapt_spot_vnd(prob, view, s3, p_sl, mode_idx, &orig_sl);
                                let mut n_sl = orig_sl.clone();
                                n_sl.push(s3_sl);
                                let ev_sl = eval_patrol_hk(prob, p_sl, &n_sl, mode_idx, refuel_overhead, scratch);

                                st.p_eval[p_ov] = ev_ov;
                                st.p_eval[p_m1] = ev_m1;
                                st.p_eval[p_m2] = ev_m2;
                                st.p_eval[p_sl] = ev_sl;
                                let k = vnd_key(st);
                                st.p_eval[p_ov] = oev_ov;
                                st.p_eval[p_m1] = oev_m1;
                                st.p_eval[p_m2] = oev_m2;
                                st.p_eval[p_sl] = oev_sl;

                                if k < cur_key && best_b.as_ref().is_none_or(|b| k < b.0) {
                                    best_b = Some((
                                        k,
                                        [
                                            (p_ov, n_ov.clone(), ev_ov),
                                            (p_m1, n_m1.clone(), ev_m1),
                                            (p_m2, n_m2, ev_m2),
                                            (p_sl, n_sl, ev_sl),
                                        ],
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Move B2: Coupled `(p_ov -s1-> p_mid -s2-> p_a)` + `(p_ov -s3-> p_b)` (explicit `<= 120` HK-call cap)
    const MOVE_B2_MAX_HK_CALLS: usize = 120;
    if (2..=VND_HK_MAX_K + 1).contains(&len_ov) && slack_cnt >= 2 && Instant::now() < deadline {
        let mut b2_hk_calls = 0usize;
        'b2_search: for &p_a in &slack_ps[..slack_cnt] {
            for &p_b in &slack_ps[..slack_cnt] {
                if p_b == p_a {
                    continue;
                }
                for p_mid in 0..np {
                    if p_mid == p_ov
                        || p_mid == p_a
                        || p_mid == p_b
                        || st.p_spots[p_mid].is_empty()
                        || st.p_spots[p_mid].len() > VND_HK_MAX_K
                    {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        break 'b2_search;
                    }
                    let orig_mid = &st.p_spots[p_mid];
                    let orig_a = &st.p_spots[p_a];
                    let orig_b = &st.p_spots[p_b];

                    let mut best_mid_1 = (i32::MAX, usize::MAX);
                    let mut best_mid_2 = (i32::MAX, usize::MAX);
                    let mut best_b_1 = (i32::MAX, usize::MAX);
                    let mut best_b_2 = (i32::MAX, usize::MAX);
                    for i in 0..len_ov {
                        let dm = (spot_dist_to_p(orig_ov[i], p_mid, orig_mid), i);
                        if dm < best_mid_1 {
                            best_mid_2 = best_mid_1;
                            best_mid_1 = dm;
                        } else if dm < best_mid_2 {
                            best_mid_2 = dm;
                        }
                        let db = (spot_dist_to_p(orig_ov[i], p_b, orig_b), i);
                        if db < best_b_1 {
                            best_b_2 = best_b_1;
                            best_b_1 = db;
                        } else if db < best_b_2 {
                            best_b_2 = db;
                        }
                    }

                    let mut idx2 = 0usize;
                    let mut best_d2 = i32::MAX;
                    for (j, &sp_m) in orig_mid.iter().enumerate() {
                        let d2 = spot_dist_to_p(sp_m, p_a, orig_a);
                        if d2 < best_d2 {
                            best_d2 = d2;
                            idx2 = j;
                        }
                    }

                    let mut pairs = [(usize::MAX, usize::MAX); 2];
                    let mut pair_cnt = 0usize;
                    if best_mid_1.1 != best_b_1.1 {
                        pairs[0] = (best_mid_1.1, best_b_1.1);
                        pair_cnt = 1;
                    } else {
                        if best_b_2.1 != usize::MAX {
                            pairs[pair_cnt] = (best_mid_1.1, best_b_2.1);
                            pair_cnt += 1;
                        }
                        if best_mid_2.1 != usize::MAX {
                            pairs[pair_cnt] = (best_mid_2.1, best_b_1.1);
                            pair_cnt += 1;
                        }
                    }

                    let orig_mid_c = orig_mid.clone();
                    let orig_a_c = orig_a.clone();
                    let orig_b_c = orig_b.clone();
                    let oev_mid = st.p_eval[p_mid];
                    let oev_a = st.p_eval[p_a];
                    let oev_b = st.p_eval[p_b];

                    for &(idx1, idx3) in &pairs[..pair_cnt] {
                        if b2_hk_calls + 4 > MOVE_B2_MAX_HK_CALLS || Instant::now() >= deadline {
                            break 'b2_search;
                        }
                        b2_hk_calls += 4;

                        let s1 = orig_ov[idx1];
                        let s3 = orig_ov[idx3];
                        let (lo, hi) = if idx1 < idx3 { (idx1, idx3) } else { (idx3, idx1) };
                        let mut n_ov = orig_ov.clone();
                        n_ov.swap_remove(hi);
                        n_ov.swap_remove(lo);

                        let s2 = orig_mid_c[idx2];
                        let mut n_mid = orig_mid_c.clone();
                        n_mid[idx2] = adapt_spot_vnd(prob, view, s1, p_mid, mode_idx, &orig_mid_c);

                        let mut n_a = orig_a_c.clone();
                        n_a.push(adapt_spot_vnd(prob, view, s2, p_a, mode_idx, &orig_a_c));

                        let mut n_b = orig_b_c.clone();
                        n_b.push(adapt_spot_vnd(prob, view, s3, p_b, mode_idx, &orig_b_c));

                        let ev_ov = eval_patrol_hk(prob, p_ov, &n_ov, mode_idx, refuel_overhead, scratch);
                        let ev_mid = eval_patrol_hk(prob, p_mid, &n_mid, mode_idx, refuel_overhead, scratch);
                        let ev_a = eval_patrol_hk(prob, p_a, &n_a, mode_idx, refuel_overhead, scratch);
                        let ev_b = eval_patrol_hk(prob, p_b, &n_b, mode_idx, refuel_overhead, scratch);

                        st.p_eval[p_ov] = ev_ov;
                        st.p_eval[p_mid] = ev_mid;
                        st.p_eval[p_a] = ev_a;
                        st.p_eval[p_b] = ev_b;
                        let k = vnd_key(st);
                        st.p_eval[p_ov] = oev_ov;
                        st.p_eval[p_mid] = oev_mid;
                        st.p_eval[p_a] = oev_a;
                        st.p_eval[p_b] = oev_b;

                        if k < cur_key && best_b.as_ref().is_none_or(|b| k < b.0) {
                            best_b = Some((
                                k,
                                [
                                    (p_ov, n_ov, ev_ov),
                                    (p_mid, n_mid, ev_mid),
                                    (p_a, n_a, ev_a),
                                    (p_b, n_b, ev_b),
                                ],
                            ));
                        }
                    }
                }
            }
        }
    }

    if let Some((_, updates)) = best_b {
        for (p, n_spots, ev) in updates {
            st.p_spots[p] = n_spots;
            st.p_eval[p] = ev;
        }
        return true;
    }
    false
}
