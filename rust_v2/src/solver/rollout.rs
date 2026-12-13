use super::*;

/// Diagnostic sink for HEXUDON_NEXT_DAY_PROBE. Filled by the day solve and
/// drained by the arena after the solve.
pub(crate) static NEXT_DAY_PROBE_ALTS: Mutex<Vec<(FlatPlan, crate::sim::SimTraceResult)>> =
    Mutex::new(Vec::new());

/// Whether the crowd rollout runs, even without reserved time.
#[inline]
pub(crate) fn crowd_rollout_runs(
    use_solo_lookahead: bool,
    is_last_day: bool,
    players: i32,
    disabled: bool,
) -> bool {
    !disabled && !use_solo_lookahead && !is_last_day && players > 1
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_crowd_fast_rollout_stage(
    cfg: &crate::wire::MatchConfig,
    prob: &SolverProblem,
    repr: Option<&crate::repr::DayRepresentation>,
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    current_day_1idx: i32,
    valid_cands: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    deadline: Instant,
    search_deadline: Instant,
    threads: usize,
    trace_phases: bool,
    best_score: &mut i64,
    best_plan: &mut FlatPlan,
    best_trace: &mut crate::sim::SimTraceResult,
) {
    let t_cr = Instant::now();
    let picked_idx = select_crowd_fast_rollout(
        cfg,
        prob,
        repr,
        spot_stocks,
        agent_types,
        current_day_1idx,
        valid_cands,
        search_deadline,
        threads,
    );
    let cr_us = t_cr.elapsed().as_micros() as u64;
    let overrun_ms = Instant::now()
        .saturating_duration_since(deadline)
        .as_secs_f64()
        * 1000.0;
    if let Some(idx) = picked_idx {
        let (sc_p, ref pl_p, ref tr_p) = valid_cands[idx];
        let best_new = best_trace
            .daily_chain_mask
            .popcount_andnot(match_collected_chains);
        let cand_new = tr_p
            .daily_chain_mask
            .popcount_andnot(match_collected_chains);
        if tr_p.valid
            && rollout_accepts_pick(
                cand_new,
                tr_p.daily_chains,
                best_new,
                best_trace.daily_chains,
            )
            && rollout_within_score_margin(sc_p, *best_score)
        {
            *best_score = sc_p;
            *best_plan = pl_p.clone();
            *best_trace = tr_p.clone();
        }
    }
    if trace_phases {
        record_and_log_crowd_rollout_stats(
            current_day_1idx,
            valid_cands.len(),
            picked_idx,
            cr_us,
            overrun_ms,
        );
    }
}

pub(crate) fn classify_two_day_crowd_traffic(
    cfg: &crate::wire::MatchConfig,
    day_d_minus_1_total: &[f64],
    day_d_own: &[i32],
    day_d_opp_est: &[f64],
) -> Vec<i32> {
    let teams = (cfg.players.max(1)) as f64;
    let mut out = vec![0i32; cfg.num_cells];
    for (c, status) in out.iter_mut().enumerate() {
        if cfg.is_road.get(c).copied().unwrap_or(0) != 0 {
            let d_prev = day_d_minus_1_total.get(c).copied().unwrap_or(0.0).max(0.0);
            let d_own = day_d_own.get(c).copied().unwrap_or(0).max(0) as f64;
            let d_opp = day_d_opp_est.get(c).copied().unwrap_or(0.0).max(0.0);
            let avg = (d_prev + d_own + d_opp) / teams;
            *status = if avg < cfg.busy {
                0
            } else if avg < cfg.jammed {
                1
            } else {
                2
            };
        }
    }
    out
}

pub(super) fn crowd_rollout_traffic_inputs(
    cfg: &crate::wire::MatchConfig,
    repr: Option<&crate::repr::DayRepresentation>,
    prev_road_stays: &[i32],
    current_day_1idx: i32,
) -> (Vec<f64>, Vec<f64>) {
    let rival_stays = repr.map_or(&[][..], |r| &r.crowd.expected_rival_stays[..]);
    crowd_rollout_traffic_from_stays(cfg, rival_stays, prev_road_stays, current_day_1idx)
}

pub(super) fn crowd_rollout_traffic_from_stays(
    cfg: &crate::wire::MatchConfig,
    rival_stays: &[f32],
    prev_road_stays: &[i32],
    current_day_1idx: i32,
) -> (Vec<f64>, Vec<f64>) {
    let mut day_d_minus_1_total = vec![0.0; cfg.num_cells];
    let mut day_d_opp_est = vec![0.0; cfg.num_cells];
    for c in 0..cfg.num_cells {
        if cfg.is_road.get(c).copied().unwrap_or(0) == 0 {
            continue;
        }
        let opp_est = rival_stays.get(c).copied().unwrap_or(0.0).max(0.0) as f64;
        day_d_opp_est[c] = opp_est;
        if current_day_1idx >= 2 {
            let own_prev = prev_road_stays.get(c).copied().unwrap_or(0).max(0) as f64;
            day_d_minus_1_total[c] = own_prev + opp_est;
        }
    }
    (day_d_minus_1_total, day_d_opp_est)
}

pub(crate) fn lookahead_pick_admissible(
    day: i32,
    total_days: i32,
    incumbent: (i32, i32),
    candidate: (i32, i32),
) -> bool {
    if (1..total_days).contains(&day) {
        candidate.1 >= incumbent.1 - 1
    } else {
        rollout_candidate_admissible(incumbent.0, incumbent.1, candidate.0, candidate.1, true)
    }
}

/// A rollout candidate preserves the number of new match chains. With
/// relaxation enabled it may give up one daily chain for a better next day.
#[inline]
pub(crate) fn rollout_candidate_admissible(
    best_new_chains: i32,
    best_daily_chains: i32,
    cand_new_chains: i32,
    cand_daily_chains: i32,
    relax: bool,
) -> bool {
    if cand_new_chains != best_new_chains {
        return false;
    }
    if relax {
        cand_daily_chains >= best_daily_chains - 1
    } else {
        cand_daily_chains == best_daily_chains
    }
}

/// The wrapper also accepts picks that pass the original chain comparison.
#[inline]
pub(crate) fn rollout_accepts_pick(
    pick_new: i32,
    pick_daily: i32,
    best_new: i32,
    best_daily: i32,
) -> bool {
    (pick_new, pick_daily) >= (best_new, best_daily)
}

#[inline]
pub(super) fn rollout_within_score_margin(pick_score: i64, best_score: i64) -> bool {
    pick_score >= best_score.saturating_sub(35_000_000)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn select_crowd_fast_rollout(
    cfg: &crate::wire::MatchConfig,
    prob: &SolverProblem,
    repr: Option<&crate::repr::DayRepresentation>,
    spot_stocks: &[i32],
    agent_types: &[i32],
    current_day_1idx: i32,
    cands: &[(i64, FlatPlan, crate::sim::SimTraceResult)],
    deadline: Instant,
    threads: usize,
) -> Option<usize> {
    let _ = threads;
    if Instant::now() >= deadline || prob.is_last_day || cands.is_empty() {
        return None;
    }
    let next_day_1idx = current_day_1idx + 1;
    if next_day_1idx < 1
        || (next_day_1idx as usize) > cfg.day_steps.len()
        || cfg.num_agents == 0
    {
        return None;
    }
    let next_ds = cfg.day_steps[next_day_1idx as usize - 1];
    let na = cfg.num_agents.min(MAX_AGENTS).min(agent_types.len());
    if next_ds <= 0 || na == 0 {
        return None;
    }

    let best_idx = cands
        .iter()
        .enumerate()
        .filter(|(_, (_, _, tr))| tr.valid)
        .max_by_key(|&(idx, &(sc, _, _))| (sc, std::cmp::Reverse(idx)))
        .map(|(idx, _)| idx)?;
    let (best_sc, _, ref best_tr) = cands[best_idx];
    let mut covered_after_today = prob.match_chain_mask;
    covered_after_today.bitor_assign(&best_tr.daily_chain_mask);
    if prob.grid.n < 400
        && current_day_1idx >= 2
        && prob.num_chains > 0
        && covered_after_today.popcount() as usize >= prob.num_chains
    {
        return None;
    }
    let best_new_chains = best_tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
    let best_daily_chains = best_tr.daily_chains;

    let mut top_tier: Vec<(usize, i64)> = cands
        .iter()
        .enumerate()
        .filter_map(|(idx, (sc, _, tr))| {
            if !tr.valid {
                return None;
            }
            let cand_new_chains = tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
            (rollout_candidate_admissible(
                best_new_chains,
                best_daily_chains,
                cand_new_chains,
                tr.daily_chains,
                false,
            ) && rollout_within_score_margin(*sc, best_sc))
            .then_some((idx, *sc))
        })
        .collect();
    if top_tier.len() < 2 {
        return None;
    }
    top_tier.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut selected: Vec<usize> = Vec::with_capacity(2);
    let mut seen_states: Vec<([i32; MAX_AGENTS], [i32; MAX_AGENTS])> = Vec::with_capacity(2);
    for &(idx, _) in &top_tier {
        let tr = &cands[idx].2;
        let mut ec = [0i32; MAX_AGENTS];
        let mut ef_q = [0i32; MAX_AGENTS];
        for a in 0..na {
            ec[a] = tr.end_cells[a];
            ef_q[a] = tr.end_fuels[a] >> 2;
        }
        if !seen_states.contains(&(ec, ef_q)) {
            seen_states.push((ec, ef_q));
            selected.push(idx);
            if selected.len() >= 2 {
                break;
            }
        }
    }
    debug_assert_eq!(selected.first().copied(), Some(best_idx));
    if selected.len() < 2 {
        return None;
    }

    let (day_d_minus_1_total, day_d_opp_est) =
        crowd_rollout_traffic_inputs(cfg, repr, &prob.prev_road_stays, current_day_1idx);
    let next_stocks = if spot_stocks.len() >= cfg.num_spots {
        &spot_stocks[..cfg.num_spots]
    } else {
        &cfg.spot_stock[..cfg.num_spots]
    };

    let mut best_pick: Option<((i64, i64, std::cmp::Reverse<usize>), usize)> = None;
    for &orig_idx in &selected {
        if Instant::now() >= deadline {
            return None;
        }
        let (today_score, _, ref tr) = cands[orig_idx];
        let next_traffic = classify_two_day_crowd_traffic(
            cfg,
            &day_d_minus_1_total,
            &tr.stays,
            &day_d_opp_est,
        );
        let mut next_chains = prob.match_chain_mask;
        next_chains.bitor_assign(&tr.daily_chain_mask);
        let preview = crate::seeder::seed_day_fast(
            cfg,
            &next_traffic,
            next_stocks,
            &next_chains,
            &agent_types[..na],
            &tr.end_cells[..na],
            &tr.end_fuels[..na],
            next_day_1idx,
            crate::seeder::TacticalStyle::Blitz,
        );
        if Instant::now() >= deadline {
            return None;
        }
        let next_grid = Box::new(GridInfo::new(
            cfg.width,
            cfg.height,
            &cfg.terrain,
            &next_traffic,
        ));
        let next_tr = crate::sim::simulate_day_trace(
            &next_grid,
            next_ds,
            cfg.fuel_limit,
            cfg.num_spots,
            na,
            &cfg.cell_spot,
            &cfg.spot_chain,
            next_stocks,
            &agent_types[..na],
            &tr.end_cells[..na],
            &tr.end_fuels[..na],
            None,
            &preview.plan,
            true,
        );
        if !next_tr.valid || Instant::now() >= deadline {
            return None;
        }
        let next_score = crate::polish::score_config_plan(
            cfg,
            Some(&tr.stays),
            &next_chains,
            &agent_types[..na],
            next_day_1idx,
            &next_tr,
        );
        let combined = today_score.saturating_add((next_score as f64 * 0.85) as i64);
        if experiment_enabled("HEXUDON_PHASE_TRACE") {
            eprintln!(
                "[rollout-pred] day={} idx={} today_new={} today_daily={} today_score={} next_daily={} next_new={} next_score={} combined={}",
                current_day_1idx,
                orig_idx,
                tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask),
                tr.daily_chains,
                today_score,
                next_tr.daily_chains,
                next_tr.daily_chain_mask.popcount_andnot(&next_chains),
                next_score,
                combined,
            );
        }
        let rank_key = (combined, today_score, std::cmp::Reverse(orig_idx));
        if best_pick.as_ref().is_none_or(|(old_k, _)| rank_key > *old_k) {
            best_pick = Some((rank_key, orig_idx));
        }
    }

    if experiment_enabled("HEXUDON_PHASE_TRACE") {
        eprintln!(
            "[rollout-pick] day={} idx={} best_idx={}",
            current_day_1idx,
            best_pick
                .as_ref()
                .map_or("none".to_string(), |(_, i)| i.to_string()),
            best_idx,
        );
    }
    best_pick.map(|(_, idx)| idx)
}

pub(super) fn record_and_log_crowd_rollout_stats(
    day_1idx: i32,
    pool_len: usize,
    picked_idx: Option<usize>,
    dur_us: u64,
    overrun_ms: f64,
) {
    static CROWD_ROLLOUT_SAMPLES: Mutex<Vec<(u64, bool)>> = Mutex::new(Vec::new());
    if let Ok(mut guard) = CROWD_ROLLOUT_SAMPLES.lock() {
        guard.push((dur_us, picked_idx.is_some()));
        let calls = guard.len();
        let completed = guard.iter().filter(|&&(_, ok)| ok).count();
        let mut durs: Vec<u64> = guard.iter().map(|&(u, _)| u).collect();
        durs.sort_unstable();
        let p95_idx = ((calls * 95).saturating_sub(1)) / 100;
        let p99_idx = ((calls * 99).saturating_sub(1)) / 100;
        let p95_ms = durs.get(p95_idx).copied().unwrap_or(dur_us) as f64 / 1000.0;
        let p99_ms = durs.get(p99_idx).copied().unwrap_or(dur_us) as f64 / 1000.0;
        eprintln!(
            "[crowd-rollout] day={day_1idx} pool={pool_len} picked={picked_idx:?} calls={calls} completed={completed} dur_ms={:.3} p95_ms={:.3} p99_ms={:.3} overrun_ms={:.3}",
            dur_us as f64 / 1000.0,
            p95_ms,
            p99_ms,
            overrun_ms
        );
    }
}
