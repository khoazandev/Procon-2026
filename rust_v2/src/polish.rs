use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrd};
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{
    BitMask256, GridInfo, SplitMix64, ACT_SAFE_CAP, INF_DIST, MAX_AGENTS, MAX_SPOTS,
};
use crate::sim::{simulate_day_trace, FlatPlan, SimTraceResult};
use crate::solver::{
    compute_eod_dispersion_pen, compute_tanker_patrol_eod_pen, count_stranded_dead_patrols,
    dfs_eod_sweep, eval_patrol_flank_state, find_outlier_spots, hex_cell_dist,
    pick_eod_tanker_stage_target, visit_eod_sweeps, SoloFlankFixes, SoloSpotFlankMap,
    SolverProblem,
};
use crate::wire::{make_emergency_wait_plan, MatchConfig};

pub(crate) const ENABLE_SHARED_MIN_EF_CAP: bool = true;

#[inline]
pub(crate) fn capped_min_ef_line(
    is_last_day: bool,
    fuel_limit: i32,
    danger_line: i32,
    next_day_steps: i32,
) -> i32 {
    if is_last_day || fuel_limit <= 85 {
        return fuel_limit;
    }
    let next_cov = (next_day_steps * 65) / 100;
    danger_line
        .saturating_add(16)
        .max(next_cov)
        .min(fuel_limit)
}

#[inline]
pub(crate) fn min_ef_bonus_capped(
    is_last_day: bool,
    fuel_limit: i32,
    danger_line: i32,
    next_day_steps: i32,
    min_ef: i32,
) -> i64 {
    if !ENABLE_SHARED_MIN_EF_CAP || is_last_day || fuel_limit <= 85 {
        return (min_ef as i64) * 14_000;
    }
    let cap = capped_min_ef_line(is_last_day, fuel_limit, danger_line, next_day_steps);
    if min_ef <= cap {
        (min_ef as i64) * 14_000
    } else {
        (cap as i64) * 14_000 + ((min_ef - cap) as i64) * 120
    }
}

#[allow(clippy::too_many_arguments)]
fn score_canonical_inner(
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
        return new_all * 10_000_000_000 + daily_c * 100_000_000 + udons * 100_000;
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
    } else if tight_horizon {
        24_000i64
    } else if fragile_roads {
        if horizon_min_steps <= 76 || next_day_steps <= 75 {
            18_000i64
        } else {
            88_000i64
        }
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

    new_all * 10_000_000_000
        + daily_c * 100_000_000
        + parked_new * 220_000
        + parked_all * 145_000
        + extra_same_chain_spots * 45_000
        + udons * udon_w
        + fuel_score
        + min_ef_bonus_capped(
            is_last_day,
            fuel_limit,
            danger_line,
            next_day_steps,
            min_ef,
        )
        - crit_fuel_cnt * 650_000
        - zero_fuel_cnt * 1_800_000
        - road_end_cnt * 120_000
        - traffic_pen
        - disp_pen
        - tk_patrol_pen
        - stranded_dead * stranded_w
}

pub fn canonical_plan_score(prob: &SolverProblem, trace: &SimTraceResult) -> i64 {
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

    let (starve_line, danger_line, safe_line) = if !is_last {
        let stl_floor = if cfg.fuel_limit <= 55 { 12 } else { 8 };
        let dl = cfg.fuel_limit.min(((next_ds * 45) / 100).max(stl_floor));
        let stl = dl.min(20.min(((next_ds * 24) / 100).max(stl_floor)));
        let sl = cfg.fuel_limit.min(((future_sum * 55) / 100).max(dl + 10));
        (stl, dl, sl)
    } else {
        (0, 0, 0)
    };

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

fn unpack_agent_actions(plan: &FlatPlan, aid: usize) -> Vec<(i32, i32)> {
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_solo_stage_flank_pen(
    smap: &SoloSpotFlankMap,
    gw: i32,
    gh: i32,
    n_cells: usize,
    num_spots: usize,
    spot_cell: &[i32],
    spot_stocks: &[i32],
    pc_arr: &[i32],
    fixes: SoloFlankFixes,
) -> i64 {
    let pstate = eval_patrol_flank_state(
        gw,
        gh,
        n_cells,
        num_spots,
        spot_cell,
        spot_stocks,
        pc_arr,
        fixes,
        |pc, sc| hex_cell_dist(gw, pc, sc) * 2,
    );
    let mut pen = 0i64;
    for fi in 0..4 {
        if smap.f_ch[fi] >= 4 && pstate.f_p[fi] == 0 {
            pen += 850_000;
        }
    }
    for q in 0..4 {
        if smap.q_ch[q] >= 3 && pstate.strict_qp[q] == 0 && pstate.q_worst_d[q] >= 18 {
            pen += 950_000 + (pstate.q_worst_d[q] - 18) as i64 * 45_000;
        } else if pstate.q_worst_d[q] >= 22 {
            pen += (pstate.q_worst_d[q] - 20) as i64 * 85_000;
        }
    }
    let active_s_cnt = smap.q_ch[0] + smap.q_ch[1] + smap.q_ch[2] + smap.q_ch[3];
    let east_ch = smap.q_ch[1] + smap.q_ch[3];
    let east_p = pstate.strict_qp[1] + pstate.strict_qp[3];
    if active_s_cnt >= 20
        && east_ch >= 4
        && east_ch <= (active_s_cnt * 28) / 100
        && east_p >= 2
        && smap.east_compact_y
    {
        pen += (east_p - 1) as i64 * 950_000;
    }
    let west_ch = smap.q_ch[0] + smap.q_ch[2];
    let west_p = pstate.strict_qp[0] + pstate.strict_qp[2];
    if active_s_cnt >= 20
        && west_ch >= 4
        && west_ch <= (active_s_cnt * 28) / 100
        && west_p >= 2
        && smap.west_compact_y
    {
        pen += (west_p - 1) as i64 * 950_000;
    }
    pen += pstate.close_pairs as i64 * 450_000;
    pen
}

pub(crate) fn solo_terminal_variants(
    prob: &SolverProblem,
    plan: &FlatPlan,
    trace: &SimTraceResult,
    missing: &BitMask256,
) -> Vec<FlatPlan> {
    let gw = prob.grid.w.max(1);
    let mut ch_spot_cell = [-1i32; 256];
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] > 0 {
            let ch = prob.spot_chain[s];
            if ch >= 0 && (ch as usize) < 256 && ch_spot_cell[ch as usize] < 0 {
                ch_spot_cell[ch as usize] = prob.spot_cell[s];
            }
        }
    }
    let use_cong_miss_d = prob.matheuristic_mode && prob.fragile_roads && prob.current_day >= 2;
    let miss_chain_d = |cell: i32, fuel: i32, chain: usize| -> i32 {
        let base_d = i32::from(prob.base_chain_dist[cell as usize * prob.num_chains + chain]);
        let eff_d = if use_cong_miss_d && chain < 256 && ch_spot_cell[chain] >= 0 {
            base_d.max((crate::solver::hex_cell_dist(gw, cell, ch_spot_cell[chain]) * 7) / 4)
        } else {
            base_d
        };
        eff_d + (prob.danger_fuel_line - fuel).max(0) / 2
    };
    let distance = |aid: usize, cell: i32, fuel: i32, chain: usize| {
        let mut closest = miss_chain_d(cell, fuel, chain);
        for &other in &prob.patrol_ids[..prob.num_patrols] {
            if other != aid {
                let d = miss_chain_d(trace.end_cells[other], trace.end_fuels[other], chain);
                closest = closest.min(d);
            }
        }
        closest
    };
    let missing: Vec<_> = (0..prob.num_chains).filter(|&c| missing.get(c as i32)).collect();
    let mut base_actions: Vec<_> = (0..prob.num_agents).map(|aid| unpack_agent_actions(plan, aid)).collect();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        while base_actions[aid].len() >= 2 {
            let n_act = base_actions[aid].len();
            if base_actions[aid][n_act - 1].0 == 1 && base_actions[aid][n_act - 2].0 == 1 {
                let w_tail = base_actions[aid].pop().unwrap().1;
                base_actions[aid][n_act - 2].1 += w_tail;
            } else {
                break;
            }
        }
    }

    let solo_fixes = SoloFlankFixes::from_env(prob.matheuristic_mode);
    let min_keep_f = if prob.matheuristic_mode && prob.next_day_steps <= solo_fixes.tight_reserve_cap() {
        prob.danger_fuel_line.max(32)
    } else {
        prob.danger_fuel_line.max(16)
    };
    let n_cells = prob.grid.n;
    let mut variants = Vec::new();
    if n_cells == 0 {
        return variants;
    }

    let gh = (n_cells as i32 / gw).max(1);
    let use_flank_stage = prob.matheuristic_mode
        && prob.num_patrols >= 4
        && gw >= 24
        && gh >= 24
        && prob.next_day_steps <= solo_fixes.tight_flank_cap()
        && !prob.base_chain_dist.is_empty();
    let stage_map = use_flank_stage.then(|| {
        SoloSpotFlankMap::build(
            gw,
            gh,
            prob.num_spots,
            &prob.spot_cell,
            &prob.spot_stock,
            solo_fixes,
        )
    });
    let flank_stage_pen = |pc_arr: &[i32]| -> i64 {
        let Some(ref smap) = stage_map else {
            return 0;
        };
        compute_solo_stage_flank_pen(
            smap,
            gw,
            gh,
            n_cells,
            prob.num_spots,
            &prob.spot_cell,
            &prob.spot_stock,
            pc_arr,
            solo_fixes,
        )
    };

    let eod_stage_disp = |pc_arr: &[i32], pf_arr: &[i32]| -> i64 {
        compute_eod_dispersion_pen(
            &prob.base_chain_dist,
            &prob.spot_cell[..prob.num_spots],
            &prob.spot_chain[..prob.num_spots],
            prob.num_spots,
            prob.grid.w,
            prob.grid.n,
            prob.num_chains,
            prob.current_day.max(2),
            prob.danger_fuel_line,
            prob.horizon_min_steps,
            prob.next_day_steps,
            &prob.match_chain_mask,
            &trace.daily_chain_mask,
            pc_arr,
            pf_arr,
        )
    };

    // 1. Joint Multi-Patrol Coordinated Off-Road (`tag = 100`) & Jam-Safe Road-Bridge (`tag = 101`) Repositioning!
    if prob.num_patrols >= 2 {
        let mut p_order: Vec<(i32, usize, usize, i32, i32)> = Vec::with_capacity(prob.num_patrols);
        let mut pc_init = [0i32; MAX_AGENTS];
        let mut pf_init = [0i32; MAX_AGENTS];
        for (pi, &aid) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
            pc_init[pi] = trace.end_cells[aid];
            pf_init[pi] = trace.end_fuels[aid];
            if let Some(&(1, wait)) = base_actions[aid].last() {
                let tail_start = prob.day_steps - wait;
                let last_fill = (tail_start.max(0) as usize + 1..trace.trace_fuels.len())
                    .rev()
                    .find(|&t| trace.trace_fuels[t][aid] > trace.trace_fuels[t - 1][aid])
                    .map_or(tail_start, |t| t as i32);
                let slack = prob.day_steps - last_fill;
                if slack >= 2 && trace.end_fuels[aid] > min_keep_f {
                    p_order.push((slack, pi, aid, wait, slack));
                }
            }
        }
        p_order.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let allow_joint_bridge = prob.matheuristic_mode
            && (prob.current_day >= 1 && prob.next_day_steps <= solo_fixes.tight_flank_cap());
        let jam_cap_j = prob.jam_th * (prob.players.max(1) as f64);

        for joint_bridge in [false, true] {
            if joint_bridge && !allow_joint_bridge {
                continue;
            }
            let mut pc_joint = pc_init;
            let mut pf_joint = pf_init;
            let mut live_stays: Vec<i32> = (0..n_cells)
                .map(|c| trace.stays.get(c).copied().unwrap_or(0))
                .collect();
            let mut joint_actions = base_actions.clone();
            let mut moved_cnt = 0usize;
            for &(_, pi, aid, wait, slack) in &p_order {
                let origin = pc_joint[pi];
                let fuel = pf_joint[pi];
                let mut dist_w = vec![i32::MAX; n_cells];
                let mut dist_s = vec![i32::MAX; n_cells];
                let mut dist_f = vec![i32::MAX; n_cells];
                let mut par_c = vec![-1i32; n_cells];
                let mut par_d = vec![-1i8; n_cells];
                let mut heap = std::collections::BinaryHeap::new();
                let orig_u = origin as usize;
                dist_w[orig_u] = 0;
                dist_s[orig_u] = 0;
                dist_f[orig_u] = 0;
                heap.push(std::cmp::Reverse((0i32, 0i32, orig_u)));
                while let Some(std::cmp::Reverse((cw, cs, u))) = heap.pop() {
                    if cw > dist_w[u] {
                        continue;
                    }
                    let cf = dist_f[u];
                    let sc = i32::from(prob.grid.step_cost[u]);
                    let fc = i32::from(prob.grid.fuel_cost[u]);
                    if cs + sc > slack || fuel - (cf + fc) < min_keep_f {
                        continue;
                    }
                    for dir in 0..6usize {
                        let nxt = prob.grid.neigh[u][dir];
                        if nxt < 0 {
                            continue;
                        }
                        let v = nxt as usize;
                        if prob.grid.is_pond[v] != 0 {
                            continue;
                        }
                        let mut extra_w = 0i32;
                        if prob.grid.is_road[v] != 0 {
                            if !joint_bridge {
                                continue;
                            }
                            let prev_c = if prob.current_day >= 2 {
                                prob.prev_road_stays[v]
                            } else {
                                0
                            };
                            let sc_v = i32::from(prob.grid.step_cost[v]);
                            if ((prev_c + live_stays[v] + sc_v) as f64) >= jam_cap_j {
                                continue;
                            }
                            extra_w = if prev_c + live_stays[v] == 0 { 6 } else { 14 };
                        }
                        let nw = cw + sc * 4 + fc + extra_w;
                        if nw < dist_w[v] {
                            dist_w[v] = nw;
                            dist_s[v] = cs + sc;
                            dist_f[v] = cf + fc;
                            par_c[v] = u as i32;
                            par_d[v] = dir as i8;
                            heap.push(std::cmp::Reverse((nw, cs + sc, v)));
                        }
                    }
                }
                let cur_disp = eod_stage_disp(&pc_joint[..prob.num_patrols], &pf_joint[..prob.num_patrols]);
                let cur_fpen = flank_stage_pen(&pc_joint[..prob.num_patrols]);
                let orig_miss: i32 = missing
                    .iter()
                    .map(|&ch| {
                        let mut cl = miss_chain_d(origin, fuel, ch);
                        for opi in 0..prob.num_patrols {
                            if opi != pi {
                                cl = cl.min(miss_chain_d(pc_joint[opi], pf_joint[opi], ch));
                            }
                        }
                        cl
                    })
                    .sum();
                let mut best_jc = -1i32;
                let mut best_jgain = 22_000i64;
                for c in 0..n_cells {
                    let ci = c as i32;
                    if ci == origin || dist_s[c] > slack || prob.grid.is_road[c] != 0 {
                        continue;
                    }
                    let rem_f = fuel - dist_f[c];
                    if rem_f < min_keep_f {
                        continue;
                    }
                    let mut pc_try = pc_joint;
                    let mut pf_try = pf_joint;
                    pc_try[pi] = ci;
                    pf_try[pi] = rem_f;
                    let ndisp = eod_stage_disp(&pc_try[..prob.num_patrols], &pf_try[..prob.num_patrols]);
                    let nfpen = flank_stage_pen(&pc_try[..prob.num_patrols]);
                    let new_miss: i32 = missing
                        .iter()
                        .map(|&ch| {
                            let mut cl = miss_chain_d(ci, rem_f, ch);
                            for opi in 0..prob.num_patrols {
                                if opi != pi {
                                    cl = cl.min(miss_chain_d(pc_joint[opi], pf_joint[opi], ch));
                                }
                            }
                            cl
                        })
                        .sum();
                    let f_cost = if prob.matheuristic_mode {
                        (dist_f[c] as i64) * 3_500
                    } else {
                        0
                    };
                    let jgain = (orig_miss - new_miss) as i64 * 75_000
                        + (cur_disp - ndisp)
                        + (cur_fpen - nfpen)
                        - f_cost;
                    if jgain > best_jgain {
                        best_jgain = jgain;
                        best_jc = ci;
                    }
                }
                if best_jc >= 0 {
                    let mut dirs: Vec<i32> = Vec::new();
                    let mut path_cells: Vec<usize> = Vec::new();
                    let mut cur = best_jc;
                    while cur != origin && cur >= 0 {
                        path_cells.push(cur as usize);
                        let d = par_d[cur as usize];
                        let p = par_c[cur as usize];
                        if d < 0 || p < 0 {
                            dirs.clear();
                            break;
                        }
                        dirs.push(d as i32);
                        cur = p;
                    }
                    if !dirs.is_empty() {
                        dirs.reverse();
                        if joint_bridge {
                            for &vc in &path_cells {
                                if prob.grid.is_road[vc] != 0 {
                                    live_stays[vc] += i32::from(prob.grid.step_cost[vc]).max(1);
                                }
                            }
                        }
                        let final_s = dist_s[best_jc as usize];
                        joint_actions[aid].pop();
                        push_coalesced_act(&mut joint_actions[aid], 1, wait - slack);
                        for d_mv in dirs {
                            joint_actions[aid].push((0, d_mv));
                        }
                        push_coalesced_act(&mut joint_actions[aid], 1, slack - final_s);
                        pc_joint[pi] = best_jc;
                        pf_joint[pi] = fuel - dist_f[best_jc as usize];
                        moved_cnt += 1;
                    }
                }
            }
            if moved_cnt >= 1 {
                if let Some(jplan) = pack_and_pad_plan(
                    &prob.grid,
                    prob.num_agents,
                    prob.day_steps,
                    &prob.agent_cell[..prob.num_agents],
                    &joint_actions,
                ) {
                    variants.push(jplan);
                }
            }
        }
    }

    if prob.matheuristic_mode
        && solo_fixes.outlier_park
        && !prob.is_last_day
        && prob.next_day_steps > 0
        && prob.next_day_steps <= solo_fixes.tight_reserve_cap()
    {
        let outlier_spots = find_outlier_spots(prob);
        let jam_cap_j = prob.jam_th * (prob.players.max(1) as f64);
        let mut pc_base_out = [0i32; MAX_AGENTS];
        let mut pf_base_out = [0i32; MAX_AGENTS];
        for (pi_k, &ak) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
            pc_base_out[pi_k] = trace.end_cells[ak];
            pf_base_out[pi_k] = trace.end_fuels[ak];
        }
        for s_out in outlier_spots {
            let out_c = prob.spot_cell[s_out];
            if prob.patrol_ids[..prob.num_patrols].iter().any(|&p| {
                trace.end_cells[p] >= 0 && hex_cell_dist(gw, trace.end_cells[p], out_c) <= 6
            }) {
                continue;
            }
            let mut best_walk: Option<((i32, i64, i32), usize, i32, i32, Vec<i32>, i32)> = None;
            for (my_pi, &aid) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
                let Some(&(1, wait)) = base_actions[aid].last() else { continue };
                let tail_start = prob.day_steps - wait;
                let last_fill = (tail_start.max(0) as usize + 1..trace.trace_fuels.len())
                    .rev()
                    .find(|&t| trace.trace_fuels[t][aid] > trace.trace_fuels[t - 1][aid])
                    .map_or(tail_start, |t| t as i32);
                let slack = prob.day_steps - last_fill;
                let origin = trace.end_cells[aid];
                let fuel = trace.end_fuels[aid];
                if slack < 2 || fuel <= min_keep_f || origin < 0 {
                    continue;
                }
                let mut dist_w = vec![i32::MAX; n_cells];
                let mut dist_s = vec![i32::MAX; n_cells];
                let mut dist_f = vec![i32::MAX; n_cells];
                let mut par_c = vec![-1i32; n_cells];
                let mut par_d = vec![-1i8; n_cells];
                let mut heap = std::collections::BinaryHeap::new();
                let orig_u = origin as usize;
                dist_w[orig_u] = 0;
                dist_s[orig_u] = 0;
                dist_f[orig_u] = 0;
                heap.push(std::cmp::Reverse((0i32, 0i32, orig_u)));
                while let Some(std::cmp::Reverse((cw, cs, u))) = heap.pop() {
                    if cw > dist_w[u] {
                        continue;
                    }
                    let cf = dist_f[u];
                    let sc = i32::from(prob.grid.step_cost[u]);
                    let fc = i32::from(prob.grid.fuel_cost[u]);
                    if cs + sc > slack || fuel - (cf + fc) < min_keep_f {
                        continue;
                    }
                    for dir in 0..6usize {
                        let nxt = prob.grid.neigh[u][dir];
                        if nxt < 0 {
                            continue;
                        }
                        let v = nxt as usize;
                        if prob.grid.is_pond[v] != 0 {
                            continue;
                        }
                        let mut extra_w = 0i32;
                        if prob.grid.is_road[v] != 0 {
                            let prev_c = if prob.current_day >= 2 {
                                prob.prev_road_stays[v]
                            } else {
                                0
                            };
                            let live_s = trace.stays.get(v).copied().unwrap_or(0);
                            let sc_v = i32::from(prob.grid.step_cost[v]);
                            if ((prev_c + live_s + sc_v) as f64) >= jam_cap_j {
                                continue;
                            }
                            extra_w = if prev_c + live_s == 0 { 6 } else { 14 };
                        }
                        let nw = cw + sc * 4 + fc + extra_w;
                        if nw < dist_w[v] {
                            dist_w[v] = nw;
                            dist_s[v] = cs + sc;
                            dist_f[v] = cf + fc;
                            par_c[v] = u as i32;
                            par_d[v] = dir as i8;
                            heap.push(std::cmp::Reverse((nw, cs + sc, v)));
                        }
                    }
                }
                for c in 0..n_cells {
                    let ci = c as i32;
                    if ci == origin || dist_s[c] > slack || prob.grid.is_road[c] != 0 {
                        continue;
                    }
                    let hd = hex_cell_dist(gw, ci, out_c);
                    if hd > 2 {
                        continue;
                    }
                    let rem_f = fuel - dist_f[c];
                    if rem_f < min_keep_f {
                        continue;
                    }
                    let mut pc_try = pc_base_out;
                    let mut pf_try = pf_base_out;
                    pc_try[my_pi] = ci;
                    pf_try[my_pi] = rem_f;
                    let post_pen = eod_stage_disp(&pc_try[..prob.num_patrols], &pf_try[..prob.num_patrols])
                        + flank_stage_pen(&pc_try[..prob.num_patrols])
                        - (rem_f as i64) * 3_500;
                    let key = (hd, post_pen, dist_w[c]);
                    if best_walk.as_ref().is_none_or(|b| key < b.0) {
                        let mut dirs = Vec::new();
                        let mut cur = ci;
                        while cur != origin && cur >= 0 {
                            let d = par_d[cur as usize];
                            let p = par_c[cur as usize];
                            if d < 0 || p < 0 {
                                dirs.clear();
                                break;
                            }
                            dirs.push(d as i32);
                            cur = p;
                        }
                        if !dirs.is_empty() {
                            dirs.reverse();
                            best_walk = Some((key, aid, wait, slack, dirs, dist_s[c]));
                        }
                    }
                }
            }
            if let Some((_, aid, wait, slack, dirs, final_s)) = best_walk {
                let saved = base_actions[aid].clone();
                base_actions[aid].pop();
                push_coalesced_act(&mut base_actions[aid], 1, wait - slack);
                for d_mv in dirs {
                    base_actions[aid].push((0, d_mv));
                }
                push_coalesced_act(&mut base_actions[aid], 1, slack - final_s);
                if let Some(out_plan) = pack_and_pad_plan(
                    &prob.grid,
                    prob.num_agents,
                    prob.day_steps,
                    &prob.agent_cell[..prob.num_agents],
                    &base_actions,
                ) {
                    variants.push(out_plan);
                }
                base_actions[aid] = saved;
            }
        }
    }

    // 2. Single-Patrol Jam-Safe Reachability Dijkstra Sprints (sorted globally by descending gain!)
    let mut single_scored: Vec<(i64, FlatPlan)> = Vec::new();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        let Some(&(1, wait)) = base_actions[aid].last() else { continue };
        let tail_start = prob.day_steps - wait;
        let last_fill = (tail_start.max(0) as usize + 1..trace.trace_fuels.len())
            .rev()
            .find(|&t| trace.trace_fuels[t][aid] > trace.trace_fuels[t - 1][aid])
            .map_or(tail_start, |t| t as i32);
        let slack = prob.day_steps - last_fill;
        let origin = trace.end_cells[aid];
        let fuel = trace.end_fuels[aid];
        let original: i32 = missing.iter().map(|&ch| distance(aid, origin, fuel, ch)).sum();
        if slack >= 2 && fuel > min_keep_f {
            let mut pc_base = [0i32; MAX_AGENTS];
            let mut pf_base = [0i32; MAX_AGENTS];
            let mut my_pi = usize::MAX;
            for (pi_k, &ak) in prob.patrol_ids[..prob.num_patrols].iter().enumerate() {
                pc_base[pi_k] = trace.end_cells[ak];
                pf_base[pi_k] = trace.end_fuels[ak];
                if ak == aid {
                    my_pi = pi_k;
                }
            }
            let base_disp = if my_pi < prob.num_patrols {
                eod_stage_disp(&pc_base[..prob.num_patrols], &pf_base[..prob.num_patrols])
                    + flank_stage_pen(&pc_base[..prob.num_patrols])
            } else {
                0
            };
            let allow_bridge = prob.current_day >= 2 || prob.next_day_steps <= 68;
            let jam_cap = prob.jam_th * (prob.players.max(1) as f64);
            let mut emitted_cells: Vec<i32> = Vec::with_capacity(6);

            for bridge_mode in [false, true] {
                if bridge_mode && !allow_bridge {
                    continue;
                }
                let mut dist_w = vec![i32::MAX; n_cells];
                let mut dist_s = vec![i32::MAX; n_cells];
                let mut dist_f = vec![i32::MAX; n_cells];
                let mut par_c = vec![-1i32; n_cells];
                let mut par_d = vec![-1i8; n_cells];
                let mut heap = std::collections::BinaryHeap::new();

                let orig_u = origin as usize;
                dist_w[orig_u] = 0;
                dist_s[orig_u] = 0;
                dist_f[orig_u] = 0;
                heap.push(std::cmp::Reverse((0i32, 0i32, orig_u)));

                while let Some(std::cmp::Reverse((cw, cs, u))) = heap.pop() {
                    if cw > dist_w[u] {
                        continue;
                    }
                    let cf = dist_f[u];
                    let sc = i32::from(prob.grid.step_cost[u]);
                    let fc = i32::from(prob.grid.fuel_cost[u]);
                    if cs + sc > slack || fuel - (cf + fc) < min_keep_f {
                        continue;
                    }
                    for dir in 0..6usize {
                        let nxt = prob.grid.neigh[u][dir];
                        if nxt < 0 {
                            continue;
                        }
                        let v = nxt as usize;
                        if prob.grid.is_pond[v] != 0 {
                            continue;
                        }
                        let mut extra_w = 0i32;
                        if prob.grid.is_road[v] != 0 {
                            if !bridge_mode {
                                continue;
                            }
                            let prev_c = if prob.current_day >= 2 {
                                prob.prev_road_stays[v]
                            } else {
                                0
                            };
                            let base_cur = trace.stays.get(v).copied().unwrap_or(0);
                            let sc_v = i32::from(prob.grid.step_cost[v]);
                            if ((prev_c + base_cur + sc_v) as f64) >= jam_cap {
                                continue;
                            }
                            extra_w = 3;
                        }
                        let nw = cw + sc * 4 + fc + extra_w;
                        if nw < dist_w[v] {
                            dist_w[v] = nw;
                            dist_s[v] = cs + sc;
                            dist_f[v] = cf + fc;
                            par_c[v] = u as i32;
                            par_d[v] = dir as i8;
                            heap.push(std::cmp::Reverse((nw, cs + sc, v)));
                        }
                    }
                }

                let mut best_miss_c = -1i32;
                let mut best_miss_val = original;
                let mut best_miss_prio = 0i64;
                let mut best_disp_c = -1i32;
                let mut best_disp_gain = 18_000i64;

                for c in 0..n_cells {
                    let ci = c as i32;
                    if ci == origin || dist_s[c] > slack || prob.grid.is_road[c] != 0 {
                        continue;
                    }
                    let rem_f = fuel - dist_f[c];
                    if rem_f < min_keep_f {
                        continue;
                    }
                    let mut d_gain = 0i64;
                    if my_pi < prob.num_patrols {
                        let mut pc_try = pc_base;
                        let mut pf_try = pf_base;
                        pc_try[my_pi] = ci;
                        pf_try[my_pi] = rem_f;
                        let new_disp = eod_stage_disp(&pc_try[..prob.num_patrols], &pf_try[..prob.num_patrols])
                            + flank_stage_pen(&pc_try[..prob.num_patrols]);
                        d_gain = base_disp - new_disp - (dist_f[c] as i64) * 3_500;
                        if d_gain > best_disp_gain {
                            best_disp_gain = d_gain;
                            best_disp_c = ci;
                        }
                    }
                    if !missing.is_empty() {
                        let m_val: i32 = missing.iter().map(|&ch| distance(aid, ci, rem_f, ch)).sum();
                        if m_val < best_miss_val && d_gain >= -80_000 {
                            best_miss_val = m_val;
                            best_miss_c = ci;
                            best_miss_prio = (original - m_val) as i64 * 85_000 + d_gain.max(0);
                        }
                    }
                }

                for (cand_c, prio) in [(best_miss_c, best_miss_prio), (best_disp_c, best_disp_gain)] {
                    if cand_c < 0 || emitted_cells.contains(&cand_c) {
                        continue;
                    }
                    emitted_cells.push(cand_c);
                    let mut dirs: Vec<i32> = Vec::new();
                    let mut cur = cand_c;
                    while cur != origin && cur >= 0 {
                        let d = par_d[cur as usize];
                        let p = par_c[cur as usize];
                        if d < 0 || p < 0 {
                            dirs.clear();
                            break;
                        }
                        dirs.push(d as i32);
                        cur = p;
                    }
                    if dirs.is_empty() {
                        continue;
                    }
                    dirs.reverse();
                    let final_s = dist_s[cand_c as usize];
                    let saved = base_actions[aid].clone();
                    base_actions[aid].pop();
                    push_coalesced_act(&mut base_actions[aid], 1, wait - slack);
                    for d_mv in dirs {
                        base_actions[aid].push((0, d_mv));
                    }
                    push_coalesced_act(&mut base_actions[aid], 1, slack - final_s);
                    if let Some(next) = pack_and_pad_plan(
                        &prob.grid,
                        prob.num_agents,
                        prob.day_steps,
                        &prob.agent_cell[..prob.num_agents],
                        &base_actions,
                    ) {
                        let mode_pen = if bridge_mode { 15_000 } else { 0 };
                        single_scored.push((prio - mode_pen, next));
                    }
                    base_actions[aid] = saved;
                }
            }
        }
    }
    single_scored.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    for (_, pl) in single_scored.into_iter().take(8) {
        variants.push(pl);
    }
    variants
}

fn push_coalesced_act(acts: &mut Vec<(i32, i32)>, kind: i32, val: i32) {
    if kind == 1 {
        if val <= 0 {
            return;
        }
        if let Some(last) = acts.last_mut() {
            if last.0 == 1 {
                last.1 += val;
                return;
            }
        }
        acts.push((1, val));
    } else if kind == 0 {
        acts.push((0, val));
    }
}

fn pack_and_pad_plan(
    grid: &GridInfo,
    num_agents: usize,
    day_steps: i32,
    agent_cells: &[i32],
    acts_per_agent: &[Vec<(i32, i32)>],
) -> Option<FlatPlan> {
    let mut plan = FlatPlan::default();
    let mut cursor = 0usize;
    let cap = plan.kinds.len().min(plan.vals.len());

    for a in 0..num_agents {
        plan.offsets[a] = cursor as i32;
        let mut cur_c = agent_cells[a];
        let mut cur_t = 0i32;
        let mut a_cnt = 0usize;

        for &(k, v) in &acts_per_agent[a] {
            if k == 1 {
                if v <= 0 {
                    continue;
                }
                if cur_t + v > day_steps {
                    return None;
                }
                if a_cnt > 0 && plan.kinds[cursor - 1] == 1 {
                    plan.vals[cursor - 1] += v;
                } else {
                    if a_cnt >= ACT_SAFE_CAP || cursor >= cap {
                        return None;
                    }
                    plan.kinds[cursor] = 1;
                    plan.vals[cursor] = v;
                    cursor += 1;
                    a_cnt += 1;
                }
                cur_t += v;
            } else if k == 0 {
                if !(0..6).contains(&v) || cur_c < 0 || (cur_c as usize) >= grid.n {
                    return None;
                }
                let cu = cur_c as usize;
                let nb = grid.neigh[cu][v as usize];
                let sc = grid.step_cost[cu] as i32;
                if nb < 0 || cur_t + sc > day_steps || a_cnt >= ACT_SAFE_CAP || cursor >= cap {
                    return None;
                }
                plan.kinds[cursor] = 0;
                plan.vals[cursor] = v;
                cursor += 1;
                a_cnt += 1;
                cur_t += sc;
                cur_c = nb;
            } else {
                return None;
            }
        }

        if cur_t < day_steps {
            let rem = day_steps - cur_t;
            if a_cnt > 0 && plan.kinds[cursor - 1] == 1 {
                plan.vals[cursor - 1] += rem;
            } else {
                if a_cnt >= ACT_SAFE_CAP || cursor >= cap {
                    return None;
                }
                plan.kinds[cursor] = 1;
                plan.vals[cursor] = rem;
                cursor += 1;
            }
        }
    }
    plan.offsets[num_agents] = cursor as i32;
    plan.total_len = cursor;
    Some(plan)
}

fn extract_step_aligned_prefix(
    grid: &GridInfo,
    start_cell: i32,
    actions: &[(i32, i32)],
    target_step: i32,
) -> (Vec<(i32, i32)>, i32, i32) {
    if target_step <= 0 {
        return (Vec::new(), start_cell, 0);
    }
    let mut prefix = Vec::new();
    let mut cur_c = start_cell;
    let mut t = 0i32;

    for &(k, v) in actions {
        if t >= target_step {
            break;
        }
        if k == 1 {
            let n = v.max(1);
            if t + n <= target_step {
                push_coalesced_act(&mut prefix, 1, n);
                t += n;
            } else {
                push_coalesced_act(&mut prefix, 1, target_step - t);
                t = target_step;
                break;
            }
        } else if k == 0 && (0..6).contains(&v) {
            let cu = cur_c as usize;
            let sc = grid.step_cost[cu] as i32;
            let nb = grid.neigh[cu][v as usize];
            if nb >= 0 && t + sc <= target_step {
                push_coalesced_act(&mut prefix, 0, v);
                t += sc;
                cur_c = nb;
            } else {
                push_coalesced_act(&mut prefix, 1, target_step - t);
                t = target_step;
                break;
            }
        }
    }
    if t < target_step {
        push_coalesced_act(&mut prefix, 1, target_step - t);
        t = target_step;
    }
    (prefix, cur_c, t)
}

fn extract_move_prefix_info(
    prob: &SolverProblem,
    aid: usize,
    actions: &[(i32, i32)],
    trace: &SimTraceResult,
) -> (Vec<(i32, i32)>, i32, i32) {
    let start_c = prob.agent_cell[aid];
    let mut last_move_idx: Option<usize> = None;
    for (i, &(k, _)) in actions.iter().enumerate() {
        if k == 0 {
            last_move_idx = Some(i);
        }
    }
    let Some(lmi) = last_move_idx else {
        // Preserve 1-step t=0 standing harvest on a smooth-road spot when agent never moved
        let cu = start_c as usize;
        if prob.day_steps >= 1 && prob.grid.step_cost[cu] == 1 {
            let sp = prob.cell_spot[cu];
            if sp >= 0
                && trace.agent_collected_spots[aid].get(sp)
                && !prob.agent_daily_coll[aid].get(sp)
            {
                return (vec![(1, 1)], start_c, 1);
            }
        }
        return (Vec::new(), start_c, 0);
    };

    let mut kept = Vec::with_capacity(lmi + 1);
    let mut cur = start_c;
    let mut t = 0i32;
    for &(k, v) in &actions[..=lmi] {
        if k == 1 {
            let w = v.max(1);
            push_coalesced_act(&mut kept, 1, w);
            t += w;
        } else if k == 0 {
            let cu = cur as usize;
            let sc = prob.grid.step_cost[cu] as i32;
            let nb = prob.grid.neigh[cu][v as usize];
            if nb >= 0 {
                push_coalesced_act(&mut kept, 0, v);
                t += sc;
                cur = nb;
            }
        }
    }
    (kept, cur, t)
}

fn required_tanker_prefixes(
    prob: &SolverProblem,
    trace: &SimTraceResult,
    patrol_stop: &[i32; MAX_AGENTS],
) -> [i32; MAX_AGENTS] {
    let mut locked = [0; MAX_AGENTS];
    for t in 1..trace.trace_cells.len() {
        for &patrol in &prob.patrol_ids[..prob.num_patrols] {
            if t as i32 >= patrol_stop[patrol] {
                continue;
            }
            let cell = trace.trace_cells[t][patrol];
            let before = trace.trace_cells[t - 1][patrol];
            let spent = if cell == before { 0 } else { i32::from(prob.grid.fuel_cost[before as usize]) };
            if trace.trace_fuels[t][patrol] <= trace.trace_fuels[t - 1][patrol] - spent {
                continue;
            }
            for (tanker_slot, &tanker) in prob.tanker_ids[..prob.num_tankers].iter().enumerate() {
                if trace.trace_cells[t][tanker] == cell {
                    locked[tanker_slot] = t as i32;
                }
            }
        }
    }
    locked
}

fn compute_pre_eod_fuel(
    prob: &SolverProblem,
    aid: usize,
    p_moves: &[(i32, i32)],
    stop_t: i32,
    t_lock: &[i32; MAX_AGENTS],
    trace: &SimTraceResult,
) -> i32 {
    if stop_t <= 0 {
        return prob.agent_fuel[aid];
    }
    let mut cur_c = prob.agent_cell[aid];
    let mut cur_f = prob.agent_fuel[aid];
    let mut cur_t = 0i32;

    let locked_tk_at = |tau: i32, cell: i32| -> bool {
        if tau <= 0 || (tau as usize) >= trace.trace_cells.len() {
            return false;
        }
        for ti in 0..prob.num_tankers {
            let tid = prob.tanker_ids[ti];
            if tau <= t_lock[ti] && trace.trace_cells[tau as usize][tid] == cell {
                return true;
            }
        }
        false
    };

    for &(k, v) in p_moves {
        if k == 1 {
            let n = v.max(1);
            for sub in 1..=n {
                if locked_tk_at(cur_t + sub, cur_c) {
                    cur_f = prob.fuel_limit;
                }
            }
            cur_t += n;
        } else if k == 0 {
            let cu = cur_c as usize;
            let sc = prob.grid.step_cost[cu] as i32;
            let fc = prob.grid.fuel_cost[cu] as i32;
            let nb = prob.grid.neigh[cu][v as usize];
            if nb < 0 {
                break;
            }
            for sub in 1..sc {
                if locked_tk_at(cur_t + sub, cur_c) {
                    cur_f = prob.fuel_limit;
                }
            }
            cur_t += sc;
            cur_f -= fc;
            cur_c = nb;
            if locked_tk_at(cur_t, cur_c) {
                cur_f = prob.fuel_limit;
            }
        }
    }
    cur_f.max(0)
}

fn append_tk_path_vec(
    prob: &SolverProblem,
    start_c: i32,
    target_c: i32,
    deadline_t: i32,
    cur_t: &mut i32,
    acts: &mut Vec<(i32, i32)>,
) -> i32 {
    let mut cur = start_c;
    let lim_t = deadline_t.min(prob.day_steps);
    let try_offroad = !prob.is_last_day && (prob.fragile_roads || prob.eve_of_bottleneck);
    while cur != target_c && acts.len() < ACT_SAFE_CAP {
        let d = if prob.has_tanker_detour_paths()
            && ((try_offroad && *cur_t + prob.p_steps(3, cur, target_c) <= lim_t)
                || prob.p_steps(3, cur, target_c) <= prob.t_steps(cur, target_c))
        {
            prob.p_dir(3, cur, target_c)
        } else {
            prob.t_dir(cur, target_c)
        };
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps {
            break;
        }
        acts.push((0, d as i32));
        *cur_t += sc;
        cur = nb;
    }
    cur
}

fn escape_road_at_eod_tk(prob: &SolverProblem, cur_c: &mut i32, cur_t: &mut i32, acts: &mut Vec<(i32, i32)>) {
    let cu = *cur_c as usize;
    if cu < prob.grid.n && prob.grid.is_road[cu] != 0 && acts.len() < ACT_SAFE_CAP {
        let sc = prob.grid.step_cost[cu] as i32;
        if *cur_t + sc <= prob.day_steps {
            for d in 0..6 {
                let nb = prob.grid.neigh[cu][d];
                if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                    acts.push((0, d as i32));
                    *cur_t += sc;
                    *cur_c = nb;
                    break;
                }
            }
        }
    }
}

fn stage_tanker_eod_vec(
    prob: &SolverProblem,
    tc: &mut i32,
    tt: &mut i32,
    acts: &mut Vec<(i32, i32)>,
    claimed: &[bool; MAX_AGENTS],
    p_cell: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
) {
    if prob.is_last_day || *tt >= prob.day_steps {
        return;
    }
    let mut pc_arr = [0i32; MAX_AGENTS];
    let mut pf_arr = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        pc_arr[pi] = p_cell[aid];
        pf_arr[pi] = if claimed[aid] { prob.fuel_limit } else { p_pre_f[aid] };
    }
    let stg = pick_eod_tanker_stage_target(
        prob,
        *tc,
        &pc_arr[..prob.num_patrols],
        &pf_arr[..prob.num_patrols],
    );
    if stg >= 0 && stg != *tc {
        let emerg_starve = prob.matheuristic_mode
            && pf_arr[..prob.num_patrols]
                .iter()
                .zip(pc_arr[..prob.num_patrols].iter())
                .any(|(&ef, &pc)| pc == stg && ef <= prob.starve_fuel_line.max(16));
        let avoid_roads = !emerg_starve
            && !prob.is_last_day
            && (prob.fragile_roads || prob.eve_of_bottleneck);
        while *tc != stg && acts.len() < ACT_SAFE_CAP {
            let d = if prob.has_tanker_detour_paths()
                && (avoid_roads || prob.p_steps(3, *tc, stg) <= prob.t_steps(*tc, stg))
            {
                prob.p_dir(3, *tc, stg)
            } else {
                prob.t_dir(*tc, stg)
            };
            if d < 0 {
                break;
            }
            let cu = *tc as usize;
            let sc = prob.grid.step_cost[cu] as i32;
            let nb = prob.grid.neigh[cu][d as usize];
            if nb < 0 || *tt + sc > prob.day_steps {
                break;
            }
            if prob.grid.is_road[nb as usize] != 0 && *tt + sc + 4 > prob.day_steps {
                break;
            }
            acts.push((0, d as i32));
            *tt += sc;
            *tc = nb;
        }
    }
}

type TankerPrefix = (Vec<(i32, i32)>, i32, i32);

#[derive(Clone, Copy)]
struct Sweep {
    value: i64,
    visits: [usize; MAX_AGENTS],
    len: usize,
}

fn trace_joint_eod() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("HEXUDON_PHASE_TRACE").as_deref() == Some("1".as_ref()))
}

fn pair_eod_sweeps(
    prob: &SolverProblem,
    prefixes: &[TankerPrefix],
    cells: &[i32; MAX_AGENTS],
    ready: &[i32; MAX_AGENTS],
    fuel: &[i32; MAX_AGENTS],
) -> [Sweep; 2] {
    let started = trace_joint_eod().then(Instant::now);
    let mut patrols = [0usize; MAX_AGENTS];
    let mut len = 0;
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        if prob.fuel_limit - fuel[aid] > 2 {
            patrols[len] = aid;
            len += 1;
        }
    }
    let n_masks = 1 << len;
    let empty = Sweep { value: 0, visits: [0; MAX_AGENTS], len: 0 };
    let build = |tanker: usize| {
        let mut table = vec![Sweep { value: i64::MIN / 4, ..empty }; n_masks];
        table[0] = empty;
        let (_, cell, start) = &prefixes[tanker];
        visit_eod_sweeps(prob, *cell, *start, &patrols[..len], cells, ready, fuel,
            0, 0, &[0; MAX_AGENTS], 0, &mut |mask, value, path| {
                let row = &mut table[mask as usize];
                if value > row.value {
                    row.value = value;
                    row.len = path.len();
                    row.visits[..path.len()].copy_from_slice(path);
                }
            });
        table
    };
    let left = build(0);
    let mut right = build(1);
    let generated = started.map(|_| Instant::now());
    for bit in 0..len {
        for mask in 0..n_masks {
            if mask & (1 << bit) != 0 {
                let less = right[mask ^ (1 << bit)];
                if less.value > right[mask].value {
                    right[mask] = less;
                }
            }
        }
    }
    let all = n_masks - 1;
    let mut best = [empty; 2];
    for (mask, &sweep) in left.iter().enumerate() {
        let other = right[all ^ mask];
        if sweep.value + other.value > best[0].value + best[1].value {
            best = [sweep, other];
        }
    }
    if let Some((started, generated)) = started.zip(generated) {
        eprintln!(
            "[tanker-eod] day={} targets={len} generation_ns={} merge_ns={}",
            prob.current_day,
            generated.duration_since(started).as_nanos(),
            generated.elapsed().as_nanos(),
        );
    }
    best
}

fn joint_eod_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("HEXUDON_JOINT_EOD").as_deref() != Some("0".as_ref()))
}

fn dfs_eod_sweep_offroad(
    prob: &SolverProblem,
    cur_c: i32,
    cur_t: i32,
    avail: &[usize],
    p_cell: &[i32; MAX_AGENTS],
    p_t: &[i32; MAX_AGENTS],
    p_f: &[i32; MAX_AGENTS],
    vis_mask: u8,
    cur_val: i64,
    seq: &[usize; MAX_AGENTS],
    seq_len: usize,
    best_val: &mut i64,
    best_seq: &mut [usize; MAX_AGENTS],
    best_len: &mut usize,
) {
    if seq_len > 0 {
        let mut eff_val = cur_val;
        if prob.grid.is_road[cur_c as usize] != 0 && cur_t >= prob.day_steps {
            eff_val -= 25_000;
        }
        if eff_val > *best_val {
            *best_val = eff_val;
            *best_len = seq_len;
            best_seq[..seq_len].copy_from_slice(&seq[..seq_len]);
        }
    }
    for idx in 0..avail.len() {
        if (vis_mask & (1u8 << idx)) != 0 {
            continue;
        }
        let aid = avail[idx];
        let end_c = p_cell[aid];
        let stop_t = p_t[aid];
        let ds = prob.p_steps(3, cur_c, end_c);
        if ds >= INF_DIST {
            continue;
        }
        let arr_tk = cur_t + ds;
        let t_meet = 1.max(arr_tk.max(stop_t));
        if t_meet > prob.day_steps {
            continue;
        }
        if prob.num_tankers == 1
            && !prob.is_last_day
            && prob.next_day_steps <= 72
            && prob.grid.w >= 20
            && (p_f[aid] >= prob.starve_fuel_line
                || (prob.matheuristic_mode && prob.next_day_steps <= 68 && p_f[aid] >= 12))
        {
            let max_hub_d = if prob.matheuristic_mode && prob.next_day_steps <= 70 {
                let hungry_line = if prob.current_day >= 2 {
                    (prob.danger_fuel_line + 14).min(44)
                } else {
                    prob.danger_fuel_line
                };
                if p_f[aid] < hungry_line {
                    (prob.grid.w * 2) / 5
                } else {
                    prob.grid.w / 5
                }
            } else if prob.next_day_steps <= 70 {
                prob.grid.w / 4
            } else {
                (prob.grid.w * 7) / 20
            };
            let d_hub = crate::solver::hex_cell_dist(prob.grid.w, end_c, prob.tanker_hub_cell);
            let req_ret = (d_hub - max_hub_d).max(0) * 2;
            if t_meet + req_ret > prob.day_steps {
                continue;
            }
        }
        if prob.grid.is_road[end_c as usize] != 0 && arr_tk < t_meet {
            continue;
        }
        let mut gain = 0i64;
        let mut co_mask = 0u8;
        let hungry_line = if prob.current_day >= 2 {
            (prob.danger_fuel_line + 14).min(44)
        } else {
            prob.danger_fuel_line.max(40)
        };
        for j in 0..avail.len() {
            if (vis_mask & (1u8 << j)) == 0 {
                let aj = avail[j];
                if p_cell[aj] == end_c && p_t[aj] <= t_meet {
                    let deficit = (prob.fuel_limit - p_f[aj]).max(0) as i64;
                    let mult = if p_f[aj] < prob.starve_fuel_line {
                        1_800
                    } else if p_f[aj] < hungry_line {
                        if prob.current_day >= 2 { 580 } else { 520 }
                    } else {
                        140
                    };
                    gain += deficit * mult;
                    co_mask |= 1u8 << j;
                }
            }
        }
        if co_mask == 0 {
            continue;
        }
        let mut nxt_seq = *seq;
        nxt_seq[seq_len] = aid;
        dfs_eod_sweep_offroad(
            prob,
            end_c,
            t_meet,
            avail,
            p_cell,
            p_t,
            p_f,
            vis_mask | co_mask,
            cur_val + gain,
            &nxt_seq,
            seq_len + 1,
            best_val,
            best_seq,
            best_len,
        );
    }
}

fn run_multi_tanker_eod_sweep(
    prob: &SolverProblem,
    tk_prefixes: &[TankerPrefix],
    p_cell: &[i32; MAX_AGENTS],
    p_stop_t: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
) -> (Vec<Vec<(i32, i32)>>, [bool; MAX_AGENTS]) {
    emit_tanker_eod_sweep(prob, tk_prefixes, p_cell, p_stop_t, p_pre_f, joint_eod_enabled(), false)
}

fn emit_tanker_eod_sweep(
    prob: &SolverProblem,
    tk_prefixes: &[TankerPrefix],
    p_cell: &[i32; MAX_AGENTS],
    p_stop_t: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
    joint: bool,
    offroad_only: bool,
) -> (Vec<Vec<(i32, i32)>>, [bool; MAX_AGENTS]) {
    let mut claimed = [false; MAX_AGENTS];
    let mut tk_plans = Vec::with_capacity(prob.num_tankers);
    let joint_plan = (joint && !offroad_only && tk_prefixes.len() == 2)
        .then(|| pair_eod_sweeps(prob, tk_prefixes, p_cell, p_stop_t, p_pre_f));

    for (ti, (pref_acts, start_c, start_t)) in tk_prefixes.iter().enumerate() {
        let mut acts = pref_acts.clone();
        let mut tc = *start_c;
        let mut tt = *start_t;

        if tt < prob.day_steps {
            let mut avail = [0usize; MAX_AGENTS];
            let mut avail_len = 0usize;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if !claimed[aid] && (prob.fuel_limit - p_pre_f[aid]) > 2 {
                    avail[avail_len] = aid;
                    avail_len += 1;
                }
            }

            let mut best_val = 0i64;
            let mut best_seq = [0usize; MAX_AGENTS];
            let mut best_len = 0usize;
            if let Some(pair) = joint_plan {
                best_seq = pair[ti].visits;
                best_len = pair[ti].len;
            } else if avail_len > 0 && avail_len <= 8 {
                let empty_seq = [0usize; MAX_AGENTS];
                if offroad_only {
                    dfs_eod_sweep_offroad(
                        prob,
                        tc,
                        tt,
                        &avail[..avail_len],
                        p_cell,
                        p_stop_t,
                        p_pre_f,
                        0u8,
                        0i64,
                        &empty_seq,
                        0usize,
                        &mut best_val,
                        &mut best_seq,
                        &mut best_len,
                    );
                } else {
                    dfs_eod_sweep(
                        prob,
                        tc,
                        tt,
                        &avail[..avail_len],
                        p_cell,
                        p_stop_t,
                        p_pre_f,
                        0u8,
                        0i64,
                        &empty_seq,
                        0usize,
                        &mut best_val,
                        &mut best_seq,
                        &mut best_len,
                    );
                }
            }

            for (seq_idx, &aid) in best_seq[..best_len].iter().enumerate() {
                if claimed[aid] {
                    continue;
                }
                let target_c = p_cell[aid];
                let stop_t = p_stop_t[aid];
                if offroad_only {
                    while tc != target_c && acts.len() < ACT_SAFE_CAP {
                        let d = prob.p_dir(3, tc, target_c);
                        if d < 0 {
                            break;
                        }
                        let cu = tc as usize;
                        let sc = prob.grid.step_cost[cu] as i32;
                        let nb = prob.grid.neigh[cu][d as usize];
                        if nb < 0 || tt + sc > prob.day_steps {
                            break;
                        }
                        acts.push((0, d as i32));
                        tt += sc;
                        tc = nb;
                    }
                } else {
                    let earliest_m = stop_t.max(tt + prob.t_steps(tc, target_c)).min(prob.day_steps);
                    let dl = if seq_idx + 1 == best_len {
                        if prob.matheuristic_mode
                            && prob.current_day >= 2
                            && prob.num_tankers == 1
                            && !prob.is_last_day
                            && prob.next_day_steps <= 72
                            && prob.tanker_hub_cell >= 0
                        {
                            let ret_s = (crate::solver::hex_cell_dist(
                                prob.grid.w,
                                target_c,
                                prob.tanker_hub_cell,
                            ) - prob.grid.w / 5)
                                .max(0)
                                * 2;
                            (prob.day_steps - ret_s).max(earliest_m).min(prob.day_steps)
                        } else {
                            prob.day_steps
                        }
                    } else {
                        earliest_m
                    };
                    tc = append_tk_path_vec(prob, tc, target_c, dl, &mut tt, &mut acts);
                }
                if tc == target_c {
                    let t_meet = 1.max(tt.max(stop_t));
                    if t_meet <= prob.day_steps {
                        if tt < t_meet {
                            push_coalesced_act(&mut acts, 1, t_meet - tt);
                            tt = t_meet;
                        }
                        for &aj in &avail[..avail_len] {
                            if !claimed[aj] && p_cell[aj] == target_c && p_stop_t[aj] <= t_meet {
                                claimed[aj] = true;
                            }
                        }
                    }
                }
            }

            if !prob.is_last_day {
                stage_tanker_eod_vec(prob, &mut tc, &mut tt, &mut acts, &claimed, p_cell, p_pre_f);
                escape_road_at_eod_tk(prob, &mut tc, &mut tt, &mut acts);
            }
        }
        tk_plans.push(acts);
    }

    (tk_plans, claimed)
}

fn build_late_aligned_eod_sweep(prob: &SolverProblem, base_plan: &FlatPlan) -> Option<FlatPlan> {
    if prob.is_last_day || prob.num_tankers == 0 || prob.num_patrols == 0 {
        return None;
    }
    let tr0 = simulate_prob_trace(prob, base_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 1 {
        return None;
    }

    let mut base_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(base_plan, a))
        .collect();

    let mut p_moves: Vec<Vec<(i32, i32)>> = vec![Vec::new(); MAX_AGENTS];
    let mut p_end_c = [0i32; MAX_AGENTS];
    let mut p_stop_t = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let (mv, ec, st) = extract_move_prefix_info(prob, aid, &base_acts[aid], &tr0);
        p_moves[aid] = mv;
        p_end_c[aid] = ec;
        p_stop_t[aid] = st;
    }

    let t_lock = required_tanker_prefixes(prob, &tr0, &p_stop_t);

    let mut tk_prefixes = Vec::with_capacity(prob.num_tankers);
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        tk_prefixes.push(extract_step_aligned_prefix(
            &prob.grid,
            prob.agent_cell[tid],
            &base_acts[tid],
            t_lock[ti],
        ));
    }

    let mut p_pre_f = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        p_pre_f[aid] = compute_pre_eod_fuel(prob, aid, &p_moves[aid], p_stop_t[aid], &t_lock, &tr0);
    }

    let mut claimed = [false; MAX_AGENTS];
    let mut any_delayed = false;

    for (ti, (pref_acts, start_c, start_t)) in tk_prefixes.iter().enumerate() {
        let tc0 = *start_c;
        let tt0 = *start_t;
        if tt0 >= prob.day_steps {
            continue;
        }
        let mut avail = [0usize; MAX_AGENTS];
        let mut avail_len = 0usize;
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            if !claimed[aid] && (prob.fuel_limit - p_pre_f[aid]) > 2 {
                avail[avail_len] = aid;
                avail_len += 1;
            }
        }
        let mut best_val = 0i64;
        let mut best_seq = [0usize; MAX_AGENTS];
        let mut best_len = 0usize;
        if avail_len > 0 && avail_len <= 8 {
            let empty_seq = [0usize; MAX_AGENTS];
            dfs_eod_sweep(
                prob,
                tc0,
                tt0,
                &avail[..avail_len],
                &p_end_c,
                &p_stop_t,
                &p_pre_f,
                0u8,
                0i64,
                &empty_seq,
                0usize,
                &mut best_val,
                &mut best_seq,
                &mut best_len,
            );
        }
        if best_len == 0 {
            continue;
        }

        let (wait_c, pre_dir, pre_step) = if prob.grid.is_road[tc0 as usize] == 0 {
            (tc0, -1i32, 0i32)
        } else {
            let sc_u = prob.grid.step_cost[tc0 as usize] as i32;
            let mut best_nb: Option<(i32, i32, i32)> = None;
            if tt0 + sc_u <= prob.day_steps {
                for d in 0..6 {
                    let nb = prob.grid.neigh[tc0 as usize][d];
                    if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                        let sc_nb = prob.grid.step_cost[nb as usize] as i32;
                        if best_nb.map_or(true, |(_, _, b)| sc_nb < b) {
                            best_nb = Some((nb, d as i32, sc_nb));
                        }
                    }
                }
            }
            if let Some((nb, d, _)) = best_nb {
                (nb, d, sc_u)
            } else {
                (tc0, -1i32, 0i32)
            }
        };

        let sim_delay = |delay: i32| -> Option<(Vec<(i32, i32)>, [bool; MAX_AGENTS])> {
            let mut acts = pref_acts.clone();
            let mut tc = tc0;
            let mut tt = tt0;
            if delay > 0 {
                if prob.grid.is_road[wait_c as usize] != 0 {
                    return None;
                }
                if pre_dir >= 0 {
                    acts.push((0, pre_dir));
                    tt += pre_step;
                    tc = wait_c;
                }
                push_coalesced_act(&mut acts, 1, delay);
                tt += delay;
            }
            let mut loc_claimed = claimed;
            for (seq_idx, &aid) in best_seq[..best_len].iter().enumerate() {
                if loc_claimed[aid] {
                    continue;
                }
                let target_c = p_end_c[aid];
                let stop_t = p_stop_t[aid];
                let dl = if seq_idx + 1 == best_len {
                    prob.day_steps
                } else {
                    stop_t.max(tt + prob.t_steps(tc, target_c)).min(prob.day_steps)
                };
                tc = append_tk_path_vec(prob, tc, target_c, dl, &mut tt, &mut acts);
                if tc != target_c {
                    return None;
                }
                let t_meet = 1.max(tt.max(stop_t));
                if t_meet > prob.day_steps {
                    return None;
                }
                if tt < t_meet {
                    push_coalesced_act(&mut acts, 1, t_meet - tt);
                    tt = t_meet;
                }
                for &aj in &avail[..avail_len] {
                    if !loc_claimed[aj] && p_end_c[aj] == target_c && p_stop_t[aj] <= t_meet {
                        loc_claimed[aj] = true;
                    }
                }
            }
            let ended_on_road = prob.grid.is_road[tc as usize] != 0;
            if ended_on_road {
                escape_road_at_eod_tk(prob, &mut tc, &mut tt, &mut acts);
                if delay > 0 && prob.grid.is_road[tc as usize] != 0 {
                    return None;
                }
            }
            if tt > prob.day_steps {
                return None;
            }
            for &aid in &best_seq[..best_len] {
                if !loc_claimed[aid] {
                    return None;
                }
            }
            Some((acts, loc_claimed))
        };

        let Some((mut best_acts_ti, mut best_claimed_ti)) = sim_delay(0) else {
            continue;
        };
        let mut reserve_stage = 0i32;
        let end_sweep_c = p_end_c[best_seq[best_len - 1]];
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            if !best_claimed_ti[aid] && p_pre_f[aid] < prob.danger_fuel_line {
                let d_after = prob.t_steps(end_sweep_c, p_end_c[aid]);
                if d_after < INF_DIST {
                    reserve_stage = reserve_stage.max(d_after.min(18));
                }
            }
        }
        if prob.num_tankers == 1
            && !prob.is_last_day
            && prob.next_day_steps <= 74
            && prob.grid.w >= 20
        {
            if prob.matheuristic_mode && prob.next_day_steps <= 70 && prob.grid.w >= 24 {
                let mut pc_stg = [0i32; MAX_AGENTS];
                let mut pf_stg = [0i32; MAX_AGENTS];
                for pi in 0..prob.num_patrols {
                    let aid_p = prob.patrol_ids[pi];
                    pc_stg[pi] = p_end_c[aid_p];
                    pf_stg[pi] = if best_claimed_ti[aid_p] {
                        prob.fuel_limit
                    } else {
                        p_pre_f[aid_p]
                    };
                }
                let stg_t = pick_eod_tanker_stage_target(
                    prob,
                    end_sweep_c,
                    &pc_stg[..prob.num_patrols],
                    &pf_stg[..prob.num_patrols],
                );
                let tgt_c = if stg_t >= 0 { stg_t } else { prob.tanker_hub_cell };
                if tgt_c >= 0 {
                    let d_stg = crate::solver::hex_cell_dist(prob.grid.w, end_sweep_c, tgt_c);
                    reserve_stage = reserve_stage.max((d_stg * 2).min(28));
                }
            } else {
                let max_hub_d = if prob.next_day_steps <= 70 {
                    prob.grid.w / 4
                } else {
                    (prob.grid.w * 7) / 20
                };
                let d_hub = crate::solver::hex_cell_dist(prob.grid.w, end_sweep_c, prob.tanker_hub_cell);
                let hub_ret = ((d_hub - max_hub_d).max(0) * 2).min(34);
                reserve_stage = reserve_stage.max(hub_ret);
            }
        }
        let mut best_d = 0i32;
        if prob.grid.is_road[wait_c as usize] == 0 {
            let mut lo = 1i32;
            let mut hi = (prob.day_steps - tt0 - pre_step - reserve_stage).max(0);
            while lo <= hi {
                let mid = (lo + hi) / 2;
                if let Some((acts_m, cl_m)) = sim_delay(mid) {
                    best_d = mid;
                    best_acts_ti = acts_m;
                    best_claimed_ti = cl_m;
                    lo = mid + 1;
                } else {
                    hi = mid - 1;
                }
            }
        }
        if !prob.is_last_day {
            let tid = prob.tanker_ids[ti];
            let mut tc_end = prob.agent_cell[tid];
            let mut tt_end = 0i32;
            for &(k, v) in &best_acts_ti {
                if k == 0 {
                    let sc = prob.grid.step_cost[tc_end as usize] as i32;
                    let nb = prob.grid.neigh[tc_end as usize][v as usize];
                    if nb < 0 {
                        break;
                    }
                    tt_end += sc;
                    tc_end = nb;
                } else {
                    tt_end += v;
                }
            }
            let tc_before = tc_end;
            stage_tanker_eod_vec(
                prob,
                &mut tc_end,
                &mut tt_end,
                &mut best_acts_ti,
                &best_claimed_ti,
                &p_end_c,
                &p_pre_f,
            );
            escape_road_at_eod_tk(prob, &mut tc_end, &mut tt_end, &mut best_acts_ti);
            if tc_end != tc_before {
                any_delayed = true;
            }
        }
        claimed = best_claimed_ti;
        base_acts[prob.tanker_ids[ti]] = best_acts_ti;
        if best_d >= 3 {
            any_delayed = true;
        }
    }

    if !any_delayed {
        return None;
    }
    pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &base_acts,
    )
}

pub fn upgrade_tanker_sweep_and_chase(prob: &SolverProblem, base_plan: &FlatPlan) -> Vec<FlatPlan> {
    if prob.num_tankers == 0 || prob.num_patrols == 0 {
        return Vec::new();
    }
    let tr0 = simulate_prob_trace(prob, base_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 1 {
        return Vec::new();
    }

    let base_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(base_plan, a))
        .collect();

    let mut p_moves: Vec<Vec<(i32, i32)>> = vec![Vec::new(); MAX_AGENTS];
    let mut p_end_c = [0i32; MAX_AGENTS];
    let mut p_stop_t = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let (mv, ec, st) = extract_move_prefix_info(prob, aid, &base_acts[aid], &tr0);
        p_moves[aid] = mv;
        p_end_c[aid] = ec;
        p_stop_t[aid] = st;
    }

    let t_lock = required_tanker_prefixes(prob, &tr0, &p_stop_t);

    let mut tk_prefixes = Vec::with_capacity(prob.num_tankers);
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        tk_prefixes.push(extract_step_aligned_prefix(
            &prob.grid,
            prob.agent_cell[tid],
            &base_acts[tid],
            t_lock[ti],
        ));
    }

    let mut p_pre_f = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        p_pre_f[aid] = compute_pre_eod_fuel(prob, aid, &p_moves[aid], p_stop_t[aid], &t_lock, &tr0);
    }

    let mut out_variants = Vec::new();

    // Keep the greedy sweep when testing the joint schedule over parked patrols,
    // plus an off-road-clean EOD sweep (`offroad_only = true`) so fragile-road days never forfeit EOD refuels!
    let compare_joint = prob.num_tankers == 2 && joint_eod_enabled();
    let try_clean_offroad = prob.has_tanker_detour_paths()
        && !prob.is_last_day
        && (prob.fragile_roads || prob.eve_of_bottleneck);
    let mut sweep_configs: Vec<(bool, bool)> = vec![(false, false)];
    if compare_joint {
        sweep_configs.push((true, false));
    }
    if try_clean_offroad {
        sweep_configs.push((false, true));
    }
    for (joint, offroad_only) in sweep_configs {
        let (swept, _) = emit_tanker_eod_sweep(
            prob,
            &tk_prefixes,
            &p_end_c,
            &p_stop_t,
            &p_pre_f,
            joint,
            offroad_only,
        );
        let mut acts = base_acts.clone();
        for (ti, actions) in swept.into_iter().enumerate() {
            acts[prob.tanker_ids[ti]] = actions;
        }
        if let Some(plan) = pack_and_pad_plan(
            &prob.grid, prob.num_agents, prob.day_steps, &prob.agent_cell[..prob.num_agents], &acts,
        ) {
            if compare_joint && joint {
                let started = trace_joint_eod().then(Instant::now);
                let valid = simulate_prob_trace(prob, &plan).valid;
                if let Some(started) = started {
                    eprintln!(
                        "[tanker-eod] day={} joint={joint} strict_ns={} valid={valid}",
                        prob.current_day,
                        started.elapsed().as_nanos(),
                    );
                }
                if !valid {
                    continue;
                }
            }
            out_variants.push(plan);
        }
    }

    // Variant B: Dynamic in-flight intercept along t = t_lock+1 .. day_steps + post-chase dfs_eod_sweep
    // Precompute cumulative fuel burned by each patrol up to step t along its fixed move prefix
    let ds_u = prob.day_steps as usize;
    let mut rem_burn_after: Vec<Vec<i32>> = vec![Vec::new(); MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let mut burn_at = vec![0i32; ds_u + 1];
        let mut cur_c = prob.agent_cell[aid];
        let mut cur_t = 0i32;
        for &(k, v) in &p_moves[aid] {
            if k == 1 {
                cur_t += v.max(1);
            } else if k == 0 {
                let cu = cur_c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][v as usize];
                if nb < 0 || (cur_t + sc) as usize > ds_u {
                    break;
                }
                cur_t += sc;
                burn_at[cur_t as usize] += fc;
                cur_c = nb;
            }
        }
        for t in (0..ds_u).rev() {
            burn_at[t] += burn_at[t + 1];
        }
        rem_burn_after[aid] = burn_at;
    }

    // Variant B: Exact 2-Stage Non-Jamming Mid-Day Intercept + EOD Sweep Optimizer
    // Evaluates non-road mid-route patrol checkpoints `(aid1, t1, mc1)` -> optional `(aid2, t2, mc2)`
    // COUPLED with the subsequent `dfs_eod_sweep` so a single Tanker refills 1-2 patrols mid-day AND
    // 1-2 patrols at EOD instead of sleeping until EOD and only refueling 1 patrol!
    let mut mid_cands: Vec<(usize, i32, i32, i32)> = Vec::with_capacity(64);
    let strict_no_road_wait = prob.fragile_roads || prob.eve_of_bottleneck;
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let t_hi = (p_stop_t[aid] - 2).min(prob.day_steps - 2);
        if t_hi < 4 || prob.fuel_limit - p_pre_f[aid] <= 6 {
            continue;
        }
        for t in 4..=t_hi {
            let mc = tr0.trace_cells[t as usize][aid];
            let nxt_c = tr0.trace_cells[(t + 1) as usize][aid];
            // Sample departure ticks from each cell (plus periodic ticks during waits)
            if mc == nxt_c && (t & 1) != 0 && t != t_hi {
                continue;
            }
            if strict_no_road_wait
                && prob.grid.is_road[mc as usize] != 0
                && !(prob.matheuristic_mode && prob.day_steps <= 68 && prob.grid.step_cost[mc as usize] == 1)
            {
                continue;
            }
            let eod_f = (prob.fuel_limit - rem_burn_after[aid][t as usize]).max(0);
            if eod_f - p_pre_f[aid] >= 8 {
                mid_cands.push((aid, t, mc, eod_f));
            }
        }
    }

    if !mid_cands.is_empty() && !prob.is_last_day {
        let eval_post_sweep_fuels = |tc_cur: i32, tt_cur: i32, base_f: &[i32; MAX_AGENTS]| -> (i64, i32) {
            let mut avail = [0usize; MAX_AGENTS];
            let mut alen = 0usize;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if prob.fuel_limit - base_f[aid] > 2 {
                    avail[alen] = aid;
                    alen += 1;
                }
            }
            let mut b_val = 0i64;
            let mut b_seq = [0usize; MAX_AGENTS];
            let mut b_len = 0usize;
            if tt_cur < prob.day_steps && alen > 0 && alen <= 8 {
                let empty_seq = [0usize; MAX_AGENTS];
                dfs_eod_sweep(
                    prob,
                    tc_cur,
                    tt_cur,
                    &avail[..alen],
                    &p_end_c,
                    &p_stop_t,
                    base_f,
                    0u8,
                    0i64,
                    &empty_seq,
                    0usize,
                    &mut b_val,
                    &mut b_seq,
                    &mut b_len,
                );
            }
            let mut end_f = *base_f;
            let mut cur_c = tc_cur;
            let mut cur_t = tt_cur;
            for &aid in &b_seq[..b_len] {
                let dst = p_end_c[aid];
                let d = prob.t_steps(cur_c, dst);
                if d >= INF_DIST {
                    break;
                }
                let tm = 1.max((cur_t + d).max(p_stop_t[aid]));
                if tm > prob.day_steps {
                    break;
                }
                cur_c = dst;
                cur_t = tm;
                for &aj in &avail[..alen] {
                    if p_end_c[aj] == dst && p_stop_t[aj] <= tm {
                        end_f[aj] = prob.fuel_limit;
                    }
                }
            }
            let mut sum_u = 0i64;
            let mut min_f = prob.fuel_limit;
            let tight_auto = prob.current_day >= 2 && prob.horizon_min_steps <= 70 && prob.grid.w >= 24;
            for pi in 0..prob.num_patrols {
                let aid_p = prob.patrol_ids[pi];
                let f = end_f[aid_p];
                if f < min_f {
                    min_f = f;
                }
                let eff_dl = if tight_auto {
                    let d_tk = crate::solver::hex_cell_dist(prob.grid.w, p_end_c[aid_p], cur_c);
                    if d_tk >= 12 {
                        (prob.danger_fuel_line + (d_tk - 10) * 3).min((prob.fuel_limit * 75) / 100)
                    } else {
                        prob.danger_fuel_line
                    }
                } else {
                    prob.danger_fuel_line
                };
                let below_dl = (eff_dl - f).max(0) as i64;
                let below_sl = (prob.safe_fuel_line - f).max(0) as i64;
                sum_u += (f as i64) * 2_400 - below_dl * 28_000 - below_sl * 3_500;
            }
            let hub_pen = if prob.matheuristic_mode
                && prob.num_tankers == 1
                && prob.next_day_steps <= 70
                && prob.grid.w >= 24
                && prob.tanker_hub_cell >= 0
            {
                let d_hub_rem = (crate::solver::hex_cell_dist(prob.grid.w, cur_c, prob.tanker_hub_cell)
                    - (prob.day_steps - cur_t).max(0) / 2)
                    .max(0);
                ((d_hub_rem - prob.grid.w / 5).max(0) as i64) * 38_000
            } else {
                0
            };
            (sum_u + (min_f as i64) * 22_000 - hub_pen, min_f)
        };

        // Optimize per Tanker (exact 1-hit + 2-hit lookahead coupled with EOD sweep)
        for mode_min_f in [false, true] {
            let mut cand_prefixes = tk_prefixes.clone();
            let mut cand_pre_f = p_pre_f;
            let mut any_hit = false;

            for ti in 0..prob.num_tankers {
                let (_, tc0, tt0) = cand_prefixes[ti];
                if tt0 >= prob.day_steps - 6 {
                    continue;
                }
                let (base_u, base_min_f) = eval_post_sweep_fuels(tc0, tt0, &cand_pre_f);
                let mut best_plan_hits: Vec<(i32, i32)> = Vec::new();
                let mut best_key = if mode_min_f {
                    (base_min_f as i64, base_u)
                } else {
                    (base_u, base_min_f as i64)
                };
                let mut best_f_after = cand_pre_f;

                let mut top1: Vec<(i64, usize, [i32; MAX_AGENTS])> = Vec::with_capacity(mid_cands.len());
                for (ci, &(aid1, t1, mc1, _)) in mid_cands.iter().enumerate() {
                    if t1 <= tt0 {
                        continue;
                    }
                    let dt1 = prob.t_steps(tc0, mc1);
                    if dt1 >= INF_DIST || tt0 + dt1 > t1 {
                        continue;
                    }
                    if prob.grid.is_road[mc1 as usize] != 0 && tt0 + dt1 < t1 {
                        continue;
                    }
                    let mut f1 = cand_pre_f;
                    for pi in 0..prob.num_patrols {
                        let aj = prob.patrol_ids[pi];
                        if tr0.trace_cells[t1 as usize][aj] == mc1 && t1 < p_stop_t[aj] {
                            let nf = (prob.fuel_limit - rem_burn_after[aj][t1 as usize]).max(0);
                            if nf > f1[aj] {
                                f1[aj] = nf;
                            }
                        }
                    }
                    if f1[aid1] <= cand_pre_f[aid1] + 6 {
                        continue;
                    }
                    let (u1, mf1) = eval_post_sweep_fuels(mc1, t1, &f1);
                    let k1 = if mode_min_f { (mf1 as i64, u1) } else { (u1, mf1 as i64) };
                    if k1 > best_key {
                        best_key = k1;
                        best_plan_hits.clear();
                        best_plan_hits.push((t1, mc1));
                        best_f_after = f1;
                    }
                    top1.push((u1, ci, f1));
                }

                top1.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                for &(_, ci1, ref f1) in top1.iter().take(8) {
                    let (aid1, t1, mc1, _) = mid_cands[ci1];
                    for &(aid2, t2, mc2, _) in &mid_cands {
                        if aid2 == aid1 || t2 <= t1 + 2 {
                            continue;
                        }
                        let dt2 = prob.t_steps(mc1, mc2);
                        if dt2 >= INF_DIST || t1 + dt2 > t2 {
                            continue;
                        }
                        if prob.grid.is_road[mc2 as usize] != 0 && t1 + dt2 < t2 {
                            continue;
                        }
                        let mut f2 = *f1;
                        for pi in 0..prob.num_patrols {
                            let aj = prob.patrol_ids[pi];
                            if tr0.trace_cells[t2 as usize][aj] == mc2 && t2 < p_stop_t[aj] {
                                let nf = (prob.fuel_limit - rem_burn_after[aj][t2 as usize]).max(0);
                                if nf > f2[aj] {
                                    f2[aj] = nf;
                                }
                            }
                        }
                        if f2[aid2] <= f1[aid2] + 6 {
                            continue;
                        }
                        let (u2, mf2) = eval_post_sweep_fuels(mc2, t2, &f2);
                        let k2 = if mode_min_f { (mf2 as i64, u2) } else { (u2, mf2 as i64) };
                        if k2 > best_key {
                            best_key = k2;
                            best_plan_hits.clear();
                            best_plan_hits.push((t1, mc1));
                            best_plan_hits.push((t2, mc2));
                            best_f_after = f2;
                        }
                    }
                }

                if !best_plan_hits.is_empty() {
                    let (ref mut acts_tk, ref mut tc, ref mut tt) = cand_prefixes[ti];
                    let mut ok = true;
                    for &(t_hit, mc_hit) in &best_plan_hits {
                        *tc = append_tk_path_vec(prob, *tc, mc_hit, t_hit, tt, acts_tk);
                        if *tc != mc_hit || *tt > t_hit {
                            ok = false;
                            break;
                        }
                        if *tt < t_hit {
                            push_coalesced_act(acts_tk, 1, t_hit - *tt);
                            *tt = t_hit;
                        }
                    }
                    if ok {
                        cand_pre_f = best_f_after;
                        any_hit = true;
                    }
                }
            }

            if any_hit {
                let (swept_b, _) =
                    run_multi_tanker_eod_sweep(prob, &cand_prefixes, &p_end_c, &p_stop_t, &cand_pre_f);
                let mut acts_b = base_acts.clone();
                for ti in 0..prob.num_tankers {
                    acts_b[prob.tanker_ids[ti]] = swept_b[ti].clone();
                }
                if let Some(plan_b) = pack_and_pad_plan(
                    &prob.grid,
                    prob.num_agents,
                    prob.day_steps,
                    &prob.agent_cell[..prob.num_agents],
                    &acts_b,
                ) {
                    out_variants.push(plan_b);
                }
            }
        }

        // Variant B2: Pre-`t_lock` Free Idle-Window Detour!
        // When a Tanker has a single late mandatory mid-day refuel `(t_req, c_req)` (e.g. t=58 on a 65s day),
        // `t_lock` locks `0..58` even if the Tanker sat idle for 40 steps! Top up 1..2 other patrols EN ROUTE
        // to `(t_req, c_req)` whenever `t_start -> mc_pre -> c_req` still meets `t_req` on time!
        for ti in 0..prob.num_tankers {
            let tid = prob.tanker_ids[ti];
            let mut req_evs: Vec<(i32, i32, usize)> = Vec::new();
            for t in 1..tr0.trace_cells.len() {
                for &patrol in &prob.patrol_ids[..prob.num_patrols] {
                    if t as i32 >= p_stop_t[patrol] {
                        continue;
                    }
                    let cell = tr0.trace_cells[t][patrol];
                    let before = tr0.trace_cells[t - 1][patrol];
                    let spent = if cell == before {
                        0
                    } else {
                        i32::from(prob.grid.fuel_cost[before as usize])
                    };
                    if tr0.trace_fuels[t][patrol] > tr0.trace_fuels[t - 1][patrol] - spent
                        && tr0.trace_cells[t][tid] == cell
                    {
                        if req_evs.last().is_none_or(|&(lt, lc, lp)| lc != cell || lp != patrol || t as i32 > lt + 1) {
                            req_evs.push((t as i32, cell, patrol));
                        } else if let Some(last) = req_evs.last_mut() {
                            last.0 = t as i32;
                        }
                    }
                }
            }
            if req_evs.len() == 1 {
                let (t_req, c_req, p_req) = req_evs[0];
                let tc_start = prob.agent_cell[tid];
                if t_req >= 8 {
                    let (base_u, base_mf) = eval_post_sweep_fuels(c_req, t_req, &p_pre_f);
                    let mut best_pre_key = (base_mf as i64, base_u);
                    let mut best_pre_hits: Vec<(i32, i32)> = Vec::new();
                    let mut best_pre_f = p_pre_f;

                    for (ci1, &(aid1, t1, mc1, _)) in mid_cands.iter().enumerate() {
                        if aid1 == p_req || t1 >= t_req - 1 {
                            continue;
                        }
                        let dt_to = prob.t_steps(tc_start, mc1);
                        let dt_back = prob.t_steps(mc1, c_req);
                        if dt_to >= INF_DIST || dt_back >= INF_DIST || dt_to > t1 || t1 + dt_back > t_req {
                            continue;
                        }
                        if prob.grid.is_road[mc1 as usize] != 0 && dt_to < t1 {
                            continue;
                        }
                        if strict_no_road_wait
                            && prob.grid.is_road[c_req as usize] != 0
                            && t1 + dt_back < t_req
                        {
                            continue;
                        }
                        let mut f1 = p_pre_f;
                        for pi in 0..prob.num_patrols {
                            let aj = prob.patrol_ids[pi];
                            if aj != p_req && tr0.trace_cells[t1 as usize][aj] == mc1 && t1 < p_stop_t[aj] {
                                let nf = (prob.fuel_limit - rem_burn_after[aj][t1 as usize]).max(0);
                                if nf > f1[aj] {
                                    f1[aj] = nf;
                                }
                            }
                        }
                        if f1[aid1] <= p_pre_f[aid1] + 6 {
                            continue;
                        }
                        let (u1, mf1) = eval_post_sweep_fuels(c_req, t_req, &f1);
                        let k1 = (mf1 as i64, u1);
                        if k1 > best_pre_key {
                            best_pre_key = k1;
                            best_pre_hits.clear();
                            best_pre_hits.push((t1, mc1));
                            best_pre_f = f1;
                        }
                        // Optional 2nd pre-hit before `t_req` when slack permits!
                        for &(aid2, t2, mc2, _) in &mid_cands[ci1 + 1..] {
                            if aid2 == p_req || aid2 == aid1 || t2 <= t1 + 2 || t2 >= t_req - 1 {
                                continue;
                            }
                            let dt12 = prob.t_steps(mc1, mc2);
                            let dt2r = prob.t_steps(mc2, c_req);
                            if dt12 >= INF_DIST || dt2r >= INF_DIST || t1 + dt12 > t2 || t2 + dt2r > t_req {
                                continue;
                            }
                            if prob.grid.is_road[mc2 as usize] != 0 && t1 + dt12 < t2 {
                                continue;
                            }
                            if strict_no_road_wait
                                && prob.grid.is_road[c_req as usize] != 0
                                && t2 + dt2r < t_req
                            {
                                continue;
                            }
                            let mut f2 = f1;
                            for pi in 0..prob.num_patrols {
                                let aj = prob.patrol_ids[pi];
                                if aj != p_req && tr0.trace_cells[t2 as usize][aj] == mc2 && t2 < p_stop_t[aj] {
                                    let nf = (prob.fuel_limit - rem_burn_after[aj][t2 as usize]).max(0);
                                    if nf > f2[aj] {
                                        f2[aj] = nf;
                                    }
                                }
                            }
                            if f2[aid2] <= f1[aid2] + 6 {
                                continue;
                            }
                            let (u2, mf2) = eval_post_sweep_fuels(c_req, t_req, &f2);
                            let k2 = (mf2 as i64, u2);
                            if k2 > best_pre_key {
                                best_pre_key = k2;
                                best_pre_hits.clear();
                                best_pre_hits.push((t1, mc1));
                                best_pre_hits.push((t2, mc2));
                                best_pre_f = f2;
                            }
                        }
                    }

                    if !best_pre_hits.is_empty() {
                        let mut acts_pre: Vec<(i32, i32)> = Vec::new();
                        let mut tc_p = tc_start;
                        let mut tt_p = 0i32;
                        let mut ok_p = true;
                        best_pre_hits.push((t_req, c_req));
                        for &(th, mch) in &best_pre_hits {
                            tc_p = append_tk_path_vec(prob, tc_p, mch, th, &mut tt_p, &mut acts_pre);
                            if tc_p != mch || tt_p > th {
                                ok_p = false;
                                break;
                            }
                            if tt_p < th {
                                push_coalesced_act(&mut acts_pre, 1, th - tt_p);
                                tt_p = th;
                            }
                        }
                        if ok_p {
                            let mut mod_pref = tk_prefixes.clone();
                            mod_pref[ti] = (acts_pre, tc_p, tt_p);
                            for &off_r in if try_clean_offroad { &[false, true][..] } else { &[false][..] } {
                                let (swept_p, _) = emit_tanker_eod_sweep(
                                    prob,
                                    &mod_pref,
                                    &p_end_c,
                                    &p_stop_t,
                                    &best_pre_f,
                                    false,
                                    off_r,
                                );
                                let mut acts_out = base_acts.clone();
                                for tk_i in 0..prob.num_tankers {
                                    acts_out[prob.tanker_ids[tk_i]] = swept_p[tk_i].clone();
                                }
                                if let Some(pl_pre) = pack_and_pad_plan(
                                    &prob.grid,
                                    prob.num_agents,
                                    prob.day_steps,
                                    &prob.agent_cell[..prob.num_agents],
                                    &acts_out,
                                ) {
                                    if simulate_prob_trace(prob, &pl_pre).valid {
                                        out_variants.push(pl_pre);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Variant C: Bidirectional halfway rescue for any starving patrol with EOD wait slack
    if !prob.is_last_day {
        let mut hw_p_moves = p_moves.clone();
        let mut hw_p_end_c = p_end_c;
        let mut hw_p_stop_t = p_stop_t;
        let mut hw_p_pre_f = p_pre_f;
        let mut hw_tk_pref = tk_prefixes.clone();
        let mut did_hw = false;

        for ti in 0..prob.num_tankers {
            let (_acts_tk_chk, tc0, tt0) = &hw_tk_pref[ti];
            let rem_tk = prob.day_steps - *tt0;
            if rem_tk <= 0 {
                continue;
            }
            let mut best_hw: Option<(usize, i32, usize)> = None;
            let mut best_gain = 0i64;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if hw_p_pre_f[aid] >= prob.danger_fuel_line {
                    continue;
                }
                let d_direct = prob.t_steps(*tc0, hw_p_end_c[aid]);
                if d_direct < INF_DIST && *tt0 + d_direct <= prob.day_steps {
                    continue;
                }
                let rem_p = prob.day_steps - hw_p_stop_t[aid];
                if rem_p <= 0 || hw_p_moves[aid].len() >= ACT_SAFE_CAP - 8 {
                    continue;
                }
                for s in 0..prob.num_spots + prob.relay_cnt {
                    let mc = if s < prob.num_spots {
                        prob.spot_cell[s]
                    } else {
                        prob.relay_cells[s - prob.num_spots]
                    };
                    if prob.grid.is_road[mc as usize] != 0 {
                        continue;
                    }
                    let dt = prob.t_steps(*tc0, mc);
                    if dt > rem_tk {
                        continue;
                    }
                    for &pm in &[1usize, 3, 0] {
                        let dp = prob.p_steps(pm, hw_p_end_c[aid], mc);
                        let df = prob.p_fuel(pm, hw_p_end_c[aid], mc);
                        if dp < 0 || dp > rem_p || df > hw_p_pre_f[aid] {
                            continue;
                        }
                        let gain = (prob.fuel_limit - hw_p_pre_f[aid]) as i64 * 1_800
                            - (dt as i64) * 20
                            - (dp as i64) * 20
                            - (if pm == 0 { 150 } else { 0 });
                        if gain > best_gain {
                            best_gain = gain;
                            best_hw = Some((aid, mc, pm));
                        }
                    }
                }
            }
            if let Some((hw_aid, hw_mc, hw_pm)) = best_hw {
                let mut cur_p = hw_p_end_c[hw_aid];
                while cur_p != hw_mc && hw_p_moves[hw_aid].len() < ACT_SAFE_CAP {
                    let d = prob.p_dir(hw_pm, cur_p, hw_mc);
                    if d < 0 {
                        break;
                    }
                    let cu = cur_p as usize;
                    let sc = prob.grid.step_cost[cu] as i32;
                    let fc = prob.grid.fuel_cost[cu] as i32;
                    let nb = prob.grid.neigh[cu][d as usize];
                    if nb < 0 || hw_p_stop_t[hw_aid] + sc > prob.day_steps || hw_p_pre_f[hw_aid] < fc {
                        break;
                    }
                    hw_p_moves[hw_aid].push((0, d as i32));
                    hw_p_stop_t[hw_aid] += sc;
                    hw_p_pre_f[hw_aid] -= fc;
                    cur_p = nb;
                }
                let (ref mut acts_tk, ref mut tc, ref mut tt) = hw_tk_pref[ti];
                let hw_dl = hw_p_stop_t[hw_aid]
                    .max(*tt + prob.t_steps(*tc, hw_mc))
                    .min(prob.day_steps);
                *tc = append_tk_path_vec(prob, *tc, hw_mc, hw_dl, tt, acts_tk);
                if cur_p == hw_mc && *tc == hw_mc {
                    let t_meet = 1.max(hw_p_stop_t[hw_aid].max(*tt));
                    if t_meet <= prob.day_steps {
                        if *tt < t_meet {
                            push_coalesced_act(acts_tk, 1, t_meet - *tt);
                            *tt = t_meet;
                        }
                        hw_p_end_c[hw_aid] = hw_mc;
                        hw_p_pre_f[hw_aid] = prob.fuel_limit;
                        did_hw = true;
                    }
                }
            }
        }

        if did_hw {
            let (swept_c, _) = run_multi_tanker_eod_sweep(
                prob,
                &hw_tk_pref,
                &hw_p_end_c,
                &hw_p_stop_t,
                &hw_p_pre_f,
            );
            let mut acts_c = base_acts;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                acts_c[aid] = hw_p_moves[aid].clone();
            }
            for ti in 0..prob.num_tankers {
                acts_c[prob.tanker_ids[ti]] = swept_c[ti].clone();
            }
            if let Some(plan_c) = pack_and_pad_plan(
                &prob.grid,
                prob.num_agents,
                prob.day_steps,
                &prob.agent_cell[..prob.num_agents],
                &acts_c,
            ) {
                out_variants.push(plan_c);
            }
        }
    }

    out_variants
}

fn path_touches_road(prob: &SolverProblem, mode: usize, start_c: i32, target_c: i32) -> bool {
    let mut cur = start_c;
    let mut guard = 0usize;
    while cur != target_c && guard < prob.grid.n {
        guard += 1;
        let d = prob.p_dir(mode, cur, target_c);
        if d < 0 {
            return true;
        }
        let nb = prob.grid.neigh[cur as usize][d as usize];
        if nb < 0 {
            return true;
        }
        if prob.grid.is_road[nb as usize] != 0 {
            return true;
        }
        cur = nb;
    }
    cur != target_c
}

fn path_jams_any_road(
    prob: &SolverProblem,
    mode: usize,
    start_c: i32,
    target_c: i32,
    cur_stays: &[i32],
) -> bool {
    let eff_players = (prob.players.max(1)) as f64;
    let mut cur = start_c;
    let mut guard = 0usize;
    while cur != target_c && guard < prob.grid.n {
        guard += 1;
        let d = prob.p_dir(mode, cur, target_c);
        if d < 0 {
            return true;
        }
        let nb = prob.grid.neigh[cur as usize][d as usize];
        if nb < 0 {
            return true;
        }
        let nbu = nb as usize;
        if prob.grid.is_road[nbu] != 0 {
            let prev_c = if prob.current_day >= 2 {
                prob.prev_road_stays[nbu]
            } else {
                0
            };
            let stay_c = cur_stays.get(nbu).copied().unwrap_or(0);
            let add_c = (prob.grid.step_cost[nbu] as i32).max(1);
            if ((prev_c + stay_c + add_c) as f64) / eff_players >= prob.jam_th {
                return true;
            }
        }
        cur = nb;
    }
    cur != target_c
}

fn record_path_road_stays(
    prob: &SolverProblem,
    mode: usize,
    start_c: i32,
    target_c: i32,
    cur_stays: &mut [i32],
) {
    let mut cur = start_c;
    let mut guard = 0usize;
    while cur != target_c && guard < prob.grid.n {
        guard += 1;
        let d = prob.p_dir(mode, cur, target_c);
        if d < 0 {
            break;
        }
        let nb = prob.grid.neigh[cur as usize][d as usize];
        if nb < 0 {
            break;
        }
        let nbu = nb as usize;
        if nbu < cur_stays.len() && prob.grid.is_road[nbu] != 0 {
            cur_stays[nbu] += (prob.grid.step_cost[nbu] as i32).max(1);
        }
        cur = nb;
    }
}

#[allow(clippy::too_many_arguments)]
fn append_mode_leg_tracked(
    prob: &SolverProblem,
    aid: usize,
    start_c: i32,
    target_c: i32,
    mode: usize,
    cur_t: &mut i32,
    cur_f: &mut i32,
    acts: &mut Vec<(i32, i32)>,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
) -> i32 {
    let mut cur = start_c;
    while cur != target_c && acts.len() < ACT_SAFE_CAP {
        let d = prob.p_dir(mode, cur, target_c);
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let fc = prob.grid.fuel_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps || *cur_f < fc {
            break;
        }
        if acts.is_empty() && *cur_t == 0 && sc >= 2 {
            let sp0 = prob.cell_spot[cu];
            if sp0 >= 0 && !agent_vis[aid].get(sp0) && rem_stock[sp0 as usize] > 0 {
                rem_stock[sp0 as usize] -= 1;
                agent_vis[aid].set(sp0);
                cov_chains.set(prob.spot_chain[sp0 as usize]);
            }
        }
        acts.push((0, d as i32));
        *cur_t += sc;
        *cur_f -= fc;
        cur = nb;
        let sp = prob.cell_spot[cur as usize];
        if sp >= 0 && !agent_vis[aid].get(sp) && rem_stock[sp as usize] > 0 {
            rem_stock[sp as usize] -= 1;
            agent_vis[aid].set(sp);
            cov_chains.set(prob.spot_chain[sp as usize]);
        }
    }
    cur
}

pub fn scavenge_patrol_tails(prob: &SolverProblem, base_plan: &FlatPlan) -> Option<FlatPlan> {
    if prob.num_patrols == 0 || prob.num_spots == 0 {
        return None;
    }
    let tr0 = simulate_prob_trace(prob, base_plan);
    if !tr0.valid {
        return None;
    }

    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&tr0.end_spot_stocks[..prob.num_spots]);
    let mut agent_vis = tr0.agent_collected_spots;
    let mut cov_chains = tr0.daily_chain_mask;
    let mut cur_stays = tr0.stays.clone();

    let mut base_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(base_plan, a))
        .collect();

    let mut p_moves: Vec<Vec<(i32, i32)>> = vec![Vec::new(); MAX_AGENTS];
    let mut p_end_c = [0i32; MAX_AGENTS];
    let mut p_stop_t = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let (mv, ec, st) = extract_move_prefix_info(prob, aid, &base_acts[aid], &tr0);
        p_moves[aid] = mv;
        p_end_c[aid] = ec;
        p_stop_t[aid] = st;
    }

    let t_lock = required_tanker_prefixes(prob, &tr0, &p_stop_t);

    let mut tk_prefixes = Vec::with_capacity(prob.num_tankers);
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        tk_prefixes.push(extract_step_aligned_prefix(
            &prob.grid,
            prob.agent_cell[tid],
            &base_acts[tid],
            t_lock[ti],
        ));
    }

    let mut p_pre_f = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        p_pre_f[aid] = compute_pre_eod_fuel(prob, aid, &p_moves[aid], p_stop_t[aid], &t_lock, &tr0);
    }

    let mut changed = false;

    if prob.is_last_day {
        if prob.num_tankers > 0 && tr0.trace_cells.len() > 1 {
            let max_ts = (prob.day_steps - 1).max(0) as usize;
            let lim_ts = max_ts.min(tr0.trace_cells.len() - 1);
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let ec = p_end_c[aid];
                let st = p_stop_t[aid];
                if p_pre_f[aid] >= prob.fuel_limit || (st as usize) > lim_ts {
                    continue;
                }
                let start_scan = (st.max(1)) as usize;
                for ts in start_scan..=lim_ts {
                    let met = (0..prob.num_tankers)
                        .any(|ti| tr0.trace_cells[ts][prob.tanker_ids[ti]] == ec);
                    if met {
                        let t_meet = ts as i32;
                        let post_budget = (prob.day_steps - t_meet).min(prob.fuel_limit);
                        if post_budget > p_pre_f[aid] {
                            if t_meet > st {
                                push_coalesced_act(&mut p_moves[aid], 1, t_meet - st);
                                p_stop_t[aid] = t_meet;
                            }
                            p_pre_f[aid] = prob.fuel_limit;
                        }
                        break;
                    }
                }
            }
        }
        loop {
            let mut round_changed = false;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                loop {
                    let rem_s = prob.day_steps - p_stop_t[aid];
                    let rem_f = p_pre_f[aid];
                    if rem_s < 1 || rem_f < 1 || p_moves[aid].len() >= ACT_SAFE_CAP - 8 {
                        break;
                    }
                    let cur = p_end_c[aid];
                    let mut best_ext: Option<(usize, usize)> = None;
                    let mut best_key = (i32::MIN, i32::MIN, i32::MIN, i32::MIN);
                    for s in 0..prob.num_spots {
                        if rem_stock[s] <= 0 || agent_vis[aid].get(s as i32) {
                            continue;
                        }
                        let dst = prob.spot_cell[s];
                        if dst == cur {
                            continue;
                        }
                        let ch = prob.spot_chain[s];
                        let new_ch = if !cov_chains.get(ch) { 1 } else { 0 };
                        let new_all = if new_ch == 1 && !prob.match_chain_mask.get(ch) {
                            1
                        } else {
                            0
                        };
                        for m in [0usize, 2, 1, 3] {
                            let ds = prob.p_steps(m, cur, dst);
                            let df = prob.p_fuel(m, cur, dst);
                            if ds < INF_DIST && ds <= rem_s && df <= rem_f {
                                let key = (new_all, new_ch, -ds, -df);
                                if key > best_key {
                                    best_key = key;
                                    best_ext = Some((s, m));
                                }
                            }
                        }
                    }
                    let Some((bs, bm)) = best_ext else {
                        break;
                    };
                    let dst = prob.spot_cell[bs];
                    let rc = append_mode_leg_tracked(
                        prob,
                        aid,
                        cur,
                        dst,
                        bm,
                        &mut p_stop_t[aid],
                        &mut p_pre_f[aid],
                        &mut p_moves[aid],
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    if rc == cur {
                        break;
                    }
                    p_end_c[aid] = rc;
                    changed = true;
                    round_changed = true;
                }
            }
            if !round_changed {
                break;
            }
        }
    } else {
        let (_, orig_claimed) = if prob.num_tankers > 0 {
            run_multi_tanker_eod_sweep(prob, &tk_prefixes, &p_end_c, &p_stop_t, &p_pre_f)
        } else {
            (Vec::new(), [false; MAX_AGENTS])
        };
        let keep_thresh = prob.danger_fuel_line.max((prob.fuel_limit * 58) / 100);
        let mut must_keep_claimed = [false; MAX_AGENTS];
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            if orig_claimed[aid] && p_pre_f[aid] < keep_thresh {
                must_keep_claimed[aid] = true;
            }
        }

        let tight_horizon = prob.fuel_limit < 85;
        let max_rounds = if prob.day_steps >= 120 {
            12
        } else if prob.day_steps >= 76 {
            8
        } else {
            4
        };
        let eff_p_scav = (prob.players.max(1)) as f64;
        let udon_scav_w = if prob.eve_of_bottleneck && (prob.jam_th * eff_p_scav <= 2.5) {
            6_000i64
        } else if tight_horizon {
            24_000i64
        } else if prob.fragile_roads {
            if prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75 {
                18_000i64
            } else {
                85_000i64
            }
        } else {
            90_000i64
        };

        for _round in 0..max_rounds {
            let mut round_changed = false;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let rem_s = prob.day_steps - p_stop_t[aid];
                let rem_f = p_pre_f[aid];
                if rem_s < 2 || rem_f < 2 || p_moves[aid].len() >= ACT_SAFE_CAP - 12 {
                    continue;
                }
                let cur_c = p_end_c[aid];
                let mut other_parked_chains = BitMask256::default();
                for qj in 0..prob.num_patrols {
                    let qid = prob.patrol_ids[qj];
                    if qid != aid {
                        let qsp = prob.cell_spot[p_end_c[qid] as usize];
                        if qsp >= 0 {
                            other_parked_chains.set(prob.spot_chain[qsp as usize]);
                        }
                    }
                }
                let cur_sp = prob.cell_spot[cur_c as usize];
                let orig_has_unique_park = cur_sp >= 0
                    && !other_parked_chains.get(prob.spot_chain[cur_sp as usize]);

                // Gather up to 24 nearest stocked spots + any uncovered-chain spots
                let mut s1_cands = Vec::with_capacity(32);
                let near_lim = prob.num_spots.min(24);
                for rk in 0..near_lim {
                    let s = prob.near_spot(cur_c, rk);
                    if rem_stock[s] > 0 && !agent_vis[aid].get(s as i32) && prob.spot_cell[s] != cur_c {
                        s1_cands.push(s);
                    }
                }
                for s in 0..prob.num_spots {
                    if rem_stock[s] > 0
                        && !agent_vis[aid].get(s as i32)
                        && !cov_chains.get(prob.spot_chain[s])
                        && prob.spot_cell[s] != cur_c
                        && !s1_cands.contains(&s)
                    {
                        s1_cands.push(s);
                    }
                }

                // Best move: (s1_cell, spk_cell, m1, m2, is_two_leg)
                let mut best_loop: Option<(i32, i32, usize, usize, bool)> = None;
                let mut best_gain = 0i64;

                for &s1 in &s1_cands {
                    let s1_cell = prob.spot_cell[s1];
                    let s1_chain = prob.spot_chain[s1];

                    let mut park_cells = Vec::with_capacity(14);
                    park_cells.push((s1_cell, s1_chain));
                    if cur_sp >= 0 && cur_c != s1_cell {
                        park_cells.push((cur_c, prob.spot_chain[cur_sp as usize]));
                    }
                    let near_pk_lim = prob.num_spots.min(12);
                    for rk in 0..near_pk_lim {
                        let sp_n = prob.near_spot(s1_cell, rk);
                        let sp_c = prob.spot_cell[sp_n];
                        let sp_ch = prob.spot_chain[sp_n];
                        if !other_parked_chains.get(sp_ch)
                            && !park_cells.iter().any(|&(c, _)| c == sp_c)
                        {
                            park_cells.push((sp_c, sp_ch));
                        }
                    }

                    for &(spk_cell, spk_chain) in &park_cells {
                        let new_has_unique_park = !other_parked_chains.get(spk_chain);
                        if orig_has_unique_park && !new_has_unique_park {
                            continue;
                        }
                        let two_leg = spk_cell != s1_cell;
                        let new_chain_bonus = if !cov_chains.get(s1_chain) {
                            if !prob.match_chain_mask.get(s1_chain) {
                                1_000_000_000i64
                            } else {
                                100_000_000i64
                            }
                        } else {
                            0i64
                        };
                        let is_park_upgrade = new_has_unique_park && !orig_has_unique_park;
                        let eff_p = (prob.players.max(1)) as f64;
                        let hyper_preserve_roads = !prob.is_last_day
                            && (prob.jam_th * eff_p <= 2.5)
                            && prob.horizon_min_steps <= 76
                            && prob.day_steps >= 74;
                        let force_offroad = ((prob.eve_of_bottleneck && (prob.jam_th * eff_p <= 5.2))
                            || hyper_preserve_roads)
                            && new_chain_bonus == 0;
                        let forbid_jam_road = !force_offroad
                            && (prob.fragile_roads || prob.eve_of_bottleneck)
                            && new_chain_bonus == 0
                            && !is_park_upgrade;
                        if forbid_jam_road && prob.grid.is_road[spk_cell as usize] != 0 {
                            continue;
                        }

                        let mode_list: &[usize] = if force_offroad {
                            &[1, 3]
                        } else if forbid_jam_road {
                            &[2, 3, 1, 0]
                        } else {
                            &[0, 2, 1, 3]
                        };

                        // Pick lowest-fuel feasible mode combination (tie-breaking on fewer steps)
                        let mut chosen_leg: Option<(usize, usize, i32, i32)> = None;
                        for &m1 in mode_list {
                            let ds1 = prob.p_steps(m1, cur_c, s1_cell);
                            let df1 = prob.p_fuel(m1, cur_c, s1_cell);
                            if ds1 >= INF_DIST || ds1 > rem_s || df1 > rem_f {
                                continue;
                            }
                            if force_offroad && path_touches_road(prob, m1, cur_c, s1_cell) {
                                continue;
                            }
                            if forbid_jam_road
                                && path_jams_any_road(prob, m1, cur_c, s1_cell, &cur_stays)
                            {
                                continue;
                            }
                            if !two_leg {
                                if chosen_leg.map_or(true, |(_, _, bs, bf)| {
                                    (df1, ds1) < (bf, bs)
                                }) {
                                    chosen_leg = Some((m1, 0, ds1, df1));
                                }
                            } else {
                                for &m2 in mode_list {
                                    let ds2 = prob.p_steps(m2, s1_cell, spk_cell);
                                    let df2 = prob.p_fuel(m2, s1_cell, spk_cell);
                                    if ds2 >= INF_DIST {
                                        continue;
                                    }
                                    let ds_tot = ds1 + ds2;
                                    let df_tot = df1 + df2;
                                    if ds_tot > rem_s || df_tot > rem_f {
                                        continue;
                                    }
                                    if force_offroad
                                        && path_touches_road(prob, m2, s1_cell, spk_cell)
                                    {
                                        continue;
                                    }
                                    if forbid_jam_road
                                        && path_jams_any_road(
                                            prob, m2, s1_cell, spk_cell, &cur_stays,
                                        )
                                    {
                                        continue;
                                    }
                                    if chosen_leg.map_or(true, |(_, _, bs, bf)| {
                                        (df_tot, ds_tot) < (bf, bs)
                                    }) {
                                        chosen_leg = Some((m1, m2, ds_tot, df_tot));
                                    }
                                }
                            }
                        }

                        let Some((m1, m2, ds, df)) = chosen_leg else {
                            continue;
                        };
                        let after_f = rem_f - df;

                        let mut can_eod_refuel = false;
                        if prob.num_tankers > 0 {
                            let mut trial_c = p_end_c;
                            let mut trial_t = p_stop_t;
                            let mut trial_f = p_pre_f;
                            trial_c[aid] = spk_cell;
                            trial_t[aid] = p_stop_t[aid] + ds;
                            trial_f[aid] = after_f;
                            let (_, claimed_try) = run_multi_tanker_eod_sweep(
                                prob,
                                &tk_prefixes,
                                &trial_c,
                                &trial_t,
                                &trial_f,
                            );
                            let mut keep_ok = true;
                            for qj in 0..prob.num_patrols {
                                let qid = prob.patrol_ids[qj];
                                if qid != aid
                                    && must_keep_claimed[qid]
                                    && !(claimed_try[qid] || trial_f[qid] >= prob.fuel_limit)
                                {
                                    keep_ok = false;
                                    break;
                                }
                            }
                            if !keep_ok {
                                continue;
                            }
                            if claimed_try[aid] || after_f >= prob.fuel_limit {
                                can_eod_refuel = true;
                            } else if must_keep_claimed[aid] && after_f < keep_thresh {
                                continue;
                            }
                        }

                        if !can_eod_refuel {
                            if new_chain_bonus > 0 {
                                let chain_floor = 6.max(prob.starve_fuel_line - 3);
                                if after_f < chain_floor || df > 28 {
                                    continue;
                                }
                            } else {
                                let max_df = if force_offroad { 8 } else { 10 };
                                if after_f < 4.max(prob.danger_fuel_line) || df > max_df {
                                    continue;
                                }
                                if tight_horizon && !(is_park_upgrade && df <= 3) {
                                    continue;
                                }
                            }
                        }

                        let mut extra_udons = 1i64;
                        if two_leg {
                            let spk_sp = prob.cell_spot[spk_cell as usize];
                            if spk_sp >= 0
                                && rem_stock[spk_sp as usize] > 0
                                && !agent_vis[aid].get(spk_sp)
                            {
                                extra_udons += 1;
                            }
                        }
                        let park_upgrade = if is_park_upgrade { 135_000i64 } else { 0 };
                        let fuel_pen = if can_eod_refuel {
                            0i64
                        } else {
                            (df as i64) * if tight_horizon { 5_000 } else { 3_500 }
                        };
                        let gain = new_chain_bonus
                            + extra_udons * udon_scav_w
                            + park_upgrade
                            - fuel_pen
                            - (ds as i64) * 20;
                        if gain > best_gain {
                            best_gain = gain;
                            best_loop = Some((s1_cell, spk_cell, m1, m2, two_leg));
                        }
                    }
                }

                if let Some((s1_cell, spk_cell, m1, m2, two_leg)) = best_loop {
                    record_path_road_stays(prob, m1, cur_c, s1_cell, &mut cur_stays);
                    let rc1 = append_mode_leg_tracked(
                        prob,
                        aid,
                        cur_c,
                        s1_cell,
                        m1,
                        &mut p_stop_t[aid],
                        &mut p_pre_f[aid],
                        &mut p_moves[aid],
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    let final_c = if two_leg && rc1 == s1_cell {
                        record_path_road_stays(prob, m2, rc1, spk_cell, &mut cur_stays);
                        append_mode_leg_tracked(
                            prob,
                            aid,
                            rc1,
                            spk_cell,
                            m2,
                            &mut p_stop_t[aid],
                            &mut p_pre_f[aid],
                            &mut p_moves[aid],
                            &mut rem_stock,
                            &mut agent_vis,
                            &mut cov_chains,
                        )
                    } else {
                        rc1
                    };
                    p_end_c[aid] = final_c;
                    changed = true;
                    round_changed = true;
                }
            }
            if !round_changed {
                break;
            }
        }

        // EOD spatial dispersion staging: drift healthy slack patrols onto uncovered corner spots
        if !prob.base_chain_dist.is_empty() && prob.num_chains > 0 {
            let mut pc_arr = [0i32; MAX_AGENTS];
            let mut pf_arr = [0i32; MAX_AGENTS];
            for k in 0..prob.num_patrols {
                let ak = prob.patrol_ids[k];
                pc_arr[k] = p_end_c[ak];
                pf_arr[k] = p_pre_f[ak];
            }
            let mut cur_disp = compute_eod_dispersion_pen(
                &prob.base_chain_dist,
                &prob.spot_cell[..prob.num_spots],
                &prob.spot_chain[..prob.num_spots],
                prob.num_spots,
                prob.grid.w,
                prob.grid.n,
                prob.num_chains,
                prob.current_day,
                prob.danger_fuel_line,
                prob.horizon_min_steps,
                prob.next_day_steps,
                &prob.match_chain_mask,
                &cov_chains,
                &pc_arr[..prob.num_patrols],
                &pf_arr[..prob.num_patrols],
            );
            let tight_eve = prob.horizon_min_steps <= 76 || prob.next_day_steps <= 76;
            let pref_mode = if prob.fragile_roads || prob.eve_of_bottleneck { 3 } else { 2 };
            let min_keep_f = if tight_eve {
                (prob.danger_fuel_line + 4).min(42)
            } else {
                prob.safe_fuel_line.min(68).max(prob.danger_fuel_line + 12)
            };
            let min_net_gain = if tight_eve { 18_000i64 } else { 45_000i64 };
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let rem_s = prob.day_steps - p_stop_t[aid];
                let got_eod_tanker = tr0.end_fuels[aid] > p_pre_f[aid] + 2;
                if rem_s < 2
                    || got_eod_tanker
                    || p_pre_f[aid] < min_keep_f
                    || p_moves[aid].len() >= ACT_SAFE_CAP - 16
                {
                    continue;
                }
                let mut best_sp: Option<(i32, usize, i64)> = None;
                for sp in 0..prob.num_spots {
                    let dst = prob.spot_cell[sp];
                    if dst == p_end_c[aid] || prob.grid.is_road[dst as usize] != 0 {
                        continue;
                    }
                    let m_use = if prob.p_steps(pref_mode, p_end_c[aid], dst) <= rem_s {
                        pref_mode
                    } else if prob.p_steps(1, p_end_c[aid], dst) <= rem_s {
                        1
                    } else if !prob.fragile_roads && prob.p_steps(2, p_end_c[aid], dst) <= rem_s {
                        2
                    } else {
                        continue;
                    };
                    let ds = prob.p_steps(m_use, p_end_c[aid], dst);
                    let df = prob.p_fuel(m_use, p_end_c[aid], dst);
                    if ds > rem_s || p_pre_f[aid] - df < (min_keep_f - 6).max(prob.starve_fuel_line) {
                        continue;
                    }
                    if (prob.fragile_roads || prob.eve_of_bottleneck)
                        && path_jams_any_road(prob, m_use, p_end_c[aid], dst, &cur_stays)
                    {
                        continue;
                    }
                    let mut cand_pc = pc_arr;
                    let mut cand_pf = pf_arr;
                    cand_pc[pi] = dst;
                    cand_pf[pi] = p_pre_f[aid] - df;
                    let new_disp = compute_eod_dispersion_pen(
                        &prob.base_chain_dist,
                        &prob.spot_cell[..prob.num_spots],
                        &prob.spot_chain[..prob.num_spots],
                        prob.num_spots,
                        prob.grid.w,
                        prob.grid.n,
                        prob.num_chains,
                        prob.current_day,
                        prob.danger_fuel_line,
                        prob.horizon_min_steps,
                        prob.next_day_steps,
                        &prob.match_chain_mask,
                        &cov_chains,
                        &cand_pc[..prob.num_patrols],
                        &cand_pf[..prob.num_patrols],
                    );
                    let net_gain = (cur_disp - new_disp) - (df as i64) * 3_800;
                    if net_gain >= min_net_gain {
                        if best_sp.map_or(true, |(_, _, bg)| net_gain > bg) {
                            best_sp = Some((dst, m_use, net_gain));
                        }
                    }
                }
                if let Some((dst, m_use, _)) = best_sp {
                    let c0 = p_end_c[aid];
                    record_path_road_stays(prob, m_use, c0, dst, &mut cur_stays);
                    let rc = append_mode_leg_tracked(
                        prob,
                        aid,
                        c0,
                        dst,
                        m_use,
                        &mut p_stop_t[aid],
                        &mut p_pre_f[aid],
                        &mut p_moves[aid],
                        &mut rem_stock,
                        &mut agent_vis,
                        &mut cov_chains,
                    );
                    p_end_c[aid] = rc;
                    pc_arr[pi] = rc;
                    pf_arr[pi] = p_pre_f[aid];
                    cur_disp = compute_eod_dispersion_pen(
                        &prob.base_chain_dist,
                        &prob.spot_cell[..prob.num_spots],
                        &prob.spot_chain[..prob.num_spots],
                        prob.num_spots,
                        prob.grid.w,
                        prob.grid.n,
                        prob.num_chains,
                        prob.current_day,
                        prob.danger_fuel_line,
                        prob.horizon_min_steps,
                        prob.next_day_steps,
                        &prob.match_chain_mask,
                        &cov_chains,
                        &pc_arr[..prob.num_patrols],
                        &pf_arr[..prob.num_patrols],
                    );
                    changed = true;
                }
            }
        }

        // Step off any non-spot road cell at EOD if spare step & fuel exist
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let cu = p_end_c[aid] as usize;
            if prob.grid.is_road[cu] != 0
                && prob.cell_spot[cu] < 0
                && p_stop_t[aid] + (prob.grid.step_cost[cu] as i32) <= prob.day_steps
                && p_pre_f[aid] >= (prob.grid.fuel_cost[cu] as i32).max(2)
                && p_moves[aid].len() < ACT_SAFE_CAP
            {
                for d in 0..6 {
                    let nb = prob.grid.neigh[cu][d];
                    if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                        let sc = prob.grid.step_cost[cu] as i32;
                        let fc = prob.grid.fuel_cost[cu] as i32;
                        p_moves[aid].push((0, d as i32));
                        p_stop_t[aid] += sc;
                        p_pre_f[aid] -= fc;
                        p_end_c[aid] = nb;
                        changed = true;
                        break;
                    }
                }
            }
        }
    }

    if !changed {
        return None;
    }

    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        base_acts[aid] = p_moves[aid].clone();
    }
    if prob.num_tankers > 0 && !prob.is_last_day {
        let (swept_final, _) =
            run_multi_tanker_eod_sweep(prob, &tk_prefixes, &p_end_c, &p_stop_t, &p_pre_f);
        for ti in 0..prob.num_tankers {
            base_acts[prob.tanker_ids[ti]] = swept_final[ti].clone();
        }
    }

    pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &base_acts,
    )
}

pub fn decongest_roads_for_tomorrow(prob: &SolverProblem, base_plan: &FlatPlan) -> Option<FlatPlan> {
    if prob.is_last_day {
        return None;
    }
    let tr0 = simulate_prob_trace(prob, base_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 1 {
        return None;
    }

    let n = prob.grid.n;
    let eff_players = (prob.players.max(1)) as f64;
    let mut road_risk = vec![0i32; n];
    let mut any_risky = false;
    for cid in 0..n {
        if prob.grid.is_road[cid] != 0 {
            let cnt = tr0.stays.get(cid).copied().unwrap_or(0);
            let prev_c = if prob.current_day >= 2 {
                prob.prev_road_stays[cid]
            } else {
                0
            };
            let sc_c = prob.grid.step_cost[cid] as i32;
            let marg_flow = ((prev_c + sc_c) as f64) / eff_players;
            let cur_flow = ((prev_c + cnt) as f64) / eff_players;
            if marg_flow >= prob.jam_th || (cnt > 0 && cur_flow >= prob.jam_th) {
                road_risk[cid] = 10;
            } else if marg_flow >= prob.busy_th || (cnt > 0 && cur_flow >= prob.busy_th) {
                road_risk[cid] = 2;
            } else {
                road_risk[cid] = 1;
            }
            if cnt > 0 && cur_flow >= prob.busy_th {
                any_risky = true;
            }
        }
    }
    if !any_risky {
        return None;
    }

    let max_ts = (prob.day_steps as usize).min(tr0.trace_cells.len() - 1);
    let all_orig_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(base_plan, a))
        .collect();
    let hyper_preserve_roads_top = !prob.is_last_day
        && prob.current_day >= 2
        && (prob.jam_th * eff_players <= 2.5)
        && prob.horizon_min_steps <= 76
        && prob.day_steps >= 74;
    let mut aligned: Vec<Vec<bool>> = vec![vec![false; max_ts + 1]; prob.num_agents];
    for a in 0..prob.num_agents {
        aligned[a][0] = true;
        let mut t = 0i32;
        let mut c = prob.agent_cell[a];
        for &(k, v) in &all_orig_acts[a] {
            if k == 1 {
                let w = v.max(1);
                for dt in 1..=w {
                    let tu = (t + dt) as usize;
                    if tu <= max_ts {
                        aligned[a][tu] = true;
                    }
                }
                t += w;
            } else if k == 0 {
                let cu = c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][v as usize];
                if nb < 0 {
                    break;
                }
                t += sc;
                if (t as usize) <= max_ts {
                    aligned[a][t as usize] = true;
                }
                c = nb;
            }
        }
    }

    let mut sync_steps: Vec<Vec<i32>> = vec![Vec::new(); prob.num_agents];
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        for pi in 0..prob.num_patrols {
            let pid = prob.patrol_ids[pi];
            let mut ts = 1usize;
            while ts <= max_ts {
                let rc = tr0.trace_cells[ts][tid];
                if tr0.trace_cells[ts][pid] != rc {
                    ts += 1;
                    continue;
                }
                let t_a = ts;
                while ts < max_ts
                    && tr0.trace_cells[ts + 1][tid] == rc
                    && tr0.trace_cells[ts + 1][pid] == rc
                {
                    ts += 1;
                }
                let t_b = ts;
                if let Some(t_sync) = (t_a..=t_b)
                    .rev()
                    .find(|&t| aligned[pid][t] && aligned[tid][t])
                {
                    sync_steps[pid].push(t_sync as i32);
                    sync_steps[tid].push(t_sync as i32);
                } else {
                    if let Some(tp_lo) = (1..=t_b).rev().find(|&t| aligned[pid][t]) {
                        sync_steps[pid].push(tp_lo as i32);
                    }
                    if let Some(tp_hi) = (t_a..=max_ts).find(|&t| aligned[pid][t]) {
                        sync_steps[pid].push(tp_hi as i32);
                    }
                    if let Some(tt_lo) = (1..=t_b).rev().find(|&t| aligned[tid][t]) {
                        sync_steps[tid].push(tt_lo as i32);
                    }
                    if let Some(tt_hi) = (t_a..=max_ts).find(|&t| aligned[tid][t]) {
                        sync_steps[tid].push(tt_hi as i32);
                    }
                }
                ts += 1;
            }
        }
    }
    for s_vec in &mut sync_steps {
        s_vec.sort_unstable();
        s_vec.dedup();
    }

    struct SubLeg {
        u: i32,
        v: i32,
        orig_s: i32,
        orig_f: i32,
        orig_rs: i32,
        orig_rc: i32,
        orig_acts: Vec<(i32, i32)>,
    }
    struct Segment {
        t_beg: i32,
        t_end: i32,
        legs: Vec<SubLeg>,
        wait_slack: i32,
        ends_at_refuel: bool,
    }

    let mut live_stays: Vec<i32> = (0..n)
        .map(|c| tr0.stays.get(c).copied().unwrap_or(0))
        .collect();
    let mut dij_dist = vec![u64::MAX; n];
    let mut dij_par = vec![(usize::MAX, -1i8); n];
    let mut dij_heap: std::collections::BinaryHeap<std::cmp::Reverse<(u64, usize)>> =
        std::collections::BinaryHeap::with_capacity(256);

    let mut rebuilt_all: Vec<Vec<(i32, i32)>> = Vec::with_capacity(prob.num_agents);
    let mut any_swapped = false;

    for aid in 0..prob.num_agents {
        let is_tk = prob.agent_type[aid] == 1;
        let orig_acts = &all_orig_acts[aid];
        let syncs = &sync_steps[aid];

        // Split WAITs cleanly at sync boundaries
        let mut expanded = Vec::with_capacity(orig_acts.len() + syncs.len());
        let mut t_scan = 0i32;
        let mut c_scan = prob.agent_cell[aid];
        for &(k, v) in orig_acts {
            if k == 1 {
                let mut rem_n = v.max(1);
                while rem_n > 0 {
                    let nxt_sync = syncs
                        .iter()
                        .copied()
                        .find(|&s| s > t_scan && s <= t_scan + rem_n);
                    if let Some(s_cut) = nxt_sync {
                        let cut = s_cut - t_scan;
                        expanded.push((1, cut));
                        t_scan += cut;
                        rem_n -= cut;
                    } else {
                        expanded.push((1, rem_n));
                        t_scan += rem_n;
                        rem_n = 0;
                    }
                }
            } else if k == 0 {
                expanded.push((0, v));
                let cu = c_scan as usize;
                t_scan += prob.grid.step_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][v as usize];
                if nb >= 0 {
                    c_scan = nb;
                }
            }
        }

        let mut seen_spots = prob.agent_daily_coll[aid];
        let sp0 = prob.cell_spot[prob.agent_cell[aid] as usize];
        if !is_tk && sp0 >= 0 && tr0.agent_collected_spots[aid].get(sp0) {
            // If collected at start cell (via t=0 >=2s move or t=0 wait), preserve t=0 if smooth road wait
            seen_spots.set(sp0);
        }
        let hyper_preserve_roads = !prob.is_last_day
            && (prob.jam_th * eff_players <= 2.5)
            && prob.horizon_min_steps <= 76
            && prob.day_steps >= 74;
        let mut other_covered_chains = BitMask256::default();
        if !is_tk && hyper_preserve_roads {
            for &qa in &prob.patrol_ids[..prob.num_patrols] {
                if qa != aid {
                    for s_i in 0..prob.num_spots {
                        if tr0.agent_collected_spots[qa].get(s_i as i32) {
                            other_covered_chains.set(prob.spot_chain[s_i]);
                        }
                    }
                }
            }
        }

        let mut segments: Vec<Segment> = Vec::new();
        let mut seg_start_t = 0i32;
        let mut sublegs: Vec<SubLeg> = Vec::new();
        let mut cur_c = prob.agent_cell[aid];
        let mut cur_t = 0i32;
        let mut leg_u = cur_c;
        let mut leg_s = 0i32;
        let mut leg_f = 0i32;
        let mut leg_rs = 0i32;
        let mut leg_rc = 0i32;
        let mut leg_acts: Vec<(i32, i32)> = Vec::new();
        let mut trailing_wait = 0i32;

        for &(k, v) in &expanded {
            if k == 1 {
                let w = v.max(1);
                trailing_wait += w;
                cur_t += w;
            } else if k == 0 {
                if trailing_wait > 0 {
                    if !leg_acts.is_empty() {
                        sublegs.push(SubLeg {
                            u: leg_u,
                            v: cur_c,
                            orig_s: leg_s,
                            orig_f: leg_f,
                            orig_rs: leg_rs,
                            orig_rc: leg_rc,
                            orig_acts: std::mem::take(&mut leg_acts),
                        });
                        leg_u = cur_c;
                        leg_s = 0;
                        leg_f = 0;
                        leg_rs = 0;
                        leg_rc = 0;
                    }
                    segments.push(Segment {
                        t_beg: seg_start_t,
                        t_end: cur_t,
                        legs: std::mem::take(&mut sublegs),
                        wait_slack: trailing_wait,
                        ends_at_refuel: false,
                    });
                    seg_start_t = cur_t;
                    trailing_wait = 0;
                }
                let cu = cur_c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][v as usize];
                if nb < 0 {
                    break;
                }
                // Protect t=0 standing harvest on a PLAIN/MOUNTAIN start spot
                let t0_spot_lock = cur_t == 0 && sp0 >= 0 && tr0.agent_collected_spots[aid].get(sp0) && sc >= 2;
                leg_acts.push((0, v));
                leg_s += sc;
                if !is_tk {
                    leg_f += fc;
                }
                if prob.grid.is_road[nb as usize] != 0 {
                    leg_rc += 1;
                    leg_rs += road_risk[nb as usize] * (prob.grid.step_cost[nb as usize] as i32);
                }
                cur_t += sc;
                cur_c = nb;
                if t0_spot_lock {
                    sublegs.push(SubLeg {
                        u: leg_u,
                        v: cur_c,
                        orig_s: leg_s,
                        orig_f: leg_f,
                        orig_rs: 0, // lock first step so t=1 standing harvest never shifts onto 1-step road!
                        orig_rc: leg_rc,
                        orig_acts: std::mem::take(&mut leg_acts),
                    });
                    leg_u = cur_c;
                    leg_s = 0;
                    leg_f = 0;
                    leg_rs = 0;
                    leg_rc = 0;
                } else if !is_tk {
                    let sp = prob.cell_spot[cur_c as usize];
                    if sp >= 0 && tr0.agent_collected_spots[aid].get(sp) && !seen_spots.get(sp) {
                        seen_spots.set(sp);
                        let skip_dup_road_spot = hyper_preserve_roads
                            && prob.grid.is_road[cur_c as usize] != 0
                            && other_covered_chains.get(prob.spot_chain[sp as usize]);
                        if !skip_dup_road_spot {
                            sublegs.push(SubLeg {
                                u: leg_u,
                                v: cur_c,
                                orig_s: leg_s,
                                orig_f: leg_f,
                                orig_rs: leg_rs,
                                orig_rc: leg_rc,
                                orig_acts: std::mem::take(&mut leg_acts),
                            });
                            leg_u = cur_c;
                            leg_s = 0;
                            leg_f = 0;
                            leg_rs = 0;
                            leg_rc = 0;
                        }
                    }
                }
            }

            if syncs.binary_search(&cur_t).is_ok() {
                if !leg_acts.is_empty() {
                    sublegs.push(SubLeg {
                        u: leg_u,
                        v: cur_c,
                        orig_s: leg_s,
                        orig_f: leg_f,
                        orig_rs: leg_rs,
                        orig_rc: leg_rc,
                        orig_acts: std::mem::take(&mut leg_acts),
                    });
                    leg_u = cur_c;
                    leg_s = 0;
                    leg_f = 0;
                    leg_rs = 0;
                    leg_rc = 0;
                }
                segments.push(Segment {
                    t_beg: seg_start_t,
                    t_end: cur_t,
                    legs: std::mem::take(&mut sublegs),
                    wait_slack: trailing_wait,
                    ends_at_refuel: true,
                });
                seg_start_t = cur_t;
                trailing_wait = 0;
            }
        }

        if seg_start_t < prob.day_steps || !sublegs.is_empty() || !leg_acts.is_empty() || trailing_wait > 0 {
            if !leg_acts.is_empty() {
                sublegs.push(SubLeg {
                    u: leg_u,
                    v: cur_c,
                    orig_s: leg_s,
                    orig_f: leg_f,
                    orig_rs: leg_rs,
                    orig_rc: leg_rc,
                    orig_acts: std::mem::take(&mut leg_acts),
                });
            }
            segments.push(Segment {
                t_beg: seg_start_t,
                t_end: prob.day_steps,
                legs: sublegs,
                wait_slack: trailing_wait,
                ends_at_refuel: false,
            });
        }

        let mut rebuilt: Vec<(i32, i32)> = Vec::new();
        let mut rem_eod_fuel_slack = if is_tk {
            999_999
        } else {
            (tr0.end_fuels[aid] - 4.max(prob.danger_fuel_line)).max(0)
        };

        for seg in segments {
            let mut cur_step_slack = seg.wait_slack;
            let mut seg_fuel_slack = rem_eod_fuel_slack;
            if !is_tk && seg.ends_at_refuel && seg.t_beg < seg.t_end {
                let start_f_seg = if seg.t_beg == 0 {
                    prob.agent_fuel[aid]
                } else {
                    tr0.trace_fuels[seg.t_beg as usize][aid]
                };
                let orig_f_sum: i32 = seg.legs.iter().map(|l| l.orig_f).sum();
                seg_fuel_slack = (start_f_seg - orig_f_sum).max(0);
            }

            let mut chosen_legs: Vec<Vec<(i32, i32)>> =
                seg.legs.iter().map(|l| l.orig_acts.clone()).collect();

            if cur_step_slack > 0 && !seg.legs.is_empty() {
                let mut swaps: Vec<(i32, usize, i32, i32, Vec<(i32, i32)>, Vec<(usize, i32)>, Vec<(usize, i32)>)> = Vec::new();
                for (idx_l, l) in seg.legs.iter().enumerate() {
                    if l.orig_rs <= 0 || l.u == l.v || l.orig_rc < 0 {
                        continue;
                    }
                    // Compute this leg's own road stays and live risk against `live_stays`
                    let mut own_rd: Vec<(usize, i32)> = Vec::new();
                    let mut cw = l.u as usize;
                    for &(ak, av) in &l.orig_acts {
                        if ak == 0 {
                            let nb = prob.grid.neigh[cw][av as usize];
                            if nb < 0 {
                                break;
                            }
                            let nbu = nb as usize;
                            if prob.grid.is_road[nbu] != 0 {
                                let sc_nb = prob.grid.step_cost[nbu] as i32;
                                if let Some(ent) = own_rd.iter_mut().find(|x| x.0 == nbu) {
                                    ent.1 += sc_nb;
                                } else {
                                    own_rd.push((nbu, sc_nb));
                                }
                            }
                            cw = nbu;
                        }
                    }
                    let cell_live_risk = |nbu: usize, stays_ref: &[i32]| -> i32 {
                        if prob.grid.is_road[nbu] == 0 {
                            return 0;
                        }
                        let own_s = own_rd.iter().find(|x| x.0 == nbu).map_or(0, |x| x.1);
                        let rem_s = (stays_ref[nbu] - own_s).max(0);
                        let prev_c = if prob.current_day >= 2 { prob.prev_road_stays[nbu] } else { 0 };
                        let sc_nb = prob.grid.step_cost[nbu] as i32;
                        let tot_flow = ((prev_c + rem_s + sc_nb) as f64) / eff_players;
                        let self_flow = ((rem_s + sc_nb) as f64) / eff_players;
                        if tot_flow >= prob.jam_th || self_flow >= prob.jam_th {
                            12 * sc_nb
                        } else if tot_flow >= prob.busy_th {
                            2 * sc_nb
                        } else {
                            sc_nb
                        }
                    };
                    let mut orig_live_rs = 0i32;
                    for &(nbu, _) in &own_rd {
                        orig_live_rs += cell_live_risk(nbu, &live_stays);
                    }
                    if orig_live_rs <= 0 {
                        continue;
                    }

                    let mut best_cand: Option<(i32, i32, i32, i32, Vec<(i32, i32)>, Vec<(usize, i32)>)> = None;
                    let src_u = l.u as usize;
                    let dst_u = l.v as usize;
                    // Run 2-tier live collision-aware Dijkstra: Tier 0 = avoid JAM + BUSY; Tier 1 = avoid JAM only (tight slack!)
                    for tier in [0u8, 1u8] {
                        dij_dist.fill(u64::MAX);
                        dij_heap.clear();
                        dij_dist[src_u] = 0;
                        dij_par[src_u] = (usize::MAX, -1);
                        dij_heap.push(std::cmp::Reverse((0u64, src_u)));
                        while let Some(std::cmp::Reverse((d_cur, u_node))) = dij_heap.pop() {
                            if d_cur > dij_dist[u_node] {
                                continue;
                            }
                            if u_node == dst_u {
                                break;
                            }
                            let sc_u = prob.grid.step_cost[u_node] as u64;
                            let fc_u = if is_tk { 0u64 } else { prob.grid.fuel_cost[u_node] as u64 };
                            for dir in 0..6usize {
                                let nb = prob.grid.neigh[u_node][dir];
                                if nb < 0 {
                                    continue;
                                }
                                let nbu = nb as usize;
                                if prob.grid.is_pond[nbu] != 0 {
                                    continue;
                                }
                                let rk = cell_live_risk(nbu, &live_stays);
                                let r_pen = if rk >= 12 {
                                    650_000u64
                                } else if rk >= 2 {
                                    if tier == 0 {
                                        if hyper_preserve_roads_top { 380_000u64 } else { 135_000u64 }
                                    } else {
                                        9_000u64
                                    }
                                } else if rk > 0 {
                                    if tier == 0 { 35_000u64 } else { 2_000u64 }
                                } else {
                                    0u64
                                };
                                let nd = d_cur + sc_u * 10_000 + fc_u * 2_500 + r_pen;
                                if nd < dij_dist[nbu] {
                                    dij_dist[nbu] = nd;
                                    dij_par[nbu] = (u_node, dir as i8);
                                    dij_heap.push(std::cmp::Reverse((nd, nbu)));
                                }
                            }
                        }
                        if dij_dist[dst_u] == u64::MAX {
                            continue;
                        }
                        let mut rev_dirs: Vec<i8> = Vec::with_capacity(32);
                        let mut cur_n = dst_u;
                        let mut ok_p = true;
                        while cur_n != src_u {
                            let (pu, pd) = dij_par[cur_n];
                            if pu == usize::MAX || pd < 0 || rev_dirs.len() >= ACT_SAFE_CAP {
                                ok_p = false;
                                break;
                            }
                            rev_dirs.push(pd);
                            cur_n = pu;
                        }
                        if !ok_p || rev_dirs.is_empty() {
                            continue;
                        }
                        rev_dirs.reverse();
                        let mut ns = 0i32;
                        let mut nf = 0i32;
                        let mut nrs = 0i32;
                        let mut nrc = 0i32;
                        let mut acts = Vec::with_capacity(rev_dirs.len());
                        let mut new_rd: Vec<(usize, i32)> = Vec::new();
                        let mut wk = src_u;
                        for &d_i8 in &rev_dirs {
                            ns += prob.grid.step_cost[wk] as i32;
                            if !is_tk {
                                nf += prob.grid.fuel_cost[wk] as i32;
                            }
                            let nbu = prob.grid.neigh[wk][d_i8 as usize] as usize;
                            if prob.grid.is_road[nbu] != 0 {
                                nrc += 1;
                                nrs += cell_live_risk(nbu, &live_stays);
                                let sc_nb = prob.grid.step_cost[nbu] as i32;
                                if let Some(ent) = new_rd.iter_mut().find(|x| x.0 == nbu) {
                                    ent.1 += sc_nb;
                                } else {
                                    new_rd.push((nbu, sc_nb));
                                }
                            }
                            acts.push((0, d_i8 as i32));
                            wk = nbu;
                        }
                        let ds_try = ns - l.orig_s;
                        let df_try = (nf - l.orig_f).max(0);
                        if nrs < orig_live_rs && ds_try <= cur_step_slack && df_try <= seg_fuel_slack {
                            if best_cand.as_ref().map_or(true, |(bs, bf, brs, brc, _, _)| {
                                (nrs, nrc, ns, nf) < (*brs, *brc, *bs, *bf)
                            }) {
                                best_cand = Some((ns, nf, nrs, nrc, acts, new_rd));
                            }
                        }
                    }

                    let Some((ns, nf, nrs, _, new_acts, new_rd)) = best_cand else {
                        continue;
                    };
                    let ds = ns - l.orig_s;
                    let df = (nf - l.orig_f).max(0);
                    let prio = (orig_live_rs - nrs) * 16 - ds.max(0);
                    swaps.push((prio, idx_l, ds, df, new_acts, own_rd, new_rd));
                }
                swaps.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                for (_, idx_l, ds, df, new_acts, own_rd, new_rd) in swaps {
                    if ds <= cur_step_slack && df <= seg_fuel_slack {
                        for (nbu, os) in own_rd {
                            live_stays[nbu] = (live_stays[nbu] - os).max(0);
                        }
                        for (nbu, ns_add) in new_rd {
                            live_stays[nbu] += ns_add;
                        }
                        chosen_legs[idx_l] = new_acts;
                        cur_step_slack -= ds;
                        seg_fuel_slack -= df;
                        if !seg.ends_at_refuel && !is_tk {
                            rem_eod_fuel_slack = (rem_eod_fuel_slack - df).max(0);
                        }
                        any_swapped = true;
                    }
                }
            }

            for leg_a in chosen_legs {
                for (k, v) in leg_a {
                    push_coalesced_act(&mut rebuilt, k, v);
                }
            }
            if cur_step_slack > 0 {
                push_coalesced_act(&mut rebuilt, 1, cur_step_slack);
            }
        }
        rebuilt_all.push(rebuilt);
    }

    if !any_swapped {
        return None;
    }

    let cand = pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &rebuilt_all,
    )?;
    let tr_new = simulate_prob_trace(prob, &cand);
    let hyper_preserve_roads_end = !prob.is_last_day
        && (prob.jam_th * eff_players <= 2.5)
        && prob.horizon_min_steps <= 76
        && prob.day_steps >= 74;
    if !tr_new.valid
        || tr_new.daily_chains < tr0.daily_chains
        || (hyper_preserve_roads_end && tr_new.daily_chain_mask != tr0.daily_chain_mask)
        || (!hyper_preserve_roads_end && tr_new.udons < tr0.udons)
    {
        return None;
    }
    Some(cand)
}

fn eval_prefix_tour_to_refuel(
    prob: &SolverProblem,
    start_c: i32,
    start_f: i32,
    t_cap: i32,
    spots: &[usize],
    cell_ref: i32,
) -> Option<(i32, i32, Vec<usize>)> {
    // Evaluate tour start_c -> spots[0] -> ... -> spots[k-1] -> cell_ref within (t_cap, start_f)
    // Prefer mode 0 (Pure Fast) on each leg since fuel resets at t_cap; fall back to mode 2 / 1 if fuel-tight
    let k = spots.len();
    let mut modes = Vec::with_capacity(k + 1);
    let mut cur_c = start_c;
    let mut tot_s = 0i32;
    let mut tot_f = 0i32;
    let hyper_preserve_roads = !prob.is_last_day
        && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
        && prob.horizon_min_steps <= 76
        && prob.day_steps >= 74;

    for i in 0..=k {
        let dst = if i < k {
            prob.spot_cell[spots[i]]
        } else {
            cell_ref
        };
        if cur_c == dst {
            modes.push(0);
            continue;
        }
        let m_order: &[usize] = if hyper_preserve_roads {
            &[3, 1, 2, 0]
        } else if !prob.is_last_day
            && (prob.eve_of_bottleneck
                || prob.fuel_limit < 85
                || (prob.fragile_roads && prob.next_day_steps <= 75))
        {
            &[2, 3, 0, 1]
        } else {
            &[0, 2, 1, 3]
        };
        let mut picked: Option<(usize, i32, i32)> = None;
        for &m in m_order {
            let ds = prob.p_steps(m, cur_c, dst);
            let df = prob.p_fuel(m, cur_c, dst);
            if ds < INF_DIST && tot_s + ds <= t_cap && tot_f + df <= start_f {
                picked = Some((m, ds, df));
                break;
            }
        }
        let Some((pm, ds, df)) = picked else {
            return None;
        };
        modes.push(pm);
        tot_s += ds;
        tot_f += df;
        cur_c = dst;
    }
    Some((tot_s, tot_f, modes))
}

fn split_actions_at_aligned_step(
    grid: &GridInfo,
    start_cell: i32,
    actions: &[(i32, i32)],
    target_step: i32,
) -> Option<(Vec<(i32, i32)>, Vec<(i32, i32)>, i32)> {
    // Returns (prefix[0..target_step], suffix[target_step..], cell_at_target_step)
    // ONLY if agent is free or inside a WAIT at target_step (never mid-MOVE!).
    let mut pref = Vec::new();
    let mut suff = Vec::new();
    let mut cur_c = start_cell;
    let mut t = 0i32;
    let mut split_done = false;
    let mut cell_at_split = start_cell;

    for &(k, v) in actions {
        if !split_done && t == target_step {
            split_done = true;
            cell_at_split = cur_c;
        }
        if split_done {
            push_coalesced_act(&mut suff, k, v);
            continue;
        }
        if k == 1 {
            let w = v.max(1);
            if t + w < target_step {
                push_coalesced_act(&mut pref, 1, w);
                t += w;
            } else {
                let w1 = target_step - t;
                let w2 = (t + w) - target_step;
                if w1 > 0 {
                    push_coalesced_act(&mut pref, 1, w1);
                }
                if w2 > 0 {
                    push_coalesced_act(&mut suff, 1, w2);
                }
                t = target_step;
                split_done = true;
                cell_at_split = cur_c;
            }
        } else if k == 0 {
            let cu = cur_c as usize;
            let sc = grid.step_cost[cu] as i32;
            let nb = grid.neigh[cu][v as usize];
            if nb < 0 || t + sc > target_step {
                return None;
            }
            push_coalesced_act(&mut pref, 0, v);
            t += sc;
            cur_c = nb;
            if t == target_step {
                split_done = true;
                cell_at_split = cur_c;
            }
        }
    }
    if !split_done {
        if t <= target_step {
            if t < target_step {
                push_coalesced_act(&mut pref, 1, target_step - t);
            }
            cell_at_split = cur_c;
        } else {
            return None;
        }
    }
    Some((pref, suff, cell_at_split))
}

pub fn stage2_free_fuel_boost(
    prob: &SolverProblem,
    best_plan: &FlatPlan,
    rem_ms: f64,
    seed: u64,
) -> Option<FlatPlan> {
    if rem_ms < 4.0 {
        return None;
    }
    if prob.num_tankers == 0 || prob.num_patrols == 0 || prob.num_spots == 0 {
        return None;
    }
    let tr0 = simulate_prob_trace(prob, best_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 6 {
        return None;
    }
    let eff_p = (prob.players.max(1)) as f64;
    let hyper_jam_eve = prob.eve_of_bottleneck && (prob.jam_th * eff_p <= 2.5);
    if !prob.is_last_day && hyper_jam_eve {
        let mut active_ch = BitMask256::default();
        for s in 0..prob.num_spots {
            if prob.spot_stock[s] > 0 {
                active_ch.set(prob.spot_chain[s]);
            }
        }
        if tr0.daily_chains >= active_ch.popcount() {
            return None;
        }
    }

    let t0 = Instant::now();
    let deadline =
        t0 + Duration::from_micros(((rem_ms * 0.80).clamp(2.0, 250.0) * 1000.0) as u64);
    let mut rng = SplitMix64::new(seed ^ 0xA5A5_5A5A_F0F0_0F0F);

    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&tr0.end_spot_stocks[..prob.num_spots]);
    let mut cov_chains = tr0.daily_chain_mask;
    let mut all_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(best_plan, a))
        .collect();

    let max_ts = (prob.day_steps as usize).min(tr0.trace_cells.len() - 1);
    let mut any_boosted = false;

    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let start_c = prob.agent_cell[aid];
        let start_f = prob.agent_fuel[aid];

        // Scan contiguous co-location intervals [t_a, t_b] on the same cell pc and pick the
        // latest action-aligned step ts in each interval (avoids skipping mid-day refuels when
        // patrol departs a step_cost >= 2 cell at t_ref while trace_cells[t_ref + 1] is still pc).
        let mut aligned_intervals: Vec<(i32, Vec<(i32, i32)>, Vec<(i32, i32)>, i32)> = Vec::new();
        let mut t_scan = 1usize;
        while t_scan <= max_ts {
            let pc = tr0.trace_cells[t_scan][aid];
            let has_tk = (0..prob.num_tankers)
                .any(|ti| tr0.trace_cells[t_scan][prob.tanker_ids[ti]] == pc);
            if !has_tk {
                t_scan += 1;
                continue;
            }
            let t_a = t_scan;
            let mut t_b = t_scan;
            while t_b < max_ts {
                let pc_nxt = tr0.trace_cells[t_b + 1][aid];
                let tk_nxt = (0..prob.num_tankers)
                    .any(|ti| tr0.trace_cells[t_b + 1][prob.tanker_ids[ti]] == pc);
                if pc_nxt == pc && tk_nxt {
                    t_b += 1;
                } else {
                    break;
                }
            }
            if t_b >= 6 {
                for ts in (t_a.max(6)..=t_b).rev() {
                    if let Some((pref, suff, c_ref)) =
                        split_actions_at_aligned_step(&prob.grid, start_c, &all_acts[aid], ts as i32)
                    {
                        if c_ref == pc {
                            aligned_intervals.push((ts as i32, pref, suff, c_ref));
                            break;
                        }
                    }
                }
            }
            t_scan = t_b + 1;
        }

        if aligned_intervals.is_empty() {
            continue;
        }

        let extract_pref_spots = |orig_pref: &[(i32, i32)]| -> Vec<usize> {
            let mut p_spots: Vec<usize> = Vec::new();
            let mut p_mask = prob.agent_daily_coll[aid];
            let mut c_walk = start_c;
            let mut t_walk = 0i32;
            for (idx_a, &(k, v)) in orig_pref.iter().enumerate() {
                if k == 1 {
                    if t_walk == 0 && v >= 1 {
                        let sp0 = prob.cell_spot[c_walk as usize];
                        if sp0 >= 0 && !p_mask.get(sp0) && tr0.agent_collected_spots[aid].get(sp0) {
                            p_mask.set(sp0);
                            p_spots.push(sp0 as usize);
                        }
                    }
                    t_walk += v.max(1);
                } else if k == 0 {
                    let cu = c_walk as usize;
                    let sc = prob.grid.step_cost[cu] as i32;
                    if idx_a == 0 && t_walk == 0 && sc >= 2 {
                        let sp0 = prob.cell_spot[cu];
                        if sp0 >= 0 && !p_mask.get(sp0) && tr0.agent_collected_spots[aid].get(sp0) {
                            p_mask.set(sp0);
                            p_spots.push(sp0 as usize);
                        }
                    }
                    let nb = prob.grid.neigh[cu][v as usize];
                    if nb < 0 {
                        break;
                    }
                    t_walk += sc;
                    c_walk = nb;
                    let sp = prob.cell_spot[c_walk as usize];
                    if sp >= 0 && !p_mask.get(sp) && tr0.agent_collected_spots[aid].get(sp) {
                        p_mask.set(sp);
                        p_spots.push(sp as usize);
                    }
                }
            }
            p_spots
        };

        // Spots collected anywhere by this agent today must NOT be stolen into prefix
        let mut forbidden = tr0.agent_collected_spots[aid];
        forbidden.bitor_assign(&prob.agent_daily_coll[aid]);

        let mut chosen: Option<(i32, Vec<(i32, i32)>, i32, Vec<usize>, i32, Vec<usize>)> = None;
        let mut fallback_tight: Option<(i32, Vec<(i32, i32)>, i32, Vec<usize>, i32, Vec<usize>)> =
            None;
        for (t_cand, pref_cand, suff_cand, cref_cand) in aligned_intervals.into_iter().rev() {
            let p_spots = extract_pref_spots(&pref_cand);
            if let Some((s0, _, m0)) =
                eval_prefix_tour_to_refuel(prob, start_c, start_f, t_cand, &p_spots, cref_cand)
            {
                if s0 < t_cand {
                    chosen = Some((t_cand, suff_cand, cref_cand, p_spots, s0, m0));
                    break;
                } else if fallback_tight.is_none() && p_spots.len() >= 2 {
                    fallback_tight = Some((t_cand, suff_cand, cref_cand, p_spots, s0, m0));
                }
            }
        }

        let Some((t_ref, suff_acts, cell_ref, mut pref_spots, mut cur_s, mut cur_modes)) =
            chosen.or(fallback_tight)
        else {
            continue;
        };
        let orig_pref_count = pref_spots.len();

        // Pre-untangle prefix tour with 2-opt so even tight prefix tours free step slack before Phase 1!
        if pref_spots.len() >= 3 {
            let n_t = pref_spots.len();
            let mut improved = true;
            while improved && Instant::now() < deadline {
                improved = false;
                for i in 0..n_t - 1 {
                    for j in i + 1..n_t {
                        let mut cand_t = pref_spots.clone();
                        cand_t[i..=j].reverse();
                        if let Some((ns2, _, nm2)) = eval_prefix_tour_to_refuel(
                            prob, start_c, start_f, t_ref, &cand_t, cell_ref,
                        ) {
                            if ns2 < cur_s {
                                pref_spots = cand_t;
                                cur_s = ns2;
                                cur_modes = nm2;
                                improved = true;
                            }
                        }
                    }
                }
            }
        }

        // Phase 1: Greedy cheapest insertion of unvisited stocked spots into [0 .. t_ref]
        loop {
            if cur_s >= t_ref {
                break;
            }
            let mut best_ins: Option<(usize, usize, i32, Vec<usize>)> = None;
            let mut best_val = i64::MIN;
            for s in 0..prob.num_spots {
                if rem_stock[s] <= 0 || forbidden.get(s as i32) {
                    continue;
                }
                let ch = prob.spot_chain[s];
                let hyper_preserve_s2 = !prob.is_last_day
                    && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
                    && prob.horizon_min_steps <= 76
                    && prob.day_steps >= 74;
                if !prob.is_last_day && (prob.fuel_limit < 85 || hyper_preserve_s2) && cov_chains.get(ch) {
                    continue;
                }
                let prize = if !cov_chains.get(ch) {
                    if !prob.match_chain_mask.get(ch) {
                        10_000_000i64
                    } else {
                        1_000_000i64
                    }
                } else {
                    10_000i64
                };
                for pos in 0..=pref_spots.len() {
                    let mut trial = Vec::with_capacity(pref_spots.len() + 1);
                    trial.extend_from_slice(&pref_spots[..pos]);
                    trial.push(s);
                    trial.extend_from_slice(&pref_spots[pos..]);
                    if let Some((ns, _nf, nmodes)) =
                        eval_prefix_tour_to_refuel(prob, start_c, start_f, t_ref, &trial, cell_ref)
                    {
                        let val = prize - (ns - cur_s) as i64 * 25;
                        if val > best_val {
                            best_val = val;
                            best_ins = Some((s, pos, ns, nmodes));
                        }
                    }
                }
            }
            let Some((bs, bpos, bns, bmodes)) = best_ins else {
                break;
            };
            pref_spots.insert(bpos, bs);
            forbidden.set(bs as i32);
            rem_stock[bs] -= 1;
            cov_chains.set(prob.spot_chain[bs]);
            cur_s = bns;
            cur_modes = bmodes;

            // Tighten tour with 2-opt to free even more step slack before t_ref!
            if pref_spots.len() >= 3 {
                let n_t = pref_spots.len();
                for i in 0..n_t - 1 {
                    for j in i + 1..n_t {
                        let mut cand_t = pref_spots.clone();
                        cand_t[i..=j].reverse();
                        if let Some((ns2, _, nm2)) = eval_prefix_tour_to_refuel(
                            prob, start_c, start_f, t_ref, &cand_t, cell_ref,
                        ) {
                            if ns2 < cur_s {
                                pref_spots = cand_t;
                                cur_s = ns2;
                                cur_modes = nm2;
                            }
                        }
                    }
                }
            }
        }

        // Phase 2: Quick randomized relocate/insert polish within deadline
        let mut iter = 0u32;
        while pref_spots.len() >= 2 && iter < 4096 && Instant::now() < deadline {
            iter += 1;
            let len = pref_spots.len();
            let i = rng.rand_int(len);
            let j = rng.rand_int(len);
            if i == j {
                continue;
            }
            let mut cand_t = pref_spots.clone();
            let sp = cand_t.remove(i);
            cand_t.insert(j, sp);
            if let Some((ns2, _, nm2)) =
                eval_prefix_tour_to_refuel(prob, start_c, start_f, t_ref, &cand_t, cell_ref)
            {
                if ns2 < cur_s {
                    pref_spots = cand_t;
                    cur_s = ns2;
                    cur_modes = nm2;
                    // Try inserting another spot with newly freed steps!
                    for s in 0..prob.num_spots {
                        if rem_stock[s] <= 0 || forbidden.get(s as i32) {
                            continue;
                        }
                        for pos in 0..=pref_spots.len() {
                            let mut tr2 = Vec::with_capacity(pref_spots.len() + 1);
                            tr2.extend_from_slice(&pref_spots[..pos]);
                            tr2.push(s);
                            tr2.extend_from_slice(&pref_spots[pos..]);
                            if let Some((ns3, _, nm3)) = eval_prefix_tour_to_refuel(
                                prob, start_c, start_f, t_ref, &tr2, cell_ref,
                            ) {
                                pref_spots = tr2;
                                forbidden.set(s as i32);
                                rem_stock[s] -= 1;
                                cov_chains.set(prob.spot_chain[s]);
                                cur_s = ns3;
                                cur_modes = nm3;
                                break;
                            }
                        }
                    }
                }
            }
        }

        if pref_spots.len() <= orig_pref_count {
            continue;
        }

        // Materialize new prefix [0 .. t_ref] + WAIT(t_ref - t_used) + suff_acts
        let mut new_acts: Vec<(i32, i32)> = Vec::new();
        let mut c_cur = start_c;
        let mut t_cur = 0i32;
        let mut f_cur = start_f;
        let mut dummy_vis = [BitMask256::default(); MAX_AGENTS];
        let mut dummy_stock = [0i32; MAX_SPOTS];
        let mut dummy_cov = BitMask256::default();

        // If first spot is start_c on a smooth road (sc == 1), wait 1 step if budget allows
        let mut start_idx = 0usize;
        if !pref_spots.is_empty() && prob.spot_cell[pref_spots[0]] == start_c {
            if prob.grid.step_cost[start_c as usize] == 1 && cur_s + 1 <= t_ref {
                push_coalesced_act(&mut new_acts, 1, 1);
                t_cur += 1;
            }
            start_idx = 1;
        }

        let mut ok_emit = true;
        for idx in start_idx..=pref_spots.len() {
            let dst = if idx < pref_spots.len() {
                prob.spot_cell[pref_spots[idx]]
            } else {
                cell_ref
            };
            if c_cur == dst {
                continue;
            }
            let m = cur_modes[idx];
            let rc = append_mode_leg_tracked(
                prob,
                aid,
                c_cur,
                dst,
                m,
                &mut t_cur,
                &mut f_cur,
                &mut new_acts,
                &mut dummy_stock,
                &mut dummy_vis,
                &mut dummy_cov,
            );
            if rc != dst || t_cur > t_ref {
                ok_emit = false;
                break;
            }
            c_cur = rc;
        }
        if !ok_emit || c_cur != cell_ref || t_cur > t_ref {
            continue;
        }
        if t_cur < t_ref {
            push_coalesced_act(&mut new_acts, 1, t_ref - t_cur);
        }
        for (k, v) in suff_acts {
            push_coalesced_act(&mut new_acts, k, v);
        }
        all_acts[aid] = new_acts;
        any_boosted = true;
    }

    if !any_boosted {
        return None;
    }

    let mut boosted = pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &all_acts,
    )?;
    let best_tr = simulate_prob_trace(prob, &boosted);
    if !best_tr.valid {
        return None;
    }
    let mut best_sc = canonical_plan_score(prob, &best_tr);
    let mut seeds_post = vec![boosted.clone()];
    for sw in upgrade_tanker_sweep_and_chase(prob, &boosted) {
        let tr_sw = simulate_prob_trace(prob, &sw);
        if tr_sw.valid {
            let sc_sw = canonical_plan_score(prob, &tr_sw);
            if sc_sw > best_sc {
                best_sc = sc_sw;
                boosted = sw.clone();
            }
            seeds_post.push(sw);
        }
    }

    for sp_c in seeds_post {
        if let Some(scav) = scavenge_patrol_tails(prob, &sp_c) {
            let tr_s = simulate_prob_trace(prob, &scav);
            if tr_s.valid {
                let sc_s = canonical_plan_score(prob, &tr_s);
                if sc_s > best_sc {
                    best_sc = sc_s;
                    boosted = scav.clone();
                }
                if !prob.is_last_day {
                    if let Some(dec_s) = decongest_roads_for_tomorrow(prob, &scav) {
                        let tr_ds = simulate_prob_trace(prob, &dec_s);
                        if tr_ds.valid {
                            let sc_ds = canonical_plan_score(prob, &tr_ds);
                            if sc_ds > best_sc {
                                best_sc = sc_ds;
                                boosted = dec_s;
                            }
                        }
                    }
                }
            }
        }
        if !prob.is_last_day {
            if let Some(dec) = decongest_roads_for_tomorrow(prob, &sp_c) {
                let tr_d = simulate_prob_trace(prob, &dec);
                if tr_d.valid {
                    let sc_d = canonical_plan_score(prob, &tr_d);
                    if sc_d > best_sc {
                        best_sc = sc_d;
                        boosted = dec;
                    }
                }
            }
        }
    }
    Some(boosted)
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
fn plans_active_eq(a: &FlatPlan, b: &FlatPlan, na: usize) -> bool {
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
    let t0 = Instant::now();
    let budget = Duration::try_from_secs_f64(remaining_budget_ms.max(0.0) / 1_000.0)
        .unwrap_or_default();
    let deadline = t0.checked_add(budget).unwrap_or(t0);
    let emergency = make_emergency_wait_plan(prob.num_agents, prob.day_steps);
    let tr_em = simulate_prob_trace(prob, &emergency);
    let mut best_plan = emergency;
    let mut best_score = canonical_plan_score(prob, &tr_em);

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

    let polish_one_raw = |rp: &FlatPlan, valid0: bool, sc0: i64| -> (i64, FlatPlan) {
        let mut loc_best = rp.clone();
        let mut loc_sc = if valid0 { sc0 } else { i64::MIN / 2 };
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
                        consider(dec_s, &mut loc_best, &mut loc_sc);
                    }
                }
                consider(scav, &mut loc_best, &mut loc_sc);
            }
            if !prob.is_last_day {
                if let Some(dec_c) = decongest_roads_for_tomorrow(prob, &cand_s) {
                    consider(dec_c, &mut loc_best, &mut loc_sc);
                }
            }
            if cs_idx > 0 {
                consider(cand_s, &mut loc_best, &mut loc_sc);
            }
        }
        (loc_sc, loc_best)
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
            let (sc, pl) = polish_one_raw(&raw_plans[orig_ri], valid0, sc0);
            if sc > best_score {
                best_score = sc;
                best_plan = pl.clone();
            }
            top_cands.push((sc, orig_ri, pl));
        }
    } else {
        let next_ui = AtomicUsize::new(0);
        let wk_cnt = n_workers.min(uniq_raws.len());
        let wk_outs: Vec<std::sync::Mutex<Vec<(usize, i64, FlatPlan)>>> =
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
                        let (sc, pl) = polish_one_raw(&raw_plans[orig_ri], valid0, sc0);
                        loc.push((ui, sc, pl));
                    }
                    *wo.lock().unwrap() = loc;
                });
            }
        });
        let mut done_u = vec![false; uniq_raws.len()];
        for wo in wk_outs {
            for (ui, sc, pl) in wo.into_inner().unwrap() {
                done_u[ui] = true;
                let orig_ri = uniq_raws[ui].0;
                if sc > best_score {
                    best_score = sc;
                    best_plan = pl.clone();
                }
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

    let s2_gate_ms = deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
    if s2_gate_ms >= 8.0 {
        let s2_sub_ms = (s2_gate_ms * 0.70).max(6.0);
        top_cands.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut boost_bases: Vec<FlatPlan> = Vec::with_capacity(8);
        let push_unique_base = |bases: &mut Vec<FlatPlan>, cand: FlatPlan| {
            if !bases.iter().any(|b| plans_active_eq(b, &cand, na)) {
                bases.push(cand);
            }
        };
        let base_best = best_plan.clone();
        if let Some(late_base) = build_late_aligned_eod_sweep(prob, &base_best) {
            consider(late_base.clone(), &mut best_plan, &mut best_score);
            push_unique_base(&mut boost_bases, late_base);
        }
        push_unique_base(&mut boost_bases, base_best);
        for &(_, _, ref pl) in &top_cands {
            if boost_bases.len() >= 4 {
                break;
            }
            push_unique_base(&mut boost_bases, pl.clone());
        }

        let eval_boost_job = |base_pl: &FlatPlan, job_seed: u64| -> Option<(i64, FlatPlan)> {
            let remaining = deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
            if remaining < 8.0 {
                return None;
            }
            let boosted = stage2_free_fuel_boost(prob, base_pl, s2_sub_ms.min(remaining - 2.0), job_seed)?;
            let mut b_best = boosted.clone();
            let tr_b = simulate_prob_trace(prob, &b_best);
            let mut b_sc = if tr_b.valid {
                canonical_plan_score(prob, &tr_b)
            } else {
                return None;
            };
            if let Some(scav_b) = scavenge_patrol_tails(prob, &boosted) {
                if !prob.is_last_day {
                    if let Some(dec_sb) = decongest_roads_for_tomorrow(prob, &scav_b) {
                        consider(dec_sb, &mut b_best, &mut b_sc);
                    }
                }
                consider(scav_b, &mut b_best, &mut b_sc);
            }
            if !prob.is_last_day {
                if let Some(dec_b) = decongest_roads_for_tomorrow(prob, &boosted) {
                    consider(dec_b, &mut b_best, &mut b_sc);
                }
            }
            Some((b_sc, b_best))
        };

        if n_workers <= 1 {
            for (bi, bp) in boost_bases.iter().take(2).enumerate() {
                let js = seed ^ ((bi as u64).wrapping_mul(0x1357_9BDF_2468_ACE0));
                if let Some((sc, pl)) = eval_boost_job(bp, js) {
                    if sc > best_score {
                        best_score = sc;
                        best_plan = pl.clone();
                    }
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
            let bw_outs: Vec<std::sync::Mutex<Vec<(usize, i64, FlatPlan)>>> =
                (0..bw_cnt).map(|_| std::sync::Mutex::new(Vec::new())).collect();
            let bases_ref = &boost_bases;
            let bjobs_ref = &b_jobs;
            thread::scope(|scope| {
                for bo in &bw_outs {
                    let nbj_ref = &next_bj;
                    scope.spawn(move || {
                        let mut loc = Vec::new();
                        loop {
                            let ji = nbj_ref.fetch_add(1, AtomicOrd::Relaxed);
                            if ji >= bjobs_ref.len() {
                                break;
                            }
                            let (bi, js) = bjobs_ref[ji];
                            if let Some((sc, pl)) = eval_boost_job(&bases_ref[bi], js) {
                                loc.push((ji, sc, pl));
                            }
                        }
                        *bo.lock().unwrap() = loc;
                    });
                }
            });
            let mut all_b: Vec<(usize, i64, FlatPlan)> = Vec::new();
            for bo in bw_outs {
                all_b.extend(bo.into_inner().unwrap());
            }
            all_b.sort_unstable_by_key(|x| x.0);
            for (ji, sc, pl) in all_b {
                if sc > best_score {
                    best_score = sc;
                    best_plan = pl.clone();
                }
                top_cands.push((sc, 10_000 + ji, pl));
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
    (best_plan, pool_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_moves_make_progress_within_the_original_wait() {
        let prob = SolverProblem::from_slices(
            6, 1, 6, 20, 1, 1, 1, 1, 2,
            &[0; 6], &[0; 6], &[-1, -1, -1, -1, -1, 0], &[5], &[0], &[1],
            BitMask256::default(), &[0], &[0], &[20],
            &[BitMask256::default()], &[6], None, 10.0, 30.0, 1, 1,
        );
        let wait = make_emergency_wait_plan(1, 6);
        let base = simulate_prob_trace(&prob, &wait);
        let mut missing = BitMask256::default();
        missing.set(0);
        let variants = solo_terminal_variants(&prob, &wait, &base, &missing);
        assert!(!variants.is_empty());
        for plan in variants {
            let trace = simulate_prob_trace(&prob, &plan);
            assert!(trace.valid);
            assert!(trace.end_cells[0] > base.end_cells[0]);
            assert_eq!(trace.daily_chain_mask, base.daily_chain_mask);
        }
    }

    #[test]
    fn tanker_prefix_locks_only_steps_that_replenish_patrol_fuel() {
        let prob = SolverProblem::from_slices(
            4, 1, 6, 20, 1, 1, 2, 1, 2,
            &[3; 4], &[0; 4], &[-1, -1, 0, -1], &[2], &[0], &[1],
            BitMask256::default(), &[0, 1], &[0, 0], &[2, 20],
            &[BitMask256::default(); 2], &[6], None, 10.0, 30.0, 1, 1,
        );
        let east = crate::grid::direction_between_cells(&prob.grid, 0, 1).unwrap();
        let patrol = vec![(1, 3), (0, east), (0, east)];
        let mut stop = [0; MAX_AGENTS];
        stop[0] = 5;
        for (tanker, expected) in [(vec![], 1), (vec![(1, 3), (0, east)], 4)] {
            let plan = pack_and_pad_plan(&prob.grid, 2, 6, &[0, 0], &[patrol.clone(), tanker]).unwrap();
            let trace = simulate_prob_trace(&prob, &plan);
            assert!(trace.valid);
            assert_eq!(required_tanker_prefixes(&prob, &trace, &stop)[0], expected);
        }
    }

    #[test]
    fn two_tankers_rescue_three_patrols_when_greedy_would_strand_one() {
        let mut prob = SolverProblem::from_slices(
            8, 1, 6, 25, 1, 1, 5, 1, 2,
            &[3; 8], &[0; 8], &[-1, -1, -1, -1, -1, -1, -1, 0], &[7], &[0], &[1],
            BitMask256::default(), &[0, 0, 0, 1, 1], &[1, 4, 7, 2, 0], &[0, 1, 1, 25, 25],
            &[BitMask256::default(); 5], &[6], None, 10.0, 30.0, 1, 1,
        );
        let p_cell = [1, 4, 7, 0, 0, 0, 0, 0];
        let p_stop = [0; MAX_AGENTS];
        let p_fuel = [0, 1, 1, 0, 0, 0, 0, 0];
        let prefixes = [(Vec::new(), 2, 0), (Vec::new(), 0, 0)];
        prob.is_last_day = true;
        let enumerate = |start| {
            let mut schedules = vec![(0, 0)];
            visit_eod_sweeps(
                &prob, start, 0, &[0, 1, 2], &p_cell, &p_stop, &p_fuel,
                0, 0, &[0; MAX_AGENTS], 0, &mut |mask, value, _| schedules.push((mask, value)),
            );
            schedules
        };
        let mut exhaustive = 0;
        let right = enumerate(0);
        for (left_mask, left_value) in enumerate(2) {
            for &(right_mask, right_value) in &right {
                if left_mask & right_mask == 0 {
                    exhaustive = exhaustive.max(left_value + right_value);
                }
            }
        }
        let joint = pair_eod_sweeps(&prob, &prefixes, &p_cell, &p_stop, &p_fuel);
        assert_eq!(joint[0].value + joint[1].value, exhaustive);
        assert!(joint[0].visits[..joint[0].len].iter()
            .all(|aid| !joint[1].visits[..joint[1].len].contains(aid)));
        let unreachable = [prob.day_steps + 1; MAX_AGENTS];
        let failed = pair_eod_sweeps(&prob, &prefixes, &p_cell, &unreachable, &p_fuel);
        assert_eq!([failed[0].len, failed[1].len], [0, 0]);
        let (_, greedy) = emit_tanker_eod_sweep(&prob, &prefixes, &p_cell, &p_stop, &p_fuel, false, false);
        assert_eq!(greedy[..3], [true, true, false]);
        let (tankers, served) = emit_tanker_eod_sweep(&prob, &prefixes, &p_cell, &p_stop, &p_fuel, true, false);
        assert_eq!(served[..3], [true, true, true]);
        let mut actions = vec![Vec::new(); 3];
        actions.extend(tankers);
        let plan = pack_and_pad_plan(&prob.grid, 5, 6, &[1, 4, 7, 2, 0], &actions).unwrap();
        let trace = simulate_prob_trace(&prob, &plan);
        assert!(trace.valid);
        assert_eq!(trace.end_fuels[..3], [25, 25, 25]);
    }
    use crate::sim::simulate_day_trace;

    #[test]
    fn test_canonical_plan_score_matches_score_config_plan_and_polish_improves_plan() {
        let raw = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [30, 30],
          "fuelLimits": 40,
          "players": 2,
          "busyThreshold": 2,
          "jammedThreshold": 4,
          "agents": [0, 1],
          "spots": [
            {"pos": 2, "brand": 0, "stocks": 3},
            {"pos": 3, "brand": 1, "stocks": 3},
            {"pos": 7, "brand": 2, "stocks": 3}
          ],
          "map": {
            "width": 4,
            "height": 4,
            "cells": [
              [0, 0, 0, 0],
              [0, 0, 0, 0],
              [0, 0, 0, 0],
              [0, 0, 0, 0]
            ]
          }
        }"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
        let agent_types = [0, 1];
        let agent_fuels = [20, 40];
        let road_state = vec![0i32; cfg.num_cells];
        let match_mask = BitMask256::default();

        let prob = SolverProblem::from_slices(
            cfg.width,
            cfg.height,
            cfg.day_steps[0],
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_chains,
            cfg.num_agents,
            1,
            2,
            &cfg.terrain,
            &road_state,
            &cfg.cell_spot,
            &cfg.spot_cell,
            &cfg.spot_chain,
            &cfg.spot_stock,
            match_mask,
            &agent_types,
            &cfg.agent_starts,
            &agent_fuels,
            &[BitMask256::default(); 2],
            &cfg.day_steps[1..],
            None,
            cfg.busy,
            cfg.jammed,
            cfg.players,
            1,
        );

        let wait_plan = make_emergency_wait_plan(2, 30);
        let polished = polish_and_boost_day(&prob, std::slice::from_ref(&wait_plan), 40.0, 42);

        let tr_wait = simulate_day_trace(
            &prob.grid,
            30,
            40,
            cfg.num_spots,
            2,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &agent_types,
            &cfg.agent_starts,
            &agent_fuels,
            None,
            &wait_plan,
            true,
        );
        let tr_pol = simulate_day_trace(
            &prob.grid,
            30,
            40,
            cfg.num_spots,
            2,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &agent_types,
            &cfg.agent_starts,
            &agent_fuels,
            None,
            &polished,
            true,
        );
        assert!(tr_pol.valid);
        let sc_prob = canonical_plan_score(&prob, &tr_pol);
        let sc_cfg = score_config_plan(&cfg, None, &match_mask, &agent_types, 1, &tr_pol);
        assert_eq!(
            sc_prob, sc_cfg,
            "canonical_plan_score and score_config_plan must match"
        );
        assert!(
            sc_prob > canonical_plan_score(&prob, &tr_wait),
            "polished plan must strictly improve over idle wait plan"
        );
        assert_eq!(tr_pol.daily_chains, 3);
    }

    #[test]
    fn test_decongest_and_stage2_free_fuel_boost() {
        // 4x4 map with row 0 = [0, 1(ROAD), 1(ROAD), 0], spots at 3 (brand 0) and 8 (brand 1)
        let raw = r#"{
          "daySeconds": [30.0, 30.0, 30.0],
          "daySteps": [24, 90, 90],
          "fuelLimits": 100,
          "players": 1,
          "busyThreshold": 1,
          "jammedThreshold": 2,
          "agents": [0, 3],
          "spots": [
            {"pos": 3, "brand": 0, "stocks": 3},
            {"pos": 8, "brand": 1, "stocks": 3}
          ],
          "map": {
            "width": 4,
            "height": 4,
            "cells": [
              [0, 1, 1, 0],
              [0, 0, 0, 0],
              [0, 0, 0, 0],
              [0, 0, 0, 0]
            ]
          }
        }"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
        let agent_types = [0, 1];
        let agent_fuels = [50, 100];
        let road_state = vec![0i32; cfg.num_cells];
        let prev_stays = vec![1i32; cfg.num_cells];
        let mut match_mask = BitMask256::default();
        match_mask.set(0);

        let prob = SolverProblem::from_slices(
            cfg.width,
            cfg.height,
            cfg.day_steps[1],
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_chains,
            cfg.num_agents,
            2,
            3,
            &cfg.terrain,
            &road_state,
            &cfg.cell_spot,
            &cfg.spot_cell,
            &cfg.spot_chain,
            &cfg.spot_stock,
            match_mask,
            &agent_types,
            &cfg.agent_starts,
            &agent_fuels,
            &[BitMask256::default(); 2],
            &cfg.day_steps[2..],
            Some(&prev_stays),
            cfg.busy,
            cfg.jammed,
            cfg.players,
            1,
        );

        // Patrol 0 walks 0 -> 1(ROAD) -> 2(ROAD) -> 3 (spot 0) in 4 steps, waits 86 steps at cell 3 (tanker 1 waits 90 steps at cell 3!)
        let base_plan = pack_and_pad_plan(
            &prob.grid,
            2,
            90,
            &cfg.agent_starts,
            &[vec![(0, 2), (0, 2), (0, 2), (1, 86)], vec![(1, 90)]],
        )
        .unwrap();

        let tr_base = simulate_prob_trace(&prob, &base_plan);
        assert!(tr_base.valid);
        assert_eq!(
            canonical_plan_score(&prob, &tr_base),
            score_config_plan(&cfg, Some(&prev_stays), &match_mask, &agent_types, 2, &tr_base)
        );

        // Decongest should reroute 0 -> 3 off the threatened road cells 1 & 2
        let dec = decongest_roads_for_tomorrow(&prob, &base_plan).expect("should decongest road");
        let tr_dec = simulate_prob_trace(&prob, &dec);
        assert!(tr_dec.valid);
        assert_eq!(tr_dec.stays[1] + tr_dec.stays[2], 0);

        // Stage 2 free-fuel boost should insert spot 1 (pos 8) into pre-refuel prefix before meeting tanker at cell 3!
        let boosted = stage2_free_fuel_boost(&prob, &base_plan, 30.0, 2026)
            .expect("stage2 should insert unvisited spot 1 before refuel");
        let tr_boost = simulate_prob_trace(&prob, &boosted);
        assert!(tr_boost.valid);
        assert_eq!(tr_boost.daily_chains, 2);
        assert_eq!(tr_boost.end_fuels[0], 100);
    }

    #[test]
    fn test_stage2_free_fuel_boost_midday_refuel_immediate_depart_on_plain() {
        // 5x2 all-PLAIN map (step_cost=2, fuel_cost=1).
        // Patrol 0 starts at cell 0 (fuel=20), walks 0 -> 1 -> 2 (4 steps), waits 10 steps at PLAIN
        // cell 2 alongside Tanker 1 (t=4..14), and IMMEDIATELY departs at t_ref=14 via MOVE(2 -> 3 -> 4)
        // to harvest spot 0 at cell 4 while Tanker 1 stays at cell 2 all 30 steps.
        // At t=15, Patrol 0 is mid-move [14, 16] so trace_cells[15][0] is STILL 2 alongside Tanker 1!
        let raw = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [30, 90],
          "fuelLimits": 100,
          "players": 1,
          "busyThreshold": 4,
          "jammedThreshold": 8,
          "agents": [0, 2],
          "spots": [
            {"pos": 4, "brand": 0, "stocks": 2},
            {"pos": 5, "brand": 1, "stocks": 2}
          ],
          "map": {
            "width": 5,
            "height": 2,
            "cells": [
              [0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0]
            ]
          }
        }"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
        let agent_types = [0, 1];
        let agent_fuels = [20, 100];
        let road_state = vec![0i32; cfg.num_cells];

        let prob = SolverProblem::from_slices(
            cfg.width,
            cfg.height,
            cfg.day_steps[0],
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_chains,
            cfg.num_agents,
            1,
            2,
            &cfg.terrain,
            &road_state,
            &cfg.cell_spot,
            &cfg.spot_cell,
            &cfg.spot_chain,
            &cfg.spot_stock,
            BitMask256::default(),
            &agent_types,
            &cfg.agent_starts,
            &agent_fuels,
            &[BitMask256::default(); 2],
            &cfg.day_steps[1..],
            None,
            cfg.busy,
            cfg.jammed,
            cfg.players,
            1,
        );

        let base_plan = pack_and_pad_plan(
            &prob.grid,
            2,
            30,
            &cfg.agent_starts,
            &[
                vec![(0, 2), (0, 2), (1, 10), (0, 2), (0, 2), (1, 12)],
                vec![(1, 30)],
            ],
        )
        .unwrap();

        let tr_base = simulate_prob_trace(&prob, &base_plan);
        assert!(tr_base.valid);
        assert_eq!(tr_base.daily_chains, 1);
        assert_eq!(tr_base.trace_cells[14][0], 2);
        assert_eq!(
            tr_base.trace_cells[15][0], 2,
            "patrol must still be on PLAIN cell 2 at t=15 mid-move"
        );

        let boosted = stage2_free_fuel_boost(&prob, &base_plan, 30.0, 2026)
            .expect("stage2 must align mid-day refuel at t_ref=14 and harvest free pre-refuel spot 1");
        let tr_boost = simulate_prob_trace(&prob, &boosted);
        assert!(tr_boost.valid);
        assert_eq!(tr_boost.daily_chains, 2);
        assert_eq!(tr_boost.end_cells[0], 4);
        assert_eq!(tr_boost.end_fuels[0], 98);
    }

    #[test]
    fn test_late_aligned_eod_sweep_unlocks_stage2_free_fuel_slack() {
        let raw = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [30, 90],
          "fuelLimits": 100,
          "players": 1,
          "busyThreshold": 4,
          "jammedThreshold": 8,
          "agents": [0, 4, 1],
          "spots": [
            {"pos": 2, "brand": 0, "stocks": 2},
            {"pos": 5, "brand": 1, "stocks": 2},
            {"pos": 3, "brand": 2, "stocks": 2}
          ],
          "map": {
            "width": 5,
            "height": 2,
            "cells": [
              [0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0]
            ]
          }
        }"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
        let agent_types = [0, 0, 1];
        let agent_fuels = [50, 50, 100];
        let road_state = vec![0i32; cfg.num_cells];
        let prob = SolverProblem::from_slices(
            cfg.width,
            cfg.height,
            cfg.day_steps[0],
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_chains,
            cfg.num_agents,
            1,
            2,
            &cfg.terrain,
            &road_state,
            &cfg.cell_spot,
            &cfg.spot_cell,
            &cfg.spot_chain,
            &cfg.spot_stock,
            BitMask256::default(),
            &agent_types,
            &cfg.agent_starts,
            &agent_fuels,
            &[BitMask256::default(); 3],
            &cfg.day_steps[1..],
            None,
            cfg.busy,
            cfg.jammed,
            cfg.players,
            1,
        );
        // P0: 0 -> 1 -> 2 (4 steps, parks on spot 0), P1: 4 -> 3 (2 steps, parks on spot 2), Tk: waits
        let raw_plan = pack_and_pad_plan(
            &prob.grid,
            3,
            30,
            &cfg.agent_starts,
            &[
                vec![(0, 2), (0, 2), (1, 26)],
                vec![(0, 5), (1, 28)],
                vec![(1, 30)],
            ],
        )
        .unwrap();
        let polished = polish_and_boost_day(&prob, &[raw_plan], 40.0, 2026);
        let tr = simulate_prob_trace(&prob, &polished);
        assert!(tr.valid);
        assert_eq!(tr.daily_chains, 3, "must harvest spot 1 via late-sweep pre-refuel slack");
        assert_eq!(tr.end_fuels[0], 100);
        assert_eq!(tr.end_fuels[1], 100);
    }

    #[test]
    fn test_hyper_jam_carryover_penalizes_rejamming_already_jammed_road() {
        // 1x4 corridor: cell 0 = PLAIN, cell 1 = ROAD (already prev_stays=2 -> jammed), cells 2,3 = PLAIN.
        // Day 2 of 4 (ds=20, next=65 -> hyper_jam_eve=true, players=1, busy=1, jam=2).
        // Stepping onto cell 1 again with cnt >= 2 must incur the hyper_jam_eve carryover penalty
        // rather than zero traffic penalty!
        let prev = [0, 2, 0, 0];
        let prob = SolverProblem::from_slices(
            4, 1, 20, 100, 1, 1, 1, 2, 4,
            &[0, 3, 0, 0], &[0, 2, 0, 0], &[-1, -1, -1, 0], &[3], &[0], &[1],
            BitMask256::default(), &[0], &[0], &[100],
            &[BitMask256::default()], &[65, 64], Some(&prev), 1.0, 2.0, 1, 1,
        );
        let stay_plain = pack_and_pad_plan(&prob.grid, 1, 20, &[0], &[vec![(1, 20)]]).unwrap();
        let tr_plain = simulate_prob_trace(&prob, &stay_plain);
        let step_road = pack_and_pad_plan(&prob.grid, 1, 20, &[0], &[vec![(0, 2), (1, 18)]]).unwrap();
        let tr_road = simulate_prob_trace(&prob, &step_road);
        assert!(tr_plain.valid && tr_road.valid);
        assert!(tr_road.stays[1] >= 2);
        let sc_plain = canonical_plan_score(&prob, &tr_plain);
        let sc_road = canonical_plan_score(&prob, &tr_road);
        assert!(
            sc_plain - sc_road > 250_000,
            "re-jamming an already-jammed road on hyper_jam_eve must pay carryover jam penalty (diff={})",
            sc_plain - sc_road
        );
    }

    use crate::solver::ScopedEnvVar;

    #[test]
    fn test_solo_stage_flank_and_q4_tight76_gates() {
        let gw = 32;
        let gh = 32;
        let mut spots = Vec::with_capacity(25);
        for i in 0..10 {
            spots.push((2 + i) * gw + 4);
            spots.push((18 + i) * gw + 4);
        }
        spots.push(3 * gw + 30); // NE (30, 3)
        spots.push(21 * gw + 24);
        spots.push(23 * gw + 26);
        spots.push(25 * gw + 28);
        spots.push(27 * gw + 31); // SE (31, 27)
        let stocks = vec![1; spots.len()];
        let patrols = [6 * gw + 4, 23 * gw + 4, 3 * gw + 30, 27 * gw + 31];

        let fix_cs = SoloFlankFixes {
            col_split: true,
            corner_span: true,
            ..SoloFlankFixes::default()
        };
        let smap_legacy = SoloSpotFlankMap::build(gw, gh, spots.len(), &spots, &stocks, SoloFlankFixes::default());
        let smap_fixed = SoloSpotFlankMap::build(gw, gh, spots.len(), &spots, &stocks, fix_cs);
        let pen_legacy = compute_solo_stage_flank_pen(
            &smap_legacy,
            gw,
            gh,
            (gw * gh) as usize,
            spots.len(),
            &spots,
            &stocks,
            &patrols,
            SoloFlankFixes::default(),
        );
        let pen_fixed = compute_solo_stage_flank_pen(
            &smap_fixed,
            gw,
            gh,
            (gw * gh) as usize,
            spots.len(),
            &spots,
            &stocks,
            &patrols,
            fix_cs,
        );
        assert_eq!(
            pen_legacy - pen_fixed,
            950_000,
            "polish flank_stage_pen must drop +950,000 east_p>=2 penalty when east spots span 24 > 20 rows"
        );

        let env_fixes = {
            let _g = ScopedEnvVar::set("HEXUDON_FIX_Q4_TIGHT76", "1");
            SoloFlankFixes::from_env(true)
        };
        assert!(env_fixes.q4_tight76);
        assert_eq!(env_fixes.tight_flank_cap(), 76);
        assert_eq!(env_fixes.tight_reserve_cap(), 74);
        assert!(!crate::solver::solo_reserve_terminal_window(false, 73));
        assert!(crate::solver::solo_allow_terminal_post_loop(false, 73, 0, env_fixes));
        assert!(!crate::solver::solo_allow_terminal_post_loop(false, 73, 1, env_fixes));
    }

    #[test]
    fn test_outlier_park_solo_terminal_variants_anchors_unguarded_outlier() {
        let mut terrain = vec![0i32; 60];
        terrain[10] = 2;
        terrain[50] = 2;
        let mut prev_stays = vec![0i32; 60];
        for x in 4..=17 {
            let cid = 20 + x;
            terrain[cid] = 3;
            if x != 10 && x != 11 {
                prev_stays[cid] = 2;
            }
        }
        let road_state = vec![0i32; 60];
        let mut cell_spot = vec![-1i32; 60];
        let spot_cell = [1, 42, 4, 58];
        for (s, &c) in spot_cell.iter().enumerate() {
            cell_spot[c as usize] = s as i32;
        }
        let spot_chain = [0, 1, 2, 3];
        let spot_stock = [1, 1, 1, 1];
        let agent_types = [0, 0, 0, 1];
        let agent_starts = [58, 0, 41, 22];
        let agent_fuels = [100, 100, 100, 100];

        let mut prob = SolverProblem::from_slices(
            20,
            3,
            90,
            100,
            4,
            4,
            4,
            2,
            3,
            &terrain,
            &road_state,
            &cell_spot,
            &spot_cell,
            &spot_chain,
            &spot_stock,
            BitMask256::default(),
            &agent_types,
            &agent_starts,
            &agent_fuels,
            &[BitMask256::default(); 4],
            &[65],
            Some(&prev_stays),
            1.0,
            3.0,
            1,
            1,
        );
        prob.matheuristic_mode = true;

        let mut p0_acts = vec![(0, 5); 7];
        p0_acts.push((0, 0));
        p0_acts.push((0, 5));
        p0_acts.push((0, 0));
        p0_acts.extend(std::iter::repeat_n((0, 5), 5));
        p0_acts.push((1, 62));

        let base_plan = pack_and_pad_plan(
            &prob.grid,
            4,
            90,
            &agent_starts,
            &[
                p0_acts,
                vec![(0, 2), (1, 88)],
                vec![(0, 2), (1, 88)],
                vec![(1, 90)],
            ],
        )
        .unwrap();
        let tr_base = simulate_prob_trace(&prob, &base_plan);
        assert!(tr_base.valid, "base plan must be strictly valid (err={})", tr_base.error_code);
        assert_eq!(tr_base.daily_chains, 4);
        assert!(
            (0..3).all(|a| hex_cell_dist(20, tr_base.end_cells[a], 58) > 6),
            "base plan must leave outlier spot 58 unguarded: {:?}",
            &tr_base.end_cells[..3]
        );

        {
            let _off_combo = ScopedEnvVar::set("HEXUDON_VN_COMBO", "0");
            let _off = ScopedEnvVar::set("HEXUDON_CAND_OUTLIER_PARK", "0");
            let vars_off = solo_terminal_variants(&prob, &base_plan, &tr_base, &BitMask256::default());
            assert!(
                vars_off.iter().all(|vp| {
                    let tr = simulate_prob_trace(&prob, vp);
                    !tr.valid || (0..3).all(|a| hex_cell_dist(20, tr.end_cells[a], 58) > 6)
                }),
                "without outlier_park, outlier cell 58 must remain unguarded"
            );
        }

        let vars = {
            let _on = ScopedEnvVar::set("HEXUDON_CAND_OUTLIER_PARK", "1");
            prob.matheuristic_mode = false;
            let vars_non_mh = solo_terminal_variants(&prob, &base_plan, &tr_base, &BitMask256::default());
            assert!(
                vars_non_mh.iter().all(|vp| {
                    let tr = simulate_prob_trace(&prob, vp);
                    !tr.valid || (0..3).all(|a| hex_cell_dist(20, tr.end_cells[a], 58) > 6)
                }),
                "when matheuristic_mode is false, outlier_park must not fire"
            );
            prob.matheuristic_mode = true;
            solo_terminal_variants(&prob, &base_plan, &tr_base, &BitMask256::default())
        };

        let anchored = vars.iter().find_map(|vp| {
            let tr = simulate_prob_trace(&prob, vp);
            if !tr.valid || tr.daily_chains != 4 {
                return None;
            }
            let min_hd = (0..3)
                .map(|a| hex_cell_dist(20, tr.end_cells[a], 58))
                .min()
                .unwrap();
            (min_hd <= 2).then_some((tr, min_hd))
        });
        assert!(
            anchored.is_some(),
            "solo_terminal_variants under HEXUDON_CAND_OUTLIER_PARK=1 must emit a valid full-chain plan anchoring a patrol within hd <= 2 of outlier cell 58"
        );
    }

    #[test]
    fn test_polish_preserves_tail_strict_incumbent_under_tight_deadline() {
        let terrain = vec![0i32; 12];
        let road_state = vec![0i32; 12];
        let mut cell_spot = vec![-1i32; 12];
        let spot_cell = [1i32, 3, 7, 9];
        for (s, &c) in spot_cell.iter().enumerate() {
            cell_spot[c as usize] = s as i32;
        }
        let spot_chain = [0, 1, 2, 3];
        let spot_stock = [1, 1, 1, 1];
        let agent_types = [0, 0];
        let agent_starts = [0, 6];
        let agent_fuels = [20, 20];
        let prob = SolverProblem::from_slices(
            6,
            2,
            10,
            20,
            4,
            4,
            2,
            1,
            2,
            &terrain,
            &road_state,
            &cell_spot,
            &spot_cell,
            &spot_chain,
            &spot_stock,
            BitMask256::default(),
            &agent_types,
            &agent_starts,
            &agent_fuels,
            &[BitMask256::default(); 2],
            &[10],
            None,
            1.0,
            3.0,
            1,
            1,
        );
        let wait_plan = make_emergency_wait_plan(2, 10);
        let one_chain = pack_and_pad_plan(
            &prob.grid,
            2,
            10,
            &agent_starts,
            &[vec![(0, 2), (1, 8)], vec![(1, 10)]],
        )
        .unwrap();
        let two_chains = pack_and_pad_plan(
            &prob.grid,
            2,
            10,
            &agent_starts,
            &[vec![(0, 2), (1, 8)], vec![(0, 2), (1, 8)]],
        )
        .unwrap();
        let three_chains = pack_and_pad_plan(
            &prob.grid,
            2,
            10,
            &agent_starts,
            &[
                vec![(0, 2), (0, 2), (0, 2), (1, 4)],
                vec![(0, 2), (1, 8)],
            ],
        )
        .unwrap();
        let tr3 = simulate_prob_trace(&prob, &three_chains);
        assert!(tr3.valid && tr3.daily_chains == 3);
        let sc3 = canonical_plan_score(&prob, &tr3);

        // Place inferior and duplicate plans ahead of the strongest tail plan, with 0ms budget.
        let raw_plans = vec![
            wait_plan.clone(),
            wait_plan,
            one_chain.clone(),
            one_chain,
            two_chains,
            three_chains.clone(),
            three_chains,
        ];
        let (best_p, pool_out) =
            polish_and_boost_day_with_pool(&prob, &raw_plans, 0.0, 2026, 1);
        let tr_best = simulate_prob_trace(&prob, &best_p);
        assert!(tr_best.valid, "best_p must be strictly valid");
        assert_eq!(tr_best.daily_chains, 3);
        assert!(
            canonical_plan_score(&prob, &tr_best) >= sc3,
            "must preserve >= tail strict score {}",
            sc3
        );
        assert!(
            !pool_out.iter().any(|p| plans_active_eq(p, &best_p, 2)),
            "pool_out must not duplicate best_p"
        );
    }

    #[test]
    fn test_min_ef_bonus_capped_noop_cap_and_canonical_config_parity() {
        // 1. No-op exact equality for fl <= 85 and for is_last_day == true (any fl)
        for fl in [40, 68, 80, 85] {
            assert_eq!(capped_min_ef_line(false, fl, 29, 66), fl);
            for ef in [0, 12, fl] {
                assert_eq!(
                    min_ef_bonus_capped(false, fl, 29, 66, ef),
                    (ef as i64) * 14_000
                );
            }
        }
        assert_eq!(capped_min_ef_line(true, 208, 66, 147), 208);
        assert_eq!(min_ef_bonus_capped(true, 208, 66, 147, 150), 150 * 14_000);

        // 2. Exact cap lines & piecewise formula above cap for Q03, Q06, and Q1
        assert_eq!(capped_min_ef_line(false, 161, 59, 132), 85);
        assert_eq!(
            min_ef_bonus_capped(false, 161, 59, 132, 85),
            85 * 14_000
        );
        if ENABLE_SHARED_MIN_EF_CAP {
            assert_eq!(
                min_ef_bonus_capped(false, 161, 59, 132, 130),
                85 * 14_000 + 45 * 120
            );
        } else {
            assert_eq!(
                min_ef_bonus_capped(false, 161, 59, 132, 130),
                130 * 14_000
            );
        }

        assert_eq!(capped_min_ef_line(false, 208, 66, 147), 95);
        assert_eq!(
            min_ef_bonus_capped(false, 208, 66, 147, 95),
            95 * 14_000
        );
        if ENABLE_SHARED_MIN_EF_CAP {
            assert_eq!(
                min_ef_bonus_capped(false, 208, 66, 147, 180),
                95 * 14_000 + 85 * 120
            );
        } else {
            assert_eq!(
                min_ef_bonus_capped(false, 208, 66, 147, 180),
                180 * 14_000
            );
        }

        assert_eq!(capped_min_ef_line(false, 100, 29, 66), 45);
        assert_eq!(
            min_ef_bonus_capped(false, 100, 29, 66, 45),
            45 * 14_000
        );
        if ENABLE_SHARED_MIN_EF_CAP {
            assert_eq!(
                min_ef_bonus_capped(false, 100, 29, 66, 80),
                45 * 14_000 + 35 * 120
            );
        } else {
            assert_eq!(
                min_ef_bonus_capped(false, 100, 29, 66, 80),
                80 * 14_000
            );
        }

        // 3. Canonical == score_config_plan parity & excess-fuel tie-break / +1 udon ordering on fl=208
        for players in [2i32, 19i32] {
            let raw = format!(
                r#"{{
                  "daySeconds": [30.0, 30.0],
                  "daySteps": [80, 147],
                  "fuelLimits": 208,
                  "players": {players},
                  "busyThreshold": 2,
                  "jammedThreshold": 4,
                  "agents": [0, 1],
                  "spots": [
                    {{"pos": 2, "brand": 0, "stocks": 3}},
                    {{"pos": 3, "brand": 1, "stocks": 3}},
                    {{"pos": 7, "brand": 2, "stocks": 3}}
                  ],
                  "map": {{
                    "width": 4,
                    "height": 4,
                    "cells": [
                      [0, 0, 0, 0],
                      [0, 0, 0, 0],
                      [0, 0, 0, 0],
                      [0, 0, 0, 0]
                    ]
                  }}
                }}"#
            );
            let cfg =
                crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
            let agent_types = [0, 1];
            let agent_fuels = [208, 208];
            let road_state = vec![0i32; cfg.num_cells];
            let match_mask = BitMask256::default();
            let prob = SolverProblem::from_slices(
                cfg.width,
                cfg.height,
                cfg.day_steps[0],
                cfg.fuel_limit,
                cfg.num_spots,
                cfg.num_chains,
                cfg.num_agents,
                1,
                2,
                &cfg.terrain,
                &road_state,
                &cfg.cell_spot,
                &cfg.spot_cell,
                &cfg.spot_chain,
                &cfg.spot_stock,
                match_mask,
                &agent_types,
                &cfg.agent_starts,
                &agent_fuels,
                &[BitMask256::default(); 2],
                &cfg.day_steps[1..],
                None,
                cfg.busy,
                cfg.jammed,
                cfg.players,
                1,
            );
            assert_eq!(prob.danger_fuel_line, 66);

            let mut tr_hi = SimTraceResult::default();
            tr_hi.valid = true;
            tr_hi.daily_chains = 1;
            tr_hi.udons = 1;
            tr_hi.daily_chain_mask.set(0);
            tr_hi.end_cells[0] = 2;
            tr_hi.end_fuels[0] = 150;
            tr_hi.stays = vec![0i32; cfg.num_cells];

            let mut tr_lo = tr_hi.clone();
            tr_lo.end_fuels[0] = 140;

            let mut tr_plus_udon = tr_lo.clone();
            tr_plus_udon.udons = 2;

            let sc_hi = canonical_plan_score(&prob, &tr_hi);
            let sc_lo = canonical_plan_score(&prob, &tr_lo);
            let sc_plus_udon = canonical_plan_score(&prob, &tr_plus_udon);

            assert_eq!(
                sc_hi,
                score_config_plan(&cfg, None, &match_mask, &agent_types, 1, &tr_hi)
            );
            assert_eq!(
                sc_lo,
                score_config_plan(&cfg, None, &match_mask, &agent_types, 1, &tr_lo)
            );
            assert_eq!(
                sc_plus_udon,
                score_config_plan(&cfg, None, &match_mask, &agent_types, 1, &tr_plus_udon)
            );
            assert!(
                sc_hi > sc_lo,
                "above-cap min_ef tie-break must still favor higher fuel ({sc_hi} > {sc_lo})"
            );
            if ENABLE_SHARED_MIN_EF_CAP {
                assert!(
                    sc_plus_udon > sc_hi,
                    "+1 udon costing 10 excess fuel above cap=95 must beat conserving excess fuel ({sc_plus_udon} > {sc_hi})"
                );
            } else {
                assert!(
                    sc_hi > sc_plus_udon,
                    "without cap, 10 excess fuel * 14_000 outweighs +1 udon ({sc_hi} > {sc_plus_udon})"
                );
            }
        }
    }
}
