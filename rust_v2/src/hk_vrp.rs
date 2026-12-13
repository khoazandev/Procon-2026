use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{INF_DIST, MAX_AGENTS, MAX_CELLS, MAX_CHAINS, MAX_SPOTS, SplitMix64};
use crate::polish::canonical_plan_score;
use crate::sim::{simulate_day_trace, FlatPlan};
use crate::solver::{
    decode_and_score, hex_cell_dist, normalize_refuels, CandidateState, DecodeWorkspace,
    DecodedMetrics, SolverProblem,
};

mod tsp;
pub use tsp::{HkScratch, solve_patrol_held_karp};
use tsp::*;

mod partition;
pub(crate) use partition::*;

mod decode;
use decode::*;

mod vnd;
use vnd::*;

mod feasibility;
pub use feasibility::*;

pub const HK_MAX_K: usize = 13;
const SA_HK_MAX_K: usize = 10;
const VND_HK_MAX_K: usize = 11;
const HK_INF_U16: u16 = 60_000;
const ARCHIVE_CAP: usize = 8;
const EVAL_CACHE_BITS: usize = 13;
const EVAL_CACHE_SIZE: usize = 1usize << EVAL_CACHE_BITS;
const EVAL_CACHE_MASK: usize = EVAL_CACHE_SIZE - 1;

/// Multi-threaded exact Held-Karp Bitmask-TSP Partition VRP Packer.
/// Searches directly in chain-partition space with exact per-patrol open-TSP evaluation,
/// then decodes and strictly verifies the top distinct basins into valid `FlatPlan`s.
pub fn run_held_karp_vrp_pack(
    prob: &SolverProblem,
    init_state_opt: Option<&CandidateState>,
    budget_ms: f64,
    max_iters_per_thread: Option<u64>,
    seed: u64,
    threads: usize,
) -> Vec<FlatPlan> {
    run_held_karp_vrp_pack_with_alt(
        prob,
        init_state_opt,
        None,
        budget_ms,
        max_iters_per_thread,
        seed,
        threads,
    )
}

pub fn run_held_karp_vrp_pack_with_alt(
    prob: &SolverProblem,
    init_state_opt: Option<&CandidateState>,
    alt_init_opt: Option<&CandidateState>,
    budget_ms: f64,
    max_iters_per_thread: Option<u64>,
    seed: u64,
    threads: usize,
) -> Vec<FlatPlan> {
    run_held_karp_vrp_pack_ex(
        prob,
        init_state_opt,
        alt_init_opt,
        budget_ms,
        max_iters_per_thread,
        seed,
        threads,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_held_karp_vrp_pack_ex(
    prob: &SolverProblem,
    init_state_opt: Option<&CandidateState>,
    alt_init_opt: Option<&CandidateState>,
    budget_ms: f64,
    max_iters_per_thread: Option<u64>,
    seed: u64,
    threads: usize,
    best_full_out: Option<&mut Option<CandidateState>>,
) -> Vec<FlatPlan> {
    if prob.num_patrols < 2
        || prob.day_steps <= 0
        || prob.apsp_steps.is_empty()
        || budget_ms <= 1.0
    {
        return Vec::new();
    }
    let view = ActiveProblemView::build(prob);
    if view.nc == 0 {
        return Vec::new();
    }

    let nt = threads.clamp(1, 16);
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

    // Reserve ~22% of budget (at least 5ms, max 35ms) for exact decode + strict simulation verification,
    // plus ~4.5% (2..10ms) for exact deterministic VND polish (`polish_spots_vnd`).
    let decode_reserve = (budget_ms * 0.22).clamp(5.0, 35.0).min(budget_ms * 0.42);
    let vnd_reserve = (budget_ms * 0.045).clamp(1.5, 10.0).min(budget_ms * 0.15);
    let search_ms = (budget_ms - decode_reserve - vnd_reserve).max(1.5);
    let search_deadline = Instant::now() + Duration::from_secs_f64(search_ms / 1000.0);
    let vnd_outer_deadline = Instant::now() + Duration::from_secs_f64((search_ms + vnd_reserve) / 1000.0);

    let hk_trace = std::env::var_os("HEXUDON_HK_TRACE").is_some();
    let single_ov_split = single_ov_split_enabled(prob);
    let mut per_thread_out: Vec<Vec<(i64, i32, u64, FlatPlan)>> = vec![Vec::new(); nt];
    let mut per_thread_diag: Vec<(i32, i32, i32, i32, u64, Vec<(usize, i32, u8)>)> =
        vec![(999, 999, 999, 0, 0, Vec::new()); nt];
    let mut per_thread_full: Vec<Option<((i32, i32, i32), CandidateState)>> = vec![None; nt];

    thread::scope(|scope| {
        for (tid, ((out_slot, diag_slot), full_slot)) in per_thread_out
            .iter_mut()
            .zip(per_thread_diag.iter_mut())
            .zip(per_thread_full.iter_mut())
            .enumerate()
        {
            let view_ref = &view;
            scope.spawn(move || {
                let view = view_ref;
                let mut rng = SplitMix64::new(
                    seed ^ 0x484B_5652_5032_3036u64
                        ^ ((tid as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                );
                let mut scratch = HkScratch::new();
                let only_full_bonus = if prob.day_steps <= 68 {
                    tid % 4 != 3
                } else {
                    (tid & 1) == 0
                };
                let mode_idx = if only_full_bonus && prob.day_steps <= 68 && prob.num_tankers > 0 {
                    0usize
                } else {
                    match tid % 3 {
                        0 => 0usize,
                        1 => 2usize,
                        _ => {
                            if prob.fuel_limit <= 80 || prob.num_tankers == 1 {
                                1usize
                            } else {
                                0usize
                            }
                        }
                    }
                };

                let mut st = init_partition_worker(
                    prob,
                    view_ref,
                    init_state_opt,
                    alt_init_opt,
                    tid,
                    mode_idx,
                    refuel_overhead,
                    &mut rng,
                    &mut scratch,
                );
                let mut cur_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                let mut best_sc = cur_sc;
                let mut archive: Vec<PartitionSnap> = Vec::with_capacity(ARCHIVE_CAP + 1);
                let mut cov_archive: Vec<PartitionSnap> = Vec::with_capacity(5);
                push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                if hk_trace && st.cov_cnt == nc as i32 {
                    let (so, _, fo, ro, _, _, _, eff_r, eff_s) = st.resolve_rf_plan(view_ref, ds, rf_cap);
                    diag_slot.0 = so;
                    diag_slot.1 = fo;
                    diag_slot.2 = ro;
                    diag_slot.5 = (0..np)
                        .map(|p| (st.p_spots[p].len(), eff_s[p], eff_r[p]))
                        .collect();
                }

                let t_start = 260_000.0f64;
                let t_end = 1_200.0f64;
                let mut temp = t_start;
                let mut stag = 0u32;
                let mut iter = 0u64;
                let mut late_dropped = false;
                let hard_iter_cap = max_iters_per_thread.unwrap_or(u64::MAX);
                let start_inst = Instant::now();

                loop {
                    if iter >= hard_iter_cap {
                        break;
                    }
                    if (iter & 63) == 0 {
                        let now = Instant::now();
                        if now >= search_deadline {
                            break;
                        }
                        let frac = (now.duration_since(start_inst).as_secs_f64()
                            / (search_ms / 1000.0))
                            .clamp(0.0, 1.0);
                        temp = t_start * (t_end / t_start).powf(frac);
                        // Only allow `tid % 4 == 2` to drop a chain at 85% budget, keeping 8 full
                        // threads (`tid % 2 == 0` / `tid % 4 == 1`) polishing 100% `nc/nc` down to `temp = 1,200`!
                        if only_full_bonus
                            && (tid % 4 == 2)
                            && !late_dropped
                            && frac >= 0.85
                            && archive.first().map_or(true, |a| a.key.0 == 0 || a.key.1 < nc as i32)
                        {
                            late_dropped = true;
                            for _ in 0..2usize {
                                let (_, cur_ov, _, _, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                                if cur_ov <= 0 {
                                    break;
                                }
                                let mut best_drop: Option<(i32, usize, usize, PatrolEval)> = None;
                                for p in 0..np {
                                    if st.p_eval[p].eff_steps <= ds {
                                        continue;
                                    }
                                    let old_ov = st.p_eval[p].eff_steps - ds;
                                    for pos in 0..st.p_spots[p].len() {
                                        let sp_saved = st.p_spots[p].swap_remove(pos);
                                        let ev = eval_patrol_hk(
                                            prob,
                                            p,
                                            &st.p_spots[p],
                                            mode_idx,
                                            refuel_overhead,
                                            &mut scratch,
                                        );
                                        if pos < st.p_spots[p].len() {
                                            let last = st.p_spots[p][pos];
                                            st.p_spots[p][pos] = sp_saved;
                                            st.p_spots[p].push(last);
                                        } else {
                                            st.p_spots[p].push(sp_saved);
                                        }
                                        let new_ov = (ev.eff_steps - ds).max(0);
                                        let gain = (old_ov - new_ov) * 100 + (st.p_eval[p].eff_steps - ev.eff_steps);
                                        if best_drop.as_ref().map_or(true, |b| gain > b.0) {
                                            best_drop = Some((gain, p, pos, ev));
                                        }
                                    }
                                }
                                if let Some((_, dp, dpos, dev)) = best_drop {
                                    st.remove_chain_at(view_ref, dp, dpos);
                                    st.p_eval[dp] = dev;
                                    cur_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                    push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                                    push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                    iter += 1;

                    // Ruin-and-recreate stagnation kick
                    if stag >= 1_600 {
                        stag = 0;
                        let ruin_k = (2 + rng.rand_int(3)).min(st.cov_cnt.max(0) as usize);
                        let mut removed: Vec<usize> = Vec::with_capacity(ruin_k);
                        for _ in 0..ruin_k {
                            let p = rng.rand_int(np);
                            if !st.p_chains[p].is_empty() {
                                let pos = rng.rand_int(st.p_chains[p].len());
                                let (cidx, _) = st.remove_chain_at(view_ref, p, pos);
                                removed.push(cidx);
                            }
                        }
                        for p in 0..np {
                            st.p_eval[p] = eval_patrol_hk(
                                prob,
                                p,
                                &st.p_spots[p],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                        }
                        for cidx in removed {
                            let mut bp = 0usize;
                            let mut bsp = view_ref.chain_spots[cidx][0];
                            let mut bev = PatrolEval::default();
                            let mut bcost = i64::MAX;
                            for p in 0..np {
                                let sp = best_spot_for_patrol(
                                    prob,
                                    view_ref,
                                    cidx,
                                    prob.patrol_ids[p],
                                    &st.p_spots[p],
                                    mode_idx,
                                );
                                st.p_spots[p].push(sp);
                                let ev = eval_patrol_hk(
                                    prob,
                                    p,
                                    &st.p_spots[p],
                                    mode_idx,
                                    refuel_overhead,
                                    &mut scratch,
                                );
                                st.p_spots[p].pop();
                                let ov = (ev.eff_steps - ds).max(0) as i64;
                                let cost = ov * 10_000 + (ev.eff_steps as i64) * 20;
                                if cost < bcost {
                                    bcost = cost;
                                    bp = p;
                                    bsp = sp;
                                    bev = ev;
                                }
                            }
                            st.add_chain(view_ref, bp, cidx, bsp);
                            st.p_eval[bp] = bev;
                        }
                        cur_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                        push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                        push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                        continue;
                    }

                    // Pick overloaded patrol if any exist (70% bias)
                    let mut ov_ps = [0usize; MAX_AGENTS];
                    let mut ov_cnt = 0usize;
                    for p in 0..np {
                        if st.p_eval[p].eff_steps > ds && !st.p_chains[p].is_empty() {
                            ov_ps[ov_cnt] = p;
                            ov_cnt += 1;
                        }
                    }

                    let roll = rng.rand_int(100);
                    let accepted = if roll < 32 {
                        // Move 1: Relocate chain p1 -> p2
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 72 {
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
                            st.p_eval[p1] = eval_patrol_hk(
                                prob,
                                p1,
                                &st.p_spots[p1],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            st.p_eval[p2] = eval_patrol_hk(
                                prob,
                                p2,
                                &st.p_spots[p2],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                            let delta = new_sc - cur_sc;
                            if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                cur_sc = new_sc;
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
                    } else if roll < 58 {
                        // Move 2: Cross-patrol swap c1 in p1 <-> c2 in p2
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 65 {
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
                            let s1_new = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c1,
                                prob.patrol_ids[p2],
                                &st.p_spots[p2],
                                mode_idx,
                            );
                            let s2_new = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c2,
                                prob.patrol_ids[p1],
                                &st.p_spots[p1],
                                mode_idx,
                            );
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

                            st.p_eval[p1] = eval_patrol_hk(
                                prob,
                                p1,
                                &st.p_spots[p1],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            st.p_eval[p2] = eval_patrol_hk(
                                prob,
                                p2,
                                &st.p_spots[p2],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                            let delta = new_sc - cur_sc;
                            if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                cur_sc = new_sc;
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
                    } else if roll < 78 && np >= 3 {
                        // Move 3: 2-hop ejection chain p1 -> p2 -> p3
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
                            let s1_new = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c1,
                                prob.patrol_ids[p2],
                                &st.p_spots[p2],
                                mode_idx,
                            );
                            let s2_new = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c2,
                                prob.patrol_ids[p3],
                                &st.p_spots[p3],
                                mode_idx,
                            );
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
                            if view_ref.is_new_match[c2] {
                                st.new_match_cnt -= 1;
                            }
                            st.add_chain(view_ref, p3, c2, s2_new);
                            // Restore c1 count (remove_chain_at decremented it, re-placed directly in p2)
                            st.cov_cnt += 1;
                            if view_ref.is_new_match[c1] {
                                st.new_match_cnt += 1;
                            }

                            st.p_eval[p1] = eval_patrol_hk(
                                prob,
                                p1,
                                &st.p_spots[p1],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            st.p_eval[p2] = eval_patrol_hk(
                                prob,
                                p2,
                                &st.p_spots[p2],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            st.p_eval[p3] = eval_patrol_hk(
                                prob,
                                p3,
                                &st.p_spots[p3],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                            let delta = new_sc - cur_sc;
                            if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                cur_sc = new_sc;
                                true
                            } else {
                                let last3 = st.p_chains[p3].len() - 1;
                                st.remove_chain_at(view_ref, p3, last3);
                                st.p_chains[p2][pos2] = c2;
                                st.p_spots[p2][pos2] = s2_old;
                                st.assign_p[c2] = p2 as i8;
                                st.assign_s[c2] = s2_old;
                                st.cov_cnt += 1;
                                if view_ref.is_new_match[c2] {
                                    st.new_match_cnt += 1;
                                }
                                st.assign_p[c1] = -1;
                                st.cov_cnt -= 1;
                                if view_ref.is_new_match[c1] {
                                    st.new_match_cnt -= 1;
                                }
                                st.add_chain(view_ref, p1, c1, s1_old);
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                st.p_eval[p3] = old_ev3;
                                false
                            }
                        }
                    } else if roll < 91 && (!only_full_bonus || (nc as i32) > st.cov_cnt) {
                        // Move 4: Insert uncovered OR swap uncovered OR drop from overloaded (flexible threads only)
                        let uncov_cnt = (nc as i32) - st.cov_cnt;
                        if uncov_cnt > 0 && (only_full_bonus || ov_cnt == 0 || rng.rand_int(100) < 70) {
                            let target_k = rng.rand_int(uncov_cnt as usize);
                            let mut seen = 0usize;
                            let mut c_in = 0usize;
                            for c in 0..nc {
                                if st.assign_p[c] == -1 {
                                    if seen == target_k {
                                        c_in = c;
                                        break;
                                    }
                                    seen += 1;
                                }
                            }
                            let p = rng.rand_int(np);
                            let sp_in = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c_in,
                                prob.patrol_ids[p],
                                &st.p_spots[p],
                                mode_idx,
                            );
                            let old_ev = st.p_eval[p];
                            if !only_full_bonus && !st.p_chains[p].is_empty() && rng.rand_int(100) < 35 {
                                // Replace an existing chain on p with c_in
                                let pos = rng.rand_int(st.p_chains[p].len());
                                let (c_out, sp_out) = st.remove_chain_at(view_ref, p, pos);
                                st.add_chain(view_ref, p, c_in, sp_in);
                                st.p_eval[p] = eval_patrol_hk(
                                    prob,
                                    p,
                                    &st.p_spots[p],
                                    mode_idx,
                                    refuel_overhead,
                                    &mut scratch,
                                );
                                let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                let delta = new_sc - cur_sc;
                                if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                    cur_sc = new_sc;
                                    true
                                } else {
                                    let last = st.p_chains[p].len() - 1;
                                    st.remove_chain_at(view_ref, p, last);
                                    st.add_chain(view_ref, p, c_out, sp_out);
                                    st.p_eval[p] = old_ev;
                                    false
                                }
                            } else {
                                // Pure insert
                                st.add_chain(view_ref, p, c_in, sp_in);
                                st.p_eval[p] = eval_patrol_hk(
                                    prob,
                                    p,
                                    &st.p_spots[p],
                                    mode_idx,
                                    refuel_overhead,
                                    &mut scratch,
                                );
                                let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                let delta = new_sc - cur_sc;
                                if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                    cur_sc = new_sc;
                                    true
                                } else {
                                    let last = st.p_chains[p].len() - 1;
                                    st.remove_chain_at(view_ref, p, last);
                                    st.p_eval[p] = old_ev;
                                    false
                                }
                            }
                        } else if !only_full_bonus && ov_cnt > 0 {
                            // Drop one chain from an overloaded patrol to test a clean feasible basin
                            let p = ov_ps[rng.rand_int(ov_cnt)];
                            let pos = rng.rand_int(st.p_chains[p].len());
                            let old_ev = st.p_eval[p];
                            let (c_out, sp_out) = st.remove_chain_at(view_ref, p, pos);
                            st.p_eval[p] = eval_patrol_hk(
                                prob,
                                p,
                                &st.p_spots[p],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                            let delta = new_sc - cur_sc;
                            if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                cur_sc = new_sc;
                                true
                            } else {
                                st.add_chain(view_ref, p, c_out, sp_out);
                                st.p_eval[p] = old_ev;
                                false
                            }
                        } else {
                            false
                        }
                    } else if prob.has_multi_spot_chains {
                        // Move 5: GTSP Branch spot switch + cross-patrol migration to nearest patrol
                        let cidx = rng.rand_int(nc);
                        let p1 = st.assign_p[cidx];
                        let sps = &view_ref.chain_spots[cidx];
                        if p1 >= 0 && sps.len() > 1 {
                            let p1u = p1 as usize;
                            let pos1 = st.p_chains[p1u].iter().position(|&x| x == cidx).unwrap();
                            let old_sp = st.p_spots[p1u][pos1];
                            let new_sp = sps[rng.rand_int(sps.len())];
                            if new_sp != old_sp {
                                let new_sc_cell = prob.spot_cell[new_sp as usize];
                                let mut p2u = p1u;
                                if rng.rand_int(100) < 60 {
                                    let mut best_d = INF_DIST;
                                    for cand_p in 0..np {
                                        let d = prob.p_steps(
                                            mode_idx,
                                            prob.agent_cell[prob.patrol_ids[cand_p]],
                                            new_sc_cell,
                                        );
                                        if d < best_d {
                                            best_d = d;
                                            p2u = cand_p;
                                        }
                                    }
                                }
                                if p2u == p1u {
                                    let old_ev1 = st.p_eval[p1u];
                                    st.p_spots[p1u][pos1] = new_sp;
                                    st.assign_s[cidx] = new_sp;
                                    st.p_eval[p1u] = eval_patrol_hk(
                                        prob,
                                        p1u,
                                        &st.p_spots[p1u],
                                        mode_idx,
                                        refuel_overhead,
                                        &mut scratch,
                                    );
                                    let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                    let delta = new_sc - cur_sc;
                                    if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                        cur_sc = new_sc;
                                        true
                                    } else {
                                        st.p_spots[p1u][pos1] = old_sp;
                                        st.assign_s[cidx] = old_sp;
                                        st.p_eval[p1u] = old_ev1;
                                        false
                                    }
                                } else {
                                    let old_ev1 = st.p_eval[p1u];
                                    let old_ev2 = st.p_eval[p2u];
                                    st.remove_chain_at(view_ref, p1u, pos1);
                                    st.add_chain(view_ref, p2u, cidx, new_sp);
                                    st.p_eval[p1u] = eval_patrol_hk(
                                        prob,
                                        p1u,
                                        &st.p_spots[p1u],
                                        mode_idx,
                                        refuel_overhead,
                                        &mut scratch,
                                    );
                                    st.p_eval[p2u] = eval_patrol_hk(
                                        prob,
                                        p2u,
                                        &st.p_spots[p2u],
                                        mode_idx,
                                        refuel_overhead,
                                        &mut scratch,
                                    );
                                    let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                    let delta = new_sc - cur_sc;
                                    if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                        cur_sc = new_sc;
                                        true
                                    } else {
                                        let last2 = st.p_chains[p2u].len() - 1;
                                        st.remove_chain_at(view_ref, p2u, last2);
                                        st.add_chain(view_ref, p1u, cidx, old_sp);
                                        st.p_eval[p1u] = old_ev1;
                                        st.p_eval[p2u] = old_ev2;
                                        false
                                    }
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else if ov_cnt > 0 && np >= 3 && rng.rand_int(100) < 12 {
                        try_guided_ejection_chain(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            only_full_bonus,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        )
                    } else if rng.rand_int(100) < 38 {
                        try_two_patrol_repartition(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            only_full_bonus,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        )
                        .is_some()
                    } else {
                        try_spatial_boundary_move(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            only_full_bonus,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        )
                        .is_some()
                    };

                    if accepted {
                        push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                        push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                        if hk_trace {
                            let (so, _, fo, ro, _, _, _, eff_r, eff_s) = st.resolve_rf_plan(view_ref, ds, rf_cap);
                            if so == 0 && fo == 0 && ro == 0 && st.cov_cnt > diag_slot.3 {
                                diag_slot.3 = st.cov_cnt;
                            }
                            if st.cov_cnt == nc as i32
                                && (so, fo, ro) < (diag_slot.0, diag_slot.1, diag_slot.2)
                            {
                                diag_slot.0 = so;
                                diag_slot.1 = fo;
                                diag_slot.2 = ro;
                                diag_slot.5 = (0..np)
                                    .map(|p| (st.p_spots[p].len(), eff_s[p], eff_r[p]))
                                    .collect();
                            }
                        }
                        if cur_sc > best_sc {
                            best_sc = cur_sc;
                            stag = 0;
                        } else {
                            stag += 1;
                        }
                    } else {
                        stag += 1;
                    }
                }

                // Run Exact Deterministic Multi-Neighborhood VND (`polish_spots_vnd`) on top near-feasible
                // `nc/nc` partitions so 1-moves, 2-swaps, 2^8 boundary bipartitions, and 3-cycles close the final gap!
                let vnd_deadline = vnd_outer_deadline;
                let vnd_seeds: Vec<Vec<Vec<u16>>> = cov_archive
                    .iter()
                    .filter(|s| s.key.1 == nc as i32 && s.key.3 < 100)
                    .take(2)
                    .map(|s| s.p_spots.clone())
                    .collect();
                for seed_spots in vnd_seeds {
                    if Instant::now() >= vnd_deadline {
                        break;
                    }
                    st.p_spots = seed_spots;
                    st.cov_cnt = nc as i32;
                    st.new_match_cnt = view_ref.is_new_match.iter().filter(|&&b| b).count() as i32;
                    for p in 0..np {
                        st.p_eval[p] = eval_patrol_hk(
                            prob,
                            p,
                            &st.p_spots[p],
                            mode_idx,
                            refuel_overhead,
                            &mut scratch,
                        );
                    }
                    if polish_spots_vnd_ext(
                        prob,
                        view_ref,
                        &mut st,
                        mode_idx,
                        refuel_overhead,
                        ds,
                        rf_cap,
                        6,
                        single_ov_split,
                        vnd_deadline,
                        &mut scratch,
                    ) {
                        push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                        push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                        if hk_trace {
                            let (so, _, fo, ro, _, _, _, eff_r, eff_s) = st.resolve_rf_plan(view_ref, ds, rf_cap);
                            if so == 0 && fo == 0 && ro == 0 && st.cov_cnt > diag_slot.3 {
                                diag_slot.3 = st.cov_cnt;
                            }
                            if (so, fo, ro) < (diag_slot.0, diag_slot.1, diag_slot.2) {
                                diag_slot.0 = so;
                                diag_slot.1 = fo;
                                diag_slot.2 = ro;
                                diag_slot.5 = (0..np)
                                    .map(|p| (st.p_spots[p].len(), eff_s[p], eff_r[p]))
                                    .collect();
                            }
                        }
                    }
                }

                // Decode & strictly verify top coverage-first + strict-feasible archive partitions
                let mut eval_snaps: Vec<PartitionSnap> = Vec::with_capacity(7);
                for s in cov_archive.into_iter().take(4).chain(archive.into_iter().take(4)) {
                    if !eval_snaps.iter().any(|e| e.hash == s.hash) {
                        eval_snaps.push(s);
                        if eval_snaps.len() >= 6 {
                            break;
                        }
                    }
                }
                if eval_snaps.is_empty() {
                    eval_snaps.push(PartitionSnap {
                        key: (0, st.cov_cnt, st.new_match_cnt, 0, 0, 0, 0),
                        hash: compute_partition_hash(&st.p_spots),
                        p_spots: st.p_spots.clone(),
                        p_modes: st.p_eval.iter().map(|e| e.best_mode).collect(),
                        p_need_rf: st.p_eval.iter().map(|e| e.need_rf).collect(),
                    });
                }

                let mut ws = DecodeWorkspace::new();
                let mut plan = FlatPlan::default();
                let mut metrics = DecodedMetrics::default();
                for snap in &eval_snaps {
                    // Variants: 0 = default mid_refuel, 1 = +eod_topup, 2 = zero mid_refuel,
                    // 3 = early mid_refuel rescue on truncated patrols,
                    // 4 = staggered early-wave0 + late-wave0 single-tanker dispatch,
                    // 5 = outer-pendulum Held-Karp endpoint orientation for tight next days!
                    let try_variants: &[u8] = if prob.num_tankers > 0 && !prob.is_last_day && prob.next_day_steps <= 72 {
                        &[0, 5, 4, 3, 1, 2]
                    } else if prob.num_tankers > 0 && !prob.is_last_day {
                        &[0, 4, 3, 1, 2]
                    } else if prob.num_tankers > 0 {
                        &[0, 4, 3, 2]
                    } else if !prob.is_last_day && prob.next_day_steps <= 72 {
                        &[0, 5]
                    } else {
                        &[0]
                    };
                    let mut v0_reached = [0u8; MAX_AGENTS];
                    let mut v0_had_trunc = false;
                    for &vmode in try_variants {
                        if vmode == 3 && !v0_had_trunc {
                            continue;
                        }
                        let mut cand = build_candidate_from_snap_ext(
                            prob,
                            snap,
                            vmode == 1,
                            vmode == 5,
                            &mut scratch,
                        );
                        if vmode == 2 {
                            let mut had_rf = false;
                            for p in 0..np {
                                let aid = prob.patrol_ids[p];
                                if cand.mid_refuel[aid][0] >= 0 || cand.mid_refuel[aid][1] >= 0 {
                                    cand.mid_refuel[aid] = [-1, -1];
                                    had_rf = true;
                                }
                            }
                            if !had_rf {
                                continue;
                            }
                        } else if vmode == 4 {
                            if prob.num_tankers != 1 {
                                continue;
                            }
                            let tc0 = prob.agent_cell[prob.tanker_ids[0]];
                            let mut late_cnt = 0usize;
                            let mut near_aid = usize::MAX;
                            let mut near_d = INF_DIST;
                            for p in 0..np {
                                let aid = prob.patrol_ids[p];
                                let r0 = cand.mid_refuel[aid][0];
                                if r0 >= 2 && (r0 as u8) <= cand.len[aid] {
                                    late_cnt += 1;
                                    let c_f = if cand.len[aid] > 0 {
                                        prob.spot_cell[cand.route[aid][0] as usize]
                                    } else {
                                        prob.agent_cell[aid]
                                    };
                                    let d = prob
                                        .t_steps(tc0, prob.agent_cell[aid])
                                        .min(prob.t_steps(tc0, c_f));
                                    if d < near_d {
                                        near_d = d;
                                        near_aid = aid;
                                    }
                                }
                            }
                            if late_cnt < 2 || near_aid == usize::MAX {
                                continue;
                            }
                            let early_pos = if prob.t_steps(tc0, prob.agent_cell[near_aid]) <= 6 {
                                0i16
                            } else {
                                1i16
                            };
                            cand.mid_refuel[near_aid][0] = early_pos;
                            normalize_refuels(&mut cand, near_aid);
                        } else if vmode == 3 {
                            let mut changed_rf = false;
                            for p in 0..np {
                                let aid = prob.patrol_ids[p];
                                if v0_reached[aid] < cand.len[aid] && cand.len[aid] >= 1 {
                                    let cur_rf = cand.mid_refuel[aid][0];
                                    let max_pos = (cand.len[aid] as i16 - 1).max(0);
                                    let new_rf = if cur_rf < 0 {
                                        (v0_reached[aid] as i16).clamp(1.min(max_pos), max_pos)
                                    } else if cur_rf > 1 {
                                        (cur_rf / 2).max(1)
                                    } else {
                                        0
                                    };
                                    if new_rf != cur_rf {
                                        cand.mid_refuel[aid][0] = new_rf;
                                        normalize_refuels(&mut cand, aid);
                                        changed_rf = true;
                                    }
                                }
                            }
                            if !changed_rf {
                                continue;
                            }
                        }
                        decode_and_score(prob, &cand, &mut ws, &mut plan, &mut metrics);
                        if vmode == 0 {
                            v0_reached = metrics.reached_len;
                            for p in 0..np {
                                let aid = prob.patrol_ids[p];
                                if metrics.reached_len[aid] < cand.len[aid] {
                                    v0_had_trunc = true;
                                }
                            }
                        }
                        if !metrics.valid {
                            continue;
                        }
                        let tr = simulate_day_trace(
                            &prob.grid,
                            prob.day_steps,
                            prob.fuel_limit,
                            prob.num_spots,
                            prob.num_agents,
                            &prob.cell_spot[..prob.grid.n],
                            &prob.spot_chain[..prob.num_spots],
                            &prob.spot_stock[..prob.num_spots],
                            &prob.agent_type[..prob.num_agents],
                            &prob.agent_cell[..prob.num_agents],
                            &prob.agent_fuel[..prob.num_agents],
                            Some(&prob.agent_daily_coll[..prob.num_agents]),
                            &plan,
                            true,
                        );
                        if tr.valid {
                            let sc = canonical_plan_score(prob, &tr);
                            let sig = plan_signature(&plan, prob.num_agents);
                            out_slot.push((sc, tr.daily_chains, sig, plan.clone()));
                        }
                    }
                    // Exhaustive 1-patrol & coupled 2-patrol refuel-anchor sweep if `vmode` left any patrol truncated!
                    if v0_had_trunc && prob.num_tankers > 0 {
                        let base_cand = build_candidate_from_snap_ext(prob, snap, false, false, &mut scratch);
                        let mut trunc_aids = [usize::MAX; MAX_AGENTS];
                        let mut trunc_cnt = 0usize;
                        let mut rf_aids = [usize::MAX; MAX_AGENTS];
                        let mut rf_cnt = 0usize;
                        for p in 0..np {
                            let aid = prob.patrol_ids[p];
                            if v0_reached[aid] < base_cand.len[aid] {
                                trunc_aids[trunc_cnt] = aid;
                                trunc_cnt += 1;
                            }
                            if base_cand.mid_refuel[aid][0] >= 0 && base_cand.len[aid] >= 1 {
                                rf_aids[rf_cnt] = aid;
                                rf_cnt += 1;
                            }
                        }
                        if trunc_cnt == 1 && base_cand.len[trunc_aids[0]] >= 2 {
                            let trunc_aid = trunc_aids[0];
                            let k_tr = base_cand.len[trunc_aid] as i16;
                            for r_pos in 0..=k_tr {
                                if r_pos == base_cand.mid_refuel[trunc_aid][0] {
                                    continue;
                                }
                                let mut cand_r = base_cand.clone();
                                cand_r.mid_refuel[trunc_aid] = [r_pos, -1];
                                normalize_refuels(&mut cand_r, trunc_aid);
                                decode_and_score(prob, &cand_r, &mut ws, &mut plan, &mut metrics);
                                if !metrics.valid || metrics.reached_len[trunc_aid] < cand_r.len[trunc_aid] {
                                    continue;
                                }
                                let tr = simulate_day_trace(
                                    &prob.grid,
                                    prob.day_steps,
                                    prob.fuel_limit,
                                    prob.num_spots,
                                    prob.num_agents,
                                    &prob.cell_spot[..prob.grid.n],
                                    &prob.spot_chain[..prob.num_spots],
                                    &prob.spot_stock[..prob.num_spots],
                                    &prob.agent_type[..prob.num_agents],
                                    &prob.agent_cell[..prob.num_agents],
                                    &prob.agent_fuel[..prob.num_agents],
                                    Some(&prob.agent_daily_coll[..prob.num_agents]),
                                    &plan,
                                    true,
                                );
                                if tr.valid {
                                    let sc = canonical_plan_score(prob, &tr);
                                    let sig = plan_signature(&plan, prob.num_agents);
                                    out_slot.push((sc, tr.daily_chains, sig, plan.clone()));
                                }
                            }
                        }
                        let pair_opt: Option<(usize, usize)> = if prob.num_tankers == 1 {
                            if trunc_cnt == 2 {
                                Some((trunc_aids[0], trunc_aids[1]))
                            } else if trunc_cnt == 1 {
                                let ta = trunc_aids[0];
                                rf_aids[..rf_cnt]
                                    .iter()
                                    .copied()
                                    .find(|&oa| oa != ta)
                                    .map(|oa| (ta, oa))
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some((a0, a1)) = pair_opt {
                            let k0 = base_cand.len[a0] as i16;
                            let k1 = base_cand.len[a1] as i16;
                            if k0 >= 1 && k1 >= 1 {
                                let dense = (k0 as i32 + 1) * (k1 as i32 + 1) <= 132;
                                let step0 = if !dense && k0 > 6 { 2i16 } else { 1i16 };
                                let step1 = if !dense && k1 > 6 { 2i16 } else { 1i16 };
                                let mut r0 = 0i16;
                                while r0 <= k0 {
                                    let mut r1 = 0i16;
                                    while r1 <= k1 {
                                        let mut cand_r = base_cand.clone();
                                        cand_r.mid_refuel[a0] = [r0, -1];
                                        cand_r.mid_refuel[a1] = [r1, -1];
                                        normalize_refuels(&mut cand_r, a0);
                                        normalize_refuels(&mut cand_r, a1);
                                        decode_and_score(prob, &cand_r, &mut ws, &mut plan, &mut metrics);
                                        if metrics.valid
                                            && metrics.reached_len[a0] >= cand_r.len[a0]
                                            && metrics.reached_len[a1] >= cand_r.len[a1]
                                        {
                                            let tr = simulate_day_trace(
                                                &prob.grid,
                                                prob.day_steps,
                                                prob.fuel_limit,
                                                prob.num_spots,
                                                prob.num_agents,
                                                &prob.cell_spot[..prob.grid.n],
                                                &prob.spot_chain[..prob.num_spots],
                                                &prob.spot_stock[..prob.num_spots],
                                                &prob.agent_type[..prob.num_agents],
                                                &prob.agent_cell[..prob.num_agents],
                                                &prob.agent_fuel[..prob.num_agents],
                                                Some(&prob.agent_daily_coll[..prob.num_agents]),
                                                &plan,
                                                true,
                                            );
                                            if tr.valid {
                                                let sc = canonical_plan_score(prob, &tr);
                                                let sig = plan_signature(&plan, prob.num_agents);
                                                out_slot.push((sc, tr.daily_chains, sig, plan.clone()));
                                            }
                                        }
                                        r1 += step1;
                                    }
                                    r0 += step0;
                                }
                            }
                        }
                    }
                }
                if let Some(best_full_snap) = eval_snaps.iter().find(|s| s.key.1 == nc as i32) {
                    let cand_full = build_candidate_from_snap_ext(prob, best_full_snap, false, false, &mut scratch);
                    *full_slot = Some(((-best_full_snap.key.3, -best_full_snap.key.5, -best_full_snap.key.6), cand_full));
                }
                diag_slot.4 = iter;
            });
        }
    });

    if let Some(out_ref) = best_full_out {
        if let Some((_, best_cand)) = per_thread_full
            .into_iter()
            .flatten()
            .min_by_key(|(k, _)| *k)
        {
            *out_ref = Some(best_cand);
        }
    }

    let best_dec_c = per_thread_out
        .iter()
        .flatten()
        .map(|x| x.1)
        .max()
        .unwrap_or(0);
    if hk_trace {
        let tot_iters: u64 = per_thread_diag.iter().map(|d| d.4).sum();
        let best_feas_cov = per_thread_diag.iter().map(|d| d.3).max().unwrap_or(0);
        if let Some(best_full) = per_thread_diag
            .iter()
            .min_by_key(|d| (d.0, d.1, d.2))
        {
            eprintln!(
                "[hk-trace] day={} ds={} ms={:.1} iters={} feas_cov={}/{} min_32_ov=(s={},f={},rf={}) decoded={}/{} patrols={:?}",
                prob.current_day,
                ds,
                budget_ms,
                tot_iters,
                best_feas_cov,
                nc,
                best_full.0,
                best_full.1,
                best_full.2,
                best_dec_c,
                nc,
                best_full.5
            );
        }
    }

    let mut merged: Vec<(i64, i32, u64, FlatPlan)> = per_thread_out.into_iter().flatten().collect();
    // Reserve top 4 slots for highest daily_chains (so pre-EOD-sweep low-fuel 32/32 plans are NEVER
    // buried behind 31/32 plans before `upgrade_tanker_sweep_and_chase` rescues their EOD fuel!),
    // followed by top canonical_plan_score slots.
    merged.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    let mut unique: Vec<FlatPlan> = Vec::with_capacity(8);
    let mut seen_sigs: Vec<u64> = Vec::with_capacity(8);
    for (_, _, sig, ref p) in &merged {
        if !seen_sigs.contains(sig) {
            seen_sigs.push(*sig);
            unique.push(p.clone());
            if unique.len() >= 4 {
                break;
            }
        }
    }
    merged.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, sig, p) in merged {
        if unique.len() >= 8 {
            break;
        }
        if !seen_sigs.contains(&sig) {
            seen_sigs.push(sig);
            unique.push(p);
        }
    }
    unique
}

#[cfg(test)]
mod tests;
