use super::*;

#[derive(Clone, Debug)]
pub struct DaySolveSummary {
    pub plan: FlatPlan,
    pub new_match_chains: i32,
    pub daily_chains: i32,
    pub udons: i32,
    pub iterations: u64,
    pub canonical_score: i64,
    /// The solver deliberately selected a rollout plan for the caller to consider.
    pub next_day_switched: bool,
}

#[derive(Clone, Copy)]
pub struct MatheuristicOptions<'a> {
    pub crowd_hist: Option<&'a crate::repr::CrowdStateHistory>,
    pub parsed_others: &'a [crate::wire::OpponentTeamObs],
    pub commander: Option<&'a crate::cluster::ClusterCommander>,
    pub match_epoch: u32,
    pub enable_gpu_mc: bool,
    pub enable_early_stop: bool,
    pub coverage_columns: bool,
    pub previous_spot_tours: Option<&'a [Vec<i32>]>,
    /// A complete plan to replay and rank alongside the generated candidates.
    pub extra_candidate: Option<&'a FlatPlan>,
    pub deadline: Option<Instant>,
    /// Use a single daily search and honor its worker allotment in every phase.
    pub role_trial: bool,
}

impl<'a> Default for MatheuristicOptions<'a> {
    fn default() -> Self {
        Self {
            crowd_hist: None,
            parsed_others: &[],
            commander: None,
            match_epoch: 0,
            enable_gpu_mc: true,
            enable_early_stop: false,
            coverage_columns: false,
            previous_spot_tours: None,
            extra_candidate: None,
            deadline: None,
            role_trial: false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn solve_day_matheuristic(
    cfg: &crate::wire::MatchConfig,
    road_state: &[i32],
    prev_road_stays: Option<&[i32]>,
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    agent_cells: &[i32],
    agent_fuels: &[i32],
    current_day_1idx: i32,
    time_budget_ms: f64,
    seed: u64,
    num_threads: usize,
    opts: MatheuristicOptions<'_>,
) -> DaySolveSummary {
    solve_day_matheuristic_impl(
        cfg, road_state, prev_road_stays, spot_stocks, match_collected_chains, agent_types,
        agent_cells, agent_fuels, current_day_1idx, time_budget_ms, seed, num_threads, opts,
        !opts.role_trial,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn solve_day_matheuristic_impl(
    cfg: &crate::wire::MatchConfig,
    road_state: &[i32],
    prev_road_stays: Option<&[i32]>,
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    agent_cells: &[i32],
    agent_fuels: &[i32],
    current_day_1idx: i32,
    time_budget_ms: f64,
    seed: u64,
    num_threads: usize,
    opts: MatheuristicOptions<'_>,
    allow_lookahead: bool,
) -> DaySolveSummary {
    let t_start = Instant::now();
    let budget = Duration::try_from_secs_f64(time_budget_ms.max(0.0) / 1_000.0).unwrap_or_default();
    let local_deadline = t_start.checked_add(budget).unwrap_or(t_start);
    let day_deadline = opts.deadline.map_or(local_deadline, |outer| outer.min(local_deadline));
    let total_days = cfg.day_steps.len().max(1) as i32;
    let day_budget = day_deadline.saturating_duration_since(t_start);
    let use_two_day_full = allow_lookahead && (1..total_days).contains(&current_day_1idx);
    if current_day_1idx == total_days && allow_lookahead {
        log_two_day_full(current_day_1idx, &[], &[], 0, Duration::ZERO, "");
    }
    let time_scale = allow_lookahead;
    let day_budget_ms = day_budget.as_secs_f64() * 1_000.0;
    let post_tail_reserve = post_lookahead_udon_tail_reserve(
        day_budget,
        use_two_day_full,
        allow_lookahead,
        true,
        current_day_1idx >= total_days,
    );
    let next_day_select_and_reserve = use_two_day_full.then(|| {
        let legacy_reserve = day_budget / 2;
        let ts_tail = time_scale_udon_tail_reserve(
            day_budget,
            true,
            legacy_reserve,
            current_day_1idx >= total_days,
            time_scale,
        );
        let eff_tail = post_tail_reserve.max(ts_tail);
        let mut sel = NextDaySelection {
            cfg,
            road_state,
            prev_road_stays: prev_road_stays.unwrap_or(&[]),
            match_collected_chains,
            agent_types,
            day: current_day_1idx,
            reserve: legacy_reserve,
            deadline: day_deadline,
            seed,
            threads: if num_threads == 0 {
                thread::available_parallelism().map_or(1, |n| n.get().min(16))
            } else {
                num_threads
            },
        };
        if !eff_tail.is_zero() {
            sel.deadline = day_deadline
                .checked_sub(eff_tail)
                .unwrap_or(day_deadline);
        }
        (sel, legacy_reserve)
    });
    // Keep the next-day selection reserve available through all search phases.
    let main_deadline = next_day_select_and_reserve
        .as_ref()
        .map_or(day_deadline, |(_, total_reserved)| {
            day_deadline.checked_sub(*total_reserved).unwrap_or(t_start)
        });
    let next_day_select = next_day_select_and_reserve.map(|(sel, _)| sel);
    let deadline = main_deadline;
    let phase_deadline = std::cell::Cell::new(deadline);
    let remaining_ms = || phase_deadline.get().saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
    let trace_phases = experiment_enabled("HEXUDON_PHASE_TRACE");
    let mut day_trace = DayTimeTrace::new(
        current_day_1idx,
        t_start,
        allow_lookahead && time_trace_enabled(),
    );
    let phase = |name: &str, chains: Option<i32>| {
        if trace_phases {
            eprintln!("[solver-phase] day={current_day_1idx} phase={name} elapsed_ms={:.3} remaining_ms={:.3} chains={:?}",
                t_start.elapsed().as_secs_f64() * 1_000.0, remaining_ms(), chains);
        }
    };
    let day_idx = (current_day_1idx - 1).clamp(0, total_days - 1) as usize;
    let ds = cfg.day_steps.get(day_idx).copied().unwrap_or(0);
    let emergency_wait = crate::wire::make_emergency_wait_plan(cfg.num_agents, ds);

    let summarize_available = |plans: &[&FlatPlan]| {
        let g = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, road_state));
        let mut best: Option<(i64, &FlatPlan, crate::sim::SimTraceResult)> = None;
        let mut candidates = Vec::new();
        for plan in std::iter::once(&emergency_wait)
            .chain(plans.iter().copied())
            .chain(opts.extra_candidate)
        {
            let tr = crate::sim::simulate_day_trace(
                &g, ds.max(0), cfg.fuel_limit, cfg.num_spots, cfg.num_agents,
                &cfg.cell_spot, &cfg.spot_chain, spot_stocks, agent_types,
                agent_cells, agent_fuels, None, plan, true,
            );
            let sc = crate::polish::score_config_plan(
                cfg, prev_road_stays, match_collected_chains, agent_types, current_day_1idx, &tr,
            );
            if next_day_select.is_some() && tr.valid {
                candidates.push((sc, plan.clone(), tr.clone()));
            }
            if best.as_ref().is_none_or(|(best_score, _, _)| tr.valid && sc > *best_score) {
                best = Some((sc, plan, tr));
            }
        }
        let (score, plan, trace) = best.unwrap();
        let picked = next_day_select.as_ref().and_then(|s| {
            s.pick_two_day_full(
                None,
                score,
                &trace,
                &mut candidates,
                None,
                None,
            )
        });
        let (score, plan, trace) = picked
            .map(|idx| candidates.swap_remove(idx))
            .unwrap_or_else(|| (score, plan.clone(), trace));
        let summary = DaySolveSummary {
            plan,
            new_match_chains: trace.daily_chain_mask.popcount_andnot(match_collected_chains),
            daily_chains: trace.daily_chains,
            udons: trace.udons,
            iterations: 0,
            canonical_score: score,
            next_day_switched: picked.is_some(),
        };
        phase("seed-fallback", Some(summary.daily_chains));
        if allow_lookahead && time_trace_enabled() {
            let mut fb_trace = DayTimeTrace::new(current_day_1idx, t_start, true);
            let now = Instant::now();
            fb_trace.record_phase("seed-fallback", t_start, now, Some(now));
            fb_trace.override_global("seed-fallback", summary.canonical_score, now);
            fb_trace.emit(summary.daily_chains, summary.udons, summary.canonical_score);
        }
        summary
    };
    if ds <= 0 || cfg.num_agents == 0 || remaining_ms() < 1.0 {
        return summarize_available(&[]);
    }

    // 1. Parallel Tactical Seeds (Blitz + Balanced + Eco)
    let mut s_blitz_opt = None;
    let mut s_bal_opt = None;
    let mut s_eco_opt = None;
    if cfg!(test) || num_threads == 1 || (!allow_lookahead && num_threads == 2) {
        s_blitz_opt = Some(crate::seeder::seed_day_fast(
            cfg, road_state, spot_stocks, match_collected_chains,
            agent_types, agent_cells, agent_fuels, current_day_1idx,
            crate::seeder::TacticalStyle::Blitz,
        ));
        if remaining_ms() < 4.0 {
            return summarize_available(&[&s_blitz_opt.as_ref().unwrap().plan]);
        }
        s_bal_opt = Some(crate::seeder::seed_day_fast(
            cfg, road_state, spot_stocks, match_collected_chains,
            agent_types, agent_cells, agent_fuels, current_day_1idx,
            crate::seeder::TacticalStyle::Balanced,
        ));
        if remaining_ms() >= 35.0 {
            s_eco_opt = Some(crate::seeder::seed_day_fast(
                cfg, road_state, spot_stocks, match_collected_chains,
                agent_types, agent_cells, agent_fuels, current_day_1idx,
                crate::seeder::TacticalStyle::Eco,
            ));
        }
    } else {
        thread::scope(|scope| {
            let b1 = &mut s_blitz_opt;
            let b2 = &mut s_bal_opt;
            let b3 = &mut s_eco_opt;
            scope.spawn(move || {
                *b1 = Some(crate::seeder::seed_day_fast(
                    cfg, road_state, spot_stocks, match_collected_chains,
                    agent_types, agent_cells, agent_fuels, current_day_1idx,
                    crate::seeder::TacticalStyle::Blitz,
                ));
            });
            scope.spawn(move || {
                *b2 = Some(crate::seeder::seed_day_fast(
                    cfg, road_state, spot_stocks, match_collected_chains,
                    agent_types, agent_cells, agent_fuels, current_day_1idx,
                    crate::seeder::TacticalStyle::Balanced,
                ));
            });
            scope.spawn(move || {
                *b3 = Some(crate::seeder::seed_day_fast(
                    cfg, road_state, spot_stocks, match_collected_chains,
                    agent_types, agent_cells, agent_fuels, current_day_1idx,
                    crate::seeder::TacticalStyle::Eco,
                ));
            });
        });
    }
    let seed_blitz = s_blitz_opt.unwrap();
    let seed_bal = s_bal_opt.unwrap();
    let t_seeds_end = Instant::now();
    day_trace.record_phase("seeds", t_start, t_seeds_end, Some(t_seeds_end));
    phase("seeds", None);
    let mut seed_plans = vec![&seed_blitz.plan, &seed_bal.plan];
    seed_plans.extend(s_eco_opt.as_ref().map(|eco| &eco.plan));
    if remaining_ms() < 8.0 {
        return summarize_available(&seed_plans);
    }
    let warm1 = pack_warm_tours(cfg.num_agents, &seed_blitz.spot_tours);
    let warm2 = pack_warm_tours(cfg.num_agents, &seed_bal.spot_tours);

    // 2. Build 3-Tensor DayRepresentation + GPU/AVX2 Crowd MC + 16-Thread APSP
    let hw = thread::available_parallelism().map(|p| p.get()).unwrap_or(4);
    let mut threads = if num_threads > 0 {
        num_threads
    } else {
        hw.min(16)
    };
    if time_budget_ms < 15.0 {
        threads = threads.min(4);
    }
    let apsp_threads = threads.min(16);
    let worker_limit = if opts.role_trial { threads } else { usize::MAX };

    let mut prob = SolverProblem::from_config(
        cfg,
        road_state,
        prev_road_stays,
        spot_stocks,
        match_collected_chains,
        agent_types,
        agent_cells,
        agent_fuels,
        current_day_1idx,
        0,
    );
    prob.matheuristic_mode = true;

    let compact_apsp = cfg.num_cells >= 512 && apsp_threads <= 2 && remaining_ms() < 300.0;
    let use_repr = !compact_apsp && remaining_ms() >= 45.0;
    let mut repr_opt = if use_repr {
        Some(crate::repr::DayRepresentation::build_with_thread_limit(
            cfg,
            road_state,
            prev_road_stays,
            spot_stocks,
            match_collected_chains,
            agent_types,
            agent_cells,
            current_day_1idx,
            opts.crowd_hist,
            worker_limit,
        ))
    } else {
        None
    };

    if let Some(ref mut repr) = repr_opt {
        if opts.enable_gpu_mc && cfg.players >= 6 && remaining_ms() >= 80.0 {
            let force_cpu = cfg!(test);
            let mc = crate::gpu_mc::run_crowd_monte_carlo(
                cfg,
                &prob.grid,
                opts.parsed_others,
                repr.crowd.m_eff,
                ds,
                seed ^ 0xA5A5_2026,
                force_cpu,
                10.0,
            );
            repr.crowd.apply_mc_summary(cfg, &mc);
        }

        if !prob.is_last_day && cfg.players >= 6 {
            for c in 0..prob.grid.n {
                if prob.grid.is_road[c] != 0 {
                    // Gentle tie-break among equal-step paths; never boycott 1-step smooth roads
                    // when 9..19 rival teams share the denominator anyway.
                    let r_pen = (repr.crowd.marginal_road_risk[c] / 120).min(900);
                    prob.road_pen[c] = prob.road_pen[c].max(r_pen);
                }
            }
        }

        for s in 0..prob.num_spots {
            if prob.spot_stock[s] > 0 {
                let sc = prob.spot_cell[s] as usize;
                if sc < prob.grid.n {
                    let sb = 140
                        + ((repr.potential.spot_bridge_potential[s].max(0) as u64) / 4_000)
                            .min(280);
                    prob.spot_bonus[sc] = prob.spot_bonus[sc].max(sb);
                }
            }
        }
    }

    phase("representation", None);

    // Give the worker a head start while the local machine prepares APSP.
    if let (Some(cmd), Some(repr)) = (opts.commander, repr_opt.as_deref()) {
        let worker_ms = (remaining_ms() * 0.82) as u32;
        if worker_ms >= 20 {
            let archetypes = build_endgame_archetypes(cfg, &prob, repr);
            cmd.broadcast_day(
                opts.match_epoch, current_day_1idx, worker_ms, road_state, spot_stocks,
                match_collected_chains, agent_cells, agent_fuels, &repr.crowd.scenarios, &archetypes,
            );
        }
    }

    let search_deadline = deadline.checked_sub(Duration::from_millis(4)).unwrap_or(deadline);
    if !prob.precompute_apsp_until(apsp_threads, Some(search_deadline), compact_apsp) || remaining_ms() < 8.0 {
        return summarize_available(&seed_plans);
    }
    phase(if compact_apsp { "compact-apsp" } else { "apsp" }, None);

    let mut prev_pendulum_st: Option<CandidateState> = None;
    let warm2 = if let Some(previous) = opts.previous_spot_tours.filter(|_| prob.players == 1) {
        let mut tours = previous.to_vec();
        let mut tmp_st = CandidateState::default();
        for (aid, route) in tours.iter_mut().enumerate().take(prob.num_agents) {
            if prob.agent_type[aid] != 0 || route.is_empty() {
                continue;
            }
            if let Some((&first, &last)) = route.first().zip(route.last()) {
                let start = prob.agent_cell[aid];
                if prob.p_steps(0, start, prob.spot_cell[last as usize])
                    < prob.p_steps(0, start, prob.spot_cell[first as usize])
                {
                    route.reverse();
                }
            }
            let rlen = route.len().min(MAX_SPOTS);
            tmp_st.len[aid] = rlen as u8;
            for i in 0..rlen {
                tmp_st.route[aid][i] = route[i] as i16;
            }
            if !order_short_solo_route(&prob, &mut tmp_st, aid, search_deadline) && rlen >= 3 {
                shorten_solo_route(&prob, &mut tmp_st, aid);
            }
            route.truncate(rlen);
            for i in 0..rlen {
                route[i] = tmp_st.route[aid][i] as i32;
            }
        }
        prev_pendulum_st = Some(tmp_st);
        pack_warm_tours(prob.num_agents, &tours)
    } else {
        warm2
    };

    let mut pool = crate::pool::RoutePool::new(prob.num_patrols);
    if repr_opt.is_some() {
        pool.insert_from_flat_plan(
            &prob,
            repr_opt.as_deref(),
            &seed_blitz.plan,
            crate::pool::SOURCE_SEEDER,
        );
        pool.insert_from_flat_plan(
            &prob,
            repr_opt.as_deref(),
            &seed_bal.plan,
            crate::pool::SOURCE_SEEDER,
        );
    }

    let mut active_chain_mask = BitMask256::default();
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] > 0 {
            active_chain_mask.set(prob.spot_chain[s]);
        }
    }
    let active_chain_ceiling = active_chain_mask.popcount();

    let solo_fixes = SoloFlankFixes::for_mode(prob.matheuristic_mode && prob.players == 1);
    let use_solo_lookahead = allow_lookahead && next_day_select.is_none()
        && (!cfg!(test) || solo_fixes.outlier_park || solo_fixes.hk_jam_guard)
        && prob.players == 1
        && !prob.is_last_day
        && time_budget_ms >= 350.0
        && (prob.next_day_steps <= 76
            || (prob.day_steps >= 72 && prob.fragile_roads && prob.horizon_min_steps <= 76));
    let rollout_disabled = !allow_lookahead;
    let coverage_columns = opts.coverage_columns && prob.players == 1 && repr_opt.is_some();
    let tight_solo_bottleneck = prob.players == 1 && prob.day_steps <= 70 && repr_opt.is_some();
    let ultra_tight_solo_vrp =
        tight_solo_bottleneck && prob.day_steps <= 68 && prob.num_patrols >= 3 && prob.num_chains >= 24;
    let (solo_la_reserve_ms, solo_repair_reserve_ms, solo_hk1_cap_ms) = solo_budget_reserves(
        time_budget_ms,
        prob.next_day_steps,
        use_solo_lookahead,
        ultra_tight_solo_vrp,
    );
    let lookahead_reserve_ms = if next_day_select.is_some() {
        0.0
    } else if use_solo_lookahead {
        solo_la_reserve_ms
    } else {
        0.0
    };
    let deep_udon_timeuse = allow_lookahead;
    let (post_cap_ms, stitch_cap_ms, beam_cap_ms, max_beam_width) = time_scale_phase_caps(
        day_budget_ms,
        prob.is_last_day,
        deep_udon_timeuse,
        time_scale,
    );
    let post_reserve_ms = if deep_udon_timeuse || time_scale {
        let frac = if prob.is_last_day {
            if time_scale { 0.24 } else { 0.22 }
        } else if time_scale {
            0.18
        } else {
            0.14
        };
        (time_budget_ms * frac).clamp(12.0, post_cap_ms)
    } else {
        (time_budget_ms * 0.048).clamp(12.0, 800.0)
    };
    let repair_reserve_ms = if prob.players == 1 {
        solo_repair_reserve_ms
    } else {
        0.0
    };
    let stitch_reserve_ms = if prob.num_patrols > 0 && time_budget_ms >= 50.0 {
        let fraction = if coverage_columns {
            0.15
        } else if ultra_tight_solo_vrp {
            0.055
        } else if tight_solo_bottleneck {
            0.085
        } else if time_scale {
            0.065
        } else {
            0.032
        };
        (time_budget_ms * fraction).clamp(10.0, stitch_cap_ms)
    } else {
        0.0
    };
    let post_lns_tail = if next_day_select.is_none() {
        time_scale_udon_tail_reserve(
            day_budget,
            false,
            Duration::ZERO,
            prob.is_last_day,
            time_scale,
        )
    } else {
        Duration::ZERO
    };
    let post_lns_tail_ms = post_lns_tail.as_secs_f64() * 1_000.0;
    let available = (remaining_ms() - 4.0).max(0.0);
    let reserve_frac_cap = if time_scale { 0.62 } else { 0.54 };
    let reserved = (post_reserve_ms
        + stitch_reserve_ms
        + lookahead_reserve_ms
        + repair_reserve_ms
        + post_lns_tail_ms)
        .min(available * reserve_frac_cap);
    let rem_pre_polish = available - reserved;
    if rem_pre_polish < 2.0 {
        return summarize_available(&seed_plans);
    }
    let beam_ms = if prob.num_patrols > 0 && rem_pre_polish >= 60.0 {
        let fraction = if coverage_columns {
            0.38
        } else if ultra_tight_solo_vrp {
            0.065
        } else if tight_solo_bottleneck {
            0.16
        } else if time_scale {
            0.12
        } else {
            0.085
        };
        (rem_pre_polish * fraction).clamp(12.0, beam_cap_ms)
    } else {
        0.0
    };
    let sa_budget_ms = (rem_pre_polish - beam_ms).max(2.0);
    let need_deep_rescue = prob.day_steps <= 75
        && (prob.players > 1
            || prob.fuel_limit < 90
            || (prob.jam_th * (prob.players.max(1) as f64)) <= 4.5);
    let w1_frac = wave1_sa_fraction(
        ultra_tight_solo_vrp,
        tight_solo_bottleneck,
        prob.num_patrols,
        prob.num_chains,
        need_deep_rescue,
        time_scale,
        sa_budget_ms,
    );
    let w1_ms = (sa_budget_ms * w1_frac).max(2.0);

    let total_avail_stock: i32 = (0..prob.num_spots)
        .fold(0i32, |acc, s| acc.saturating_add(prob.spot_stock[s].max(0)));
    let udon_ceiling: i32 =
        total_avail_stock.min((prob.num_patrols as i32).saturating_mul(prob.day_steps.max(0)));
    let generous_live_clock = time_budget_ms > 4_500.0 && udon_ceiling > 0;

    let es_opt = opts.enable_early_stop.then(|| {
        if generous_live_clock {
            EarlyStopPolicy::Tier2Wave1 {
                chain_ceiling: active_chain_ceiling,
                udon_ceiling,
            }
        } else {
            EarlyStopPolicy::Tier1 {
                chain_ceiling: active_chain_ceiling,
            }
        }
    });

    // 3. Primary Wave 1 Island ALNS/SA (harvesting ALL SA islands into RoutePool)
    let w1_core_opts = CoreSearchOpts {
        udon_ruin_chain_ceiling: (time_scale && active_chain_ceiling > 0)
            .then_some(active_chain_ceiling),
        udon_focus_from_incumbent: time_scale,
        abs_deadline: None,
    };
    let t_w1_start = Instant::now();
    let w1_out = solve_day_core_with_opts(
        &prob,
        Some((&warm1.0, &warm1.1)),
        Some((&warm2.0, &warm2.1)),
        None,
        1.0,
        w1_ms,
        seed,
        threads,
        es_opt,
        w1_core_opts,
    );
    let w1_plan = w1_out.plan;
    let mut w1_metrics = w1_out.metrics;
    let w1_st = w1_out.state;
    let mut total_iters = w1_out.iters;
    let w1_islands = w1_out.islands;
    let w1_early_stopped = w1_out.early_stopped;
    let w1_best_at = t_w1_start + Duration::from_micros(w1_out.best_reached_us);
    let t_w1_end = Instant::now();
    day_trace.record_phase(
        "wave1",
        t_w1_start,
        t_w1_end,
        w1_metrics.valid.then_some(w1_best_at),
    );
    phase("wave1", Some(w1_metrics.daily_chains));
    let hard_early_stop = if time_scale {
        w1_early_stopped
            && udon_ceiling > 0
            && w1_metrics.daily_chains >= active_chain_ceiling
            && w1_metrics.udons >= udon_ceiling
    } else {
        w1_early_stopped && (!generous_live_clock || w1_metrics.udons >= udon_ceiling)
    };
    if trace_phases {
        eprintln!(
            "[solver-early-stop] day={current_day_1idx} tier={} budget_ms={time_budget_ms:.1} w1_es={w1_early_stopped} hard_es={hard_early_stop} w1_udons={} udon_ceil={udon_ceiling}",
            if generous_live_clock { 2 } else { 1 },
            w1_metrics.udons
        );
    }

    let mut raw_plans: Vec<FlatPlan> = Vec::with_capacity(28);
    let mut raw_origins: Vec<(&'static str, Instant)> = Vec::new();
    raw_plans.push(seed_blitz.plan);
    raw_plans.push(seed_bal.plan);
    if let Some(se0) = s_eco_opt {
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &se0.plan, crate::pool::SOURCE_SEEDER);
        }
        raw_plans.push(se0.plan);
    }
    if day_trace.enabled {
        raw_origins.resize(raw_plans.len(), ("seeds", t_seeds_end));
    }
    if let Some(ref pend_st) = prev_pendulum_st {
        let mut ws_p = DecodeWorkspace::new();
        let mut pl_p = FlatPlan::default();
        let mut mt_p = DecodedMetrics::default();
        decode_and_score(&prob, pend_st, &mut ws_p, &mut pl_p, &mut mt_p);
        if mt_p.valid {
            if repr_opt.is_some() {
                pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &pl_p, crate::pool::SOURCE_SEEDER);
            }
            raw_plans.push(pl_p.clone());
            if day_trace.enabled {
                raw_origins.push(("seeds", Instant::now()));
            }
        }
        if prob.num_tankers > 0 {
            let mut pend_rf = pend_st.clone();
            let mut added_rf = false;
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                let k = pend_rf.len[aid] as usize;
                if k == 0 {
                    continue;
                }
                let mut rem_f = prob.agent_fuel[aid];
                let mut prev_c = prob.agent_cell[aid];
                let mut slot = 0usize;
                for i in 0..k {
                    let sc = prob.spot_cell[pend_rf.route[aid][i] as usize];
                    let lf = prob.p_fuel(0, prev_c, sc).max(0);
                    if rem_f < lf + 2 && slot < 2 {
                        pend_rf.mid_refuel[aid][slot] = i as i16;
                        slot += 1;
                        rem_f = prob.fuel_limit;
                        added_rf = true;
                    }
                    rem_f -= lf;
                    prev_c = sc;
                }
                normalize_refuels(&mut pend_rf, aid);
            }
            if added_rf {
                decode_and_score(&prob, &pend_rf, &mut ws_p, &mut pl_p, &mut mt_p);
                if mt_p.valid {
                    if repr_opt.is_some() {
                        pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &pl_p, crate::pool::SOURCE_SEEDER);
                    }
                    raw_plans.push(pl_p);
                    if day_trace.enabled {
                        raw_origins.push(("seeds", Instant::now()));
                    }
                }
            }
        }
    }
    if w1_metrics.valid {
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &w1_plan, crate::pool::SOURCE_ALNS);
        }
        raw_plans.push(w1_plan.clone());
        if day_trace.enabled {
            raw_origins.push(("wave1", w1_best_at));
        }
    }
    for (ii, island) in w1_islands.harvested.iter().enumerate() {
        let ip = &island.plan;
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), ip, crate::pool::SOURCE_ALNS);
        }
        if ii < 6 {
            raw_plans.push(ip.clone());
            if day_trace.enabled {
                raw_origins.push((
                    "wave1",
                    t_w1_start + Duration::from_micros(island.best_reached_us),
                ));
            }
        }
    }

    // Keep room for preview joint partition even when polish uses its full budget.
    let joint_reserve = if allow_lookahead {
        Duration::ZERO
    } else {
        joint_partition::budget(&prob, day_budget)
    };
    let deadline = main_deadline
        .checked_sub(joint_reserve + post_lns_tail)
        .unwrap_or(t_start);
    phase_deadline.set(deadline);
    let search_deadline = deadline.checked_sub(Duration::from_millis(4)).unwrap_or(deadline);

    // 3a. Exact Held-Karp Bitmask-TSP Partition VRP Packer — ONLY triggered when Wave 1 missed chains!
    let mut ref_w1_plan = w1_plan.clone();
    let mut hk_best_full_st: Option<CandidateState> = None;
    let rem_for_rescue = (remaining_ms()
        - post_reserve_ms
        - stitch_reserve_ms
        - lookahead_reserve_ms
        - repair_reserve_ms
        - beam_ms)
        .max(0.0);
    if w1_metrics.daily_chains < active_chain_ceiling
        && prob.num_patrols >= 2
        && active_chain_ceiling > 0
        && rem_for_rescue >= 30.0
    {
        let t_hk_start = Instant::now();
        let mut hk_improved_at: Option<Instant> = None;
        let eff_hk_ms = if ultra_tight_solo_vrp {
            (rem_for_rescue * 0.80).clamp(120.0, solo_hk1_cap_ms).min(rem_for_rescue)
        } else if prob.day_steps <= 68 {
            (rem_for_rescue * 0.56).clamp(90.0, 320.0).min(rem_for_rescue)
        } else {
            (rem_for_rescue * 0.48).clamp(35.0, 280.0).min(rem_for_rescue)
        };
        let init_opt = if w1_metrics.valid { Some(&w1_st) } else { None };
        let hk_plans = crate::hk_vrp::run_held_karp_vrp_pack_ex(
            &prob,
            init_opt,
            prev_pendulum_st.as_ref(),
            eff_hk_ms,
            None,
            seed ^ 0x484B_2026,
            threads,
            Some(&mut hk_best_full_st),
        );
        let mut best_hk_chains = w1_metrics.daily_chains;
        for hp in hk_plans {
            if repr_opt.is_some() {
                pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &hp, crate::pool::SOURCE_ALNS);
            }
            let tr_h = crate::sim::simulate_day_trace(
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
                &hp,
                false,
            );
            if tr_h.valid && tr_h.daily_chains > best_hk_chains {
                best_hk_chains = tr_h.daily_chains;
                w1_metrics.daily_chains = tr_h.daily_chains;
                w1_metrics.valid = true;
                ref_w1_plan = hp.clone();
                hk_improved_at = Some(Instant::now());
            }
            raw_plans.push(hp);
            if day_trace.enabled {
                raw_origins.push(("hk_vrp", Instant::now()));
            }
        }
        if repr_opt.is_some() {
            if let Some(ref full_st) = hk_best_full_st {
                let mut ws_hf = DecodeWorkspace::new();
                let mut pl_hf = FlatPlan::default();
                let mut mt_hf = DecodedMetrics::default();
                decode_and_score(&prob, full_st, &mut ws_hf, &mut pl_hf, &mut mt_hf);
                if mt_hf.valid {
                    pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &pl_hf, crate::pool::SOURCE_ALNS);
                }
            }
        }
        day_trace.record_phase("hk_vrp", t_hk_start, Instant::now(), hk_improved_at);
        phase("hk-vrp", Some(w1_metrics.daily_chains));
    }

    // 3b. 16-Thread Chokudai Beam Column Generation over MacroParetoGraph
    let beam_ms = beam_ms.min((remaining_ms() - post_reserve_ms - stitch_reserve_ms - lookahead_reserve_ms).max(0.0));
    if beam_ms >= 8.0 && prob.num_patrols > 0 {
        if let Some(ref repr) = repr_opt {
            let eff_beam_ms = if hard_early_stop
                || (ultra_tight_solo_vrp && w1_metrics.daily_chains >= active_chain_ceiling && !use_solo_lookahead)
            {
                beam_ms.min(25.0)
            } else {
                beam_ms
            };
            let bw = if time_scale {
                if eff_beam_ms >= 1_500.0 {
                    max_beam_width
                } else if eff_beam_ms >= 650.0 {
                    max_beam_width.min(512)
                } else if eff_beam_ms >= 250.0 {
                    max_beam_width.min(384)
                } else if eff_beam_ms >= 120.0 {
                    256.min(max_beam_width)
                } else if eff_beam_ms >= 60.0 {
                    128
                } else {
                    48
                }
            } else if eff_beam_ms >= 200.0 {
                192
            } else if eff_beam_ms >= 70.0 {
                96
            } else if eff_beam_ms >= 25.0 {
                48
            } else {
                24
            };
            let bdepth = if time_scale && eff_beam_ms >= 400.0 {
                (prob.day_steps as usize / 4).clamp(12, 24)
            } else {
                (prob.day_steps as usize / 4).clamp(12, 18)
            };
            let mut missed_hint = active_chain_mask;
            if w1_metrics.valid {
                let tr_m = crate::sim::simulate_day_trace(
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
                    &ref_w1_plan,
                    false,
                );
                for k in 0..4 {
                    missed_hint.w[k] &= !tr_m.daily_chain_mask.w[k];
                }
            }
            let dual_bonus = compute_chain_scarcity_bonus(&prob, &pool, &missed_hint);
            let beam_cols = crate::beam::ChokudaiBeamEngine::search_patrol_columns_with_duals(
                &prob,
                repr,
                &crate::beam::BeamConfig {
                    max_width: bw,
                    max_depth: bdepth,
                    time_budget_ms: eff_beam_ms,
                    seed: seed ^ 0xB3A4_2026,
                    source_tag: crate::pool::SOURCE_BEAM_LOCAL,
                    missed_chains_hint: missed_hint,
                },
                Some(&dual_bonus),
            );
            for col in beam_cols {
                pool.insert(col);
            }
        }
    }

    // 4. Wave 2: Chain Rescue (when below ceiling) OR Exploitation Refinement (when not early-stopped)
    let rem_before_post = remaining_ms() - post_reserve_ms - stitch_reserve_ms - lookahead_reserve_ms - repair_reserve_ms;

    if w1_metrics.daily_chains < active_chain_ceiling && rem_before_post >= 35.0 {
        let mut rescue_mask = *match_collected_chains;
        let mut w1_missed_mask = BitMask256::default();
        if w1_metrics.valid {
            let tr_w1 = crate::sim::simulate_day_trace(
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
                &ref_w1_plan,
                false,
            );
            rescue_mask = tr_w1.daily_chain_mask;
            for k in 0..4 {
                w1_missed_mask.w[k] = active_chain_mask.w[k] & !tr_w1.daily_chain_mask.w[k];
            }
            if match_collected_chains.popcount() > 0 {
                // Keep 0-bits on both uncollected match chains AND chains missed by Wave 1 today
                for k in 0..4 {
                    rescue_mask.w[k] &= match_collected_chains.w[k];
                }
            }
        }
        let seed_eco = crate::seeder::seed_day_fast(
            cfg,
            road_state,
            spot_stocks,
            &rescue_mask,
            agent_types,
            agent_cells,
            agent_fuels,
            current_day_1idx,
            crate::seeder::TacticalStyle::Eco,
        );
        let seed_blitz_r = crate::seeder::seed_day_fast(
            cfg,
            road_state,
            spot_stocks,
            &rescue_mask,
            agent_types,
            agent_cells,
            agent_fuels,
            current_day_1idx,
            crate::seeder::TacticalStyle::Blitz,
        );
        let warm_eco = pack_warm_tours(cfg.num_agents, &seed_eco.spot_tours);
        let warm_blitz_r = pack_warm_tours(cfg.num_agents, &seed_blitz_r.spot_tours);
        if repr_opt.is_some() {
            pool.insert_from_flat_plan(
                &prob,
                repr_opt.as_deref(),
                &seed_eco.plan,
                crate::pool::SOURCE_SEEDER,
            );
            pool.insert_from_flat_plan(
                &prob,
                repr_opt.as_deref(),
                &seed_blitz_r.plan,
                crate::pool::SOURCE_SEEDER,
            );
        }
        raw_plans.push(seed_eco.plan);
        raw_plans.push(seed_blitz_r.plan);
        if day_trace.enabled {
            raw_origins.resize(raw_plans.len(), ("wave2", Instant::now()));
        }

        let forced_col_reserve_ms = if repr_opt.is_some() {
            (time_budget_ms * 0.045).clamp(14.0, 95.0)
        } else {
            0.0
        };
        let w2_ms = remaining_ms()
            - post_reserve_ms
            - stitch_reserve_ms
            - lookahead_reserve_ms
            - repair_reserve_ms
            - forced_col_reserve_ms;
        if w2_ms >= 10.0 {
            let t_w2_start = Instant::now();
            prob.rescue_priority_mask = w1_missed_mask;
            let w1_state_opt = if w1_metrics.valid { Some(&w1_st) } else { None };
            // Keep true `prob.match_chain_mask` intact! `prob.rescue_priority_mask`
            // awards up to +12M (< +16M per daily_chain) inside `decode_and_score`,
            // pivoting 1-for-1 swaps onto `w1_missed_mask` without ever dropping
            // total `daily_chains` by 2..3 chains (the old +600M collapse bug)!
            let w2_out = solve_day_core_with_opts(
                &prob,
                Some((&warm_eco.0, &warm_eco.1)),
                Some((&warm_blitz_r.0, &warm_blitz_r.1)),
                w1_state_opt,
                1.0,
                w2_ms,
                seed ^ 0x5DEECE66Du64,
                threads,
                es_opt,
                w1_core_opts,
            );
            prob.rescue_priority_mask = BitMask256::default();
            let w2_best_at = t_w2_start + Duration::from_micros(w2_out.best_reached_us);
            day_trace.record_phase(
                "wave2",
                t_w2_start,
                Instant::now(),
                w2_out.metrics.valid.then_some(w2_best_at),
            );
            total_iters += w2_out.iters;
            if w2_out.metrics.valid {
                if repr_opt.is_some() {
                    pool.insert_from_flat_plan(
                        &prob,
                        repr_opt.as_deref(),
                        &w2_out.plan,
                        crate::pool::SOURCE_ALNS,
                    );
                }
                raw_plans.push(w2_out.plan);
                if day_trace.enabled {
                    raw_origins.push(("wave2", w2_best_at));
                }
            }
            for (ii, island) in w2_out.islands.harvested.iter().enumerate() {
                let ip = &island.plan;
                if repr_opt.is_some() {
                    pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), ip, crate::pool::SOURCE_ALNS);
                }
                if ii < 4 {
                    raw_plans.push(ip.clone());
                    if day_trace.enabled {
                        raw_origins.push((
                            "wave2",
                            t_w2_start + Duration::from_micros(island.best_reached_us),
                        ));
                    }
                }
            }
        }
    } else if !hard_early_stop
        && !(ultra_tight_solo_vrp && w1_metrics.daily_chains >= active_chain_ceiling && !use_solo_lookahead)
        && w1_metrics.valid
        && rem_before_post >= 45.0
    {
        let w1_tours = pack_state_tours(cfg.num_agents, &w1_st);
        let forced_col_reserve_ms = if repr_opt.is_some() {
            (time_budget_ms * 0.045).clamp(14.0, 95.0)
        } else {
            0.0
        };
        let raw_w2_ms = remaining_ms()
            - post_reserve_ms
            - stitch_reserve_ms
            - lookahead_reserve_ms
            - repair_reserve_ms
            - forced_col_reserve_ms;
        let (w2_ms, w2_es) = if time_scale {
            (raw_w2_ms, None)
        } else if w1_early_stopped {
            (
                raw_w2_ms.min((time_budget_ms * 0.30).clamp(800.0, 6_500.0)),
                Some(EarlyStopPolicy::Tier2Wave2 {
                    chain_ceiling: active_chain_ceiling,
                }),
            )
        } else {
            (raw_w2_ms, None)
        };
        if w2_ms >= 15.0 {
            let t_w2_start = Instant::now();
            let w2_temp_scale = if time_scale { 0.25 } else { 0.08 };
            let w2_out = solve_day_core_with_opts(
                &prob,
                Some((&w1_tours.0, &w1_tours.1)),
                Some((&warm1.0, &warm1.1)),
                Some(&w1_st),
                w2_temp_scale,
                w2_ms,
                seed ^ 0x5DEECE66Du64,
                threads,
                w2_es,
                w1_core_opts,
            );
            let w2_phase_best_at = w2_out
                .metrics
                .valid
                .then_some(t_w2_start + Duration::from_micros(w2_out.best_reached_us));
            total_iters += w2_out.iters;
            let w2_chains_opt = w2_out.metrics.valid.then_some(w2_out.metrics.daily_chains);
            if w2_out.metrics.valid {
                if repr_opt.is_some() {
                    pool.insert_from_flat_plan(
                        &prob,
                        repr_opt.as_deref(),
                        &w2_out.plan,
                        crate::pool::SOURCE_ALNS,
                    );
                }
                raw_plans.push(w2_out.plan);
                if day_trace.enabled {
                    raw_origins.push((
                        "wave2",
                        t_w2_start + Duration::from_micros(w2_out.best_reached_us),
                    ));
                }
            }
            if repr_opt.is_some() {
                for island in &w2_out.islands.harvested {
                    pool.insert_from_flat_plan(&prob, repr_opt.as_deref(), &island.plan, crate::pool::SOURCE_ALNS);
                }
            }
            day_trace.record_phase("wave2", t_w2_start, Instant::now(), w2_phase_best_at);
            phase("wave2-exploit", w2_chains_opt);
        }
    }

    // 4b. Remote PC 2 Drain + Forced Uncovered-Chain Columns + AVX2 ExactSetPackingStitcher
    let mut oracle_scores: Vec<(u16, i64)> = Vec::new();
    if let Some(cmd) = opts.commander {
        cmd.drain_day_results(opts.match_epoch, current_day_1idx, &mut pool, &mut oracle_scores);
    }
    let has_remote_oracle = !oracle_scores.is_empty();
    if oracle_scores.is_empty() && use_solo_lookahead && prob.next_day_steps <= 76 {
        for s in 0..prob.num_spots {
            if prob.spot_stock[s] > 0 {
                let sc = prob.spot_cell[s];
                let d_hub = prob.p_steps(0, prob.tanker_hub_cell, sc);
                if d_hub > 0 && d_hub < INF_DIST {
                    oracle_scores.push((sc as u16, ((d_hub as i64) * 22_000).min(950_000)));
                }
            }
        }
    }
    let mut best_raw_chains = -1i32;
    let mut best_raw_mask = BitMask256::default();
    if prob.num_patrols > 0 && remaining_ms() >= 15.0 {
        for rp in &raw_plans {
            let tr_rp = crate::sim::simulate_day_trace(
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
                rp,
                false,
            );
            if tr_rp.daily_chains > best_raw_chains {
                best_raw_chains = tr_rp.daily_chains;
                best_raw_mask = tr_rp.daily_chain_mask;
            }
        }
        let column_reserve_ms = post_reserve_ms + stitch_reserve_ms + lookahead_reserve_ms + repair_reserve_ms + 4.0;
        let raw_col_deadline = deadline.checked_sub(Duration::from_secs_f64(column_reserve_ms / 1000.0))
            .unwrap_or(t_start);
        let column_deadline = if ultra_tight_solo_vrp {
            raw_col_deadline.min(Instant::now() + Duration::from_millis(45))
        } else {
            raw_col_deadline
        };
        let skip_forced_cols = hard_early_stop
            || (ultra_tight_solo_vrp && best_raw_chains >= active_chain_ceiling && !use_solo_lookahead);
        if !skip_forced_cols && Instant::now() < column_deadline {
            let mut target_chains = BitMask256::default();
            for ch in 0..prob.num_chains.min(MAX_CHAINS) {
                let has_stock = (0..prob.num_spots)
                    .any(|s| prob.spot_chain[s] == ch as i32 && prob.spot_stock[s] > 0);
                if !has_stock {
                    continue;
                }
                let mut shard_cov = 0usize;
                for p in 0..prob.num_patrols {
                    if pool.columns_for(p).iter().any(|c| c.chain_mask.get(ch as i32)) {
                        shard_cov += 1;
                    }
                }
                let need_diversity = repr_opt.is_some() && shard_cov < 2.min(prob.num_patrols);
                if !best_raw_mask.get(ch as i32) || need_diversity {
                    target_chains.set(ch as i32);
                }
            }

            if target_chains.popcount() > 0 {
                let insert_window = column_deadline.saturating_duration_since(Instant::now()) / 4;
                let forced_cols = crate::beam::ChokudaiBeamEngine::seed_uncovered_chain_columns_until(
                    &prob,
                    repr_opt.as_deref(),
                    &target_chains,
                    crate::pool::SOURCE_BEAM_LOCAL,
                    Some(column_deadline - insert_window),
                );
                for col in forced_cols {
                    if Instant::now() >= column_deadline {
                        break;
                    }
                    pool.insert(col);
                }
                phase("forced-columns", Some(best_raw_chains));
            }
        }
    }

    let rem_for_stitch = remaining_ms() - post_reserve_ms * 0.5 - lookahead_reserve_ms;
    phase("before-stitch", Some(best_raw_chains));
    if prob.num_patrols > 0
        && pool.total_columns() > 0
        && rem_for_stitch >= 8.0 && stitch_reserve_ms > 0.0
    {
        let t_st_start = Instant::now();
        let mut stitch_hit_at: Option<Instant> = None;
        let stitch_ms = if hard_early_stop {
            stitch_reserve_ms.min(rem_for_stitch).clamp(8.0, 24.0)
        } else {
            stitch_reserve_ms
                .min(rem_for_stitch.max(8.0))
                .clamp(8.0, stitch_cap_ms)
        };
        let oracle_opt = if oracle_scores.is_empty() {
            None
        } else {
            Some(oracle_scores.as_slice())
        };
        if let Some(stitched) = crate::pool::ExactSetPackingStitcher::stitch_with_thread_limit(
            &prob,
            repr_opt.as_deref(),
            &pool,
            oracle_opt,
            stitch_ms,
            worker_limit,
        ) {
            if prob.is_last_day
                || has_remote_oracle
                || stitched.daily_chains >= best_raw_chains - 1
            {
                let t_st_hit = Instant::now();
                stitch_hit_at = Some(t_st_hit);
                raw_plans.push(stitched.plan);
                for ap in stitched.alt_plans {
                    raw_plans.push(ap);
                }
                if day_trace.enabled {
                    raw_origins.resize(raw_plans.len(), ("stitch", t_st_hit));
                }
            }
        }
        day_trace.record_phase("stitch", t_st_start, Instant::now(), stitch_hit_at);
    }

    // 5. Closed-Loop Post-Polish + Stage 2 Free-Fuel Boost
    let mut rem_polish_ms = remaining_ms() - lookahead_reserve_ms - repair_reserve_ms - 4.0;
    if hard_early_stop {
        rem_polish_ms = rem_polish_ms.min(post_reserve_ms.max(40.0));
    } else if w1_early_stopped {
        rem_polish_ms = rem_polish_ms.min((post_reserve_ms * 2.0).max(1_800.0));
    }
    let t_polish_start = Instant::now();
    let (polished, polished_pool, polish_improved_at) = if rem_polish_ms >= 4.0 {
        let (best_p, pool_p, imp_at) = crate::polish::polish_and_boost_day_with_pool_timed(
            &prob,
            &raw_plans,
            rem_polish_ms,
            seed ^ 0x9E37_79B9_7F4A_7C15u64,
            threads,
            deep_udon_timeuse || time_scale,
        );
        let t_pol_done = Instant::now();
        day_trace.record_phase("polish", t_polish_start, t_pol_done, imp_at);
        (Some(best_p), pool_p, imp_at)
    } else {
        (None, Vec::new(), None)
    };
    let t_polish_end = Instant::now();

    // 6. Strict validation, canonical ranking, & Solo 2-Day Rolling-Horizon EOD Lookahead
    let mut best_plan = emergency_wait.clone();
    let mut best_trace = crate::sim::simulate_day_trace(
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
        &best_plan,
        true,
    );
    let mut best_score = crate::polish::canonical_plan_score(&prob, &best_trace);
    if best_trace.valid {
        day_trace.consider_global("init", best_score, t_start);
    }

    let mut extra_pol_cands: Vec<FlatPlan> = Vec::new();
    if use_solo_lookahead && remaining_ms() >= 50.0 {
        for base_p in polished.iter().chain(polished_pool.iter().take(3)) {
            if remaining_ms() < 35.0 {
                break;
            }
            for sw in crate::polish::upgrade_tanker_sweep_and_chase(&prob, base_p) {
                if !prob.is_last_day {
                    if let Some(dec_sw) = crate::polish::decongest_roads_for_tomorrow(&prob, &sw) {
                        extra_pol_cands.push(dec_sw);
                    }
                }
                if let Some(scav) = crate::polish::scavenge_patrol_tails(&prob, &sw) {
                    extra_pol_cands.push(scav);
                }
                extra_pol_cands.push(sw);
            }
        }
    }

    let use_crowd_rollout = crowd_rollout_runs(
        use_solo_lookahead,
        prob.is_last_day,
        prob.players,
        rollout_disabled,
    );
    let keep_valid_cands = next_day_select.is_some() || use_solo_lookahead || use_crowd_rollout;
    let mut valid_cands: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> = Vec::new();
    let n_pol = usize::from(polished.is_some());
    let n_epol = extra_pol_cands.len();
    let n_ppol = polished_pool.len();
    let n_raw = raw_plans.len();
    for (ci, cand) in polished.iter()
        .chain(extra_pol_cands.iter())
        .chain(polished_pool.iter())
        .chain(raw_plans.iter())
        .chain(opts.extra_candidate)
        .enumerate()
    {
        let tr = crate::sim::simulate_day_trace(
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
            cand,
            true,
        );
        if tr.valid {
            let sc = crate::polish::canonical_plan_score(&prob, &tr);
            if day_trace.enabled {
                let (tag, at) = if ci < n_pol {
                    ("polish", polish_improved_at.unwrap_or(t_polish_end))
                } else if ci < n_pol + n_epol + n_ppol {
                    ("polish", t_polish_end)
                } else if ci < n_pol + n_epol + n_ppol + n_raw {
                    let ri = ci - (n_pol + n_epol + n_ppol);
                    raw_origins
                        .get(ri)
                        .copied()
                        .unwrap_or(("raw", t_polish_start))
                } else {
                    ("extra", t_polish_end)
                };
                day_trace.consider_global(tag, sc, at);
            }
            if sc > best_score {
                best_score = sc;
                best_trace = tr.clone();
                best_plan = cand.clone();
            }
            if keep_valid_cands {
                valid_cands.push((sc, cand.clone(), tr));
            }
        }
    }

    if time_scale
        && !prob.is_last_day
        && next_day_select.is_some()
        && best_trace.valid
        && best_trace.daily_chains >= active_chain_ceiling
    {
        let pre_lns_dl = search_deadline
            .checked_sub(Duration::from_millis(12))
            .unwrap_or(search_deadline);
        if pre_lns_dl.saturating_duration_since(Instant::now()) >= Duration::from_millis(40) {
            let t_pre_lns = Instant::now();
            let rival_stays_opt = repr_opt
                .as_deref()
                .map(|r| r.crowd.expected_rival_stays.as_slice());
            let mut pre_hit: Option<Instant> = None;
            if let Some((imp_pl, imp_tr, imp_at)) = crate::polish::udon_lns_sa_improve(
                &prob,
                &best_plan,
                pre_lns_dl,
                crate::polish::UdonLnsOpts {
                    seed: seed ^ 0x5052_454C_4E53_3031,
                    lock_eod: true,
                    min_end_fuels: None,
                    lock_tanker_cell: true,
                    check_roads: true,
                },
                threads,
                rival_stays_opt,
            ) {
                let brands_ok = imp_tr.daily_chain_mask.contains_all(&best_trace.daily_chain_mask);
                if brands_ok
                    && crate::polish::lock_eod_preserved_with_rivals(
                        &prob,
                        &best_trace,
                        &imp_tr,
                        rival_stays_opt,
                    )
                {
                    let orig_new = best_trace
                        .daily_chain_mask
                        .popcount_andnot(match_collected_chains);
                    let cand_new = imp_tr
                        .daily_chain_mask
                        .popcount_andnot(match_collected_chains);
                    let sc_imp = crate::polish::canonical_plan_score(&prob, &imp_tr);
                    if (cand_new, imp_tr.daily_chains, imp_tr.udons, sc_imp)
                        > (orig_new, best_trace.daily_chains, best_trace.udons, best_score)
                    {
                        best_score = sc_imp;
                        best_plan = imp_pl.clone();
                        best_trace = imp_tr.clone();
                        pre_hit = Some(imp_at);
                        if keep_valid_cands {
                            valid_cands.push((sc_imp, imp_pl, imp_tr));
                        }
                        day_trace.override_global("pre_udon_lns", best_score, imp_at);
                        phase("pre-lookahead-udon-lns", Some(best_trace.daily_chains));
                    }
                }
            }
            day_trace.record_phase("pre_udon_lns", t_pre_lns, Instant::now(), pre_hit);
        }
    }

    if repair_reserve_ms > 0.0 && best_trace.daily_chains < active_chain_ceiling {
        let t_sr_start = Instant::now();
        let mut sr_best_at: Option<Instant> = None;
        let repair_end = deadline.checked_sub(Duration::from_secs_f64((lookahead_reserve_ms + 4.0) / 1000.0))
            .unwrap_or(t_start);
        if Instant::now() < repair_end {
            if let Some((plan, trace)) =
                repair_solo_coverage(&prob, &w1_st, &active_chain_mask, repair_end, &best_trace)
            {
                let mut rep_cands = vec![(plan, trace)];
                if Instant::now() < repair_end {
                    let base_rp = rep_cands[0].0.clone();
                    for sw in crate::polish::upgrade_tanker_sweep_and_chase(&prob, &base_rp) {
                        if !prob.is_last_day {
                            if let Some(dec_s) = crate::polish::decongest_roads_for_tomorrow(&prob, &sw) {
                                let tr_d = crate::polish::simulate_prob_trace(&prob, &dec_s);
                                if tr_d.valid {
                                    rep_cands.push((dec_s, tr_d));
                                }
                            }
                        }
                        if let Some(scav) = crate::polish::scavenge_patrol_tails(&prob, &sw) {
                            let tr_sc = crate::polish::simulate_prob_trace(&prob, &scav);
                            if tr_sc.valid {
                                rep_cands.push((scav, tr_sc));
                            }
                        }
                        let tr_sw = crate::polish::simulate_prob_trace(&prob, &sw);
                        if tr_sw.valid {
                            rep_cands.push((sw, tr_sw));
                        }
                    }
                }
                for (rp, rt) in rep_cands {
                    let sc_r = crate::polish::canonical_plan_score(&prob, &rt);
                    if use_solo_lookahead || next_day_select.is_some() {
                        valid_cands.push((sc_r, rp.clone(), rt.clone()));
                    }
                    if sc_r > best_score {
                        let now = Instant::now();
                        best_score = sc_r;
                        best_plan = rp;
                        best_trace = rt;
                        sr_best_at = Some(now);
                        day_trace.consider_global("solo_repair", best_score, now);
                    }
                }
            }
        }
        // Convert any remaining idle milliseconds before `repair_end` on tight bottleneck days
        // into a focused second Held-Karp VRP rescue pass seeded from the current incumbent!
        if best_trace.daily_chains < active_chain_ceiling
            && prob.num_patrols >= 2
            && Instant::now() < repair_end
        {
            let rem_hk2_ms = repair_end.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
            if rem_hk2_ms >= 28.0 {
                let inc_st = route_state_from_trace(&prob, &best_trace);
                let alt_full_ref = hk_best_full_st.as_ref().or(prev_pendulum_st.as_ref());
                let hk2_plans = crate::hk_vrp::run_held_karp_vrp_pack_ex(
                    &prob,
                    Some(&inc_st),
                    alt_full_ref,
                    (rem_hk2_ms - 14.0).max(20.0),
                    None,
                    seed ^ 0x484B_5245_5343u64,
                    threads,
                    None,
                );
                for hp in hk2_plans {
                    let mut variants = vec![hp.clone()];
                    if Instant::now() < search_deadline {
                        for sw in crate::polish::upgrade_tanker_sweep_and_chase(&prob, &hp) {
                            if !prob.is_last_day {
                                if let Some(dec_s) = crate::polish::decongest_roads_for_tomorrow(&prob, &sw) {
                                    variants.push(dec_s);
                                }
                            }
                            if let Some(scav) = crate::polish::scavenge_patrol_tails(&prob, &sw) {
                                variants.push(scav);
                            }
                            variants.push(sw);
                        }
                    }
                    for vp in variants {
                        let tr2 = crate::polish::simulate_prob_trace(&prob, &vp);
                        if tr2.valid {
                            let sc2 = crate::polish::canonical_plan_score(&prob, &tr2);
                            if use_solo_lookahead || next_day_select.is_some() {
                                valid_cands.push((sc2, vp.clone(), tr2.clone()));
                            }
                            if sc2 > best_score {
                                let now = Instant::now();
                                best_score = sc2;
                                best_plan = vp;
                                best_trace = tr2;
                                sr_best_at = Some(now);
                                day_trace.consider_global("solo_repair", best_score, now);
                            }
                        }
                    }
                }
            }
        }
        day_trace.record_phase("solo_repair", t_sr_start, Instant::now(), sr_best_at);
        phase("solo-repair", Some(best_trace.daily_chains));
    }

    if use_solo_lookahead && valid_cands.len() >= 1 && Instant::now() < search_deadline {
        let t_sl_start = Instant::now();
        let prev_sl_plan = day_trace.enabled.then(|| best_plan.clone());
        (best_score, best_plan, best_trace) = apply_solo_eod_lookahead_stage(
            cfg,
            &prob,
            road_state,
            prev_road_stays,
            spot_stocks,
            match_collected_chains,
            agent_types,
            agent_cells,
            agent_fuels,
            current_day_1idx,
            seed,
            threads,
            trace_phases,
            phase_deadline.get(),
            search_deadline,
            active_chain_mask,
            active_chain_ceiling,
            solo_fixes,
            &w1_metrics,
            &w1_st,
            &mut valid_cands,
            best_score,
            best_plan,
            best_trace,
        );
        let t_sl_end = Instant::now();
        let sl_changed = prev_sl_plan
            .as_ref()
            .is_some_and(|prev| !crate::polish::plans_active_eq(prev, &best_plan, prob.num_agents));
        if sl_changed {
            day_trace.record_phase("solo_lookahead", t_sl_start, t_sl_end, Some(t_sl_end));
            day_trace.override_global("solo_lookahead", best_score, t_sl_end);
        } else {
            day_trace.record_phase("solo_lookahead", t_sl_start, t_sl_end, None);
        }
    } else if use_crowd_rollout && !valid_cands.is_empty() {
        if experiment_enabled("HEXUDON_NEXT_DAY_PROBE") {
            // Keep up to four distinct end states with the same new and daily
            // chain counts as the current best.
            let na = prob.num_agents;
            let best_key = (
                best_trace.daily_chain_mask.popcount_andnot(match_collected_chains),
                best_trace.daily_chains,
            );
            let mut ranked: Vec<&(i64, FlatPlan, crate::sim::SimTraceResult)> = valid_cands
                .iter()
                .filter(|(_, _, tr)| {
                    tr.valid
                        && (
                            tr.daily_chain_mask.popcount_andnot(match_collected_chains),
                            tr.daily_chains,
                        ) == best_key
                })
                .collect();
            ranked.sort_by(|a, b| b.0.cmp(&a.0));
            let mut seen: Vec<(Vec<i32>, Vec<i32>)> = Vec::new();
            let mut out = Vec::new();
            for (_, plan, tr) in ranked {
                let key = (
                    tr.end_cells[..na].to_vec(),
                    tr.end_fuels[..na].iter().map(|f| f >> 2).collect::<Vec<i32>>(),
                );
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                out.push((plan.clone(), tr.clone()));
                if out.len() >= 4 {
                    break;
                }
            }
            if let Ok(mut sink) = NEXT_DAY_PROBE_ALTS.lock() {
                *sink = out;
            }
        }
        if next_day_select.is_none() {
            let t_cr_start = Instant::now();
            let prev_cr_plan = day_trace.enabled.then(|| best_plan.clone());
            apply_crowd_fast_rollout_stage(
                cfg,
                &prob,
                repr_opt.as_deref(),
                spot_stocks,
                match_collected_chains,
                agent_types,
                current_day_1idx,
                &valid_cands,
                deadline,
                search_deadline,
                threads,
                trace_phases,
                &mut best_score,
                &mut best_plan,
                &mut best_trace,
            );
            let t_cr_end = Instant::now();
            let cr_changed = prev_cr_plan.as_ref().is_some_and(|prev| {
                !crate::polish::plans_active_eq(prev, &best_plan, prob.num_agents)
            });
            if cr_changed {
                day_trace.record_phase("crowd_rollout", t_cr_start, t_cr_end, Some(t_cr_end));
                day_trace.override_global("crowd_rollout", best_score, t_cr_end);
            } else {
                day_trace.record_phase("crowd_rollout", t_cr_start, t_cr_end, None);
            }
        }
    }

    if best_trace.daily_chains < active_chain_ceiling {
        let now = Instant::now();
        let joint_deadline = search_deadline + joint_reserve;
        let joint_budget = joint_partition::budget(&prob, day_budget)
            .min(joint_deadline.saturating_duration_since(now));
        if joint_budget >= Duration::from_millis(24) {
            let t_jp_start = Instant::now();
            let mut jp_best_at: Option<Instant> = None;
            phase("joint-partition-start", Some(best_trace.daily_chains));
            if let Some(plan) = joint_partition::improve(
                &prob, &best_plan, &best_trace, now + joint_budget, threads, seed,
            ) {
                let trace = crate::polish::simulate_prob_trace(&prob, &plan);
                let score = crate::polish::canonical_plan_score(&prob, &trace);
                if trace.valid && score > best_score && trace.daily_chains >= best_trace.daily_chains {
                    if keep_valid_cands {
                        valid_cands.push((score, plan.clone(), trace.clone()));
                    }
                    let jp_now = Instant::now();
                    best_score = score;
                    best_plan = plan;
                    best_trace = trace;
                    jp_best_at = Some(jp_now);
                    day_trace.consider_global("joint_partition", best_score, jp_now);
                    phase("joint-partition-improved", Some(best_trace.daily_chains));
                }
            }
            day_trace.record_phase("joint_partition", t_jp_start, Instant::now(), jp_best_at);
            phase("joint-partition-end", None);
        }
    }

    let udon_refit = allow_lookahead;
    if udon_refit && trace_phases {
        let pool_udons = valid_cands.iter()
            .filter(|(_, _, trace)| trace.daily_chain_mask.contains_all(&best_trace.daily_chain_mask))
            .map(|(_, _, trace)| trace.udons)
            .max()
            .unwrap_or(best_trace.udons);
        eprintln!("[udon-refit] day={current_day_1idx} pool_udons={pool_udons} incumbent_udons={}", best_trace.udons);
    }
    let udon_preview = next_day_select.as_ref().filter(|_| {
        udon_refit && use_two_day_full && best_trace.valid
            && best_trace.daily_chains >= active_chain_ceiling
    }).and_then(|sel| {
        // A better route can require a different end cell or less fuel. Submit it as a
        // preview candidate so the usual next-day check still decides whether to use it.
        let now = Instant::now();
        let reserve = (day_budget / 7).min(Duration::from_millis(1_800))
            .min(sel.deadline.saturating_duration_since(now) / 2);
        let (score, plan, trace) = terminal_udon_preview(
            &mut prob, &best_trace, now + reserve, seed, threads,
        )?;
        let idx = valid_cands.len();
        valid_cands.push((score, plan, trace));
        Some(idx)
    });
    let t_la_start = Instant::now();
    let next_day_pick = next_day_select.as_ref().and_then(|s| {
        s.pick_two_day_full(
            repr_opt.as_deref(), best_score, &best_trace, &mut valid_cands, Some((&prob, &best_plan)),
            udon_preview,
        )
    });
    let t_la_end = Instant::now();
    if let Some(idx) = next_day_pick {
        (best_score, best_plan, best_trace) = valid_cands.swap_remove(idx);
        day_trace.record_phase("lookahead", t_la_start, t_la_end, Some(t_la_end));
        day_trace.override_global("lookahead", best_score, t_la_end);
    } else if next_day_select.is_some() {
        day_trace.record_phase("lookahead", t_la_start, t_la_end, None);
    }

    let run_post_udon = deep_udon_timeuse && next_day_select.is_some() && !prob.is_last_day;
    if (run_post_udon || time_scale) && best_trace.valid {
        let post_deadline = day_deadline
            .checked_sub(Duration::from_millis(45))
            .unwrap_or(day_deadline);
        if post_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(20) {
            let t_pu_start = Instant::now();
            let mut pu_best_at: Option<Instant> = None;
            let rival_stays_opt = repr_opt
                .as_deref()
                .map(|r| r.crowd.expected_rival_stays.as_slice());
            if !prob.is_last_day {
                let beam_post_dl = if time_scale {
                    let now_p = Instant::now();
                    let rem_p = post_deadline.saturating_duration_since(now_p);
                    (now_p + rem_p.mul_f64(0.35).min(Duration::from_millis(3_000)))
                        .min(post_deadline)
                } else {
                    post_deadline
                };
                if let Some((repacked, pu_at)) =
                    crate::polish::polish_post_lookahead_udon_locked_timed(
                        &prob,
                        &best_plan,
                        beam_post_dl,
                        seed ^ 0x5449_4D45_5553_4531,
                        threads,
                        rival_stays_opt,
                    )
                {
                    let tr_u = crate::polish::simulate_prob_trace(&prob, &repacked);
                    if tr_u.daily_chain_mask.contains_all(&best_trace.daily_chain_mask)
                        && crate::polish::lock_eod_preserved_with_rivals(
                            &prob,
                            &best_trace,
                            &tr_u,
                            rival_stays_opt,
                        )
                    {
                        let orig_new = best_trace
                            .daily_chain_mask
                            .popcount_andnot(match_collected_chains);
                        let cand_new = tr_u
                            .daily_chain_mask
                            .popcount_andnot(match_collected_chains);
                        let sc_u = crate::polish::canonical_plan_score(&prob, &tr_u);
                        if (cand_new, tr_u.daily_chains, tr_u.udons, sc_u)
                            > (orig_new, best_trace.daily_chains, best_trace.udons, best_score)
                        {
                            best_score = sc_u;
                            best_plan = repacked;
                            best_trace = tr_u;
                            pu_best_at = Some(pu_at);
                            day_trace.override_global("post_udon", best_score, pu_at);
                            phase("post-lookahead-udon", Some(best_trace.daily_chains));
                        }
                    }
                }
            }
            if time_scale
                && post_deadline.saturating_duration_since(Instant::now())
                    >= Duration::from_millis(16)
            {
                if let Some((improved, tr_lns, lns_at)) = crate::polish::udon_lns_sa_improve(
                    &prob,
                    &best_plan,
                    post_deadline,
                    crate::polish::UdonLnsOpts {
                        seed: seed ^ 0x5449_4D45_5343_414C,
                        lock_eod: !prob.is_last_day,
                        min_end_fuels: None,
                        lock_tanker_cell: true,
                        check_roads: true,
                    },
                    threads,
                    rival_stays_opt,
                ) {
                    let brands_locked =
                        tr_lns.daily_chain_mask.contains_all(&best_trace.daily_chain_mask);
                    if brands_locked
                        && (prob.is_last_day
                            || crate::polish::lock_eod_preserved_with_rivals(
                                &prob,
                                &best_trace,
                                &tr_lns,
                                rival_stays_opt,
                            ))
                    {
                        let orig_new = best_trace
                            .daily_chain_mask
                            .popcount_andnot(match_collected_chains);
                        let cand_new = tr_lns
                            .daily_chain_mask
                            .popcount_andnot(match_collected_chains);
                        let sc_lns = crate::polish::canonical_plan_score(&prob, &tr_lns);
                        if (cand_new, tr_lns.daily_chains, tr_lns.udons, sc_lns)
                            > (orig_new, best_trace.daily_chains, best_trace.udons, best_score)
                        {
                            best_score = sc_lns;
                            best_plan = improved;
                            best_trace = tr_lns;
                            pu_best_at = Some(lns_at);
                            day_trace.override_global("post_udon_lns", best_score, lns_at);
                            phase("post-udon-lns", Some(best_trace.daily_chains));
                        }
                    }
                }
            }
            day_trace.record_phase("post_udon", t_pu_start, Instant::now(), pu_best_at);
        }
    }

    if let Some(cmd) = opts.commander {
        if !prob.is_last_day {
            let mut next_chains = *match_collected_chains;
            next_chains.bitor_assign(&best_trace.daily_chain_mask);
            cmd.broadcast_prewarm(
                opts.match_epoch,
                current_day_1idx + 1,
                road_state,
                &next_chains,
                &best_trace.end_cells[..cfg.num_agents],
                &best_trace.end_fuels[..cfg.num_agents],
            );
        }
    }

    phase("selected", Some(best_trace.daily_chains));
    day_trace.emit(best_trace.daily_chains, best_trace.udons, best_score);
    DaySolveSummary {
        plan: best_plan,
        new_match_chains: best_trace
            .daily_chain_mask
            .popcount_andnot(match_collected_chains),
        daily_chains: best_trace.daily_chains,
        udons: best_trace.udons,
        iterations: total_iters,
        canonical_score: best_score,
        next_day_switched: next_day_pick.is_some(),
    }
}
