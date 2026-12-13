use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering as AtomicOrd};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{
    BitMask256, GridInfo, SplitMix64, ACT_SAFE_CAP, INF_DIST, MAX_AGENTS, MAX_CHAINS, MAX_SPOTS,
};
use crate::sim::{simulate_day_trace, FlatPlan, SimTraceResult};
use crate::solver::{
    compute_eod_dispersion_pen, compute_tanker_patrol_eod_pen, count_stranded_dead_patrols,
    dfs_eod_sweep, dfs_eod_sweep_until, eval_patrol_flank_state, find_outlier_spots,
    hex_cell_dist, pick_eod_tanker_stage_target, visit_eod_sweeps_until, SoloFlankFixes,
    SoloSpotFlankMap, SolverProblem,
};
#[cfg(test)]
use crate::solver::visit_eod_sweeps;
use crate::wire::{make_emergency_wait_plan, MatchConfig};

mod scoring;
pub use scoring::{canonical_plan_score, score_config_plan};
pub(crate) use scoring::*;

mod solo_terminal;
pub(crate) use solo_terminal::*;

mod tanker_eod;
pub(crate) use tanker_eod::*;

mod tanker_chase;
pub use tanker_chase::{upgrade_tanker_sweep_and_chase, upgrade_tanker_sweep_and_chase_until};
pub(crate) use tanker_chase::*;

mod tail_and_roads;
pub use tail_and_roads::{scavenge_patrol_tails, decongest_roads_for_tomorrow};
use tail_and_roads::*;

mod stage2_boost;
pub use stage2_boost::stage2_free_fuel_boost;
pub(crate) use stage2_boost::*;

mod udon_beam;
pub(crate) use udon_beam::*;

mod udon_repack;
pub use udon_repack::patrol_udon_beam_polish;
pub(crate) use udon_repack::*;

mod udon_lns;
pub(crate) use udon_lns::*;

/// Proportional budget scaling factor relative to a 5 s reference day, bounded to `[1.0, 8.0]`.
#[inline]
pub(crate) fn time_scale_factor(day_budget_ms: f64, enabled: bool) -> f64 {
    if !enabled || day_budget_ms <= 5_000.0 {
        1.0
    } else {
        (day_budget_ms / 5_000.0).clamp(1.0, 8.0)
    }
}

#[inline]
fn stage2_budget_cap_ms(timeuse: bool) -> f64 {
    if timeuse { 1_200.0 } else { 250.0 }
}

#[inline]
fn stage2_budget_cap_ms_ext(timeuse: bool, time_scale: bool, rem_ms: f64) -> f64 {
    if !time_scale {
        return stage2_budget_cap_ms(timeuse);
    }
    let base = if timeuse { 1_200.0 } else { 500.0 };
    let mult = (rem_ms / 1_500.0).clamp(1.0, 4.0);
    (base * mult).min(4_000.0)
}

#[inline]
#[allow(dead_code)]
fn udon_beam_width(rem_ms: f64, deep: bool) -> usize {
    udon_beam_width_ext(rem_ms, deep, false)
}

#[inline]
fn udon_beam_width_ext(rem_ms: f64, deep: bool, time_scale: bool) -> usize {
    if deep {
        if rem_ms < 40.0 {
            128
        } else if rem_ms < 150.0 {
            256
        } else if rem_ms < 600.0 {
            512
        } else if rem_ms < 2_000.0 {
            768
        } else if time_scale && rem_ms >= 8_000.0 {
            2_048
        } else if time_scale && rem_ms >= 3_500.0 {
            1_536
        } else {
            1_024
        }
    } else if rem_ms < 25.0 {
        96
    } else if rem_ms < 90.0 {
        160
    } else if rem_ms < 220.0 {
        224
    } else if time_scale && rem_ms >= 1_200.0 {
        640
    } else if time_scale && rem_ms >= 500.0 {
        448
    } else {
        320
    }
}

pub fn polish_and_boost_day(
    prob: &SolverProblem,
    raw_plans: &[FlatPlan],
    remaining_budget_ms: f64,
    seed: u64,
) -> FlatPlan {
    let workers = thread::available_parallelism().map_or(1, |n| n.get());
    polish_and_boost_day_with_threads(prob, raw_plans, remaining_budget_ms, seed, workers)
}

#[inline]
pub(crate) fn plans_active_eq(a: &FlatPlan, b: &FlatPlan, na: usize) -> bool {
    let n = na.min(crate::grid::MAX_AGENTS);
    if a.offsets[..=n] != b.offsets[..=n] {
        return false;
    }
    let tl_a = a.total_len.min(a.kinds.len()).min(a.vals.len());
    let tl_b = b.total_len.min(b.kinds.len()).min(b.vals.len());
    tl_a == tl_b && a.kinds[..tl_a] == b.kinds[..tl_b] && a.vals[..tl_a] == b.vals[..tl_b]
}

pub(crate) fn polish_and_boost_day_with_threads(
    prob: &SolverProblem,
    raw_plans: &[FlatPlan],
    remaining_budget_ms: f64,
    seed: u64,
    num_threads: usize,
) -> FlatPlan {
    polish_and_boost_day_with_pool(prob, raw_plans, remaining_budget_ms, seed, num_threads).0
}

pub(crate) fn polish_and_boost_day_with_pool(
    prob: &SolverProblem,
    raw_plans: &[FlatPlan],
    remaining_budget_ms: f64,
    seed: u64,
    num_threads: usize,
) -> (FlatPlan, Vec<FlatPlan>) {
    polish_and_boost_day_with_pool_ext(prob, raw_plans, remaining_budget_ms, seed, num_threads, false)
}

pub(crate) fn polish_and_boost_day_with_pool_ext(
    prob: &SolverProblem,
    raw_plans: &[FlatPlan],
    remaining_budget_ms: f64,
    seed: u64,
    num_threads: usize,
    deep_udon: bool,
) -> (FlatPlan, Vec<FlatPlan>) {
    let (best_plan, pool_out, _) = polish_and_boost_day_with_pool_timed(
        prob,
        raw_plans,
        remaining_budget_ms,
        seed,
        num_threads,
        deep_udon,
    );
    (best_plan, pool_out)
}

pub(crate) fn polish_and_boost_day_with_pool_timed(
    prob: &SolverProblem,
    raw_plans: &[FlatPlan],
    remaining_budget_ms: f64,
    seed: u64,
    num_threads: usize,
    deep_udon: bool,
) -> (FlatPlan, Vec<FlatPlan>, Option<Instant>) {
    let t0 = Instant::now();
    let budget = Duration::try_from_secs_f64(remaining_budget_ms.max(0.0) / 1_000.0)
        .unwrap_or_default();
    let deadline = t0.checked_add(budget).unwrap_or(t0);
    let emergency = make_emergency_wait_plan(prob.num_agents, prob.day_steps);
    let tr_em = simulate_prob_trace(prob, &emergency);
    let mut best_plan = emergency;
    let mut best_score = canonical_plan_score(prob, &tr_em);
    let mut improved_at: Option<Instant> = None;

    fn record_improve(
        sc: i64,
        pl: FlatPlan,
        at: Instant,
        best_score: &mut i64,
        best_plan: &mut FlatPlan,
        improved_at: &mut Option<Instant>,
    ) {
        if sc > *best_score {
            *best_score = sc;
            *best_plan = pl;
            *improved_at = Some(at);
        } else if sc == *best_score {
            if let Some(prev) = *improved_at {
                if at < prev {
                    *improved_at = Some(at);
                }
            }
        }
    }

    let consider = |cand: FlatPlan, best_p: &mut FlatPlan, best_s: &mut i64| {
        let tr = simulate_prob_trace(prob, &cand);
        if tr.valid {
            let sc = canonical_plan_score(prob, &tr);
            if sc > *best_s {
                *best_s = sc;
                *best_p = cand;
            }
        }
    };

    let n_workers = if cfg!(test) {
        1usize
    } else {
        num_threads.clamp(1, 16)
    };

    let na = prob.num_agents;
    let mut uniq_raws: Vec<(usize, bool, i64)> = Vec::with_capacity(raw_plans.len());
    for (ri, rp) in raw_plans.iter().enumerate() {
        if uniq_raws
            .iter()
            .any(|&(prev_ri, _, _)| plans_active_eq(&raw_plans[prev_ri], rp, na))
        {
            continue;
        }
        let tr0 = simulate_prob_trace(prob, rp);
        let sc0 = if tr0.valid {
            let sc = canonical_plan_score(prob, &tr0);
            if sc > best_score {
                best_score = sc;
                best_plan = rp.clone();
            }
            sc
        } else {
            i64::MIN / 2
        };
        uniq_raws.push((ri, tr0.valid, sc0));
    }
    uniq_raws.sort_unstable_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });

    let polish_one_raw = |rp: &FlatPlan, valid0: bool, sc0: i64| -> (i64, FlatPlan, Instant) {
        let mut loc_best = rp.clone();
        let mut loc_sc = if valid0 { sc0 } else { i64::MIN / 2 };
        let mut loc_at = t0;
        let loc_consider = |cand: FlatPlan,
                            best_p: &mut FlatPlan,
                            best_s: &mut i64,
                            best_at: &mut Instant| {
            let prev = *best_s;
            consider(cand, best_p, best_s);
            if *best_s > prev {
                *best_at = Instant::now();
            }
        };
        let mut cands_s = Vec::with_capacity(8);
        cands_s.push(rp.clone());
        if !prob.is_last_day
            && prob.matheuristic_mode
            && prob.current_day >= 3
            && (prob.day_steps >= 78 || prob.next_day_steps <= 68)
            && prob.horizon_min_steps <= 72
        {
            if let Some(pre_dec) = decongest_roads_for_tomorrow(prob, rp) {
                for sw_d in upgrade_tanker_sweep_and_chase(prob, &pre_dec) {
                    cands_s.push(sw_d);
                }
            }
        }
        for sw in upgrade_tanker_sweep_and_chase(prob, rp) {
            cands_s.push(sw);
        }
        for (cs_idx, cand_s) in cands_s.into_iter().enumerate() {
            if Instant::now() >= deadline {
                break;
            }
            if let Some(scav) = scavenge_patrol_tails(prob, &cand_s) {
                if !prob.is_last_day {
                    if let Some(dec_s) = decongest_roads_for_tomorrow(prob, &scav) {
                        loc_consider(dec_s, &mut loc_best, &mut loc_sc, &mut loc_at);
                    }
                }
                loc_consider(scav, &mut loc_best, &mut loc_sc, &mut loc_at);
            }
            if !prob.is_last_day {
                if let Some(dec_c) = decongest_roads_for_tomorrow(prob, &cand_s) {
                    loc_consider(dec_c, &mut loc_best, &mut loc_sc, &mut loc_at);
                }
            }
            if cs_idx > 0 {
                loc_consider(cand_s, &mut loc_best, &mut loc_sc, &mut loc_at);
            }
        }
        (loc_sc, loc_best, loc_at)
    };

    let mut top_cands: Vec<(i64, usize, FlatPlan)> = Vec::with_capacity(uniq_raws.len());
    if n_workers <= 1 || uniq_raws.len() <= 1 {
        for &(orig_ri, valid0, sc0) in &uniq_raws {
            if Instant::now() >= deadline {
                if valid0 {
                    top_cands.push((sc0, orig_ri, raw_plans[orig_ri].clone()));
                }
                continue;
            }
            let (sc, pl, at) = polish_one_raw(&raw_plans[orig_ri], valid0, sc0);
            record_improve(sc, pl.clone(), at, &mut best_score, &mut best_plan, &mut improved_at);
            top_cands.push((sc, orig_ri, pl));
        }
    } else {
        let next_ui = AtomicUsize::new(0);
        let wk_cnt = n_workers.min(uniq_raws.len());
        let wk_outs: Vec<std::sync::Mutex<Vec<(usize, i64, FlatPlan, Instant)>>> =
            (0..wk_cnt).map(|_| std::sync::Mutex::new(Vec::new())).collect();
        let uniq_ref = &uniq_raws;
        thread::scope(|scope| {
            for wo in &wk_outs {
                let nui_ref = &next_ui;
                scope.spawn(move || {
                    let mut loc = Vec::new();
                    loop {
                        let ui = nui_ref.fetch_add(1, AtomicOrd::Relaxed);
                        if ui >= uniq_ref.len() || Instant::now() >= deadline {
                            break;
                        }
                        let (orig_ri, valid0, sc0) = uniq_ref[ui];
                        let (sc, pl, at) = polish_one_raw(&raw_plans[orig_ri], valid0, sc0);
                        loc.push((ui, sc, pl, at));
                    }
                    *wo.lock().unwrap() = loc;
                });
            }
        });
        let mut done_u = vec![false; uniq_raws.len()];
        for wo in wk_outs {
            for (ui, sc, pl, at) in wo.into_inner().unwrap() {
                done_u[ui] = true;
                let orig_ri = uniq_raws[ui].0;
                record_improve(sc, pl.clone(), at, &mut best_score, &mut best_plan, &mut improved_at);
                top_cands.push((sc, orig_ri, pl));
            }
        }
        for (ui, &done) in done_u.iter().enumerate() {
            if !done && uniq_raws[ui].1 {
                let (orig_ri, _, sc0) = uniq_raws[ui];
                top_cands.push((sc0, orig_ri, raw_plans[orig_ri].clone()));
            }
        }
    }

    let time_scale = deep_udon;
    let run_udon_beam = deep_udon;
    let s2_gate_ms = deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
    if s2_gate_ms >= 8.0 {
        let s2_sub_ms = if deep_udon && s2_gate_ms >= 20.0 {
            let s2_cap = if time_scale { 2_000.0 } else { 450.0 };
            let s2_frac = if time_scale { 0.22 } else { 0.20 };
            (s2_gate_ms * s2_frac).clamp(6.0, s2_cap)
        } else if run_udon_beam && s2_gate_ms >= 16.0 {
            (s2_gate_ms * 0.45).max(6.0)
        } else {
            (s2_gate_ms * 0.70).max(6.0)
        };
        top_cands.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut boost_bases: Vec<FlatPlan> = Vec::with_capacity(8);
        let push_unique_base = |bases: &mut Vec<FlatPlan>, cand: FlatPlan| {
            if !bases.iter().any(|b| plans_active_eq(b, &cand, na)) {
                bases.push(cand);
            }
        };
        let base_best = best_plan.clone();
        if let Some(late_base) = build_late_aligned_eod_sweep(prob, &base_best) {
            let prev_sc = best_score;
            consider(late_base.clone(), &mut best_plan, &mut best_score);
            if best_score > prev_sc {
                improved_at = Some(Instant::now());
            }
            push_unique_base(&mut boost_bases, late_base);
        }
        push_unique_base(&mut boost_bases, base_best);
        for &(_, _, ref pl) in &top_cands {
            if boost_bases.len() >= 4 {
                break;
            }
            push_unique_base(&mut boost_bases, pl.clone());
        }

        let eval_boost_job = |base_pl: &FlatPlan, job_seed: u64| -> Option<(i64, FlatPlan, Instant)> {
            let now_b = Instant::now();
            let remaining = deadline.saturating_duration_since(now_b).as_secs_f64() * 1000.0;
            if remaining < 8.0 {
                return None;
            }
            let job_ms = s2_sub_ms.min(remaining - 2.0);
            let job_cutoff = (now_b
                + Duration::try_from_secs_f64(job_ms / 1_000.0).unwrap_or_default())
                .min(deadline);
            let (boosted, mut b_sc, mut b_at) =
                stage2_free_fuel_boost_until_scored(prob, base_pl, job_cutoff, job_seed)?;
            let mut b_best = boosted.clone();
            let b_consider = |cand: FlatPlan,
                              best_p: &mut FlatPlan,
                              best_s: &mut i64,
                              best_at: &mut Instant| {
                if Instant::now() >= job_cutoff {
                    return;
                }
                let tr = simulate_prob_trace(prob, &cand);
                let now_c = Instant::now();
                if tr.valid && now_c <= job_cutoff {
                    let sc = canonical_plan_score(prob, &tr);
                    if sc > *best_s {
                        *best_s = sc;
                        *best_p = cand;
                        *best_at = now_c;
                    }
                }
            };
            if Instant::now() < job_cutoff {
                if let Some(scav_b) =
                    scavenge_patrol_tails_until(prob, &boosted, Some(job_cutoff))
                {
                    if !prob.is_last_day && Instant::now() < job_cutoff {
                        if let Some(dec_sb) =
                            decongest_roads_for_tomorrow_until(prob, &scav_b, Some(job_cutoff))
                        {
                            b_consider(dec_sb, &mut b_best, &mut b_sc, &mut b_at);
                        }
                    }
                    b_consider(scav_b, &mut b_best, &mut b_sc, &mut b_at);
                }
            }
            if !prob.is_last_day && Instant::now() < job_cutoff {
                if let Some(dec_b) =
                    decongest_roads_for_tomorrow_until(prob, &boosted, Some(job_cutoff))
                {
                    b_consider(dec_b, &mut b_best, &mut b_sc, &mut b_at);
                }
            }
            Some((b_sc, b_best, b_at))
        };

        if n_workers <= 1 {
            for (bi, bp) in boost_bases.iter().take(2).enumerate() {
                if Instant::now() >= deadline {
                    break;
                }
                let js = seed ^ ((bi as u64).wrapping_mul(0x1357_9BDF_2468_ACE0));
                if let Some((sc, pl, at)) = eval_boost_job(bp, js) {
                    record_improve(sc, pl.clone(), at, &mut best_score, &mut best_plan, &mut improved_at);
                    top_cands.push((sc, 10_000 + bi, pl));
                }
            }
        } else {
            let seeds_per_base = (n_workers / boost_bases.len().max(1)).clamp(2, 4);
            let mut b_jobs: Vec<(usize, u64)> =
                Vec::with_capacity(boost_bases.len() * seeds_per_base);
            for bi in 0..boost_bases.len() {
                for si in 0..seeds_per_base {
                    let js = seed
                        ^ ((bi as u64 + 1).wrapping_mul(0x1357_9BDF_2468_ACE1))
                        ^ ((si as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    b_jobs.push((bi, js));
                }
            }
            let next_bj = AtomicUsize::new(0);
            let bw_cnt = n_workers.min(b_jobs.len());
            let bw_outs: Vec<std::sync::Mutex<Vec<(usize, i64, FlatPlan, Instant)>>> =
                (0..bw_cnt).map(|_| std::sync::Mutex::new(Vec::new())).collect();
            let bases_ref = &boost_bases;
            let bjobs_ref = &b_jobs;
            thread::scope(|scope| {
                for bo in &bw_outs {
                    let nbj_ref = &next_bj;
                    scope.spawn(move || {
                        let mut loc = Vec::new();
                        loop {
                            if Instant::now() >= deadline {
                                break;
                            }
                            let ji = nbj_ref.fetch_add(1, AtomicOrd::Relaxed);
                            if ji >= bjobs_ref.len() {
                                break;
                            }
                            let (bi, js) = bjobs_ref[ji];
                            if let Some((sc, pl, at)) = eval_boost_job(&bases_ref[bi], js) {
                                loc.push((ji, sc, pl, at));
                            }
                        }
                        *bo.lock().unwrap() = loc;
                    });
                }
            });
            let mut all_b: Vec<(usize, i64, FlatPlan, Instant)> = Vec::new();
            for bo in bw_outs {
                all_b.extend(bo.into_inner().unwrap());
            }
            all_b.sort_unstable_by_key(|x| x.0);
            for (ji, sc, pl, at) in all_b {
                record_improve(sc, pl.clone(), at, &mut best_score, &mut best_plan, &mut improved_at);
                top_cands.push((sc, 10_000 + ji, pl));
            }
        }
    }

    if run_udon_beam && udon_beam_ready(prob) {
        let udon_gate_ms =
            deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
        if udon_gate_ms >= 6.0 {
            top_cands.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let max_bases = if deep_udon { 8usize } else { 3usize };
            let mut udon_bases: Vec<FlatPlan> = Vec::with_capacity(max_bases);
            udon_bases.push(best_plan.clone());
            for &(_, _, ref pl) in &top_cands {
                if udon_bases.len() >= max_bases {
                    break;
                }
                if !udon_bases.iter().any(|b| plans_active_eq(b, pl, na)) {
                    udon_bases.push(pl.clone());
                }
            }
            let beam_deadline = deadline
                .checked_sub(Duration::from_millis(1))
                .unwrap_or(deadline);
            if let Some(legs) = build_udon_beam_legs(prob, beam_deadline) {
                if n_workers <= 1 || (!deep_udon && udon_bases.len() <= 1) {
                    let n_b = udon_bases.len().min(if deep_udon { 3 } else { 2 }).max(1);
                    for (ui, bp) in udon_bases.iter().take(n_b).enumerate() {
                        let now_u = Instant::now();
                        let rem_u = beam_deadline.saturating_duration_since(now_u);
                        if rem_u < Duration::from_millis(4) {
                            break;
                        }
                        let share_deadline = if ui + 1 < n_b {
                            (now_u + rem_u.mul_f64(0.65)).min(beam_deadline)
                        } else {
                            beam_deadline
                        };
                        let opts = UdonBeamOpts {
                            seed: if deep_udon {
                                (seed ^ ((ui as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))) | 1
                            } else {
                                0
                            },
                            deep: deep_udon,
                            lock_eod: false,
                            min_end_fuels: None,
                            lock_tanker_cell: true,
                            check_roads: true,
                        };
                        if let Some((repacked, at)) = patrol_udon_beam_polish_with_legs(
                            prob,
                            &legs,
                            bp,
                            share_deadline,
                            opts,
                            None,
                        ) {
                            let tr_u = simulate_prob_trace(prob, &repacked);
                            if tr_u.valid {
                                let sc_u = canonical_plan_score(prob, &tr_u);
                                record_improve(
                                    sc_u,
                                    repacked.clone(),
                                    at,
                                    &mut best_score,
                                    &mut best_plan,
                                    &mut improved_at,
                                );
                                top_cands.push((sc_u, 20_000 + ui, repacked));
                            }
                        }
                    }
                } else if beam_deadline.saturating_duration_since(Instant::now())
                    >= Duration::from_millis(4)
                {
                    let uw_cnt = if deep_udon {
                        n_workers
                    } else {
                        n_workers.min(udon_bases.len())
                    };
                    let u_outs: Vec<Mutex<Option<(usize, i64, FlatPlan, Instant)>>> =
                        (0..uw_cnt).map(|_| Mutex::new(None)).collect();
                    let u_bases_ref = &udon_bases;
                    let legs_ref = &legs;
                    thread::scope(|scope| {
                        for (wi, uo) in u_outs.iter().enumerate() {
                            let bi = wi % u_bases_ref.len();
                            let w_seed = if deep_udon {
                                (seed ^ ((wi as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))) | 1
                            } else {
                                0
                            };
                            scope.spawn(move || {
                                if beam_deadline.saturating_duration_since(Instant::now())
                                    < Duration::from_millis(2)
                                {
                                    return;
                                }
                                let opts = UdonBeamOpts {
                                    seed: w_seed,
                                    deep: deep_udon,
                                    lock_eod: false,
                                    min_end_fuels: None,
                                    lock_tanker_cell: true,
                                    check_roads: true,
                                };
                                if let Some((repacked, at)) = patrol_udon_beam_polish_with_legs(
                                    prob,
                                    legs_ref,
                                    &u_bases_ref[bi],
                                    beam_deadline,
                                    opts,
                                    None,
                                ) {
                                    let tr_u = simulate_prob_trace(prob, &repacked);
                                    if tr_u.valid {
                                        let sc_u = canonical_plan_score(prob, &tr_u);
                                        *uo.lock().unwrap() = Some((wi, sc_u, repacked, at));
                                    }
                                }
                            });
                        }
                    });
                    for uo in u_outs {
                        if let Some((wi, sc_u, repacked, at)) = uo.into_inner().unwrap() {
                            record_improve(
                                sc_u,
                                repacked.clone(),
                                at,
                                &mut best_score,
                                &mut best_plan,
                                &mut improved_at,
                            );
                            top_cands.push((sc_u, 20_000 + wi, repacked));
                        }
                    }
                }
            }
        }
    }

    top_cands.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut pool_out = Vec::with_capacity(12);
    for (_, _, pl) in top_cands {
        if pool_out.len() >= 12 {
            break;
        }
        if !plans_active_eq(&pl, &best_plan, na)
            && !pool_out.iter().any(|p| plans_active_eq(p, &pl, na))
        {
            pool_out.push(pl);
        }
    }
    (best_plan, pool_out, improved_at)
}

#[cfg(test)]
mod tests;
