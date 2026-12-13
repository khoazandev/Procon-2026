use super::*;

pub(super) fn build_endgame_archetypes(
    cfg: &crate::wire::MatchConfig,
    prob: &SolverProblem,
    repr: &crate::repr::DayRepresentation,
) -> Vec<crate::cluster::EndgameArchetype> {
    let mut spot_order: Vec<(i64, u16)> = Vec::with_capacity(prob.num_spots);
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] > 0 {
            let sc = prob.spot_cell[s];
            if sc >= 0 && (sc as usize) < prob.grid.n && prob.grid.is_pond[sc as usize] == 0 {
                spot_order.push((repr.potential.spot_bridge_potential[s], sc as u16));
            }
        }
    }
    spot_order.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut out: Vec<crate::cluster::EndgameArchetype> = Vec::with_capacity(16);
    let mut seen_cells: Vec<u16> = Vec::with_capacity(16);
    let half_fuel = (cfg.fuel_limit / 2) as i16;
    let full_fuel = cfg.fuel_limit as i16;

    for &(_, cell_u16) in &spot_order {
        if out.len() >= 10 {
            break;
        }
        if !seen_cells.contains(&cell_u16) {
            seen_cells.push(cell_u16);
            out.push(crate::cluster::EndgameArchetype {
                archetype_id: out.len() as u16,
                end_cell: cell_u16,
                end_fuel: half_fuel,
            });
        }
    }

    for &rc in &repr.potential.bridge_relays[..repr.potential.bridge_relay_cnt] {
        if out.len() >= 16 {
            break;
        }
        if rc >= 0 && (rc as usize) < prob.grid.n && cfg.terrain[rc as usize] == 0 {
            let cu = rc as u16;
            if !seen_cells.contains(&cu) {
                seen_cells.push(cu);
                out.push(crate::cluster::EndgameArchetype {
                    archetype_id: out.len() as u16,
                    end_cell: cu,
                    end_fuel: full_fuel,
                });
            }
        }
    }

    for &rc in &prob.relay_cells[..prob.relay_cnt] {
        if out.len() >= 16 {
            break;
        }
        if rc >= 0 && (rc as usize) < prob.grid.n && cfg.terrain[rc as usize] == 0 {
            let cu = rc as u16;
            if !seen_cells.contains(&cu) {
                seen_cells.push(cu);
                out.push(crate::cluster::EndgameArchetype {
                    archetype_id: out.len() as u16,
                    end_cell: cu,
                    end_fuel: full_fuel,
                });
            }
        }
    }

    for &(_, cell_u16) in &spot_order {
        if out.len() >= 16 {
            break;
        }
        if !seen_cells.contains(&cell_u16) {
            seen_cells.push(cell_u16);
            out.push(crate::cluster::EndgameArchetype {
                archetype_id: out.len() as u16,
                end_cell: cell_u16,
                end_fuel: half_fuel,
            });
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
pub fn solve_day_full(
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
) -> DaySolveSummary {
    solve_day_matheuristic(
        cfg,
        road_state,
        prev_road_stays,
        spot_stocks,
        match_collected_chains,
        agent_types,
        agent_cells,
        agent_fuels,
        current_day_1idx,
        time_budget_ms,
        seed,
        num_threads,
        MatheuristicOptions::default(),
    )
}

/// Compute `(post_cap_ms, stitch_cap_ms, beam_cap_ms, max_beam_width)` scaled proportionally
/// with `day_budget / 5s` (bounded) when `time_scale`, preserving exact legacy caps off.
#[inline]
pub(super) fn time_scale_phase_caps(
    day_budget_ms: f64,
    is_last_day: bool,
    deep_udon_timeuse: bool,
    time_scale: bool,
) -> (f64, f64, f64, usize) {
    if !time_scale {
        let post_cap = if deep_udon_timeuse {
            if is_last_day { 9_000.0 } else { 5_500.0 }
        } else {
            800.0
        };
        return (post_cap, 500.0, 1_800.0, 192);
    }
    let scale = crate::polish::time_scale_factor(day_budget_ms, true);
    let post_base = if deep_udon_timeuse {
        if is_last_day { 9_000.0 } else { 5_500.0 }
    } else if is_last_day {
        2_000.0
    } else {
        1_200.0
    };
    let post_max = if is_last_day { 24_000.0 } else { 14_000.0 };
    let post_cap = (post_base * scale).min(post_max);
    let stitch_cap = (500.0 * scale).clamp(500.0, 4_000.0);
    let beam_cap = (1_800.0 * scale).clamp(1_800.0, 6_000.0);
    let max_bw = ((192.0 * scale).round() as usize).clamp(192, 1_024);
    (post_cap, stitch_cap, beam_cap, max_bw)
}

/// Reserve a proportional tail for incumbent-starting udon-only LNS+SA when `time_scale`.
/// When `has_next_day_select`, never consumes more than 1/3 of `next_day_reserve` so lookahead
/// retains at least 2/3 of its rollout budget.
#[inline]
pub(super) fn time_scale_udon_tail_reserve(
    day_budget: Duration,
    has_next_day_select: bool,
    next_day_reserve: Duration,
    is_last_day: bool,
    time_scale: bool,
) -> Duration {
    if !time_scale || day_budget < Duration::from_millis(1_500) {
        return Duration::ZERO;
    }
    if has_next_day_select {
        let raw = day_budget
            .mul_f64(0.14)
            .clamp(Duration::from_millis(200), Duration::from_millis(6_000));
        raw.min(next_day_reserve / 3)
    } else if is_last_day {
        day_budget
            .mul_f64(0.22)
            .clamp(Duration::from_millis(220), Duration::from_millis(10_000))
    } else {
        day_budget
            .mul_f64(0.16)
            .clamp(Duration::from_millis(200), Duration::from_millis(7_000))
    }
}

#[inline]
pub(super) fn post_lookahead_udon_tail_reserve(
    day_budget: Duration,
    use_two_day_full: bool,
    deep_udon_timeuse: bool,
    robust_eod_udon: bool,
    is_last_day: bool,
) -> Duration {
    if !robust_eod_udon
        || !deep_udon_timeuse
        || !use_two_day_full
        || is_last_day
        || day_budget < Duration::from_secs(2)
    {
        return Duration::ZERO;
    }
    day_budget
        .mul_f64(0.06)
        .clamp(Duration::from_millis(80), Duration::from_millis(600))
}

#[inline]
pub(super) fn solo_budget_reserves(
    time_budget_ms: f64,
    next_day_steps: i32,
    use_solo_lookahead: bool,
    ultra_tight_solo_vrp: bool,
) -> (f64, f64, f64) {
    let lookahead_ms = if use_solo_lookahead {
        if next_day_steps <= 70 {
            (time_budget_ms * 0.165).clamp(90.0, 340.0)
        } else {
            (time_budget_ms * 0.115).clamp(60.0, 260.0)
        }
    } else {
        0.0
    };
    let repair_ms = if time_budget_ms >= 170.0 {
        if ultra_tight_solo_vrp {
            if use_solo_lookahead {
                (time_budget_ms * 0.16).clamp(16.0, 280.0)
            } else {
                (time_budget_ms * 0.21).clamp(16.0, 380.0)
            }
        } else {
            (time_budget_ms * 0.13).clamp(12.0, 120.0)
        }
    } else {
        0.0
    };
    (lookahead_ms, repair_ms, 560.0)
}

#[inline]
pub(super) fn solo_hk_probe_budget_ms(rem_u: f64, next_day_steps: i32) -> f64 {
    if next_day_steps <= 76 {
        (rem_u * 0.25).clamp(7.5, 15.0)
    } else {
        (rem_u * 0.18).clamp(4.0, 7.0)
    }
}

pub(super) fn time_trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| experiment_enabled("HEXUDON_TIME_TRACE"))
}

#[inline]
#[allow(clippy::too_many_arguments)]
pub(super) fn wave1_sa_fraction(
    ultra_tight_solo_vrp: bool,
    tight_solo_bottleneck: bool,
    num_patrols: usize,
    num_chains: usize,
    need_deep_rescue: bool,
    time_scale: bool,
    sa_budget_ms: f64,
) -> f64 {
    if ultra_tight_solo_vrp {
        0.42
    } else if tight_solo_bottleneck && num_patrols >= 3 && num_chains >= 24 {
        0.54
    } else if tight_solo_bottleneck && num_patrols >= 3 {
        0.68
    } else if need_deep_rescue {
        0.74
    } else if time_scale && sa_budget_ms >= 1_500.0 {
        0.65
    } else {
        0.90
    }
}

pub(super) struct PhaseTraceEntry {
    pub(super) name: &'static str,
    pub(super) best_ms: Option<f64>,
    pub(super) rel_ms: f64,
    pub(super) dur_ms: f64,
}

pub(super) struct DayTimeTrace {
    pub(super) enabled: bool,
    pub(super) day: i32,
    pub(super) t_start: Instant,
    pub(super) w1_best_restart: usize,
    pub(super) w1_restarts: usize,
    pub(super) best_score: i64,
    pub(super) best_ms: f64,
    pub(super) best_phase: &'static str,
    pub(super) phases: Vec<PhaseTraceEntry>,
}

impl DayTimeTrace {
    pub(super) fn new(day: i32, t_start: Instant, enabled: bool) -> Self {
        Self {
            enabled,
            day,
            t_start,
            w1_best_restart: 0,
            w1_restarts: 1,
            best_score: i64::MIN,
            best_ms: 0.0,
            best_phase: "init",
            phases: Vec::new(),
        }
    }

    pub(super) fn ms_since_start(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.t_start).as_secs_f64() * 1_000.0
    }

    pub(super) fn record_phase(
        &mut self,
        name: &'static str,
        phase_start: Instant,
        phase_end: Instant,
        best_at: Option<Instant>,
    ) {
        if !self.enabled {
            return;
        }
        let dur_ms = phase_end
            .saturating_duration_since(phase_start)
            .as_secs_f64()
            * 1_000.0;
        let (best_ms, rel_ms) = match best_at {
            Some(at) => (
                Some(self.ms_since_start(at)),
                at.saturating_duration_since(phase_start).as_secs_f64() * 1_000.0,
            ),
            None => (None, 0.0),
        };
        self.phases.push(PhaseTraceEntry {
            name,
            best_ms,
            rel_ms,
            dur_ms,
        });
    }

    pub(super) fn consider_global(&mut self, phase: &'static str, score: i64, at: Instant) {
        if !self.enabled {
            return;
        }
        let ms = self.ms_since_start(at);
        if score > self.best_score || (score == self.best_score && ms < self.best_ms) {
            self.best_score = score;
            self.best_ms = ms;
            self.best_phase = phase;
        }
    }

    pub(super) fn override_global(&mut self, phase: &'static str, score: i64, at: Instant) {
        if !self.enabled {
            return;
        }
        self.best_score = score;
        self.best_ms = self.ms_since_start(at);
        self.best_phase = phase;
    }

    pub(super) fn format_line(
        &self,
        total_ms: f64,
        daily_chains: i32,
        udons: i32,
        final_score: i64,
    ) -> String {
        let mut parts = Vec::with_capacity(self.phases.len());
        for p in &self.phases {
            if let Some(bms) = p.best_ms {
                parts.push(format!("{}={:.1}({:.1}/{:.1})", p.name, bms, p.rel_ms, p.dur_ms));
            } else {
                parts.push(format!("{}=keep(0.0/{:.1})", p.name, p.dur_ms));
            }
        }
        format!(
            "[time-trace] day={} total_ms={:.1} best_ms={:.1} best_phase={} ch={} u={} sc={} w1_r={}/{} phases=[{}]",
            self.day,
            total_ms,
            self.best_ms,
            self.best_phase,
            daily_chains,
            udons,
            final_score,
            self.w1_best_restart,
            self.w1_restarts,
            parts.join(", "),
        )
    }

    pub(super) fn emit(&self, daily_chains: i32, udons: i32, final_score: i64) {
        if !self.enabled {
            return;
        }
        let total_ms = self.t_start.elapsed().as_secs_f64() * 1_000.0;
        eprintln!("{}", self.format_line(total_ms, daily_chains, udons, final_score));
    }
}
