use std::time::{Duration, Instant};

use crate::grid::{
    BitMask256, GridInfo, SplitMix64, ACT_SAFE_CAP, INF_DIST, MAX_AGENTS, MAX_SPOTS,
};
use crate::sim::{simulate_day_trace, FlatPlan, SimTraceResult};
use crate::solver::{dfs_eod_sweep, SolverProblem};
use crate::wire::{make_emergency_wait_plan, MatchConfig};

#[allow(clippy::too_many_arguments)]
fn score_canonical_inner(
    trace: &SimTraceResult,
    num_cells: usize,
    is_road: &[u8],
    cell_spot: &[i32],
    spot_chain: &[i32],
    match_chain_mask: &BitMask256,
    agent_types: &[i32],
    num_agents: usize,
    fuel_limit: i32,
    current_day: i32,
    is_last_day: bool,
    next_day_steps: i32,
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
    let udon_w = if tight_horizon {
        24_000i64
    } else if hyper_jam_eve {
        36_000i64
    } else if fragile_roads {
        if next_day_steps <= 75 {
            32_000i64
        } else {
            88_000i64
        }
    } else {
        90_000i64
    };
    let low_f_w = 15_500i64;
    let mid_f_w = if tight_horizon {
        4_200i64
    } else if (hyper_jam_eve || fragile_roads) && next_day_steps <= 75 {
        3_800i64
    } else {
        1_800i64
    };

    let stl = starve_line as i64;
    let dl = danger_line as i64;
    let sl = safe_line as i64;

    let mut fuel_score = 0i64;
    let mut min_ef = fuel_limit;
    let mut zero_fuel_cnt = 0i64;
    let mut parked_all_chains = BitMask256::default();
    let mut parked_new_chains = BitMask256::default();
    let mut parked_spots_cnt = 0i64;
    let mut road_end_cnt = 0i64;

    for a in 0..na {
        let end_c = trace.end_cells[a];
        let cu = end_c.max(0) as usize;
        if agent_types[a] == 0 {
            let ef = trace.end_fuels[a];
            if ef < min_ef {
                min_ef = ef;
            }
            let f = ef as i64;
            if f < stl {
                fuel_score += f * 28_000;
            } else if f < dl {
                fuel_score += stl * 28_000 + (f - stl) * low_f_w;
            } else if f < sl {
                fuel_score += stl * 28_000 + (dl - stl) * low_f_w + (f - dl) * mid_f_w;
            } else {
                fuel_score +=
                    stl * 28_000 + (dl - stl) * low_f_w + (sl - dl) * mid_f_w + (f - sl) * 120;
            }
            if ef == 0 {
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
        } else if cu < num_cells && cu < is_road.len() && is_road[cu] != 0 {
            road_end_cnt += 1;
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
            if flow_after >= jam_th && flow_base < jam_th {
                newly_jammed += 1;
            } else if flow_after >= busy_th && flow_base < busy_th {
                newly_busy += 1;
            }
        }
    }

    let (jam_unit_pen, busy_unit_pen, road_stay_unit) = if hyper_jam_eve {
        (68_000i64, 16_500i64, 380i64)
    } else if fragile_roads && next_day_steps <= 75 {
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

    new_all * 10_000_000_000
        + daily_c * 100_000_000
        + parked_new * 220_000
        + parked_all * 145_000
        + extra_same_chain_spots * 45_000
        + udons * udon_w
        + fuel_score
        + (min_ef as i64) * 1_500
        - zero_fuel_cnt * 180_000
        - road_end_cnt * 120_000
        - traffic_pen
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
        n,
        &prob.grid.is_road[..n],
        &prob.cell_spot[..n],
        &prob.spot_chain[..prob.num_spots],
        &prob.match_chain_mask,
        &prob.agent_type[..prob.num_agents],
        prob.num_agents,
        prob.fuel_limit,
        prob.current_day,
        prob.is_last_day,
        prob.next_day_steps,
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
    let mut future_sum = 0i32;
    for i in 0..rem_days {
        future_sum += cfg
            .day_steps
            .get(day_idx + 1 + i)
            .copied()
            .unwrap_or(cur_steps);
    }

    let eff_players = cfg.players.max(1);
    let eff_busy = if cfg.busy > 0.0 { cfg.busy } else { 4.0 };
    let eff_jam = if cfg.jammed > eff_busy {
        cfg.jammed
    } else {
        eff_busy * 2.0
    };
    let fragile_roads = !is_last
        && (eff_busy * (eff_players as f64) <= 2.5)
        && (eff_jam * (eff_players as f64) > 2.5);
    let eve_cap = if eff_jam * (eff_players as f64) <= 2.5 {
        82
    } else {
        75
    };
    let eve_bottleneck =
        !is_last && (eff_busy * (eff_players as f64) <= 6.5) && (next_ds <= eve_cap);

    let (starve_line, danger_line, safe_line) = if !is_last {
        let dl = cfg.fuel_limit.min(((next_ds * 45) / 100).max(6));
        let stl = dl.min(20.min(((next_ds * 24) / 100).max(6)));
        let sl = cfg.fuel_limit.min(((future_sum * 55) / 100).max(dl + 10));
        (stl, dl, sl)
    } else {
        (0, 0, 0)
    };

    score_canonical_inner(
        trace,
        cfg.num_cells,
        &cfg.is_road,
        &cfg.cell_spot,
        &cfg.spot_chain,
        match_collected_chains,
        agent_types,
        cfg.num_agents,
        cfg.fuel_limit,
        current_day_1idx,
        is_last,
        next_ds,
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

fn simulate_prob_trace(prob: &SolverProblem, plan: &FlatPlan) -> SimTraceResult {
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
    cur_t: &mut i32,
    acts: &mut Vec<(i32, i32)>,
) -> i32 {
    let mut cur = start_c;
    // Prefer off-road mode 3 if it arrives in identical steps (avoids unnecessary road stays)
    let use_offroad = prob.p_steps(3, start_c, target_c) <= prob.t_steps(start_c, target_c);
    while cur != target_c && acts.len() < ACT_SAFE_CAP {
        let d = if use_offroad {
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

fn run_multi_tanker_eod_sweep(
    prob: &SolverProblem,
    tk_prefixes: &[(Vec<(i32, i32)>, i32, i32)],
    p_cell: &[i32; MAX_AGENTS],
    p_stop_t: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
) -> (Vec<Vec<(i32, i32)>>, [bool; MAX_AGENTS]) {
    let mut claimed = [false; MAX_AGENTS];
    let mut tk_plans = Vec::with_capacity(prob.num_tankers);

    for (ti, (pref_acts, start_c, start_t)) in tk_prefixes.iter().enumerate() {
        let _ = ti;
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
            if avail_len > 0 && avail_len <= 8 {
                let empty_seq = [0usize; MAX_AGENTS];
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

            for &aid in &best_seq[..best_len] {
                if claimed[aid] {
                    continue;
                }
                let target_c = p_cell[aid];
                let stop_t = p_stop_t[aid];
                tc = append_tk_path_vec(prob, tc, target_c, &mut tt, &mut acts);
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

    let mut t_lock = [0i32; MAX_AGENTS];
    for ts in 1..=(prob.day_steps as usize).min(tr0.trace_cells.len() - 1) {
        for ti in 0..prob.num_tankers {
            let tid = prob.tanker_ids[ti];
            let rc = tr0.trace_cells[ts][tid];
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if tr0.trace_cells[ts][aid] == rc && (ts as i32) < p_stop_t[aid] {
                    t_lock[ti] = t_lock[ti].max(ts as i32);
                }
            }
        }
    }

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
            for &aid in &best_seq[..best_len] {
                if loc_claimed[aid] {
                    continue;
                }
                let target_c = p_end_c[aid];
                let stop_t = p_stop_t[aid];
                tc = append_tk_path_vec(prob, tc, target_c, &mut tt, &mut acts);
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
        let mut best_d = 0i32;
        if prob.grid.is_road[wait_c as usize] == 0 {
            let mut lo = 1i32;
            let mut hi = (prob.day_steps - tt0 - pre_step).max(0);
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

    let mut t_lock = [0i32; MAX_AGENTS];
    for ts in 1..=(prob.day_steps as usize).min(tr0.trace_cells.len() - 1) {
        for ti in 0..prob.num_tankers {
            let tid = prob.tanker_ids[ti];
            let rc = tr0.trace_cells[ts][tid];
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if tr0.trace_cells[ts][aid] == rc && (ts as i32) < p_stop_t[aid] {
                    t_lock[ti] = t_lock[ti].max(ts as i32);
                }
            }
        }
    }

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

    // Variant A: Exact dfs_eod_sweep over parked patrols + off-road EOD escape
    let (swept_a, _) =
        run_multi_tanker_eod_sweep(prob, &tk_prefixes, &p_end_c, &p_stop_t, &p_pre_f);
    let mut acts_a = base_acts.clone();
    for ti in 0..prob.num_tankers {
        acts_a[prob.tanker_ids[ti]] = swept_a[ti].clone();
    }
    if let Some(plan_a) = pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &acts_a,
    ) {
        out_variants.push(plan_a);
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

    let mut chase_prefixes = tk_prefixes.clone();
    let mut chase_pre_f = p_pre_f;
    let mut did_any_chase = false;

    for (ti, (acts_tk, tc, tt)) in chase_prefixes.iter_mut().enumerate() {
        let _ = ti;
        loop {
            if *tt >= prob.day_steps {
                break;
            }
            let mut best_hit: Option<(usize, i32, i32)> = None;
            let mut best_score = 0i64;

            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if prob.fuel_limit - chase_pre_f[aid] <= 4 || p_stop_t[aid] <= *tt + 1 {
                    continue;
                }
                // Search in-flight timestamps t in (tt + 1 .. p_stop_t[aid])
                let t_lo = (*tt + 1).max(1);
                let t_hi = (p_stop_t[aid] - 1).min(prob.day_steps);
                if t_lo > t_hi {
                    continue;
                }
                for t in t_lo..=t_hi {
                    let mc = tr0.trace_cells[t as usize][aid];
                    let dt = prob.t_steps(*tc, mc);
                    if dt >= INF_DIST || *tt + dt > t {
                        continue;
                    }
                    let new_eod_f = (prob.fuel_limit - rem_burn_after[aid][t as usize]).max(0);
                    let f_gain = new_eod_f - chase_pre_f[aid];
                    if f_gain <= 4 {
                        continue;
                    }
                    let wait_pen = if prob.grid.is_road[mc as usize] != 0 && *tt + dt < t {
                        ((t - (*tt + dt)) as i64) * 250
                    } else {
                        0
                    };
                    let sc = (f_gain as i64) * 320 - ((t - *tt) as i64) * 25 - wait_pen;
                    if sc > best_score {
                        best_score = sc;
                        best_hit = Some((aid, t, mc));
                    }
                }
            }

            let Some((_hit_aid, t_hit, mc_hit)) = best_hit else {
                break;
            };
            *tc = append_tk_path_vec(prob, *tc, mc_hit, tt, acts_tk);
            if *tc != mc_hit || *tt > t_hit {
                break;
            }
            if *tt < t_hit {
                push_coalesced_act(acts_tk, 1, t_hit - *tt);
                *tt = t_hit;
            }
            for pi in 0..prob.num_patrols {
                let aj = prob.patrol_ids[pi];
                if tr0.trace_cells[t_hit as usize][aj] == mc_hit {
                    let nf = (prob.fuel_limit - rem_burn_after[aj][t_hit as usize]).max(0);
                    if nf > chase_pre_f[aj] {
                        chase_pre_f[aj] = nf;
                    }
                }
            }
            did_any_chase = true;
        }
    }

    if did_any_chase {
        let (swept_b, _) =
            run_multi_tanker_eod_sweep(prob, &chase_prefixes, &p_end_c, &p_stop_t, &chase_pre_f);
        for ti in 0..prob.num_tankers {
            base_acts[prob.tanker_ids[ti]] = swept_b[ti].clone();
        }
        if let Some(plan_b) = pack_and_pad_plan(
            &prob.grid,
            prob.num_agents,
            prob.day_steps,
            &prob.agent_cell[..prob.num_agents],
            &base_acts,
        ) {
            out_variants.push(plan_b);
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

    let mut t_lock = [0i32; MAX_AGENTS];
    if prob.num_tankers > 0 && tr0.trace_cells.len() > 1 {
        for ts in 1..=(prob.day_steps as usize).min(tr0.trace_cells.len() - 1) {
            for ti in 0..prob.num_tankers {
                let tid = prob.tanker_ids[ti];
                let rc = tr0.trace_cells[ts][tid];
                for pi in 0..prob.num_patrols {
                    let aid = prob.patrol_ids[pi];
                    if tr0.trace_cells[ts][aid] == rc && (ts as i32) < p_stop_t[aid] {
                        t_lock[ti] = t_lock[ti].max(ts as i32);
                    }
                }
            }
        }
    }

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
        let udon_scav_w = if tight_horizon {
            24_000i64
        } else if prob.fragile_roads {
            if prob.next_day_steps <= 75 {
                35_000i64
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
                        let force_offroad = prob.eve_of_bottleneck
                            && (prob.jam_th * eff_p <= 5.2)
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
                            let max_df = if force_offroad { 8 } else { 10 };
                            if after_f < 4.max(prob.danger_fuel_line) || df > max_df {
                                continue;
                            }
                            if tight_horizon
                                && new_chain_bonus == 0
                                && !(is_park_upgrade && df <= 3)
                            {
                                continue;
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
    let mut is_risky = vec![false; n];
    let mut any_risky = false;
    for cid in 0..n.min(tr0.stays.len()) {
        let cnt = tr0.stays[cid];
        if cnt > 0 && prob.grid.is_road[cid] != 0 {
            let prev_c = if prob.current_day >= 2 {
                prob.prev_road_stays[cid]
            } else {
                0
            };
            if ((prev_c + cnt) as f64) / eff_players >= prob.busy_th {
                is_risky[cid] = true;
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
        orig_acts: Vec<(i32, i32)>,
    }
    struct Segment {
        t_beg: i32,
        t_end: i32,
        legs: Vec<SubLeg>,
        wait_slack: i32,
        ends_at_refuel: bool,
    }

    let eval_offroad_leg = |u: i32, v: i32, is_tk: bool| -> Option<(i32, i32, i32, Vec<(i32, i32)>)> {
        let mut best: Option<(i32, i32, i32, Vec<(i32, i32)>)> = None;
        for m in [1usize, 3usize] {
            if prob.p_steps(m, u, v) >= INF_DIST {
                continue;
            }
            let mut cur = u;
            let mut ns = 0i32;
            let mut nf = 0i32;
            let mut nrs = 0i32;
            let mut acts = Vec::new();
            let mut ok = true;
            while cur != v && acts.len() < ACT_SAFE_CAP {
                let d = prob.p_dir(m, cur, v);
                if d < 0 {
                    ok = false;
                    break;
                }
                let cu = cur as usize;
                let nb = prob.grid.neigh[cu][d as usize];
                if nb < 0 {
                    ok = false;
                    break;
                }
                ns += prob.grid.step_cost[cu] as i32;
                if !is_tk {
                    nf += prob.grid.fuel_cost[cu] as i32;
                }
                if is_risky[nb as usize] {
                    nrs += prob.grid.step_cost[nb as usize] as i32;
                }
                acts.push((0, d as i32));
                cur = nb;
            }
            if !ok || cur != v {
                continue;
            }
            if best
                .as_ref()
                .map_or(true, |(bs, bf, brs, _)| (nrs, ns, nf) < (*brs, *bs, *bf))
            {
                best = Some((ns, nf, nrs, acts));
            }
        }
        best
    };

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

        let mut segments: Vec<Segment> = Vec::new();
        let mut seg_start_t = 0i32;
        let mut sublegs: Vec<SubLeg> = Vec::new();
        let mut cur_c = prob.agent_cell[aid];
        let mut cur_t = 0i32;
        let mut leg_u = cur_c;
        let mut leg_s = 0i32;
        let mut leg_f = 0i32;
        let mut leg_rs = 0i32;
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
                            orig_acts: std::mem::take(&mut leg_acts),
                        });
                        leg_u = cur_c;
                        leg_s = 0;
                        leg_f = 0;
                        leg_rs = 0;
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
                if is_risky[nb as usize] {
                    leg_rs += prob.grid.step_cost[nb as usize] as i32;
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
                        orig_acts: std::mem::take(&mut leg_acts),
                    });
                    leg_u = cur_c;
                    leg_s = 0;
                    leg_f = 0;
                    leg_rs = 0;
                } else if !is_tk {
                    let sp = prob.cell_spot[cur_c as usize];
                    if sp >= 0 && tr0.agent_collected_spots[aid].get(sp) && !seen_spots.get(sp) {
                        seen_spots.set(sp);
                        sublegs.push(SubLeg {
                            u: leg_u,
                            v: cur_c,
                            orig_s: leg_s,
                            orig_f: leg_f,
                            orig_rs: leg_rs,
                            orig_acts: std::mem::take(&mut leg_acts),
                        });
                        leg_u = cur_c;
                        leg_s = 0;
                        leg_f = 0;
                        leg_rs = 0;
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
                        orig_acts: std::mem::take(&mut leg_acts),
                    });
                    leg_u = cur_c;
                    leg_s = 0;
                    leg_f = 0;
                    leg_rs = 0;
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
                let mut swaps: Vec<(i32, usize, i32, i32, Vec<(i32, i32)>)> = Vec::new();
                for (idx_l, l) in seg.legs.iter().enumerate() {
                    if l.orig_rs <= 0 || l.u == l.v {
                        continue;
                    }
                    let Some((ns, nf, nrs, new_acts)) = eval_offroad_leg(l.u, l.v, is_tk) else {
                        continue;
                    };
                    if nrs >= l.orig_rs {
                        continue;
                    }
                    let ds = ns - l.orig_s;
                    let df = (nf - l.orig_f).max(0);
                    if ds <= cur_step_slack && df <= seg_fuel_slack {
                        let prio = (l.orig_rs - nrs) * 12 - ds.max(0);
                        swaps.push((prio, idx_l, ds, df, new_acts));
                    }
                }
                swaps.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                for (_, idx_l, ds, df, new_acts) in swaps {
                    if ds <= cur_step_slack && df <= seg_fuel_slack {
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
    if !tr_new.valid || tr_new.daily_chains < tr0.daily_chains || tr_new.udons < tr0.udons {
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
        let m_order: &[usize] = if !prob.is_last_day
            && (prob.eve_of_bottleneck || (prob.fragile_roads && prob.next_day_steps <= 75))
        {
            &[2, 0, 3, 1]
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
    let eff_p = (prob.players.max(1)) as f64;
    let hyper_jam_eve = prob.eve_of_bottleneck && (prob.jam_th * eff_p <= 2.5);
    if (!prob.is_last_day && (hyper_jam_eve || prob.fuel_limit < 85)) || rem_ms < 4.0 {
        return None;
    }
    if prob.num_tankers == 0 || prob.num_patrols == 0 || prob.num_spots == 0 {
        return None;
    }
    let tr0 = simulate_prob_trace(prob, best_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 6 {
        return None;
    }

    let t0 = Instant::now();
    let deadline = t0 + Duration::from_micros(((rem_ms * 0.70).clamp(2.0, 35.0) * 1000.0) as u64);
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
        while pref_spots.len() >= 2 && iter < 640 && Instant::now() < deadline {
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
    let t0 = Instant::now();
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

    let mut pre_swept: Vec<FlatPlan> = Vec::with_capacity(raw_plans.len() * 3 + 1);
    for rp in raw_plans {
        pre_swept.push(rp.clone());
        for sw in upgrade_tanker_sweep_and_chase(prob, rp) {
            pre_swept.push(sw);
        }
    }

    for cand_s in pre_swept {
        if let Some(scav) = scavenge_patrol_tails(prob, &cand_s) {
            if !prob.is_last_day {
                if let Some(dec_s) = decongest_roads_for_tomorrow(prob, &scav) {
                    consider(dec_s, &mut best_plan, &mut best_score);
                }
            }
            consider(scav, &mut best_plan, &mut best_score);
        }
        if !prob.is_last_day {
            if let Some(dec_c) = decongest_roads_for_tomorrow(prob, &cand_s) {
                consider(dec_c, &mut best_plan, &mut best_score);
            }
        }
        consider(cand_s, &mut best_plan, &mut best_score);
    }

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let s2_gate_ms = if remaining_budget_ms >= 20.0 && elapsed_ms < remaining_budget_ms * 0.85 {
        remaining_budget_ms.max(20.0)
    } else {
        remaining_budget_ms - elapsed_ms
    };
    if s2_gate_ms >= 8.0 {
        let s2_sub_ms = (s2_gate_ms * 0.55).max(6.0);
        let base_best = best_plan.clone();
        if let Some(late_base) = build_late_aligned_eod_sweep(prob, &base_best) {
            consider(late_base.clone(), &mut best_plan, &mut best_score);
            if let Some(boosted_late) =
                stage2_free_fuel_boost(prob, &late_base, s2_sub_ms, seed ^ 0x1357_9BDF)
            {
                if let Some(scav_bl) = scavenge_patrol_tails(prob, &boosted_late) {
                    if !prob.is_last_day {
                        if let Some(dec_sbl) = decongest_roads_for_tomorrow(prob, &scav_bl) {
                            consider(dec_sbl, &mut best_plan, &mut best_score);
                        }
                    }
                    consider(scav_bl, &mut best_plan, &mut best_score);
                }
                if !prob.is_last_day {
                    if let Some(dec_bl) = decongest_roads_for_tomorrow(prob, &boosted_late) {
                        consider(dec_bl, &mut best_plan, &mut best_score);
                    }
                }
                consider(boosted_late, &mut best_plan, &mut best_score);
            }
        }
        if let Some(boosted) = stage2_free_fuel_boost(prob, &base_best, s2_sub_ms, seed) {
            if let Some(scav_b) = scavenge_patrol_tails(prob, &boosted) {
                if !prob.is_last_day {
                    if let Some(dec_sb) = decongest_roads_for_tomorrow(prob, &scav_b) {
                        consider(dec_sb, &mut best_plan, &mut best_score);
                    }
                }
                consider(scav_b, &mut best_plan, &mut best_score);
            }
            if !prob.is_last_day {
                if let Some(dec_b) = decongest_roads_for_tomorrow(prob, &boosted) {
                    consider(dec_b, &mut best_plan, &mut best_score);
                }
            }
            consider(boosted, &mut best_plan, &mut best_score);
        }
    }

    best_plan
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
