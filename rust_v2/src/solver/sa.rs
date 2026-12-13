use super::*;

pub(crate) fn pack_state_tours(
    num_agents: usize,
    st: &CandidateState,
) -> ([i32; MAX_AGENTS + 1], Vec<i32>) {
    let na = num_agents.min(MAX_AGENTS);
    let mut offs = [0i32; MAX_AGENTS + 1];
    let mut flat = Vec::new();
    for a in 0..na {
        offs[a] = flat.len() as i32;
        let len = st.len[a] as usize;
        for i in 0..len {
            flat.push(st.route[a][i] as i32);
        }
    }
    offs[na] = flat.len() as i32;
    (offs, flat)
}

pub(crate) fn solve_day_core_det(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    max_iters_per_island: u64,
    cap_ms: Option<f64>,
    seed: u64,
    threads: usize,
) -> FlatPlan {
    let nt = threads.max(1);
    solve_day_core_det_islands(
        prob,
        warm1,
        warm2,
        max_iters_per_island,
        cap_ms,
        seed,
        nt,
        nt,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_day_core_det_islands(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    max_iters_per_island: u64,
    cap_ms: Option<f64>,
    seed: u64,
    num_islands: usize,
    threads: usize,
) -> FlatPlan {
    let ni = num_islands.max(1);
    let worker_threads = threads.clamp(1, ni);
    let warm1_off_opt = warm1.map(|(o, _)| o);
    let warm1_spots_opt = warm1.map(|(_, s)| s);
    let warm2_off_opt = warm2.map(|(o, _)| o);
    let warm2_spots_opt = warm2.map(|(_, s)| s);
    let deadline_opt =
        cap_ms.map(|ms| Instant::now() + Duration::from_micros((ms.max(1.0) * 1000.0) as u64));

    let mut base_ws = Box::new(DecodeWorkspace::new());
    let empty_st = CandidateState::default();
    let mut best_plan = FlatPlan::default();
    let mut best_m = DecodedMetrics::default();
    decode_and_score(prob, &empty_st, &mut base_ws, &mut best_plan, &mut best_m);
    if deadline_opt.is_some_and(|dl| Instant::now() >= dl) {
        return best_plan;
    }
    let mut best_key = if best_m.valid {
        (best_m.objective, i64::MAX)
    } else {
        (i64::MIN / 2, i64::MAX)
    };

    let eval_island = |tid: usize,
                       isl_deadline: Option<Instant>,
                       ws: &mut DecodeWorkspace|
     -> (i64, Option<FlatPlan>) {
        if isl_deadline.is_some_and(|dl| Instant::now() >= dl) {
            return (i64::MIN / 2, None);
        }
        let mut rng =
            SplitMix64::new(seed ^ ((tid as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
        let mut cur_st = Box::new(CandidateState::default());
        init_island_candidate(
            prob,
            tid,
            warm1_off_opt,
            warm1_spots_opt,
            warm2_off_opt,
            warm2_spots_opt,
            &mut rng,
            &mut cur_st,
        );
        if isl_deadline.is_some_and(|dl| Instant::now() >= dl) {
            return (i64::MIN / 2, None);
        }
        let mut cur_plan = Box::new(FlatPlan::default());
        let mut cand_plan = Box::new(FlatPlan::default());
        let mut best_isl_plan = Box::new(FlatPlan::default());
        let mut cur_m = DecodedMetrics::default();
        let mut cand_m = DecodedMetrics::default();
        decode_and_score(prob, &cur_st, ws, &mut cur_plan, &mut cur_m);
        let mut best_isl_m = if cur_m.valid {
            best_isl_plan.offsets = cur_plan.offsets;
            best_isl_plan.total_len = cur_plan.total_len;
            let tl = cur_plan.total_len;
            best_isl_plan.kinds[..tl].copy_from_slice(&cur_plan.kinds[..tl]);
            best_isl_plan.vals[..tl].copy_from_slice(&cur_plan.vals[..tl]);
            canonicalize_state(&mut cur_st, &cur_m, prob);
            cur_m
        } else {
            DecodedMetrics::default()
        };

        let t_start = match tid % 4 {
            0 => 4_500_000.0,
            1 => 600_000.0,
            2 => 160_000.0,
            _ => 35_000.0,
        };
        let t_end = 600.0f64;
        let ratio = t_end / t_start;
        let mut weights = [
            2.4,
            1.0,
            1.6,
            if prob.num_patrols >= 2 { 1.6 } else { 0.0 },
            if prob.num_patrols >= 2 { 1.6 } else { 0.0 },
            2.8,
            if prob.num_patrols >= 2 { 1.1 } else { 0.0 },
            if prob.num_tankers > 0 { 1.8 } else { 0.0 },
            2.4,
            if prob.has_multi_spot_chains { 2.2 } else { 0.0 },
        ];
        let mut cand_st = Box::new(CandidateState::default());
        let mut temp = t_start;
        let denom = max_iters_per_island.max(1) as f64;

        for iter in 0..max_iters_per_island {
            if (iter & 3) == 0 && isl_deadline.is_some_and(|dl| Instant::now() >= dl) {
                break;
            }
            if (iter & 63) == 0 {
                let frac = (iter as f64 / denom).min(1.0);
                temp = t_start * ratio.powf(frac);
            }
            let wsum: f64 = weights.iter().sum();
            let mut pick = rng.rand_f64() * wsum;
            let mut op = 8usize;
            for (k, &w) in weights.iter().enumerate() {
                if w <= 0.0 {
                    continue;
                }
                pick -= w;
                if pick <= 0.0 {
                    op = k;
                    break;
                }
            }
            if !mutate_candidate(prob, &cur_st, &mut cand_st, op, &mut rng) {
                continue;
            }
            decode_and_score(prob, &cand_st, ws, &mut cand_plan, &mut cand_m);
            if !cand_m.valid {
                continue;
            }
            let record = cand_m.objective > best_isl_m.objective;
            if record {
                best_isl_m = cand_m;
                best_isl_plan.offsets = cand_plan.offsets;
                best_isl_plan.total_len = cand_plan.total_len;
                let tl = cand_plan.total_len;
                best_isl_plan.kinds[..tl].copy_from_slice(&cand_plan.kinds[..tl]);
                best_isl_plan.vals[..tl].copy_from_slice(&cand_plan.vals[..tl]);
            }
            let delta = cand_m.objective - cur_m.objective;
            let accept =
                delta >= 0 || (temp > 1.0 && rng.rand_f64() < ((delta as f64) / temp).exp());
            if accept {
                if cand_m.objective > cur_m.objective {
                    weights[op] = (weights[op] * 0.98 + 0.15).min(10.0);
                } else {
                    weights[op] = (weights[op] * 0.995 + 0.005).max(0.2);
                }
                canonicalize_state(&mut cand_st, &cand_m, prob);
                std::mem::swap(&mut cur_st, &mut cand_st);
                cur_m = cand_m;
            } else {
                weights[op] = (weights[op] * 0.997).max(0.2);
            }
        }
        if best_isl_m.objective > i64::MIN / 4 {
            (best_isl_m.objective, Some(*best_isl_plan))
        } else {
            (i64::MIN / 2, None)
        }
    };

    let mut slot_outs: Vec<(i64, Option<FlatPlan>)> = (0..ni).map(|_| (i64::MIN / 2, None)).collect();
    if worker_threads == 1 {
        for (tid, out_slot) in slot_outs.iter_mut().enumerate() {
            let isl_dl = deadline_opt.map(|dl| {
                let now = Instant::now();
                if now >= dl {
                    dl
                } else {
                    let rem_isl = (ni - tid).max(1) as f64;
                    let slice = dl.saturating_duration_since(now).as_secs_f64() / rem_isl;
                    (now + Duration::from_secs_f64(slice)).min(dl)
                }
            });
            if isl_dl.is_some_and(|dl| Instant::now() >= dl) {
                break;
            }
            *out_slot = eval_island(tid, isl_dl, &mut base_ws);
        }
    } else {
        let num_waves = ni.div_ceil(worker_threads).max(1);
        for (w_idx, out_chunk) in slot_outs.chunks_mut(worker_threads).enumerate() {
            let wave_dl = deadline_opt.map(|dl| {
                let now = Instant::now();
                if now >= dl {
                    dl
                } else {
                    let rem_w = (num_waves - w_idx).max(1) as f64;
                    let slice = dl.saturating_duration_since(now).as_secs_f64() / rem_w;
                    (now + Duration::from_secs_f64(slice)).min(dl)
                }
            });
            if wave_dl.is_some_and(|dl| Instant::now() >= dl) {
                break;
            }
            let base_tid = w_idx * worker_threads;
            let eval_ref = &eval_island;
            thread::scope(|scope| {
                for (off, out_slot) in out_chunk.iter_mut().enumerate() {
                    let tid = base_tid + off;
                    scope.spawn(move || {
                        let mut ws = Box::new(DecodeWorkspace::new());
                        *out_slot = eval_ref(tid, wave_dl, &mut ws);
                    });
                }
            });
        }
    }

    for (tid, (obj, plan_opt)) in slot_outs.into_iter().enumerate() {
        if let Some(pl) = plan_opt {
            let key = (obj, -(tid as i64));
            if key > best_key {
                best_key = key;
                best_plan = pl;
            }
        }
    }
    best_plan
}

pub(crate) fn solve_day_core(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    rem_ms: f64,
    seed: u64,
    threads: usize,
) -> (FlatPlan, DecodedMetrics, CandidateState, u64) {
    solve_day_core_with_init(prob, warm1, warm2, None, 1.0, rem_ms, seed, threads)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_day_core_with_init(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    init_state: Option<&CandidateState>,
    temp_scale: f64,
    rem_ms: f64,
    seed: u64,
    threads: usize,
) -> (FlatPlan, DecodedMetrics, CandidateState, u64) {
    let (plan, metrics, state, iters, _islands, _es) = solve_day_core_ext(
        prob,
        warm1,
        warm2,
        init_state,
        temp_scale,
        rem_ms,
        seed,
        threads,
        None,
    );
    (plan, metrics, state, iters)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EarlyStopPolicy {
    Tier1 {
        chain_ceiling: i32,
    },
    Tier2Wave1 {
        chain_ceiling: i32,
        udon_ceiling: i32,
    },
    Tier2Wave2 {
        chain_ceiling: i32,
    },
}

pub(super) struct IslandPlan {
    pub(super) plan: FlatPlan,
    pub(super) best_reached_us: u64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct CoreSearchOpts {
    pub(super) udon_ruin_chain_ceiling: Option<i32>,
    pub(super) udon_focus_from_incumbent: bool,
    pub(super) abs_deadline: Option<Instant>,
}

/// Compute `(chain_ceiling, min_elapsed_us, plateau_us, udon_ceiling)` for an `EarlyStopPolicy`.
#[inline]
pub(super) fn early_stop_thresholds_us(
    policy: EarlyStopPolicy,
    eff_ms: f64,
) -> (i32, u64, u64, Option<i32>) {
    match policy {
        EarlyStopPolicy::Tier1 { chain_ceiling } => (
            chain_ceiling,
            ((eff_ms * 0.25).clamp(100.0, 1_400.0) * 1000.0) as u64,
            ((eff_ms * 0.15).clamp(70.0, 750.0) * 1000.0) as u64,
            None,
        ),
        EarlyStopPolicy::Tier2Wave1 {
            chain_ceiling,
            udon_ceiling,
        } => (
            chain_ceiling,
            ((eff_ms * 0.35).clamp(1_400.0, 5_500.0) * 1000.0) as u64,
            ((eff_ms * 0.18).clamp(900.0, 2_200.0) * 1000.0) as u64,
            Some(udon_ceiling),
        ),
        EarlyStopPolicy::Tier2Wave2 { chain_ceiling } => (
            chain_ceiling,
            ((eff_ms * 0.25).clamp(600.0, 1_500.0) * 1000.0) as u64,
            ((eff_ms * 0.20).clamp(500.0, 1_200.0) * 1000.0) as u64,
            None,
        ),
    }
}

pub(super) struct CoreSolveOutput {
    pub(super) plan: FlatPlan,
    pub(super) metrics: DecodedMetrics,
    pub(super) state: CandidateState,
    pub(super) iters: u64,
    pub(super) islands: IslandResults,
    pub(super) early_stopped: bool,
    pub(super) best_reached_us: u64,
}

pub(super) struct IslandResults {
    pub(super) harvested: Vec<IslandPlan>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn solve_day_core_ext(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    init_state: Option<&CandidateState>,
    temp_scale: f64,
    rem_ms: f64,
    seed: u64,
    threads: usize,
    early_stop: Option<EarlyStopPolicy>,
) -> (FlatPlan, DecodedMetrics, CandidateState, u64, IslandResults, bool) {
    let out = solve_day_core_with_opts(
        prob,
        warm1,
        warm2,
        init_state,
        temp_scale,
        rem_ms,
        seed,
        threads,
        early_stop,
        CoreSearchOpts::default(),
    );
    (
        out.plan,
        out.metrics,
        out.state,
        out.iters,
        out.islands,
        out.early_stopped,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn solve_day_core_with_opts(
    prob: &SolverProblem,
    warm1: Option<(&[i32], &[i32])>,
    warm2: Option<(&[i32], &[i32])>,
    init_state: Option<&CandidateState>,
    temp_scale: f64,
    rem_ms: f64,
    seed: u64,
    threads: usize,
    early_stop: Option<EarlyStopPolicy>,
    core_opts: CoreSearchOpts,
) -> CoreSolveOutput {
    let t_core = Instant::now();
    let eff_ms = rem_ms.max(1.0);
    let local_deadline = t_core + Duration::from_micros((eff_ms * 972.0) as u64);
    let deadline = core_opts
        .abs_deadline
        .map_or(local_deadline, |abs| abs.min(local_deadline));
    let (es_enabled, es_ceil, es_min_elapsed_us, es_plateau_us, es_udon_ceil) = match early_stop {
        None => (false, 0, 0, 0, None),
        Some(policy) => {
            let (ceil, min_el, plateau, udon_ceil) = early_stop_thresholds_us(policy, eff_ms);
            (true, ceil, min_el, plateau, udon_ceil)
        }
    };

    struct SharedBest {
        plan: FlatPlan,
        metrics: DecodedMetrics,
        state: CandidateState,
        sig_obj: i64,
        sig_chains: i32,
        sig_udons: i32,
        elites: Vec<(u64, u64, Box<CandidateState>, DecodedMetrics)>,
    }

    let push_elite = |elites: &mut Vec<(u64, u64, Box<CandidateState>, DecodedMetrics)>,
                      st: &CandidateState,
                      m: DecodedMetrics,
                      na: usize| {
        let sig = st.route_signature(na);
        if let Some(pos) = elites.iter().position(|x| x.0 == sig) {
            if m.objective > elites[pos].3.objective {
                elites[pos].2.copy_active_from(st, na);
                elites[pos].3 = m;
                elites.sort_unstable_by(|a, b| b.3.objective.cmp(&a.3.objective));
            }
            return;
        }
        let bsig = st.basin_signature(na);
        let mut same_basin_cnt = 0usize;
        let mut worst_same_pos: Option<usize> = None;
        for (idx, item) in elites.iter().enumerate() {
            if item.1 == bsig {
                same_basin_cnt += 1;
                worst_same_pos = Some(idx);
            }
        }
        if same_basin_cnt >= 2 {
            if let Some(wp) = worst_same_pos {
                if m.objective > elites[wp].3.objective {
                    elites[wp].0 = sig;
                    elites[wp].1 = bsig;
                    elites[wp].2.copy_active_from(st, na);
                    elites[wp].3 = m;
                    elites.sort_unstable_by(|a, b| b.3.objective.cmp(&a.3.objective));
                }
            }
            return;
        }
        if elites.len() < 16 {
            let mut c_st = Box::new(CandidateState::default());
            c_st.copy_active_from(st, na);
            elites.push((sig, bsig, c_st, m));
            elites.sort_unstable_by(|a, b| b.3.objective.cmp(&a.3.objective));
        } else if m.objective > elites[15].3.objective {
            elites[15].0 = sig;
            elites[15].1 = bsig;
            elites[15].2.copy_active_from(st, na);
            elites[15].3 = m;
            elites.sort_unstable_by(|a, b| b.3.objective.cmp(&a.3.objective));
        }
    };

    let global_best_obj = AtomicI64::new(i64::MIN / 2);
    let best_daily_chains = AtomicI64::new(0);
    let best_udons = AtomicI64::new(0);
    let last_improve_us = AtomicU64::new(0);
    let best_reached_us = AtomicU64::new(0);
    let early_stop_flag = AtomicBool::new(false);
    let total_iters = AtomicU64::new(0);
    let island_plans = Mutex::new(Vec::with_capacity(threads.max(1)));
    let shared_best = Mutex::new(SharedBest {
        plan: FlatPlan::default(),
        metrics: DecodedMetrics::default(),
        state: CandidateState::default(),
        sig_obj: i64::MIN / 2,
        sig_chains: 0,
        sig_udons: 0,
        elites: Vec::with_capacity(16),
    });

    {
        let mut ws = Box::new(DecodeWorkspace::new());
        let empty_st = CandidateState::default();
        let mut tmp_p = FlatPlan::default();
        let mut tmp_m = DecodedMetrics::default();
        decode_and_score(prob, &empty_st, &mut ws, &mut tmp_p, &mut tmp_m);
        if tmp_m.valid {
            global_best_obj.store(tmp_m.objective, AtomicOrd::Relaxed);
            best_daily_chains.store(tmp_m.daily_chains as i64, AtomicOrd::Relaxed);
            best_udons.store(tmp_m.udons as i64, AtomicOrd::Relaxed);
            let mut sb = shared_best.lock().unwrap();
            sb.plan = tmp_p;
            sb.metrics = tmp_m;
            sb.state = empty_st.clone();
            sb.sig_obj = tmp_m.objective;
            sb.sig_chains = tmp_m.daily_chains;
            sb.sig_udons = tmp_m.udons;
            push_elite(&mut sb.elites, &empty_st, tmp_m, prob.num_agents);
        }
        if let Some(st0) = init_state {
            let mut init_p = FlatPlan::default();
            let mut init_m = DecodedMetrics::default();
            decode_and_score(prob, st0, &mut ws, &mut init_p, &mut init_m);
            if init_m.valid {
                let mut sb = shared_best.lock().unwrap();
                push_elite(&mut sb.elites, st0, init_m, prob.num_agents);
                if init_m.objective > global_best_obj.load(AtomicOrd::Relaxed) {
                    global_best_obj.store(init_m.objective, AtomicOrd::Relaxed);
                    best_daily_chains.store(init_m.daily_chains as i64, AtomicOrd::Relaxed);
                    best_udons.store(init_m.udons as i64, AtomicOrd::Relaxed);
                    best_reached_us.store(t_core.elapsed().as_micros() as u64, AtomicOrd::Relaxed);
                    sb.plan = init_p;
                    sb.metrics = init_m;
                    sb.state.copy_active_from(st0, prob.num_agents);
                    sb.sig_obj = init_m.objective;
                    sb.sig_chains = init_m.daily_chains;
                    sb.sig_udons = init_m.udons;
                }
            }
        }
    }

    let warm1_off_opt = warm1.map(|(o, _)| o);
    let warm1_spots_opt = warm1.map(|(_, s)| s);
    let warm2_off_opt = warm2.map(|(o, _)| o);
    let warm2_spots_opt = warm2.map(|(_, s)| s);

    thread::scope(|scope| {
        for tid in 0..threads.max(1) {
            let prob_ref = prob;
            let obj_ref = &global_best_obj;
            let chains_ref = &best_daily_chains;
            let udons_ref = &best_udons;
            let imp_us_ref = &last_improve_us;
            let best_us_ref = &best_reached_us;
            let es_flag_ref = &early_stop_flag;
            let best_ref = &shared_best;
            let iters_ref = &total_iters;
            let islands_ref = &island_plans;
            let udon_ruin_ceil = core_opts.udon_ruin_chain_ceiling;
            let udon_focus = core_opts.udon_focus_from_incumbent;
            scope.spawn(move || {
                let mut rng =
                    SplitMix64::new(seed ^ ((tid as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
                let mut ws = Box::new(DecodeWorkspace::new());
                ws.archive_tail_visits = true;
                let mut cur_st = Box::new(CandidateState::default());
                if let Some(st0) = init_state {
                    if (udon_focus && temp_scale < 0.8)
                        || temp_scale <= 0.20
                        || (tid >= 6 && (tid % 4 == 0 || (temp_scale < 0.8 && tid % 2 == 0)))
                    {
                        cur_st.copy_active_from(st0, prob_ref.num_agents);
                        if udon_focus && temp_scale < 0.8 && tid > 0 {
                            let mut pert = Box::new(CandidateState::default());
                            if mutate_candidate(
                                prob_ref,
                                &cur_st,
                                &mut pert,
                                OP_UDON_RUIN_REPAIR,
                                &mut rng,
                            ) {
                                cur_st.copy_active_from(&pert, prob_ref.num_agents);
                            }
                        }
                    } else {
                        init_island_candidate(
                            prob_ref,
                            tid,
                            warm1_off_opt,
                            warm1_spots_opt,
                            warm2_off_opt,
                            warm2_spots_opt,
                            &mut rng,
                            &mut cur_st,
                        );
                    }
                } else {
                    init_island_candidate(
                        prob_ref,
                        tid,
                        warm1_off_opt,
                        warm1_spots_opt,
                        warm2_off_opt,
                        warm2_spots_opt,
                        &mut rng,
                        &mut cur_st,
                    );
                }

                let mut cur_plan = Box::new(FlatPlan::default());
                let mut cand_plan = Box::new(FlatPlan::default());
                let mut island_best_plan = Box::new(FlatPlan::default());
                let mut cur_m = DecodedMetrics::default();
                let mut cand_m = DecodedMetrics::default();

                decode_and_score(prob_ref, &cur_st, &mut ws, &mut cur_plan, &mut cur_m);
                let mut island_best_us = 0u64;
                let mut island_best_m = if cur_m.valid {
                    island_best_plan.copy_active_from(&cur_plan);
                    island_best_us = t_core.elapsed().as_micros() as u64;
                    canonicalize_state(&mut cur_st, &cur_m, prob_ref);
                    cur_m
                } else {
                    DecodedMetrics::default()
                };

                if cur_m.valid {
                    let common = cur_m;
                    let mut sb = best_ref.lock().unwrap();
                    push_elite(&mut sb.elites, &cur_st, common, prob_ref.num_agents);
                    if common.objective > obj_ref.load(AtomicOrd::Relaxed) {
                        let now_us = t_core.elapsed().as_micros() as u64;
                        obj_ref.store(common.objective, AtomicOrd::Relaxed);
                        chains_ref.store(common.daily_chains as i64, AtomicOrd::Relaxed);
                        udons_ref.store(common.udons as i64, AtomicOrd::Relaxed);
                        best_us_ref.store(now_us, AtomicOrd::Relaxed);
                        if common.daily_chains > sb.sig_chains
                            || common.udons > sb.sig_udons
                            || common.objective.saturating_sub(sb.sig_obj) >= 20_000
                        {
                            sb.sig_chains = common.daily_chains;
                            sb.sig_udons = common.udons;
                            sb.sig_obj = common.objective;
                            imp_us_ref.store(now_us, AtomicOrd::Relaxed);
                        }
                        sb.plan.copy_active_from(&cur_plan);
                        sb.metrics = common;
                        sb.state.copy_active_from(&cur_st, prob_ref.num_agents);
                    }
                }

                let base_temp = match tid % 4 {
                    0 => 4_500_000.0,
                    1 => 850_000.0,
                    2 => 200_000.0,
                    _ => 42_000.0,
                };
                let t_end_temp = 600.0f64;
                let t_start_temp = (base_temp * temp_scale).max(t_end_temp * 2.0);
                let temp_ratio = t_end_temp / t_start_temp;
                let mut weights = [
                    2.4,
                    1.0,
                    1.6,
                    if prob_ref.num_patrols >= 2 { 1.6 } else { 0.0 },
                    if prob_ref.num_patrols >= 2 { 1.6 } else { 0.0 },
                    2.8,
                    if prob_ref.num_patrols >= 2 { 1.1 } else { 0.0 },
                    if prob_ref.num_tankers > 0 { 1.8 } else { 0.0 },
                    2.5,
                    if prob_ref.has_multi_spot_chains { 2.2 } else { 0.0 },
                ];
                let mut udon_op_weight = if udon_focus { 7.5f64 } else { 3.5f64 };
                let udon_op_cap = if udon_focus { 14.0f64 } else { 10.0f64 };
                let stag_limit = if udon_focus { 18_000u64 } else { 36_000u64 };
                let mut local_iters = 0u64;
                let mut stag_iters = 0u64;
                let mut reheat_mult = 1.0f64;
                let mut temp = t_start_temp;
                let mut cand_st = Box::new(CandidateState::default());

                loop {
                    if (local_iters & 7) == 0
                        && (es_flag_ref.load(AtomicOrd::Relaxed) || Instant::now() >= deadline)
                    {
                        break;
                    }
                    if (local_iters & 63) == 0 {
                        let now_el = t_core.elapsed();
                        if es_enabled
                            && chains_ref.load(AtomicOrd::Relaxed) >= es_ceil as i64
                        {
                            let now_us = now_el.as_micros() as u64;
                            let stall_us =
                                now_us.saturating_sub(imp_us_ref.load(AtomicOrd::Relaxed));
                            let fast_saturated = es_udon_ceil.is_some_and(|uc| {
                                uc > 0 && udons_ref.load(AtomicOrd::Relaxed) >= uc as i64
                            }) && now_us >= 400_000
                                && stall_us >= 250_000;
                            let converged =
                                now_us >= es_min_elapsed_us && stall_us >= es_plateau_us;
                            if fast_saturated || converged {
                                es_flag_ref.store(true, AtomicOrd::Relaxed);
                                break;
                            }
                        }
                        let frac = (now_el.as_secs_f64() * 1000.0 / eff_ms).min(1.0);
                        reheat_mult = (reheat_mult * 0.96).max(1.0);
                        temp = (t_start_temp * temp_ratio.powf(frac) * reheat_mult)
                            .min(t_start_temp);
                    }
                    local_iters += 1;
                    stag_iters += 1;

                    // Stagnation-triggered diverse archive migration + independent odd-thread re-init
                    if stag_iters >= stag_limit {
                        stag_iters = 0;
                        let brands_secured = udon_ruin_ceil.is_some_and(|c| {
                            c > 0 && chains_ref.load(AtomicOrd::Relaxed) >= c as i64
                        });
                        reheat_mult = if udon_focus && brands_secured { 3.0 } else { 6.0 };
                        if (tid & 1) == 1 && !(udon_focus && brands_secured) {
                            init_island_candidate(
                                prob_ref,
                                tid.wrapping_add((local_iters as usize >> 12) & 7),
                                warm1_off_opt,
                                warm1_spots_opt,
                                warm2_off_opt,
                                warm2_spots_opt,
                                &mut rng,
                                &mut cand_st,
                            );
                            decode_and_score(
                                prob_ref,
                                &cand_st,
                                &mut ws,
                                &mut cand_plan,
                                &mut cand_m,
                            );
                            if cand_m.valid {
                                canonicalize_state(&mut cand_st, &cand_m, prob_ref);
                                std::mem::swap(&mut cur_st, &mut cand_st);
                                cur_m = cand_m;
                            }
                        } else {
                            let pulled = {
                                let sb = best_ref.lock().unwrap();
                                if !sb.elites.is_empty() {
                                    let pick_e = if udon_focus && brands_secured {
                                        let ceil = udon_ruin_ceil.unwrap_or(0);
                                        let full_cnt = sb
                                            .elites
                                            .iter()
                                            .filter(|e| e.3.daily_chains >= ceil)
                                            .count();
                                        if full_cnt > 0 {
                                            let target = rng.rand_int(full_cnt);
                                            sb.elites
                                                .iter()
                                                .enumerate()
                                                .filter(|(_, e)| e.3.daily_chains >= ceil)
                                                .nth(target)
                                                .map_or(0, |(idx, _)| idx)
                                        } else {
                                            rng.rand_int(sb.elites.len())
                                        }
                                    } else {
                                        rng.rand_int(sb.elites.len())
                                    };
                                    cur_st.copy_active_from(
                                        &sb.elites[pick_e].2,
                                        prob_ref.num_agents,
                                    );
                                    cur_m = sb.elites[pick_e].3;
                                    true
                                } else {
                                    false
                                }
                            };
                            let stag_op = if udon_ruin_ceil.is_some_and(|c| {
                                c > 0 && cur_m.valid && cur_m.daily_chains >= c
                            }) {
                                OP_UDON_RUIN_REPAIR
                            } else {
                                8
                            };
                            if pulled
                                && mutate_candidate(
                                    prob_ref,
                                    &cur_st,
                                    &mut cand_st,
                                    stag_op,
                                    &mut rng,
                                )
                            {
                                decode_and_score(
                                    prob_ref,
                                    &cand_st,
                                    &mut ws,
                                    &mut cand_plan,
                                    &mut cand_m,
                                );
                                if cand_m.valid {
                                    canonicalize_state(&mut cand_st, &cand_m, prob_ref);
                                    std::mem::swap(&mut cur_st, &mut cand_st);
                                    cur_m = cand_m;
                                }
                            }
                        }
                    }

                    let udon_op_active = udon_ruin_ceil
                        .is_some_and(|c| c > 0 && cur_m.valid && cur_m.daily_chains >= c);
                    let base_wsum: f64 = weights.iter().sum();
                    let wsum = base_wsum + if udon_op_active { udon_op_weight } else { 0.0 };
                    let mut pick = rng.rand_f64() * wsum;
                    let mut op = 8usize;
                    if udon_op_active && pick >= base_wsum {
                        op = OP_UDON_RUIN_REPAIR;
                    } else {
                        for (k, &w) in weights.iter().enumerate() {
                            if w <= 0.0 {
                                continue;
                            }
                            pick -= w;
                            if pick <= 0.0 {
                                op = k;
                                break;
                            }
                        }
                    }

                    if !mutate_candidate(prob_ref, &cur_st, &mut cand_st, op, &mut rng) {
                        continue;
                    }
                    let reject_floor = if cur_m.valid {
                        let sa_floor = if temp > 1.0 {
                            cur_m.objective.saturating_sub((14.0 * temp) as i64)
                        } else {
                            cur_m.objective
                        };
                        sa_floor.min(island_best_m.objective)
                    } else {
                        i64::MIN
                    };
                    decode_and_score_screened(
                        prob_ref,
                        &cand_st,
                        &mut ws,
                        &mut cand_plan,
                        &mut cand_m,
                        reject_floor,
                    );
                    if !cand_m.valid {
                        continue;
                    }

                    if cand_m.objective > island_best_m.objective && Instant::now() < deadline {
                        let mut edu_st = (*cand_st).clone();
                        let mut local_assigned = [0i32; MAX_SPOTS];
                        for &p_id in &prob_ref.patrol_ids[..prob_ref.num_patrols] {
                            for idx in 0..edu_st.len[p_id] as usize {
                                local_assigned[edu_st.route[p_id][idx] as usize] += 1;
                            }
                        }
                        let mut edu_changed = false;
                        for &p_id in &prob_ref.patrol_ids[..prob_ref.num_patrols] {
                            let l0 = edu_st.len[p_id] as usize;
                            let r0 = edu_st.route[p_id];
                            educate_patrol_route(prob_ref, &mut edu_st, p_id, &mut local_assigned);
                            if edu_st.route[p_id][..l0] != r0[..l0] {
                                edu_changed = true;
                            }
                        }
                        if edu_changed {
                            let mut edu_plan = FlatPlan::default();
                            let mut edu_m = DecodedMetrics::default();
                            decode_and_score(prob_ref, &edu_st, &mut ws, &mut edu_plan, &mut edu_m);
                            if edu_m.valid && edu_m.objective > cand_m.objective {
                                *cand_st = edu_st;
                                *cand_plan = edu_plan;
                                cand_m = edu_m;
                            }
                        }
                        if ws.archive_tail_visits && Instant::now() < deadline {
                            if let Some((next_st, next_plan, next_m)) = rewrite_elite_tail(
                                prob_ref, &cand_st, &cand_plan, &cand_m, &mut ws,
                            ) {
                                *cand_st = next_st;
                                *cand_plan = next_plan;
                                cand_m = next_m;
                            }
                        }
                    }
                    let record = cand_m.objective > island_best_m.objective;
                    if record {
                        island_best_m = cand_m;
                        island_best_plan.copy_active_from(&cand_plan);
                        island_best_us = t_core.elapsed().as_micros() as u64;
                        stag_iters = 0;
                        if let Ok(mut sb) = best_ref.try_lock() {
                            let common = cand_m;
                            push_elite(&mut sb.elites, &cand_st, common, prob_ref.num_agents);
                        }
                    }

                    let delta = cand_m.objective - cur_m.objective;
                    let mut accept = delta >= 0;
                    if !accept && temp > 1.0 {
                        let prob_acc = ((delta as f64) / temp).exp();
                        if rng.rand_f64() < prob_acc {
                            accept = true;
                        }
                    }

                    if accept {
                        if op == OP_UDON_RUIN_REPAIR {
                            if cand_m.objective > cur_m.objective {
                                udon_op_weight = (udon_op_weight * 0.98 + 0.15).min(udon_op_cap);
                            } else {
                                udon_op_weight = (udon_op_weight * 0.995 + 0.005).max(0.5);
                            }
                        } else if cand_m.objective > cur_m.objective {
                            weights[op] = (weights[op] * 0.98 + 0.15).min(10.0);
                        } else {
                            weights[op] = (weights[op] * 0.995 + 0.005).max(0.2);
                        }
                        canonicalize_state(&mut cand_st, &cand_m, prob_ref);
                        std::mem::swap(&mut cur_st, &mut cand_st);
                        cur_m = cand_m;

                        let common = cur_m;
                        if common.objective > obj_ref.load(AtomicOrd::Relaxed) {
                            let mut sb = best_ref.lock().unwrap();
                            push_elite(&mut sb.elites, &cur_st, common, prob_ref.num_agents);
                            if common.objective > obj_ref.load(AtomicOrd::Relaxed) {
                                let now_us = t_core.elapsed().as_micros() as u64;
                                obj_ref.store(common.objective, AtomicOrd::Relaxed);
                                chains_ref.store(common.daily_chains as i64, AtomicOrd::Relaxed);
                                udons_ref.store(common.udons as i64, AtomicOrd::Relaxed);
                                best_us_ref.store(now_us, AtomicOrd::Relaxed);
                                if common.daily_chains > sb.sig_chains
                                    || common.udons > sb.sig_udons
                                    || common.objective.saturating_sub(sb.sig_obj) >= 20_000
                                {
                                    sb.sig_chains = common.daily_chains;
                                    sb.sig_udons = common.udons;
                                    sb.sig_obj = common.objective;
                                    imp_us_ref.store(now_us, AtomicOrd::Relaxed);
                                }
                                sb.plan.copy_active_from(&cand_plan);
                                sb.metrics = common;
                                sb.state.copy_active_from(&cur_st, prob_ref.num_agents);
                                if op == OP_UDON_RUIN_REPAIR {
                                    udon_op_weight = (udon_op_weight + 0.5).min(udon_op_cap);
                                } else {
                                    weights[op] = (weights[op] + 0.5).min(10.0);
                                }
                            }
                        }
                    } else if op == OP_UDON_RUIN_REPAIR {
                        udon_op_weight = (udon_op_weight * 0.997).max(0.5);
                    } else {
                        weights[op] = (weights[op] * 0.997).max(0.2);
                    }
                }
                if island_best_m.valid {
                    islands_ref.lock().unwrap().push(IslandPlan {
                        plan: *island_best_plan,
                        best_reached_us: island_best_us,
                    });
                }
                iters_ref.fetch_add(local_iters, AtomicOrd::Relaxed);
            });
        }
    });

    let sb = shared_best.into_inner().unwrap();
    let harvested = island_plans.into_inner().unwrap();
    CoreSolveOutput {
        plan: sb.plan,
        metrics: sb.metrics,
        state: sb.state,
        iters: total_iters.load(AtomicOrd::Relaxed),
        islands: IslandResults { harvested },
        early_stopped: early_stop_flag.load(AtomicOrd::Relaxed),
        best_reached_us: best_reached_us.load(AtomicOrd::Relaxed),
    }
}

pub(crate) fn pack_warm_tours(
    num_agents: usize,
    tours: &[Vec<i32>],
) -> ([i32; MAX_AGENTS + 1], Vec<i32>) {
    let na = num_agents.min(MAX_AGENTS);
    let mut offs = [0i32; MAX_AGENTS + 1];
    let mut flat = Vec::new();
    for a in 0..na {
        offs[a] = flat.len() as i32;
        if let Some(t) = tours.get(a) {
            flat.extend_from_slice(t);
        }
    }
    offs[na] = flat.len() as i32;
    (offs, flat)
}
