use super::*;

pub(crate) const ENABLE_SHARED_MIN_EF_CAP: bool = true;

#[inline]
pub(crate) fn compute_fuel_lines_ext(
    is_last_day: bool,
    fuel_limit: i32,
    next_ds: i32,
    future_sum: i32,
    has_tanker: bool,
    lowfuel_lines: bool,
) -> (i32, i32, i32) {
    if is_last_day {
        return (0, 0, 0);
    }
    let stl_floor = if fuel_limit <= 55 { 12 } else { 8 };
    let mut dl = fuel_limit.min(((next_ds * 45) / 100).max(stl_floor));
    let mut stl = dl.min(20.min(((next_ds * 24) / 100).max(stl_floor)));
    let mut sl = fuel_limit.min(((future_sum * 55) / 100).max(dl + 10));
    if lowfuel_lines && has_tanker && fuel_limit < 85 {
        dl = dl.min(((fuel_limit * 55) / 100).max(12));
        stl = stl.min(dl).min(((fuel_limit * 30) / 100).max(8));
        sl = sl.min(((fuel_limit * 75) / 100).max(dl + 6).min(fuel_limit));
    }
    (stl, dl, sl)
}

#[inline]
pub(crate) fn lowfuel_tight_udon_w(canonical: bool, lowfuel_obj: bool) -> i64 {
    if lowfuel_obj {
        if canonical { 72_000i64 } else { 68_000i64 }
    } else if canonical {
        24_000i64
    } else {
        22_000i64
    }
}

#[inline]
pub(crate) fn capped_min_ef_line_with_flags(
    is_last_day: bool,
    fuel_limit: i32,
    danger_line: i32,
    next_day_steps: i32,
    lowfuel_obj: bool,
    has_tanker: bool,
    lowfuel_lines: bool,
) -> i32 {
    if is_last_day {
        return fuel_limit;
    }
    let next_cov = (next_day_steps * 65) / 100;
    if fuel_limit <= 85 {
        if lowfuel_lines && has_tanker && fuel_limit < 85 {
            let fl_cap = (fuel_limit * 60) / 100;
            let dl_pad = if fuel_limit <= 55 { 6 } else { 12 };
            return danger_line
                .saturating_add(dl_pad)
                .max(next_cov)
                .min(fl_cap);
        }
        if !lowfuel_obj {
            return fuel_limit;
        }
        let fl_cap = (fuel_limit * 80) / 100;
        return danger_line
            .saturating_add(16)
            .max(next_cov)
            .min(fl_cap);
    }
    danger_line
        .saturating_add(16)
        .max(next_cov)
        .min(fuel_limit)
}

#[inline]
pub(crate) fn capped_min_ef_line_ext(
    is_last_day: bool,
    fuel_limit: i32,
    danger_line: i32,
    next_day_steps: i32,
    lowfuel_obj: bool,
) -> i32 {
    capped_min_ef_line_with_flags(
        is_last_day,
        fuel_limit,
        danger_line,
        next_day_steps,
        lowfuel_obj,
        false,
        false,
    )
}

#[inline]
pub(crate) fn capped_min_ef_line(
    is_last_day: bool,
    fuel_limit: i32,
    danger_line: i32,
    next_day_steps: i32,
) -> i32 {
    capped_min_ef_line_ext(
        is_last_day,
        fuel_limit,
        danger_line,
        next_day_steps,
        true,
    )
}

#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) fn min_ef_bonus_capped_with_flags(
    is_last_day: bool,
    fuel_limit: i32,
    danger_line: i32,
    next_day_steps: i32,
    min_ef: i32,
    lowfuel_obj: bool,
    has_tanker: bool,
    lowfuel_lines: bool,
) -> i64 {
    let cap_lowfuel = lowfuel_obj || (lowfuel_lines && has_tanker && fuel_limit < 85);
    if !ENABLE_SHARED_MIN_EF_CAP || is_last_day || (fuel_limit <= 85 && !cap_lowfuel) {
        return (min_ef as i64) * 14_000;
    }
    let cap = capped_min_ef_line_with_flags(
        is_last_day,
        fuel_limit,
        danger_line,
        next_day_steps,
        lowfuel_obj,
        has_tanker,
        lowfuel_lines,
    );
    if min_ef <= cap {
        (min_ef as i64) * 14_000
    } else {
        (cap as i64) * 14_000 + ((min_ef - cap) as i64) * 120
    }
}

#[inline]
pub(crate) fn min_ef_bonus_capped_ext(
    is_last_day: bool,
    fuel_limit: i32,
    danger_line: i32,
    next_day_steps: i32,
    min_ef: i32,
    lowfuel_obj: bool,
) -> i64 {
    min_ef_bonus_capped_with_flags(
        is_last_day,
        fuel_limit,
        danger_line,
        next_day_steps,
        min_ef,
        lowfuel_obj,
        false,
        false,
    )
}

#[inline]
pub(crate) fn min_ef_bonus_capped(
    is_last_day: bool,
    fuel_limit: i32,
    danger_line: i32,
    next_day_steps: i32,
    min_ef: i32,
) -> i64 {
    min_ef_bonus_capped_ext(
        is_last_day,
        fuel_limit,
        danger_line,
        next_day_steps,
        min_ef,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn score_canonical_inner(
    trace: &SimTraceResult,
    width: i32,
    num_cells: usize,
    num_spots: usize,
    num_chains: usize,
    base_chain_dist: &[u8],
    is_road: &[u8],
    cell_spot: &[i32],
    spot_cell: &[i32],
    spot_chain: &[i32],
    match_chain_mask: &BitMask256,
    agent_types: &[i32],
    num_agents: usize,
    fuel_limit: i32,
    current_day: i32,
    day_steps: i32,
    is_last_day: bool,
    next_day_steps: i32,
    horizon_min_steps: i32,
    starve_line: i32,
    danger_line: i32,
    safe_line: i32,
    fragile_roads: bool,
    eve_of_bottleneck: bool,
    prev_road_stays: Option<&[i32]>,
    busy_th: f64,
    jam_th: f64,
    players: i32,
    akashi_terminal: Option<&AkashiTerminal>,
    lowfuel_obj: bool,
    lowfuel_lines: bool,
) -> i64 {
    if !trace.valid {
        return i64::MIN / 2;
    }

    let new_all = trace.daily_chain_mask.popcount_andnot(match_chain_mask) as i64;
    let daily_c = trace.daily_chains as i64;
    let udons = trace.udons as i64;

    let na = num_agents.min(MAX_AGENTS).min(agent_types.len());
    let mut num_patrols = 0usize;
    for &at in &agent_types[..na] {
        if at == 0 {
            num_patrols += 1;
        }
    }

    if is_last_day || num_patrols == 0 {
        return canonical_contest_score(new_all, daily_c, udons);
    }

    let tight_horizon = fuel_limit < 85;
    let eff_players = (players.max(1)) as f64;
    let hyper_jam_eve = eve_of_bottleneck && (jam_th * eff_players <= 2.5);
    let hyper_preserve_roads = !is_last_day
        && current_day >= 2
        && (jam_th * eff_players <= 2.5)
        && horizon_min_steps <= 76
        && day_steps >= 74;
    let udon_w = if hyper_jam_eve || hyper_preserve_roads {
        6_000i64
    } else if tight_horizon && !lowfuel_obj {
        lowfuel_tight_udon_w(true, false)
    } else if fragile_roads {
        if horizon_min_steps <= 76 || next_day_steps <= 75 {
            18_000i64
        } else if tight_horizon {
            lowfuel_tight_udon_w(true, true)
        } else {
            88_000i64
        }
    } else if tight_horizon {
        lowfuel_tight_udon_w(true, true)
    } else {
        90_000i64
    };
    let low_f_w = 15_500i64;
    let mid_f_w = if tight_horizon {
        4_200i64
    } else if (hyper_jam_eve || fragile_roads)
        && (horizon_min_steps <= 76 || next_day_steps <= 75)
    {
        3_800i64
    } else {
        1_800i64
    };

    let stl = starve_line as i64;
    let dl = danger_line as i64;
    let sl = safe_line as i64;

    let mut fuel_score = 0i64;
    let mut min_ef = fuel_limit;
    let mut crit_fuel_cnt = 0i64;
    let mut zero_fuel_cnt = 0i64;
    let mut parked_all_chains = BitMask256::default();
    let mut parked_new_chains = BitMask256::default();
    let mut parked_spots_cnt = 0i64;
    let mut road_end_cnt = 0i64;
    let mut p_end_cells = [0i32; MAX_AGENTS];
    let mut p_end_fuels = [0i32; MAX_AGENTS];
    let mut p_idx = 0usize;
    let mut tk_end_cells = [0i32; MAX_AGENTS];
    let mut tk_idx = 0usize;

    for a in 0..na {
        let end_c = trace.end_cells[a];
        let cu = end_c.max(0) as usize;
        if agent_types[a] == 0 {
            let ef = trace.end_fuels[a];
            p_end_cells[p_idx] = end_c;
            p_end_fuels[p_idx] = ef;
            p_idx += 1;
            if ef < min_ef {
                min_ef = ef;
            }
            if ef < 6 {
                crit_fuel_cnt += 1;
            }
            let f = ef as i64;
            if f < stl {
                fuel_score += f * 55_000;
            } else if f < dl {
                fuel_score += stl * 55_000 + (f - stl) * low_f_w;
            } else if f < sl {
                fuel_score += stl * 55_000 + (dl - stl) * low_f_w + (f - dl) * mid_f_w;
            } else {
                fuel_score +=
                    stl * 55_000 + (dl - stl) * low_f_w + (sl - dl) * mid_f_w + (f - sl) * 120;
            }
            if ef <= 1 {
                zero_fuel_cnt += 1;
            }
            if cu < num_cells && cu < is_road.len() && is_road[cu] != 0 {
                road_end_cnt += 1;
            }
            if cu < num_cells && cu < cell_spot.len() {
                let sp = cell_spot[cu];
                if sp >= 0 && (sp as usize) < spot_chain.len() && ef >= 1 {
                    parked_spots_cnt += 1;
                    let ch = spot_chain[sp as usize];
                    parked_all_chains.set(ch);
                    if !match_chain_mask.get(ch) && !trace.daily_chain_mask.get(ch) {
                        parked_new_chains.set(ch);
                    }
                }
            }
        } else {
            tk_end_cells[tk_idx] = end_c;
            tk_idx += 1;
            if cu < num_cells && cu < is_road.len() && is_road[cu] != 0 {
                road_end_cnt += 1;
            }
        }
    }

    let parked_all = parked_all_chains.popcount() as i64;
    let parked_new = parked_new_chains.popcount() as i64;
    let extra_same_chain_spots = (parked_spots_cnt - parked_all).max(0);

    let mut newly_jammed = 0i64;
    let mut newly_busy = 0i64;
    let mut road_stay_sum = 0i64;

    let stay_len = trace.stays.len().min(num_cells).min(is_road.len());
    for cid in 0..stay_len {
        let cnt = trace.stays[cid];
        if cnt > 0 && is_road[cid] != 0 {
            road_stay_sum += cnt as i64;
            let prev_c = if current_day >= 2 {
                prev_road_stays
                    .and_then(|ps| ps.get(cid).copied())
                    .unwrap_or(0)
            } else {
                0
            };
            let flow_base = (prev_c as f64) / eff_players;
            let flow_after = ((prev_c + cnt) as f64) / eff_players;
            let self_flow = (cnt as f64) / eff_players;
            if flow_after >= jam_th && flow_base < jam_th {
                newly_jammed += 1;
            } else if flow_after >= busy_th && flow_base < busy_th {
                newly_busy += 1;
            } else if hyper_jam_eve || hyper_preserve_roads {
                if self_flow >= jam_th {
                    newly_jammed += 1;
                } else if self_flow >= busy_th {
                    newly_busy += 1;
                }
            }
            if (hyper_jam_eve || (fragile_roads && horizon_min_steps <= 76)) && self_flow >= jam_th {
                newly_jammed += 1;
            }
        }
    }

    let (jam_unit_pen, busy_unit_pen, road_stay_unit) = if hyper_jam_eve {
        if day_steps >= 76 {
            (420_000i64, 82_000i64, 1_050i64)
        } else {
            (180_000i64, 28_000i64, 450i64)
        }
    } else if hyper_preserve_roads {
        (260_000i64, 64_000i64, 850i64)
    } else if fragile_roads && (horizon_min_steps <= 76 || next_day_steps <= 75) {
        (78_000i64, 18_000i64, 380i64)
    } else if fragile_roads {
        (44_000i64, 2_200i64, 100i64)
    } else if eve_of_bottleneck && jam_th * eff_players >= 6.5 {
        (36_000i64, 2_200i64, 100i64)
    } else if eve_of_bottleneck {
        (36_000i64, 7_500i64, 220i64)
    } else if next_day_steps < 80 {
        (14_000i64, 2_200i64, 90i64)
    } else {
        (8_000i64, 1_100i64, 90i64)
    };
    let traffic_pen = newly_jammed * jam_unit_pen
        + newly_busy * busy_unit_pen
        + road_stay_sum * road_stay_unit;
    let disp_pen = compute_eod_dispersion_pen(
        base_chain_dist,
        spot_cell,
        spot_chain,
        num_spots,
        width,
        num_cells,
        num_chains,
        current_day,
        danger_line,
        horizon_min_steps,
        next_day_steps,
        match_chain_mask,
        &trace.daily_chain_mask,
        &p_end_cells[..p_idx],
        &p_end_fuels[..p_idx],
    );
    let tk_patrol_pen = compute_tanker_patrol_eod_pen(
        is_last_day,
        width,
        current_day,
        horizon_min_steps,
        danger_line,
        &p_end_cells[..p_idx],
        &p_end_fuels[..p_idx],
        &tk_end_cells[..tk_idx],
    );
    let stranded_dead = count_stranded_dead_patrols(
        is_last_day,
        width,
        &p_end_cells[..p_idx],
        &p_end_fuels[..p_idx],
        &tk_end_cells[..tk_idx],
    );
    let stranded_w = if current_day >= 2 && next_day_steps >= 92 {
        35_000_000i64
    } else if current_day >= 2 && next_day_steps > 0 && next_day_steps <= 72 {
        240_000_000i64
    } else {
        115_000_000i64
    };

    let akashi_penalty = akashi_terminal.map_or(0, |terminal| {
        terminal.penalty(
            is_last_day,
            &p_end_cells[..p_idx],
            &p_end_fuels[..p_idx],
            &tk_end_cells[..tk_idx],
        )
    });
    new_all * 10_000_000_000
        + daily_c * 100_000_000
        + parked_new * 220_000
        + parked_all * 145_000
        + extra_same_chain_spots * 45_000
        + udons * udon_w
        + fuel_score
        + min_ef_bonus_capped_with_flags(
            is_last_day,
            fuel_limit,
            danger_line,
            next_day_steps,
            min_ef,
            lowfuel_obj,
            na > num_patrols,
            lowfuel_lines,
        )
        - crit_fuel_cnt * 650_000
        - zero_fuel_cnt * 1_800_000
        - road_end_cnt * 120_000
        - traffic_pen
        - disp_pen
        - tk_patrol_pen
        - stranded_dead * stranded_w
        - akashi_penalty
}

pub(crate) fn canonical_contest_score(new_chains: i64, daily_chains: i64, udons: i64) -> i64 {
    new_chains * 10_000_000_000 + daily_chains * 100_000_000 + udons * 100_000
}

pub fn canonical_plan_score(prob: &SolverProblem, trace: &SimTraceResult) -> i64 {
    canonical_plan_score_with_flags(prob, trace, true, true)
}

#[allow(dead_code)]
pub(super) fn canonical_plan_score_with_lowfuel(
    prob: &SolverProblem,
    trace: &SimTraceResult,
    lowfuel_obj: bool,
) -> i64 {
    canonical_plan_score_with_flags(prob, trace, lowfuel_obj, false)
}

pub(super) fn canonical_plan_score_with_flags(
    prob: &SolverProblem,
    trace: &SimTraceResult,
    lowfuel_obj: bool,
    lowfuel_lines: bool,
) -> i64 {
    let n = prob.grid.n;
    let prev_opt = if prob.current_day >= 2 {
        Some(&prob.prev_road_stays[..n])
    } else {
        None
    };
    score_canonical_inner(
        trace,
        prob.grid.w,
        n,
        prob.num_spots,
        prob.num_chains,
        &prob.base_chain_dist,
        &prob.grid.is_road[..n],
        &prob.cell_spot[..n],
        &prob.spot_cell[..prob.num_spots],
        &prob.spot_chain[..prob.num_spots],
        &prob.match_chain_mask,
        &prob.agent_type[..prob.num_agents],
        prob.num_agents,
        prob.fuel_limit,
        prob.current_day,
        prob.day_steps,
        prob.is_last_day,
        prob.next_day_steps,
        prob.horizon_min_steps,
        prob.starve_fuel_line,
        prob.danger_fuel_line,
        prob.safe_fuel_line,
        prob.fragile_roads,
        prob.eve_of_bottleneck,
        prev_opt,
        prob.busy_th,
        prob.jam_th,
        prob.players,
        prob.akashi_terminal.as_deref(),
        lowfuel_obj,
        lowfuel_lines,
    )
}

pub fn score_config_plan(
    cfg: &MatchConfig,
    prev_road_stays: Option<&[i32]>,
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    current_day_1idx: i32,
    trace: &SimTraceResult,
) -> i64 {
    let total_days = cfg.day_steps.len().max(1) as i32;
    let is_last = current_day_1idx >= total_days;
    let day_idx = (current_day_1idx - 1).max(0) as usize;
    let cur_steps = cfg.day_steps.get(day_idx).copied().unwrap_or(75);
    let rem_days = (total_days - current_day_1idx).max(0) as usize;
    let next_ds = if rem_days > 0 {
        cfg.day_steps.get(day_idx + 1).copied().unwrap_or(75)
    } else {
        0
    };
    let eff_players = cfg.players.max(1);
    let eff_busy = if cfg.busy > 0.0 { cfg.busy } else { 4.0 };
    let eff_jam = if cfg.jammed > eff_busy {
        cfg.jammed
    } else {
        eff_busy * 2.0
    };
    let look_k = if eff_jam * (eff_players as f64) <= 2.5 {
        4usize
    } else {
        2usize
    };
    let mut horizon_min_ds = next_ds;
    for i in 1..rem_days.min(look_k) {
        let d_i = cfg
            .day_steps
            .get(day_idx + 1 + i)
            .copied()
            .unwrap_or(next_ds);
        if d_i < horizon_min_ds {
            horizon_min_ds = d_i;
        }
    }
    let mut future_sum = 0i32;
    for i in 0..rem_days {
        future_sum += cfg
            .day_steps
            .get(day_idx + 1 + i)
            .copied()
            .unwrap_or(cur_steps);
    }
    let fragile_roads = !is_last && (eff_busy * (eff_players as f64) <= 2.5);
    let eve_cap = if eff_jam * (eff_players as f64) <= 2.5 {
        82
    } else {
        75
    };
    let eve_bottleneck = !is_last
        && (eff_busy * (eff_players as f64) <= 6.5)
        && (next_ds <= eve_cap || (fragile_roads && horizon_min_ds <= 76));

    let has_tanker = agent_types
        .iter()
        .take(cfg.num_agents.min(MAX_AGENTS))
        .any(|&at| at != 0);
    let (starve_line, danger_line, safe_line) = compute_fuel_lines_ext(
        is_last,
        cfg.fuel_limit,
        next_ds,
        future_sum,
        has_tanker,
        true,
    );

    let akashi_terminal = AkashiTerminal::for_day(
        is_last,
        cfg.width,
        cfg.height,
        &cfg.terrain,
        &cfg.spot_cell[..cfg.num_spots],
    );
    score_canonical_inner(
        trace,
        cfg.width,
        cfg.num_cells,
        cfg.num_spots,
        cfg.num_chains,
        &cfg.base_chain_dist,
        &cfg.is_road,
        &cfg.cell_spot,
        &cfg.spot_cell,
        &cfg.spot_chain,
        match_collected_chains,
        agent_types,
        cfg.num_agents,
        cfg.fuel_limit,
        current_day_1idx,
        cur_steps,
        is_last,
        next_ds,
        horizon_min_ds,
        starve_line,
        danger_line,
        safe_line,
        fragile_roads,
        eve_bottleneck,
        prev_road_stays,
        eff_busy,
        eff_jam,
        eff_players,
        akashi_terminal.as_deref(),
        true,
        true,
    )
}

pub(crate) fn simulate_prob_trace(prob: &SolverProblem, plan: &FlatPlan) -> SimTraceResult {
    simulate_day_trace(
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
        plan,
        true,
    )
}

pub(super) fn unpack_agent_actions(plan: &FlatPlan, aid: usize) -> Vec<(i32, i32)> {
    let beg = plan.offsets[aid].max(0) as usize;
    let end = (plan.offsets[aid + 1].max(0) as usize)
        .min(plan.kinds.len())
        .min(plan.vals.len());
    let mut out = Vec::with_capacity(end.saturating_sub(beg));
    for k in beg..end {
        out.push((plan.kinds[k], plan.vals[k]));
    }
    out
}

pub(crate) const AKASHI_COMMON_DEFICIT_WEIGHT: i64 = 480_000;

/// The Akashi end-state term is on for large maps (either side >= 24) only.
pub(super) fn akashi_deficit_weight(width: i32, height: i32) -> Option<i64> {
    (width >= 24 || height >= 24).then_some(AKASHI_COMMON_DEFICIT_WEIGHT)
}

/// End-of-day fuel-deficit term: an idea from Akashi (Kyopronitac/procon37-public), our own implementation.
pub(crate) struct AkashiTerminal {
    pub(super) num_cells: usize,
    pub(super) fuel_distances: Arc<Vec<i32>>,
    pub(super) mobility: Vec<i32>,
    pub(super) deficit_weight: i64,
}

pub(super) struct CachedAkashiTerminal {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) terrain: Vec<i32>,
    pub(super) spot_cells: Vec<i32>,
    pub(super) terminal: Arc<AkashiTerminal>,
}

impl AkashiTerminal {
    pub(crate) fn for_day(
        is_last_day: bool,
        width: i32,
        height: i32,
        terrain: &[i32],
        spot_cells: &[i32],
    ) -> Option<Arc<Self>> {
        if is_last_day {
            return None;
        }
        let deficit_weight = akashi_deficit_weight(width, height)?;
        Some(Self::for_map_with_weight(
            width, height, terrain, spot_cells, deficit_weight,
        ))
    }

    pub(crate) fn for_map(
        width: i32,
        height: i32,
        terrain: &[i32],
        spot_cells: &[i32],
    ) -> Arc<Self> {
        let deficit_weight = akashi_deficit_weight(width, height).unwrap_or(160_000);
        Self::for_map_with_weight(width, height, terrain, spot_cells, deficit_weight)
    }

    pub(super) fn for_map_with_weight(
        width: i32,
        height: i32,
        terrain: &[i32],
        spot_cells: &[i32],
        deficit_weight: i64,
    ) -> Arc<Self> {
        let num_cells = (width * height) as usize;
        let terrain = &terrain[..num_cells];

        // Road congestion changes steps only. All scorers for a map share its fuel table.
        static CACHE: Mutex<Option<CachedAkashiTerminal>> = Mutex::new(None);
        let mut cache = CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = cache.as_ref() {
            if entry.width == width
                && entry.height == height
                && entry.terrain == terrain
                && entry.spot_cells == spot_cells
                && entry.terminal.deficit_weight == deficit_weight
            {
                return Arc::clone(&entry.terminal);
            }
        }

        let grid = GridInfo::new(width, height, terrain, &[0; crate::grid::MAX_CELLS]);
        let terminal = Arc::new(Self::new(&grid, spot_cells, deficit_weight));
        *cache = Some(CachedAkashiTerminal {
            width,
            height,
            terrain: terrain.to_vec(),
            spot_cells: spot_cells.to_vec(),
            terminal: Arc::clone(&terminal),
        });
        terminal
    }

    pub(super) fn new(grid: &GridInfo, spot_cells: &[i32], deficit_weight: i64) -> Self {
        let num_cells = grid.n;
        let fuel_distances = crate::grid::build_fuel_distances(grid);
        let mobility = (0..num_cells)
            .map(|from| {
                spot_cells
                    .iter()
                    .map(|&spot| spot as usize)
                    .filter(|&spot| spot != from)
                    .map(|spot| fuel_distances[from * num_cells + spot])
                    .min()
                    .unwrap_or(0)
                    .min(99_999)
            })
            .collect();
        Self {
            num_cells,
            fuel_distances: Arc::new(fuel_distances),
            mobility,
            deficit_weight,
        }
    }

    pub(super) fn penalty(
        &self,
        is_last_day: bool,
        patrol_cells: &[i32],
        patrol_fuels: &[i32],
        tanker_cells: &[i32],
    ) -> i64 {
        self.penalty_and_deficit(is_last_day, patrol_cells, patrol_fuels, tanker_cells).0
    }

    pub(crate) fn penalty_and_deficit(
        &self,
        is_last_day: bool,
        patrol_cells: &[i32],
        patrol_fuels: &[i32],
        tanker_cells: &[i32],
    ) -> (i64, i64) {
        if is_last_day {
            return (0, 0);
        }
        patrol_cells
            .iter()
            .zip(patrol_fuels)
            .fold((0, 0), |(penalty, deficit), (&cell, &fuel)| {
                let cell = cell as usize;
                let fuel = i64::from(fuel);
                let row_start = cell * self.num_cells;
                let tanker_distance = tanker_cells
                    .iter()
                    .map(|&tanker| self.fuel_distances[row_start + tanker as usize])
                    .min()
                    .map(|need| i64::from(need.min(99_999)));
                let tanker_deficit = tanker_distance.map_or(0, |need| (need - fuel).max(0));
                let mobility_deficit = i64::from(self.mobility[cell]) - fuel;
                let mobility_penalty = if mobility_deficit > 0 {
                    17_066_667 + 213_333 * mobility_deficit
                } else {
                    0
                };
                (
                    penalty + self.deficit_weight * tanker_deficit + mobility_penalty,
                    deficit + tanker_deficit,
                )
            })
    }
}
