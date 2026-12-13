use super::*;

pub(super) struct NextDaySelection<'a> {
    pub(super) cfg: &'a crate::wire::MatchConfig,
    pub(super) road_state: &'a [i32],
    pub(super) prev_road_stays: &'a [i32],
    pub(super) match_collected_chains: &'a BitMask256,
    pub(super) agent_types: &'a [i32],
    pub(super) day: i32,
    pub(super) reserve: Duration,
    pub(super) deadline: Instant,
    pub(super) seed: u64,
    pub(super) threads: usize,
}

pub(super) struct FullRolloutScenarios {
    pub(super) previous_stays: Vec<f64>,
    pub(super) rival_stays: Vec<f64>,
    pub(super) deadline: Instant,
    pub(super) pessimistic_split: Option<Instant>,
}

impl FullRolloutScenarios {
    pub(super) fn new_robust(cfg: &crate::wire::MatchConfig, traffic: (Vec<f64>, Vec<f64>), deadline: Instant) -> Self {
        let (previous_stays, rival_stays) = traffic;
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        // ponytail: fixed 50/50 forecast/pessimistic split; upgrade to early-abort if worst drops below incumbent.
        let pessimistic_split =
            (cfg.players > 1 && remaining >= Duration::from_millis(650))
                .then(|| now + remaining / 2);
        Self { previous_stays, rival_stays, deadline, pessimistic_split }
    }
}

impl NextDaySelection<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pick_two_day_full(
        &self,
        repr: Option<&crate::repr::DayRepresentation>,
        incumbent_score: i64,
        incumbent: &crate::sim::SimTraceResult,
        candidates: &mut Vec<(i64, FlatPlan, crate::sim::SimTraceResult)>,
        generation: Option<(&SolverProblem, &FlatPlan)>,
        udon_preview: Option<usize>,
    ) -> Option<usize> {
        // Credit Akashi C013 for the full-planner rollout and pessimistic traffic scenario.
        const K: usize = 4; // ponytail: fixed cap keeps the parallel rollout small.
        let start = Instant::now();
        let limit = (start + self.reserve).min(self.deadline);
        let deadline = limit.checked_sub(Duration::from_millis(4)).unwrap_or(limit);
        if !incumbent.valid || start >= deadline {
            log_two_day_full(self.day, &[], &[], 0, start.elapsed(), "");
            return None;
        }

        let cfg = self.cfg;
        let tight_next = is_tight_next_day(cfg, self.day);
        let critical_eve = robust_eod::is_robust_critical_eve(cfg, self.day);
        let next_ds = cfg.day_steps.get(self.day.max(0) as usize).copied().unwrap_or(0);
        let step_slack = robust_eod::effective_step_slack(cfg, self.day, next_ds);
        let fuel_slack = robust_eod::effective_fuel_slack(cfg, self.day);
        let traffic = crowd_rollout_traffic_inputs(cfg, repr, self.prev_road_stays, self.day);
        let robust_oracles = if critical_eve
            && cfg.players > 1
            && cfg.num_spots > 0
            && next_ds > 0
            && self.agent_types.iter().take(cfg.num_agents).any(|&t| t == 0)
            && Instant::now() < deadline
        {
            let (_, inc_worse) = build_robust_next_day_roads(
                cfg,
                &traffic.0,
                &incumbent.stays,
                &traffic.1,
                self.prev_road_stays,
                self.road_state,
                true,
            );
            let busy_roads = robust_eod::all_busy_roads(cfg);
            robust_eod::CongestedNextDayOracle::build_until(cfg, &busy_roads, Some(deadline))
                .and_then(|ora_busy| {
                    robust_eod::CongestedNextDayOracle::build_until(cfg, &inc_worse, Some(deadline))
                        .map(|ora_worse| (ora_busy, ora_worse))
                })
        } else {
            None
        };
        let one_fewer = |tr: &crate::sim::SimTraceResult| tr.daily_chains == incumbent.daily_chains - 1;
        let target = two_day_chain_counts(self.match_collected_chains, incumbent);
        let mut repack_parents: Vec<(usize, usize)> = Vec::new();
        if let Some((prob, plan)) = generation {
            let generation_end = start + deadline.saturating_duration_since(start) / 5;
            if let Some((ref ora_busy, ref ora_worse)) = robust_oracles {
                let now_ep = Instant::now();
                let gen_rem = generation_end.saturating_duration_since(now_ep);
                let ep_cap = (gen_rem / 2).min(Duration::from_millis(1_500));
                if ep_cap >= Duration::from_millis(12) {
                    repack_parents = self.generate_robust_eod_target_candidates(
                        prob,
                        incumbent,
                        candidates,
                        ora_busy,
                        ora_worse,
                        step_slack,
                        fuel_slack,
                        (now_ep + ep_cap).min(generation_end).min(deadline),
                        repr.map(|r| r.crowd.expected_rival_stays.as_slice()),
                        |tr| one_fewer(tr) || two_day_chain_counts(self.match_collected_chains, tr) == target,
                    );
                }
            }
            self.generate_lookahead_candidates_ext(
                prob,
                plan,
                incumbent,
                candidates,
                generation_end,
                critical_eve,
                |tr| one_fewer(tr) || two_day_chain_counts(self.match_collected_chains, tr) == target,
            );
        }
        let mut robust_oracle_timed_out = false;
        let lower = if let Some((ref ora_busy, ref ora_worse)) = robust_oracles {
            if Instant::now() >= deadline {
                robust_oracle_timed_out = true;
                None
            } else if let Some(inc_ev) = eval_trace_robust_oracle(
                cfg,
                self.agent_types,
                incumbent,
                ora_busy,
                ora_worse,
                next_ds,
                step_slack,
                fuel_slack,
                Some(deadline),
            ) {
                let mut best_lower: Option<((i32, i32, i32, i32), i64, std::cmp::Reverse<usize>)> =
                    None;
                for (idx, (score, _, tr)) in candidates.iter().enumerate() {
                    if !tr.valid || !one_fewer(tr) {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        robust_oracle_timed_out = true;
                        break;
                    }
                    let Some(ev) = eval_trace_robust_oracle(
                        cfg,
                        self.agent_types,
                        tr,
                        ora_busy,
                        ora_worse,
                        next_ds,
                        step_slack,
                        fuel_slack,
                        Some(deadline),
                    ) else {
                        robust_oracle_timed_out = true;
                        break;
                    };
                    if ev.0 >= inc_ev.0 + 2 {
                        let cand_key = (ev, *score, std::cmp::Reverse(idx));
                        if best_lower.is_none_or(|b| cand_key > b) {
                            best_lower = Some(cand_key);
                        }
                    }
                }
                best_lower.map(|(_, _, std::cmp::Reverse(idx))| idx)
            } else {
                robust_oracle_timed_out = true;
                None
            }
        } else {
            candidates.iter().enumerate()
                .filter(|(_, (_, _, tr))| tr.valid && one_fewer(tr))
                .max_by_key(|&(idx, (score, _, _))| (*score, std::cmp::Reverse(idx)))
                .map(|(idx, _)| idx)
        };
        if robust_oracle_timed_out || Instant::now() >= deadline {
            log_two_day_full(self.day, &[], &[], 0, start.elapsed(), " robust=1 timeout=1");
            return None;
        }
        let k_cap = if critical_eve && self.threads >= 6 { 6 } else { K };
        let mut selected = if let Some((ref ora_busy, ref ora_worse)) = robust_oracles {
            two_day_shortlist_robust_with_opts(
                cfg,
                self.agent_types,
                self.match_collected_chains,
                incumbent,
                candidates,
                ora_busy,
                ora_worse,
                next_ds,
                step_slack,
                fuel_slack,
                k_cap - usize::from(lower.is_some()),
                deadline,
                true,
                &repack_parents,
            )
        } else {
            two_day_shortlist(
                cfg.width, cfg.num_agents, self.match_collected_chains, incumbent, candidates,
                k_cap - usize::from(lower.is_some()),
            )
        };
        let mut sources = vec!["incumbent"];
        for &entry in selected.iter().skip(1) {
            let is_repack_orig = entry.is_some_and(|orig_idx| {
                repack_parents
                    .iter()
                    .any(|&(rp_idx, o_idx)| o_idx == orig_idx && selected.contains(&Some(rp_idx)))
            });
            sources.push(if is_repack_orig { "repack-orig" } else { "shortlist" });
        }
        if let Some(lower_idx) = lower {
            selected.push(Some(lower_idx));
            sources.push("shortlist");
        }
        if !repack_parents.is_empty() {
            preserve_repack_originals_in_shortlist(
                candidates,
                incumbent,
                cfg.num_agents,
                &mut selected,
                Some(&mut sources),
                &repack_parents,
                k_cap,
            );
        }
        if let Some(idx) = udon_preview {
            if let Some(slot) = selected.iter().position(|&entry| entry == Some(idx)) {
                sources[slot] = "udon-refit";
            } else {
                selected.push(Some(idx));
                sources.push("udon-refit");
            }
        }
        let candidates = candidates.as_slice();

        if Instant::now() >= deadline {
            log_two_day_full(self.day, &[], &[], 0, start.elapsed(), " robust=1 timeout=1");
            return None;
        }
        let scenarios = FullRolloutScenarios::new_robust(cfg, traffic, deadline);
        let previews: Vec<Option<RobustPreview>> = thread::scope(|scope| {
            let jobs: Vec<_> = selected.iter().enumerate().map(|(i, &idx)| {
                let (today_score, tr) = idx.map_or((incumbent_score, incumbent), |j| {
                    (candidates[j].0, &candidates[j].2)
                });
                let threads = split_rollout_threads(self.threads, selected.len(), i);
                let scenarios = &scenarios;
                scope.spawn(move || {
                    let eval = self.preview_full_scenarios_robust(
                        tr, scenarios, threads, tight_next, critical_eve, step_slack, fuel_slack,
                    )?;
                    Some(RobustPreview {
                        today_daily: tr.daily_chains,
                        today_udons: tr.udons,
                        forecast_daily: eval.forecast_daily,
                        worst_daily: eval.worst_daily,
                        slack_daily: eval.slack_daily,
                        pess_brand_slack: eval.pess_brand_slack,
                        pess_min_fuel: eval.pess_min_fuel,
                        today_score,
                    })
                })
            }).collect();
            jobs.into_iter().map(|job| job.join().expect("two-day full robust preview panicked")).collect()
        });
        let active_chain_ceiling = eod_active_chain_mask(cfg).popcount();
        let day_udon_potential = previews
            .iter()
            .filter_map(|&p| p.map(|r| r.today_udons))
            .max()
            .unwrap_or(incumbent.udons)
            .max(incumbent.udons);
        let mut chosen = select_two_day_full_preview_robust_tradeoff(
            &previews,
            tight_next,
            step_slack > 0 && scenarios.pessimistic_split.is_some(),
            active_chain_ceiling,
            day_udon_potential,
        );
        if let Some(slot) = udon_preview.and_then(|idx| selected.iter().position(|&s| s == Some(idx))) {
            if let (Some(base), Some(candidate)) = (previews[chosen], previews[slot]) {
                if udon_refit_preserves_forecast(base, candidate) {
                    chosen = slot;
                }
            }
        }
        let today: Vec<_> = selected.iter().map(|idx| idx.map_or(incumbent.daily_chains, |i| candidates[i].2.daily_chains)).collect();
        let tomorrow: Vec<_> = previews.iter().map(|p| p.map_or(-1, |r| r.worst_daily)).collect();
        let slack_br_v: Vec<_> = previews.iter().map(|p| p.map_or(-1, |r| r.slack_daily)).collect();
        let slack_v: Vec<_> = previews.iter().map(|p| p.map_or(-1, |r| r.pess_brand_slack)).collect();
        let mut details = format!(
            " robust=1 tight={} crit={} req_slack={step_slack}/{fuel_slack} slack_br={slack_br_v:?} slack={slack_v:?}",
            usize::from(tight_next),
            usize::from(critical_eve),
        );
        let forecast_v: Vec<_> = previews.iter().map(|p| p.map_or(-1, |r| r.forecast_daily)).collect();
        let udons_v: Vec<_> = selected.iter().map(|idx| idx.map_or(incumbent.udons, |i| candidates[i].2.udons)).collect();
        details.push_str(&format!(" tradeoff=1 forecast={forecast_v:?} udons={udons_v:?}"));
        if critical_eve {
            let traces: Vec<_> = selected.iter().map(|&idx| idx.map_or(incumbent, |i| &candidates[i].2)).collect();
            let cells: Vec<_> = traces.iter().map(|tr| &tr.end_cells[..cfg.num_agents]).collect();
            let fuels: Vec<_> = traces.iter().map(|tr| &tr.end_fuels[..cfg.num_agents]).collect();
            details.push_str(&format!(" sources={sources:?} cells={cells:?} fuels={fuels:?}"));
        }
        log_two_day_full(self.day, &today, &tomorrow, chosen, start.elapsed(), &details);
        selected[chosen]
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn preview_full_scenarios_robust(
        &self,
        today: &crate::sim::SimTraceResult,
        scenarios: &FullRolloutScenarios,
        threads: usize,
        tight_next: bool,
        critical_eve: bool,
        step_slack: i32,
        fuel_slack: i32,
    ) -> Option<RobustScenarioEval> {
        if Instant::now() >= scenarios.deadline {
            return None;
        }
        let (forecast, worse) = build_robust_next_day_roads(
            self.cfg,
            &scenarios.previous_stays,
            &today.stays,
            &scenarios.rival_stays,
            self.prev_road_stays,
            self.road_state,
            critical_eve,
        );
        let na = self.cfg.num_agents;
        let next_ds = self.cfg.day_steps.get(self.day.max(0) as usize).copied().unwrap_or(0);
        let mut pess_fuels = [0i32; MAX_AGENTS];
        for a in 0..na {
            pess_fuels[a] = if self.agent_types[a] == 0 {
                (today.end_fuels[a] - fuel_slack).max(0)
            } else {
                today.end_fuels[a]
            };
        }
        if step_slack > 0 && next_ds > 1 {
            let eff_ds = (next_ds - step_slack).max(1);
            let slack_roads = if tight_next {
                robust_eod::all_busy_roads(self.cfg)
            } else {
                forecast.clone()
            };
            let need_pess = worse != forecast || fuel_slack > 0;
            if let Some(split) = scenarios.pessimistic_split {
                if need_pess {
                    let now = Instant::now();
                    let total_rem = scenarios.deadline.saturating_duration_since(now);
                    let f_end = now + total_rem / 3;
                    let f = self.preview_full_metrics(
                        today, &forecast, &today.end_fuels[..na], next_ds, f_end, threads,
                    )?;
                    let after_f = Instant::now();
                    let rem2 = scenarios.deadline.saturating_duration_since(after_f);
                    let w_end = after_f + rem2 / 2;
                    let p = self.preview_full_metrics(
                        today, &worse, &pess_fuels[..na], next_ds, w_end, threads,
                    )?;
                    let worst = f.daily_chains.min(p.daily_chains);
                    let (s_daily, s_slack, s_min_fuel) =
                        match robust_extra_slack_deadline(Instant::now(), scenarios.deadline)
                            .and_then(|slack_dl| {
                                self.preview_full_metrics(
                                    today, &slack_roads, &pess_fuels[..na], eff_ds, slack_dl, threads,
                                )
                            }) {
                            Some(s) => (s.daily_chains, s.brand_slack, s.min_patrol_fuel),
                            None => (
                                worst,
                                f.brand_slack.min(p.brand_slack),
                                f.min_patrol_fuel.min(p.min_patrol_fuel),
                            ),
                        };
                    let brand_slack = if s_daily >= worst {
                        s_slack
                    } else {
                        f.brand_slack.min(p.brand_slack)
                    };
                    Some(RobustScenarioEval {
                        forecast_daily: f.daily_chains,
                        worst_daily: worst,
                        slack_daily: s_daily,
                        pess_brand_slack: brand_slack,
                        pess_min_fuel: f.min_patrol_fuel.min(p.min_patrol_fuel).min(s_min_fuel),
                    })
                } else {
                    let f = self.preview_full_metrics(
                        today, &forecast, &today.end_fuels[..na], next_ds, split, threads,
                    )?;
                    let (s_daily, s_slack, s_min_fuel) =
                        match robust_extra_slack_deadline(Instant::now(), scenarios.deadline)
                            .and_then(|slack_dl| {
                                self.preview_full_metrics(
                                    today, &slack_roads, &pess_fuels[..na], eff_ds, slack_dl, threads,
                                )
                            }) {
                            Some(s) => (s.daily_chains, s.brand_slack, s.min_patrol_fuel),
                            None => (f.daily_chains, f.brand_slack, f.min_patrol_fuel),
                        };
                    let brand_slack = if s_daily >= f.daily_chains { s_slack } else { f.brand_slack };
                    Some(RobustScenarioEval {
                        forecast_daily: f.daily_chains,
                        worst_daily: f.daily_chains,
                        slack_daily: s_daily,
                        pess_brand_slack: brand_slack,
                        pess_min_fuel: f.min_patrol_fuel.min(s_min_fuel),
                    })
                }
            } else {
                let now = Instant::now();
                let total_rem = scenarios.deadline.saturating_duration_since(now);
                if need_pess && total_rem >= Duration::from_millis(60) {
                    let f_end = now + total_rem / 2;
                    let f = self.preview_full_metrics(
                        today, &forecast, &today.end_fuels[..na], next_ds, f_end, threads,
                    )?;
                    // Never substitute a forecast-only replay when the pessimistic rollout times out.
                    let p = self.preview_full_metrics(
                        today, &worse, &pess_fuels[..na], next_ds, scenarios.deadline, threads,
                    )?;
                    let worst = f.daily_chains.min(p.daily_chains);
                    Some(RobustScenarioEval {
                        forecast_daily: f.daily_chains,
                        worst_daily: worst,
                        slack_daily: worst,
                        pess_brand_slack: f.brand_slack.min(p.brand_slack),
                        pess_min_fuel: f.min_patrol_fuel.min(p.min_patrol_fuel),
                    })
                } else if need_pess {
                    let p = self.preview_full_metrics(
                        today, &worse, &pess_fuels[..na], eff_ds, scenarios.deadline, threads,
                    )?;
                    Some(RobustScenarioEval {
                        forecast_daily: p.daily_chains,
                        worst_daily: p.daily_chains,
                        slack_daily: p.daily_chains,
                        pess_brand_slack: p.brand_slack,
                        pess_min_fuel: p.min_patrol_fuel,
                    })
                } else {
                    let s = self.preview_full_metrics(
                        today, &slack_roads, &pess_fuels[..na], eff_ds, scenarios.deadline, threads,
                    )?;
                    Some(RobustScenarioEval {
                        forecast_daily: s.daily_chains,
                        worst_daily: s.daily_chains,
                        slack_daily: s.daily_chains,
                        pess_brand_slack: s.brand_slack,
                        pess_min_fuel: s.min_patrol_fuel,
                    })
                }
            }
        } else {
            let need_pess = worse != forecast || fuel_slack > 0;
            if let (Some(split), true) = (scenarios.pessimistic_split, need_pess) {
                let f = self.preview_full_metrics(
                    today, &forecast, &today.end_fuels[..na], next_ds, split, threads,
                )?;
                let p = self.preview_full_metrics(
                    today, &worse, &pess_fuels[..na], next_ds, scenarios.deadline, threads,
                )?;
                let worst = f.daily_chains.min(p.daily_chains);
                Some(RobustScenarioEval {
                    forecast_daily: f.daily_chains,
                    worst_daily: worst,
                    slack_daily: worst,
                    pess_brand_slack: f.brand_slack.min(p.brand_slack),
                    pess_min_fuel: f.min_patrol_fuel.min(p.min_patrol_fuel),
                })
            } else if need_pess {
                // With time for only one replay and differing pessimistic roads/fuel, run the
                // pessimistic scenario instead of copying a forecast-only result into worst_daily.
                let p = self.preview_full_metrics(
                    today, &worse, &pess_fuels[..na], next_ds, scenarios.deadline, threads,
                )?;
                Some(RobustScenarioEval {
                    forecast_daily: p.daily_chains,
                    worst_daily: p.daily_chains,
                    slack_daily: p.daily_chains,
                    pess_brand_slack: p.brand_slack,
                    pess_min_fuel: p.min_patrol_fuel,
                })
            } else {
                let f = self.preview_full_metrics(
                    today, &forecast, &today.end_fuels[..na], next_ds, scenarios.deadline, threads,
                )?;
                Some(RobustScenarioEval {
                    forecast_daily: f.daily_chains,
                    worst_daily: f.daily_chains,
                    slack_daily: f.daily_chains,
                    pess_brand_slack: f.brand_slack,
                    pess_min_fuel: f.min_patrol_fuel,
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn preview_full_metrics(
        &self,
        today: &crate::sim::SimTraceResult,
        roads: &[i32],
        start_fuels: &[i32],
        eff_next_ds: i32,
        deadline: Instant,
        threads: usize,
    ) -> Option<PreviewFullMetrics> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(8) {
            return None;
        }
        let cfg = self.cfg;
        let na = cfg.num_agents;
        let next_idx = self.day.max(0) as usize;
        let full_next_ds = cfg.day_steps.get(next_idx).copied().unwrap_or(0);
        let run_ds = eff_next_ds.clamp(1, full_next_ds.max(1));
        let shrunk_cfg = (run_ds != full_next_ds && next_idx < cfg.day_steps.len()).then(|| {
            let mut c = cfg.clone();
            c.day_steps[next_idx] = run_ds;
            c
        });
        let solve_cfg = shrunk_cfg.as_ref().unwrap_or(cfg);
        let mut match_chains = *self.match_collected_chains;
        match_chains.bitor_assign(&today.daily_chain_mask);
        let enable_early_stop = !is_tight_next_day(cfg, self.day)
            && !robust_eod::is_robust_critical_eve(cfg, self.day);
        let summary = solve_day_matheuristic_impl(
            solve_cfg, roads, Some(&today.stays), &cfg.spot_stock, &match_chains,
            self.agent_types, &today.end_cells[..na], &start_fuels[..na], self.day + 1,
            remaining.as_secs_f64() * 1_000.0, self.seed, threads,
            MatheuristicOptions {
                deadline: Some(deadline),
                enable_early_stop,
                ..MatheuristicOptions::default()
            },
            false,
        );
        let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, roads));
        let trace = crate::sim::simulate_day_trace(
            &grid, run_ds, cfg.fuel_limit, cfg.num_spots, na,
            &cfg.cell_spot, &cfg.spot_chain, &cfg.spot_stock, self.agent_types,
            &today.end_cells[..na], &start_fuels[..na], None, &summary.plan, true,
        );
        if !trace.valid {
            return Some(PreviewFullMetrics {
                daily_chains: summary.daily_chains,
                brand_slack: 0,
                min_patrol_fuel: 0,
            });
        }
        let slack = compute_brand_step_slack(cfg, self.agent_types, full_next_ds, &trace);
        let min_patrol_fuel = (0..na)
            .filter(|&a| self.agent_types[a] == 0)
            .map(|a| trace.end_fuels[a])
            .min()
            .unwrap_or(0);
        Some(PreviewFullMetrics {
            daily_chains: trace.daily_chains,
            brand_slack: slack,
            min_patrol_fuel,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn generate_robust_eod_target_candidates(
        &self,
        prob: &SolverProblem,
        incumbent: &crate::sim::SimTraceResult,
        candidates: &mut Vec<(i64, FlatPlan, crate::sim::SimTraceResult)>,
        ora_busy: &robust_eod::CongestedNextDayOracle,
        ora_worse: &robust_eod::CongestedNextDayOracle,
        step_slack: i32,
        fuel_slack: i32,
        deadline: Instant,
        rival_stays: Option<&[f32]>,
        eligible: impl Fn(&crate::sim::SimTraceResult) -> bool,
    ) -> Vec<(usize, usize)> {
        let np = prob.num_patrols.min(MAX_AGENTS);
        let next_ds = self.cfg.day_steps.get(self.day.max(0) as usize).copied().unwrap_or(0);
        if np == 0 || prob.num_spots == 0 || next_ds <= 0 || Instant::now() >= deadline {
            return Vec::new();
        }
        let gen_deadline = {
            let now_g = Instant::now();
            let rem_g = deadline.saturating_duration_since(now_g);
            (now_g + rem_g.mul_f64(0.45)).min(deadline)
        };
        let target_budget = gen_deadline.saturating_duration_since(Instant::now()) / 5;
        let target_deadline = (Instant::now() + target_budget.max(Duration::from_millis(12))).min(gen_deadline);
        let targets = robust_eod::CongestedNextDayOracle::find_optimal_eod_targets(
            ora_busy,
            ora_worse,
            np,
            next_ds,
            step_slack,
            self.cfg.fuel_limit,
            fuel_slack,
            8,
            target_deadline,
        );
        if targets.is_empty() || Instant::now() >= deadline {
            return Vec::new();
        }

        // Seed from incumbent plus up to 2 distinct full-chain basins already in `candidates`.
        let mut base_states: Vec<(CandidateState, [i32; MAX_AGENTS])> = Vec::with_capacity(3);
        let inc_st = route_state_from_trace(prob, incumbent);
        let mut base_sigs = vec![inc_st.basin_signature(prob.num_agents)];
        base_states.push((inc_st, incumbent.end_cells));
        let mut ranked_idx: Vec<usize> = (0..candidates.len())
            .filter(|&i| candidates[i].2.valid && candidates[i].2.daily_chains == incumbent.daily_chains)
            .collect();
        ranked_idx.sort_unstable_by(|&a, &b| candidates[b].0.cmp(&candidates[a].0));
        for i in ranked_idx {
            if base_states.len() >= 3 {
                break;
            }
            let tr = &candidates[i].2;
            let st = route_state_from_trace(prob, tr);
            let sig = st.basin_signature(prob.num_agents);
            if !base_sigs.contains(&sig) {
                base_sigs.push(sig);
                base_states.push((st, tr.end_cells));
            }
        }

        let mut ws_ep = DecodeWorkspace::new();
        let mut pl_ep = FlatPlan::default();
        let mut mt_ep = DecodedMetrics::default();
        let mut seen_route_sigs: Vec<u64> = Vec::new();
        let base_cand_offset = candidates.len();
        let mut new_cands: Vec<(i64, FlatPlan, crate::sim::SimTraceResult)> = Vec::new();
        let mut repack_pool: Vec<(usize, FlatPlan, crate::sim::SimTraceResult, [i32; MAX_AGENTS])> =
            Vec::new();
        let mut repack_parents: Vec<(usize, usize)> = Vec::new();
        let extra_fuel_pad = if prob.fuel_limit >= 80 { 4 } else { 2 };

        for (base_st, base_end_cells) in &base_states {
            if Instant::now() >= gen_deadline {
                break;
            }
            for tgt in &targets {
                if Instant::now() >= gen_deadline {
                    break;
                }
                if tgt.len != np {
                    continue;
                }
                let mut cost = [[0i32; MAX_AGENTS]; MAX_AGENTS];
                for pi in 0..np {
                    let aid = prob.patrol_ids[pi];
                    let rlen = base_st.len[aid] as usize;
                    for k in 0..np {
                        let t_sp = tgt.spots[k];
                        if base_st.route[aid][..rlen].contains(&(t_sp as i16)) {
                            cost[pi][k] = 0;
                        } else {
                            let tc = prob.spot_cell[t_sp];
                            let d_end = hex_cell_dist(prob.grid.w, base_end_cells[aid], tc) * 2;
                            let d_start = hex_cell_dist(prob.grid.w, prob.agent_cell[aid], tc) * 2;
                            cost[pi][k] = 30 + d_end.min(d_start);
                        }
                    }
                }
                let perm = assign_targets_min_cost(np, &cost);
                let mut assigned_spots = [0usize; MAX_AGENTS];
                let mut assigned_req_f = [0i32; MAX_AGENTS];
                for pi in 0..np {
                    assigned_spots[pi] = tgt.spots[perm[pi]];
                    assigned_req_f[pi] = tgt.req_fuels[perm[pi]];
                }
                let has_road_target = assigned_spots[..np].iter().any(|&s| {
                    let c = prob.spot_cell[s];
                    c >= 0 && (c as usize) < prob.grid.n && prob.grid.is_road[c as usize] != 0
                });

                for prune_extras in [false, true] {
                    if Instant::now() >= gen_deadline {
                        break;
                    }
                    let cand_st = build_target_endpoint_state(
                        prob,
                        base_st,
                        &assigned_spots[..np],
                        prune_extras,
                        gen_deadline,
                    );
                    let rsig = cand_st.route_signature(prob.num_agents);
                    if seen_route_sigs.contains(&rsig) {
                        continue;
                    }
                    seen_route_sigs.push(rsig);

                    let lock_modes: &[bool] = if has_road_target { &[true, false] } else { &[true] };
                    for &lock_exact in lock_modes {
                        if Instant::now() >= gen_deadline {
                            break;
                        }
                        ws_ep.preserve_route_endpoints = true;
                        ws_ep.lock_exact_endpoints = lock_exact;
                        decode_and_score(prob, &cand_st, &mut ws_ep, &mut pl_ep, &mut mt_ep);

                        let mut eval_plans: Vec<FlatPlan> = Vec::with_capacity(2);
                        let mut need_rescue = false;
                        let mut low_fuel_patrol = [false; MAX_AGENTS];
                        if mt_ep.valid {
                            let tr0 = crate::polish::simulate_prob_trace(prob, &pl_ep);
                            if tr0.valid {
                                for pi in 0..np {
                                    let aid = prob.patrol_ids[pi];
                                    let need_f = (assigned_req_f[pi] + fuel_slack).min(prob.fuel_limit);
                                    if tr0.end_fuels[aid] < need_f {
                                        low_fuel_patrol[aid] = true;
                                        need_rescue = true;
                                    }
                                }
                            }
                            eval_plans.push(pl_ep.clone());
                        }
                        for pi in 0..np {
                            let aid = prob.patrol_ids[pi];
                            if mt_ep.reached_len[aid] < cand_st.len[aid] {
                                need_rescue = true;
                            }
                        }

                        if need_rescue && prob.num_tankers > 0 && Instant::now() < gen_deadline {
                            let mut rf_st = cand_st.clone();
                            let mut changed_rf = false;
                            for pi in 0..np {
                                let aid = prob.patrol_ids[pi];
                                let len = rf_st.len[aid];
                                if mt_ep.reached_len[aid] < len {
                                    let r0 = if mt_ep.reached_len[aid] > 0 {
                                        mt_ep.reached_len[aid] as i16
                                    } else if prob.agent_fuel[aid] * 2 >= prob.fuel_limit && len >= 2 {
                                        (len / 2).max(1) as i16
                                    } else {
                                        0i16
                                    };
                                    rf_st.mid_refuel[aid] = [-1, -1];
                                    rf_st.mid_refuel[aid][0] = r0;
                                    if len >= 3 && r0 < (len as i16) - 1 {
                                        rf_st.mid_refuel[aid][1] = len as i16;
                                    }
                                    normalize_refuels(&mut rf_st, aid);
                                    changed_rf = true;
                                } else if low_fuel_patrol[aid] && len >= 1 {
                                    rf_st.mid_refuel[aid] = [-1, -1];
                                    rf_st.mid_refuel[aid][0] = if len >= 3 {
                                        (len / 2).max(1) as i16
                                    } else {
                                        len as i16
                                    };
                                    normalize_refuels(&mut rf_st, aid);
                                    changed_rf = true;
                                }
                            }
                            if changed_rf {
                                decode_and_score(prob, &rf_st, &mut ws_ep, &mut pl_ep, &mut mt_ep);
                                if mt_ep.valid {
                                    eval_plans.push(pl_ep.clone());
                                }
                            }
                        }

                        for base_pl in eval_plans {
                            if Instant::now() >= gen_deadline {
                                break;
                            }
                            let tr = crate::polish::simulate_prob_trace(prob, &base_pl);
                            if tr.valid && eligible(&tr) {
                                let orig_idx = base_cand_offset + new_cands.len();
                                if let Some(floors) = repack_pool_floors_if_admissible(
                                    prob,
                                    &tr,
                                    incumbent.daily_chains,
                                    &assigned_spots[..np],
                                    &assigned_req_f[..np],
                                    fuel_slack,
                                    extra_fuel_pad,
                                ) {
                                    repack_pool.push((orig_idx, base_pl.clone(), tr.clone(), floors));
                                }
                                let sc = crate::polish::canonical_plan_score(prob, &tr);
                                new_cands.push((sc, base_pl.clone(), tr));
                            }
                            if prob.num_tankers > 0 && Instant::now() < gen_deadline {
                                let sweep_dl = Some(gen_deadline);
                                for sw in crate::polish::upgrade_tanker_sweep_and_chase_until(
                                    prob,
                                    &base_pl,
                                    sweep_dl,
                                ) {
                                    if Instant::now() >= gen_deadline {
                                        break;
                                    }
                                    let tr_sw = crate::polish::simulate_prob_trace(prob, &sw);
                                    if tr_sw.valid && eligible(&tr_sw) {
                                        let orig_idx = base_cand_offset + new_cands.len();
                                        if let Some(floors) = repack_pool_floors_if_admissible(
                                            prob,
                                            &tr_sw,
                                            incumbent.daily_chains,
                                            &assigned_spots[..np],
                                            &assigned_req_f[..np],
                                            fuel_slack,
                                            extra_fuel_pad,
                                        ) {
                                            repack_pool.push((
                                                orig_idx,
                                                sw.clone(),
                                                tr_sw.clone(),
                                                floors,
                                            ));
                                        }
                                        let sc_sw = crate::polish::canonical_plan_score(prob, &tr_sw);
                                        new_cands.push((sc_sw, sw, tr_sw));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if !repack_pool.is_empty() && Instant::now() < deadline {
            let mut by_sig: Vec<(([i32; MAX_AGENTS], usize), (i32, i32, i32, i32), i64, usize)> =
                Vec::new();
            for (idx, (_, _, tr, _)) in repack_pool.iter().enumerate() {
                if Instant::now() >= deadline {
                    break;
                }
                if tr.udons + 2 >= incumbent.udons {
                    continue;
                }
                let Some(ev) = eval_trace_robust_oracle(
                    self.cfg,
                    self.agent_types,
                    tr,
                    ora_busy,
                    ora_worse,
                    next_ds,
                    step_slack,
                    fuel_slack,
                    Some(deadline),
                ) else {
                    break;
                };
                let sig = sorted_patrol_cells_sig(self.cfg, self.agent_types, tr);
                let sc = crate::polish::canonical_plan_score(prob, tr);
                if let Some(entry) = by_sig.iter_mut().find(|e| e.0 == sig) {
                    if (ev, sc) > (entry.1, entry.2) {
                        *entry = (sig, ev, sc, idx);
                    }
                } else {
                    by_sig.push((sig, ev, sc, idx));
                }
            }
            by_sig.sort_by(|a, b| (b.1, b.2).cmp(&(a.1, a.2)));
            let picked_pool_indices: Vec<usize> =
                by_sig.into_iter().take(6).map(|(_, _, _, idx)| idx).collect();
            let to_repack: Vec<(FlatPlan, [i32; MAX_AGENTS])> = picked_pool_indices
                .iter()
                .map(|&idx| (repack_pool[idx].1.clone(), repack_pool[idx].3))
                .collect();
            if !to_repack.is_empty() && Instant::now() < deadline {
                // Workers return already-verified traces completed before the cutoff; retain all of them.
                for (item_idx, repacked, tr_r, sc_r) in
                    crate::polish::repack_locked_eod_target_candidates(
                        prob,
                        &to_repack,
                        deadline,
                        self.seed ^ 0x5245_4F44_5544_4F4E,
                        self.threads,
                        rival_stays,
                    )
                {
                    if tr_r.valid && eligible(&tr_r) {
                        let rp_cand_idx = base_cand_offset + new_cands.len();
                        if let Some(&pool_idx) = picked_pool_indices.get(item_idx) {
                            let (orig_cand_idx, _, ref orig_tr, _) = repack_pool[pool_idx];
                            if !repack_strictly_dominates_for_tomorrow(prob, orig_tr, &tr_r) {
                                repack_parents.push((rp_cand_idx, orig_cand_idx));
                            }
                        }
                        new_cands.push((sc_r, repacked, tr_r));
                    }
                }
            }
        }
        candidates.extend(new_cands);
        repack_parents
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn generate_lookahead_candidates_ext(
        &self,
        prob: &SolverProblem,
        incumbent_plan: &FlatPlan,
        incumbent: &crate::sim::SimTraceResult,
        candidates: &mut Vec<(i64, FlatPlan, crate::sim::SimTraceResult)>,
        deadline: Instant,
        cold_restart: bool,
        eligible: impl Fn(&crate::sim::SimTraceResult) -> bool,
    ) {
        let mut record = |plan: FlatPlan| {
            if Instant::now() < deadline {
                let trace = crate::polish::simulate_prob_trace(prob, &plan);
                if trace.valid && eligible(&trace) {
                    let score = crate::polish::canonical_plan_score(prob, &trace);
                    candidates.push((score, plan, trace));
                }
            }
        };
        self.lookahead_terminal_variants(prob, incumbent_plan, incumbent, deadline, &mut record);
        if deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(8) {
            // Branch from the incumbent's visit order with a separate set of island seeds.
            let initial = route_state_from_trace(prob, incumbent);
            let total_ms = deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0 - 5.0;
            if total_ms >= 1.0 {
                let first_ms = if cold_restart && total_ms >= 40.0 { total_ms * 0.5 } else { total_ms };
                let (plan, _, _, _, islands, _) = solve_day_core_ext(
                    prob, None, None, Some(&initial), 1.2, first_ms,
                    self.seed ^ 0xD2A6_9C3B_0E17_51C5, self.threads, None,
                );
                record(plan);
                for island in islands.harvested {
                    record(island.plan);
                }
                if cold_restart {
                    let rem_ms = deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0 - 5.0;
                    if rem_ms >= 10.0 {
                        let (plan2, _, _, _, islands2, _) = solve_day_core_ext(
                            prob, None, None, None, 1.2, rem_ms,
                            self.seed ^ 0x9E37_79B9_7F4A_7C15, self.threads, None,
                        );
                        record(plan2);
                        for island in islands2.harvested {
                            record(island.plan);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn lookahead_terminal_variants(
        &self,
        prob: &SolverProblem,
        plan: &FlatPlan,
        trace: &crate::sim::SimTraceResult,
        deadline: Instant,
        mut record: impl FnMut(FlatPlan),
    ) {
        let enough_time =
            || deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(8);
        if enough_time() {
            crate::polish::two_day_tanker_parking_variants(prob, plan, trace)
                .into_iter().for_each(&mut record);
        }
        if enough_time() {
            let mut missing = BitMask256::default();
            for s in 0..prob.num_spots {
                let chain = prob.spot_chain[s];
                if self.cfg.spot_stock[s] > 0 && !trace.daily_chain_mask.get(chain) {
                    missing.set(chain);
                }
            }
            crate::polish::solo_terminal_variants_until(prob, plan, trace, &missing, Some(deadline))
                .into_iter().for_each(record);
        }
    }
}

pub(super) fn two_day_chain_counts(
    match_chains: &BitMask256,
    trace: &crate::sim::SimTraceResult,
) -> (i32, i32) {
    (trace.daily_chain_mask.popcount_andnot(match_chains), trace.daily_chains)
}

pub(super) fn split_rollout_threads(threads: usize, jobs: usize, job: usize) -> usize {
    (threads / jobs + usize::from(job < threads % jobs)).max(1)
}

pub(super) fn two_day_end_seen<'a>(
    num_agents: usize,
    trace: &crate::sim::SimTraceResult,
    states: impl IntoIterator<Item = &'a crate::sim::SimTraceResult>,
) -> bool {
    states.into_iter().any(|other| {
        trace.end_cells[..num_agents] == other.end_cells[..num_agents]
            && trace.end_fuels[..num_agents] == other.end_fuels[..num_agents]
    })
}

pub(super) fn two_day_shortlist(
    width: i32,
    num_agents: usize,
    match_chains: &BitMask256,
    incumbent: &crate::sim::SimTraceResult,
    candidates: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    limit: usize,
) -> Vec<Option<usize>> {
    let target = two_day_chain_counts(match_chains, incumbent);
    lookahead_shortlist(width, num_agents, incumbent, candidates, limit, false, |score, tr| {
        (two_day_chain_counts(match_chains, tr) == target).then_some(score)
    })
}

pub(super) fn lookahead_shortlist(
    width: i32,
    num_agents: usize,
    incumbent: &crate::sim::SimTraceResult,
    candidates: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    limit: usize,
    include_history: bool,
    eligible_score: impl Fn(i64, &crate::sim::SimTraceResult) -> Option<i64>,
) -> Vec<Option<usize>> {
    let eligible: Vec<_> = candidates.iter().enumerate()
        .filter(|(_, (_, _, tr))| tr.valid)
        .filter_map(|(idx, (score, _, tr))| eligible_score(*score, tr).map(|score| (idx, score, tr)))
        .collect();
    let mut selected = vec![None];
    let mut states = vec![incumbent];
    while selected.len() < limit {
        let next = eligible.iter().filter_map(|&(idx, score, tr)| {
            // Zero distance means the continuation state matches an existing candidate.
            let separation = states.iter().map(|other| {
                let spatial_gap = (0..num_agents).map(|aid| {
                    4 * i64::from(hex_cell_dist(width, tr.end_cells[aid], other.end_cells[aid]))
                        + (i64::from(tr.end_fuels[aid]) - i64::from(other.end_fuels[aid])).abs()
                }).sum::<i64>();
                if spatial_gap == 0 && include_history
                    && (tr.daily_chain_mask != other.daily_chain_mask || tr.stays != other.stays)
                {
                    1
                } else {
                    spatial_gap
                }
            }).min().unwrap_or(0);
            (separation > 0).then_some((separation, score, std::cmp::Reverse(idx)))
        }).max();
        let Some((_, _, std::cmp::Reverse(idx))) = next else { break };
        selected.push(Some(idx));
        states.push(&candidates[idx].2);
    }
    selected
}

pub(super) fn log_two_day_full(day: i32, today: &[i32], tomorrow: &[i32], chosen: usize, elapsed: Duration, details: &str) {
    let incumbent_tomorrow = tomorrow.first().copied().unwrap_or(-1);
    eprintln!(
        "[two-day-full] day={day} cands={} today={today:?} tomorrow={tomorrow:?} chosen={chosen} ms={:.1} incumbent_tomorrow={incumbent_tomorrow}{details}",
        today.len(), elapsed.as_secs_f64() * 1_000.0,
    );
}
