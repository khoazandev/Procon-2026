use super::*;

/// Diagnostic score for a complete plan under the core search's base objective.
/// The objective omits the wave-specific rescue mask when replaying external plans.
pub(crate) fn score_external_plan(prob: &SolverProblem, plan: &FlatPlan) -> Option<i64> {
    let mut workspace = DecodeWorkspace::new();
    let mut metrics = DecodedMetrics::default();
    replay_and_score(prob, &mut workspace, plan, &mut metrics, 0);
    metrics.valid.then_some(metrics.objective)
}

pub(super) fn replay_and_score(
    prob: &SolverProblem,
    ws: &mut DecodeWorkspace,
    plan: &FlatPlan,
    metrics: &mut DecodedMetrics,
    rescue_cnt: i32,
) {
    let mut sim = SimEvalOut::default();
    simulate_internal_fast(
        &prob.grid,
        prob.day_steps,
        prob.fuel_limit,
        prob.num_spots,
        prob.num_agents,
        true,
        &prob.cell_spot,
        &prob.spot_chain,
        &prob.spot_stock,
        &prob.match_chain_mask,
        &prob.agent_type,
        &prob.agent_cell,
        &prob.agent_fuel,
        &prob.agent_daily_coll,
        &plan.offsets,
        &plan.kinds,
        &plan.vals,
        &mut ws.road_stays_cell,
        &mut ws.touched_roads,
        &mut ws.touched_road_cnt,
        &mut sim,
    );

    if sim.valid == 0 {
        metrics.valid = false;
        metrics.objective = i64::MIN / 2;
        return;
    }

    let mut end_fuel_sum = 0i32;
    let mut min_ef = prob.fuel_limit;
    let mut road_end_cnt = 0i32;
    let mut zero_fuel_pen = 0i32;
    let mut park_spots_cnt = 0i32;
    let mut park_chains = BitMask256::default();
    let mut park_new_chains = BitMask256::default();

    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let ef = sim.fuels[aid];
        end_fuel_sum += ef;
        if ef < min_ef {
            min_ef = ef;
        }
        if !prob.is_last_day {
            if prob.grid.is_road[sim.cells[aid] as usize] != 0 {
                road_end_cnt += 1;
            }
            let sp = prob.cell_spot[sim.cells[aid] as usize];
            if sp >= 0 && ef >= 1 {
                park_spots_cnt += 1;
                let ch = prob.spot_chain[sp as usize];
                park_chains.set(ch);
                if !prob.match_chain_mask.get(ch) && !sim.daily_chain_mask.get(ch) {
                    park_new_chains.set(ch);
                }
            }
            if ef <= 1 {
                zero_fuel_pen += 1;
            }
        }
    }
    if prob.num_patrols == 0 {
        min_ef = 0;
    }
    if !prob.is_last_day {
        for ti in 0..prob.num_tankers {
            if prob.grid.is_road[sim.cells[prob.tanker_ids[ti]] as usize] != 0 {
                road_end_cnt += 1;
            }
        }
    }

    let rescue_bonus = if rescue_cnt > 0 {
        let ru = (12_000_000i64 / (rescue_cnt as i64)).clamp(2_500_000, 9_500_000);
        let hits = ((sim.daily_chain_mask.w[0] & prob.rescue_priority_mask.w[0]).count_ones()
            + (sim.daily_chain_mask.w[1] & prob.rescue_priority_mask.w[1]).count_ones()
            + (sim.daily_chain_mask.w[2] & prob.rescue_priority_mask.w[2]).count_ones()
            + (sim.daily_chain_mask.w[3] & prob.rescue_priority_mask.w[3]).count_ones())
            as i64;
        hits * ru
    } else {
        0
    };

    if prob.is_last_day {
        let obj = (sim.new_match_chains as i64) * 600_000_000
            + (sim.daily_chains as i64) * 16_000_000
            + rescue_bonus
            + (sim.udons as i64) * 100_000
            + (end_fuel_sum as i64);
        metrics.valid = true;
        metrics.objective = obj;
        metrics.new_match_chains = sim.new_match_chains;
        metrics.daily_chains = sim.daily_chains;
        metrics.udons = sim.udons;
        metrics.park_bonus = 0;
        metrics.end_fuel_sum = end_fuel_sum;
        return;
    }

    let park_c = park_chains.popcount();
    let park_new_c = park_new_chains.popcount();
    let extra_same_chain = (park_spots_cnt - park_c).max(0);

    let tight_horizon = prob.fuel_limit < 85;
    let eff_players = (prob.players.max(1)) as f64;
    let hyper_jam_eve = prob.eve_of_bottleneck && (prob.jam_th * eff_players <= 2.5);
    let udon_w = if hyper_jam_eve {
        6_000i64
    } else if prob.fragile_roads {
        if prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75 {
            18_000i64
        } else if tight_horizon {
            crate::polish::lowfuel_tight_udon_w(false, true)
        } else {
            82_000i64
        }
    } else if tight_horizon {
        crate::polish::lowfuel_tight_udon_w(false, true)
    } else {
        85_000i64
    };
    let mid_f_w = if tight_horizon {
        4_200i64
    } else if (hyper_jam_eve || prob.fragile_roads)
        && (prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75)
    {
        3_800i64
    } else {
        1_800i64
    };

    let stl = prob.starve_fuel_line as i64;
    let dl = prob.danger_fuel_line as i64;
    let sl = prob.safe_fuel_line as i64;
    let mut fuel_score = 0i64;
    let mut crit_fuel_cnt = 0i64;
    let mut p_end_cells = [0i32; MAX_AGENTS];
    let mut p_end_fuels = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let ef = sim.fuels[aid];
        p_end_cells[pi] = sim.cells[aid];
        p_end_fuels[pi] = ef;
        if ef < 6 {
            crit_fuel_cnt += 1;
        }
        let f = ef as i64;
        if f < stl {
            fuel_score += f * 55_000;
        } else if f < dl {
            fuel_score += stl * 55_000 + (f - stl) * 15_500;
        } else if f < sl {
            fuel_score += stl * 55_000 + (dl - stl) * 15_500 + (f - dl) * mid_f_w;
        } else {
            fuel_score += stl * 55_000 + (dl - stl) * 15_500 + (sl - dl) * mid_f_w + (f - sl) * 120;
        }
    }

    let mut newly_jammed = 0i64;
    let mut newly_busy = 0i64;
    for i in 0..ws.touched_road_cnt {
        let cid = ws.touched_roads[i] as usize;
        let cnt = ws.road_stays_cell[cid] as i32;
        if cnt > 0 {
            let prev_c = if prob.current_day >= 2 { prob.prev_road_stays[cid] } else { 0 };
            let flow_base = (prev_c as f64) / eff_players;
            let flow_after = ((prev_c + cnt) as f64) / eff_players;
            let self_flow = (cnt as f64) / eff_players;
            if flow_after >= prob.jam_th && flow_base < prob.jam_th {
                newly_jammed += 1;
            } else if flow_after >= prob.busy_th && flow_base < prob.busy_th {
                newly_busy += 1;
            } else if hyper_jam_eve {
                if self_flow >= prob.jam_th {
                    newly_jammed += 1;
                } else if self_flow >= prob.busy_th {
                    newly_busy += 1;
                }
            }
            if (hyper_jam_eve || (prob.fragile_roads && prob.horizon_min_steps <= 76))
                && self_flow >= prob.jam_th
            {
                newly_jammed += 1;
            }
        }
    }

    let (jam_unit, busy_unit, road_stay_unit) = if hyper_jam_eve {
        if prob.day_steps >= 76 {
            (420_000i64, 82_000i64, 1_050i64)
        } else {
            (180_000i64, 28_000i64, 450i64)
        }
    } else if prob.fragile_roads && (prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75) {
        (78_000i64, 18_000i64, 380i64)
    } else if prob.fragile_roads {
        (44_000i64, 2_200i64, 100i64)
    } else if prob.eve_of_bottleneck && prob.jam_th * eff_players >= 6.5 {
        (36_000i64, 2_200i64, 100i64)
    } else if prob.eve_of_bottleneck {
        (36_000i64, 7_500i64, 220i64)
    } else if prob.next_day_steps < 80 {
        (14_000i64, 2_200i64, 90i64)
    } else {
        (8_000i64, 1_100i64, 90i64)
    };
    let traffic_pen = newly_jammed * jam_unit
        + newly_busy * busy_unit
        + (sim.road_stays as i64) * road_stay_unit;
    let disp_pen = compute_eod_dispersion_pen(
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
        &sim.daily_chain_mask,
        &p_end_cells[..prob.num_patrols],
        &p_end_fuels[..prob.num_patrols],
    );
    let mut tk_end_cells = [0i32; MAX_AGENTS];
    for ti in 0..prob.num_tankers {
        tk_end_cells[ti] = sim.cells[prob.tanker_ids[ti]];
    }
    let tk_patrol_pen = compute_tanker_patrol_eod_pen(
        prob.is_last_day,
        prob.grid.w,
        prob.current_day,
        prob.horizon_min_steps,
        prob.danger_fuel_line,
        &p_end_cells[..prob.num_patrols],
        &p_end_fuels[..prob.num_patrols],
        &tk_end_cells[..prob.num_tankers],
    );
    let stranded_dead = count_stranded_dead_patrols(
        prob.is_last_day,
        prob.grid.w,
        &p_end_cells[..prob.num_patrols],
        &p_end_fuels[..prob.num_patrols],
        &tk_end_cells[..prob.num_tankers],
    );
    let stranded_w = if prob.current_day >= 2 && prob.next_day_steps >= 92 {
        6_000_000i64
    } else if prob.current_day >= 2 && prob.next_day_steps > 0 && prob.next_day_steps <= 72 {
        38_000_000i64
    } else {
        19_000_000i64
    };

    let (akashi_penalty, _) = prob
        .akashi_terminal
        .as_deref()
        .map_or((0, 0), |terminal| {
            terminal.penalty_and_deficit(
                prob.is_last_day,
                &p_end_cells[..prob.num_patrols],
                &p_end_fuels[..prob.num_patrols],
                &tk_end_cells[..prob.num_tankers],
            )
        });
    let obj = (sim.new_match_chains as i64) * 600_000_000
        + (sim.daily_chains as i64) * 16_000_000
        + rescue_bonus
        + (park_new_c as i64) * 220_000
        + (park_c as i64) * 150_000
        + (extra_same_chain as i64) * 45_000
        + (sim.udons as i64) * udon_w
        + fuel_score
        + crate::polish::min_ef_bonus_capped_with_flags(
            prob.is_last_day,
            prob.fuel_limit,
            prob.danger_fuel_line,
            prob.next_day_steps,
            min_ef,
            true,
            prob.num_tankers > 0,
            true,
        )
        - crit_fuel_cnt * 650_000
        - (zero_fuel_pen as i64) * 1_800_000
        - (road_end_cnt as i64) * 90_000
        - traffic_pen
        - disp_pen
        - tk_patrol_pen
        - stranded_dead * stranded_w
        - akashi_penalty;

    metrics.valid = true;
    metrics.objective = obj;
    metrics.new_match_chains = sim.new_match_chains;
    metrics.daily_chains = sim.daily_chains;
    metrics.udons = sim.udons;
    metrics.park_bonus = park_c;
    metrics.end_fuel_sum = end_fuel_sum;
}

pub(super) fn rewrite_elite_tail(
    prob: &SolverProblem,
    st: &CandidateState,
    plan: &FlatPlan,
    metrics: &DecodedMetrics,
    ws: &mut DecodeWorkspace,
) -> Option<(CandidateState, FlatPlan, DecodedMetrics)> {
    let na = prob.num_agents;
    let ns = prob.num_spots;
    let tr = crate::sim::simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, ns, na, &prob.cell_spot[..prob.grid.n],
        &prob.spot_chain[..ns], &prob.spot_stock[..ns], &prob.agent_type[..na],
        &prob.agent_cell[..na], &prob.agent_fuel[..na], Some(&prob.agent_daily_coll[..na]), plan, true,
    );
    if !tr.valid {
        return None;
    }
    let mut proposed = st.clone();
    canonicalize_state(&mut proposed, metrics, prob);
    let mut changed = false;
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        for t in metrics.tail_start[aid].max(0) as usize + 1..tr.trace_cells.len() {
            let cell = tr.trace_cells[t][aid];
            if cell == tr.trace_cells[t - 1][aid] {
                continue;
            }
            let len = proposed.len[aid] as usize;
            if len == u8::MAX as usize {
                break;
            }
            let spot = prob.cell_spot[cell as usize];
            if spot >= 0 && prob.spot_stock[spot as usize] > 0
                && !prob.agent_daily_coll[aid].get(spot)
                && !proposed.route[aid][..len].contains(&(spot as i16))
            {
                proposed.insert_visit(aid, len, spot as i16);
                changed = true;
            }
        }
    }
    if !changed {
        return None;
    }
    let mut next_plan = FlatPlan::default();
    let mut next_metrics = DecodedMetrics::default();
    decode_and_score(prob, &proposed, ws, &mut next_plan, &mut next_metrics);
    if next_metrics.valid && next_metrics.objective >= metrics.objective
        && next_metrics.actual_refuel == metrics.actual_refuel
    {
        canonicalize_state(&mut proposed, &next_metrics, prob);
        Some((proposed, next_plan, next_metrics))
    } else {
        None
    }
}

pub(super) fn route_state_from_trace(prob: &SolverProblem, trace: &crate::sim::SimTraceResult) -> CandidateState {
    let mut state = CandidateState::default();
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        let mut recorded = BitMask256::default();
        let mut refuels = 0;
        for t in 1..trace.trace_cells.len() {
            let cell = trace.trace_cells[t][aid];
            let spot = prob.cell_spot[cell as usize];
            let len = state.len[aid] as usize;
            if len < u8::MAX as usize && trace.agent_collected_spots[aid].get(spot) && !recorded.get(spot) {
                state.insert_visit(aid, len, spot as i16);
                recorded.set(spot);
            }
            if refuels < 2 && trace.trace_fuels[t][aid] > trace.trace_fuels[t - 1][aid] {
                let anchor = state.len[aid] as i16;
                if refuels == 0 || state.mid_refuel[aid][0] != anchor {
                    state.mid_refuel[aid][refuels] = anchor;
                    refuels += 1;
                }
            }
        }
    }
    state
}

pub(super) fn solo_leg_cost(prob: &SolverProblem, from: i32, to: i32) -> i64 {
    let m = if !prob.is_last_day
        && prob.current_day >= 2
        && prob.day_steps >= 76
        && prob.eve_of_bottleneck
        && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
        && !prob.compact_apsp
    {
        2usize
    } else {
        0usize
    };
    4 * i64::from(prob.p_steps(m, from, to)) + i64::from(prob.p_fuel(m, from, to))
}

pub(super) fn solo_insert_cost(
    prob: &SolverProblem, aid: usize, route: &[i16], index: usize, spot: usize,
) -> i64 {
    let from = index.checked_sub(1).map_or(prob.agent_cell[aid], |i| prob.spot_cell[route[i] as usize]);
    let through = prob.spot_cell[spot];
    let mut cost = solo_leg_cost(prob, from, through);
    if let Some(&next) = route.get(index) {
        let to = prob.spot_cell[next as usize];
        cost += solo_leg_cost(prob, through, to) - solo_leg_cost(prob, from, to);
    }
    cost
}

pub(super) fn shorten_solo_route(prob: &SolverProblem, state: &mut CandidateState, aid: usize) {
    let len = state.len[aid] as usize;
    let start = prob.agent_cell[aid];
    for _ in 0..2 {
        let route = &state.route[aid][..len];
        let cell = |i: usize| prob.spot_cell[route[i] as usize];
        let mut prefix = [0i64; MAX_SPOTS];
        for i in 1..len {
            prefix[i] = prefix[i - 1] + solo_leg_cost(prob, cell(i), cell(i - 1))
                - solo_leg_cost(prob, cell(i - 1), cell(i));
        }
        let mut best = (0, 0, 0);
        for first in 0..len {
            let before = first.checked_sub(1).map_or(start, cell);
            for last in first + 1..len {
                let mut delta = prefix[last] - prefix[first]
                    + solo_leg_cost(prob, before, cell(last)) - solo_leg_cost(prob, before, cell(first));
                if last + 1 < len {
                    delta += solo_leg_cost(prob, cell(first), cell(last + 1))
                        - solo_leg_cost(prob, cell(last), cell(last + 1));
                }
                if delta < best.0 {
                    best = (delta, first, last);
                }
            }
        }
        if best.0 == 0 {
            break;
        }
        state.reverse_visits(aid, best.1, best.2);
    }
}

pub(super) fn educate_patrol_route(
    prob: &SolverProblem,
    state: &mut CandidateState,
    aid: usize,
    assigned_cnt: &mut [i32; MAX_SPOTS],
) {
    let len = state.len[aid] as usize;
    if len == 0 {
        return;
    }
    // 1. Layered GTSP Branch DP (O(L * B^2)): pick globally shortest valid branch combination
    if prob.has_multi_spot_chains && len <= 24 {
        const MAX_B: usize = 6;
        let mut chain_freq = [0u8; MAX_CHAINS];
        for i in 0..len {
            let ch = prob.spot_chain[state.route[aid][i] as usize] as usize;
            if ch < MAX_CHAINS {
                chain_freq[ch] = chain_freq[ch].saturating_add(1);
            }
        }
        let mut cands = [[0i16; MAX_B]; 24];
        let mut clen = [0usize; 24];
        for i in 0..len {
            let cur_s = state.route[aid][i];
            let cur_su = cur_s as usize;
            cands[i][0] = cur_s;
            clen[i] = 1;
            let ch = prob.spot_chain[cur_su];
            let chu = ch as usize;
            if chu < MAX_CHAINS && chain_freq[chu] == 1 {
                for s_alt in 0..prob.num_spots {
                    if s_alt != cur_su
                        && prob.spot_chain[s_alt] == ch
                        && assigned_cnt[s_alt] < prob.spot_stock[s_alt]
                        && !prob.agent_daily_coll[aid].get(s_alt as i32)
                        && !state.route[aid][..len].contains(&(s_alt as i16))
                    {
                        cands[i][clen[i]] = s_alt as i16;
                        clen[i] += 1;
                        if clen[i] >= MAX_B {
                            break;
                        }
                    }
                }
            }
        }
        let inf = i64::MAX / 4;
        let mut dp = [[inf; MAX_B]; 24];
        let mut prv = [[0u8; MAX_B]; 24];
        let start = prob.agent_cell[aid];
        for b in 0..clen[0] {
            dp[0][b] = solo_leg_cost(prob, start, prob.spot_cell[cands[0][b] as usize]);
        }
        for i in 1..len {
            for b in 0..clen[i] {
                let dst = prob.spot_cell[cands[i][b] as usize];
                let mut best = inf;
                let mut best_a = 0u8;
                for a in 0..clen[i - 1] {
                    if dp[i - 1][a] < inf {
                        let v = dp[i - 1][a]
                            + solo_leg_cost(prob, prob.spot_cell[cands[i - 1][a] as usize], dst);
                        if v < best {
                            best = v;
                            best_a = a as u8;
                        }
                    }
                }
                dp[i][b] = best;
                prv[i][b] = best_a;
            }
        }
        let mut cur_b = (0..clen[len - 1])
            .min_by_key(|&b| dp[len - 1][b])
            .unwrap_or(0);
        if dp[len - 1][cur_b] < inf {
            for i in (0..len).rev() {
                let chosen_s = cands[i][cur_b];
                let old_s = state.route[aid][i];
                if chosen_s != old_s {
                    assigned_cnt[old_s as usize] -= 1;
                    assigned_cnt[chosen_s as usize] += 1;
                    state.replace_visit(aid, i, chosen_s);
                }
                cur_b = prv[i][cur_b] as usize;
            }
        }
    }
    // 2. Prefix-sum O(1)-delta Directed 2-Opt
    if len >= 3 {
        shorten_solo_route(prob, state, aid);
    }
}

pub(super) fn order_short_solo_route(
    prob: &SolverProblem, state: &mut CandidateState, aid: usize, deadline: Instant,
) -> bool {
    order_short_solo_route_ext(prob, state, aid, deadline, None)
}

pub(super) fn order_short_solo_route_ext(
    prob: &SolverProblem,
    state: &mut CandidateState,
    aid: usize,
    deadline: Instant,
    fixed_end: Option<usize>,
) -> bool {
    let len = state.len[aid] as usize;
    if !(3..=13).contains(&len) || Instant::now() >= deadline {
        return false;
    }
    if fixed_end.is_some_and(|e| e >= len) {
        return false;
    }
    let original = state.route[aid];
    let cells: Vec<_> = original[..len].iter().map(|&s| prob.spot_cell[s as usize]).collect();
    let mut arcs = vec![0; len * len];
    for (i, &from) in cells.iter().enumerate() {
        for (j, &to) in cells.iter().enumerate() {
            arcs[i * len + j] = solo_leg_cost(prob, from, to);
        }
    }
    let full = (1usize << len) - 1;
    let inf = i64::MAX / 4;
    let mut cost = vec![inf; (full + 1) * len];
    let mut predecessor = vec![u8::MAX; cost.len()];
    for (i, &cell) in cells.iter().enumerate() {
        cost[(1 << i) * len + i] = solo_leg_cost(prob, prob.agent_cell[aid], cell);
    }
    for mask in 1..full {
        if mask & 31 == 0 && Instant::now() >= deadline {
            return false;
        }
        let mut present = mask;
        while present != 0 {
            let last = present.trailing_zeros() as usize;
            present &= present - 1;
            let prev = cost[mask * len + last];
            if prev == inf {
                continue;
            }
            let mut remaining = full ^ mask;
            while remaining != 0 {
                let next = remaining.trailing_zeros() as usize;
                remaining &= remaining - 1;
                let index = (mask | (1 << next)) * len + next;
                let trial = prev + arcs[last * len + next];
                if trial < cost[index] {
                    cost[index] = trial;
                    predecessor[index] = last as u8;
                }
            }
        }
    }
    let mut mask = full;
    let mut last = match fixed_end {
        Some(e) => e,
        None => (0..len).min_by_key(|&i| cost[full * len + i]).unwrap(),
    };
    if cost[full * len + last] >= inf {
        return false;
    }
    let mut new_index = [0; MAX_SPOTS];
    for index in (0..len).rev() {
        state.route[aid][index] = original[last];
        new_index[last] = index;
        let previous = predecessor[mask * len + last];
        mask ^= 1 << last;
        last = previous as usize;
    }
    state.remap_anchors(aid, |i| Some(new_index[i]));
    true
}

pub(super) fn redistribute_solo_visit(
    prob: &SolverProblem, state: &mut CandidateState, source: usize, inserted: usize,
) -> bool {
    let route = &state.route[source][..state.len[source] as usize];
    let mut relocation = None;
    for (index, &visit) in route.iter().enumerate() {
        if visit as usize == inserted {
            continue;
        }
        let before = index.checked_sub(1)
            .map_or(prob.agent_cell[source], |i| prob.spot_cell[route[i] as usize]);
        let cell = prob.spot_cell[visit as usize];
        let mut saving = solo_leg_cost(prob, before, cell);
        if let Some(&next) = route.get(index + 1) {
            let after = prob.spot_cell[next as usize];
            saving += solo_leg_cost(prob, cell, after) - solo_leg_cost(prob, before, after);
        }
        for &other in &prob.patrol_ids[..prob.num_patrols] {
            let other_len = state.len[other] as usize;
            let other_route = &state.route[other][..other_len];
            if other == source || other_len >= u8::MAX as usize || other_route.contains(&visit) {
                continue;
            }
            for slot in 0..=other_len {
                let added = solo_insert_cost(prob, other, other_route, slot, visit as usize);
                let candidate = (2 * added - 3 * saving, index, other, slot, visit);
                if relocation.is_none_or(|best| candidate < best) {
                    relocation = Some(candidate);
                }
            }
        }
    }
    let Some((_, index, other, slot, visit)) = relocation else { return false };
    state.remove_visit(source, index);
    state.insert_visit(other, slot, visit);
    shorten_solo_route(prob, state, other);
    true
}

pub(super) fn repair_solo_coverage(
    prob: &SolverProblem,
    fallback: &CandidateState,
    stock_chains: &BitMask256,
    deadline: Instant,
    incumbent: &crate::sim::SimTraceResult,
) -> Option<(FlatPlan, crate::sim::SimTraceResult)> {
    let mut trace = incumbent.clone();
    let mut state = route_state_from_trace(prob, incumbent);
    let mut best = None;
    let mut workspace = DecodeWorkspace::new();
    let mut trial_plan = FlatPlan::default();
    let mut metrics = DecodedMetrics::default();
    let na = prob.num_agents;

    for _ in 0..3 {
        if Instant::now() >= deadline || trace.daily_chains >= stock_chains.popcount() {
            break;
        }
        let mut insertions = Vec::new();
        for (base, routes) in [&state, fallback].into_iter().enumerate() {
            for spot in 0..prob.num_spots {
                let chain = prob.spot_chain[spot];
                if prob.spot_stock[spot] <= 0 || trace.daily_chain_mask.get(chain) {
                    continue;
                }
                for &aid in &prob.patrol_ids[..prob.num_patrols] {
                    let len = routes.len[aid] as usize;
                    let route = &routes.route[aid][..len];
                    if len == u8::MAX as usize || route.contains(&(spot as i16)) {
                        continue;
                    }
                    for i in 0..=len {
                        let delta = solo_insert_cost(prob, aid, route, i, spot);
                        insertions.push((delta, base, aid, i, spot));
                    }
                }
            }
        }
        insertions.sort_unstable();
        let incumbent_key = (trace.daily_chain_mask.popcount_andnot(&prob.match_chain_mask), trace.daily_chains);
        let mut improvement = None;
        let mut best_score = i64::MIN;
        let trials = insertions.iter().take(48).map(|choice| (choice, 0))
            .chain(insertions.iter().take(32).map(|choice| (choice, 1)))
            .chain(insertions.iter().take(24).map(|choice| (choice, 3)))
            .chain(insertions.iter().take(48).map(|choice| (choice, 2)));
        for (&(_, base, aid, index, spot), repair) in trials {
            if Instant::now() >= deadline {
                break;
            }
            let mut candidate = if base == 0 { state.clone() } else { fallback.clone() };
            candidate.insert_visit(aid, index, spot as i16);
            if repair == 2 && !redistribute_solo_visit(prob, &mut candidate, aid, spot) {
                continue;
            }
            if repair == 3 && !order_short_solo_route(prob, &mut candidate, aid, deadline) {
                continue;
            }
            if repair == 1 || repair == 2 {
                if !order_short_solo_route(prob, &mut candidate, aid, deadline) {
                    shorten_solo_route(prob, &mut candidate, aid);
                }
            }
            decode_and_score(prob, &candidate, &mut workspace, &mut trial_plan, &mut metrics);
            if (!metrics.valid || (metrics.new_match_chains, metrics.daily_chains) <= incumbent_key)
                && prob.num_tankers > 0
                && Instant::now() < deadline
            {
                let clen = candidate.len[aid] as i16;
                for &rf_pos in &[(clen / 2).max(1), (clen / 3).max(1), 0] {
                    if rf_pos == candidate.mid_refuel[aid][0] || Instant::now() >= deadline {
                        continue;
                    }
                    let mut cand_rf = candidate.clone();
                    cand_rf.mid_refuel[aid][0] = rf_pos;
                    normalize_refuels(&mut cand_rf, aid);
                    decode_and_score(prob, &cand_rf, &mut workspace, &mut trial_plan, &mut metrics);
                    if metrics.valid
                        && (metrics.new_match_chains, metrics.daily_chains) > incumbent_key
                    {
                        candidate = cand_rf;
                        break;
                    }
                }
            }
            if !metrics.valid || (metrics.new_match_chains, metrics.daily_chains) <= incumbent_key {
                continue;
            }
            let trial = crate::polish::simulate_prob_trace(prob, &trial_plan);
            let strict_key = (trial.daily_chain_mask.popcount_andnot(&prob.match_chain_mask), trial.daily_chains);
            if !trial.valid || strict_key <= incumbent_key {
                continue;
            }
            let score = crate::polish::canonical_plan_score(prob, &trial);
            if score > best_score {
                canonicalize_state(&mut candidate, &metrics, prob);
                best_score = score;
                improvement = Some((trial_plan.clone(), trial, candidate));
            }
            if strict_key.1 == stock_chains.popcount() {
                break;
            }
        }
        let Some((plan, new_trace, new_state)) = improvement else { break };
        state.copy_active_from(&new_state, na);
        trace = new_trace;
        best = Some(plan);
    }
    best.map(|plan| (plan, trace))
}

pub(super) fn apply_warm_seed(
    prob: &SolverProblem,
    wo: &[i32],
    ws: &[i32],
    add_mid_refuel: bool,
    st: &mut CandidateState,
) {
    for a in 0..prob.num_agents {
        if prob.agent_type[a] != 0 {
            continue;
        }
        let beg = wo[a].max(0) as usize;
        let end = wo[a + 1].max(0) as usize;
        for i in beg..end.min(ws.len()) {
            let s = ws[i];
            if s >= 0 && (s as usize) < prob.num_spots && prob.spot_stock[s as usize] > 0 {
                let idx = st.len[a] as usize;
                if idx < MAX_SPOTS {
                    st.route[a][idx] = s as i16;
                    st.len[a] += 1;
                }
            }
        }
        if prob.num_tankers > 0 && add_mid_refuel && prob.agent_fuel[a] < prob.today_refuel_line {
            st.mid_refuel[a][0] = 0;
        }
    }
    if prob.num_tankers > 0 && add_mid_refuel {
        let max_mid = (prob.num_tankers * 2).max(1);
        let mut mid_used = 0usize;
        let mut cands_p = [(i32::MAX, 0i32, 0usize); MAX_AGENTS];
        let mut cp_len = 0usize;
        for &a in &prob.patrol_ids[..prob.num_patrols] {
            if st.mid_refuel[a][0] >= 0 {
                mid_used += 1;
            } else if st.len[a] >= 2 {
                cands_p[cp_len] = (prob.agent_fuel[a], -(st.len[a] as i32), a);
                cp_len += 1;
            }
        }
        cands_p[..cp_len].sort_unstable();
        for &(_, _, a) in &cands_p[..cp_len] {
            if mid_used >= max_mid {
                break;
            }
            st.mid_refuel[a][0] = (st.len[a] / 2) as i16;
            mid_used += 1;
        }
    }
}

pub(super) fn init_regret2_candidate(
    prob: &SolverProblem,
    with_refuels: bool,
    rmode: usize,
    pack_extra_udons: bool,
    balance_makespan: bool,
    st: &mut CandidateState,
) {
    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&prob.spot_stock[..prob.num_spots]);
    let mut est_t = [0i32; MAX_AGENTS];
    let mut est_f = [0i32; MAX_AGENTS];
    let mut ref_used = [0usize; MAX_AGENTS];

    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        est_f[aid] = prob.agent_fuel[aid];
        if prob.num_tankers > 0
            && (est_f[aid] < 6 || (with_refuels && est_f[aid] < prob.today_refuel_line))
        {
            st.mid_refuel[aid][0] = 0;
            ref_used[aid] = 1;
            est_f[aid] = prob.fuel_limit;
            let dt0 = prob.t_steps(prob.agent_cell[prob.tanker_ids[0]], prob.agent_cell[aid]);
            est_t[aid] =
                prob.day_steps.min(if dt0 >= INF_DIST { prob.day_steps } else { dt0 / 2 + 2 });
        }
    }

    let mut cov_chains = BitMask256::default();
    let has_spot = |st_c: &CandidateState, aid: usize, s: usize| -> bool {
        for i in 0..st_c.len[aid] as usize {
            if st_c.route[aid][i] as usize == s {
                return true;
            }
        }
        false
    };

    for _iter in 0..prob.num_chains {
        let mut best_regret = -1i64;
        let mut chosen: Option<(usize, usize, usize, i32, i32)> = None;

        for ch in 0..prob.num_chains {
            if cov_chains.get(ch as i32) {
                continue;
            }
            let is_new_match =
                !prob.match_chain_mask.get(ch as i32) || prob.rescue_priority_mask.get(ch as i32);
            let mut best1 = INF_DIST;
            let mut best2 = INF_DIST;
            let mut b1_info: Option<(usize, usize, usize, i32, i32)> = None;

            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                let len = st.len[aid] as usize;
                if len >= MAX_SPOTS - 1 {
                    continue;
                }
                let mut best_p_d = INF_DIST;
                let mut best_p_slot: Option<(usize, usize, i32, i32)> = None;

                for s in 0..prob.num_spots {
                    if prob.spot_chain[s] != ch as i32 || rem_stock[s] <= 0 {
                        continue;
                    }
                    if prob.agent_daily_coll[aid].get(s as i32) || has_spot(st, aid, s) {
                        continue;
                    }
                    let sc = prob.spot_cell[s];
                    for pos in 0..=len {
                        let prev_c = if pos == 0 {
                            prob.agent_cell[aid]
                        } else {
                            prob.spot_cell[st.route[aid][pos - 1] as usize]
                        };
                        let mut ds = prob.p_steps(rmode, prev_c, sc);
                        let mut df = prob.p_fuel(rmode, prev_c, sc);
                        if ds >= INF_DIST || est_t[aid] + ds > prob.day_steps {
                            ds = prob.p_steps(0, prev_c, sc);
                            df = prob.p_fuel(0, prev_c, sc);
                        }
                        if ds >= INF_DIST {
                            continue;
                        }
                        if pos < len {
                            let nxt_c = prob.spot_cell[st.route[aid][pos] as usize];
                            let use_m =
                                if prob.p_steps(rmode, sc, nxt_c) < INF_DIST { rmode } else { 0 };
                            ds += prob.p_steps(use_m, sc, nxt_c) - prob.p_steps(use_m, prev_c, nxt_c);
                            df += prob.p_fuel(use_m, sc, nxt_c) - prob.p_fuel(use_m, prev_c, nxt_c);
                        }
                        if est_t[aid] + ds > prob.day_steps {
                            continue;
                        }
                        if df > est_f[aid]
                            && !(prob.num_tankers > 0 && with_refuels && ref_used[aid] < 2)
                        {
                            continue;
                        }
                        let slot_metric = if balance_makespan {
                            ds * 2 + est_t[aid]
                        } else {
                            ds
                        };
                        if slot_metric < best_p_d {
                            best_p_d = slot_metric;
                            best_p_slot = Some((s, pos, ds, df));
                        }
                    }
                }

                if let Some((s, pos, ds, df)) = best_p_slot {
                    if best_p_d < best1 {
                        best2 = best1;
                        best1 = best_p_d;
                        b1_info = Some((aid, s, pos, ds, df));
                    } else if best_p_d < best2 {
                        best2 = best_p_d;
                    }
                }
            }

            if let Some(info) = b1_info {
                let d2_eff = if best2 >= INF_DIST { prob.day_steps + 25 } else { best2 };
                let regret = ((d2_eff - best1).max(0) as i64) * 100 - (best1 as i64)
                    + if is_new_match { 1_000_000 } else { 0 };
                if regret > best_regret {
                    best_regret = regret;
                    chosen = Some(info);
                }
            }
        }

        if let Some((aid, s, pos, ds, df)) = chosen {
            st.insert_visit(aid, pos, s as i16);
            rem_stock[s] -= 1;
            cov_chains.set(prob.spot_chain[s]);
            est_t[aid] += ds;
            if df > est_f[aid] && prob.num_tankers > 0 && ref_used[aid] < 2 {
                st.mid_refuel[aid][ref_used[aid]] = (st.len[aid] / 2).max(1) as i16;
                ref_used[aid] += 1;
                normalize_refuels(st, aid);
                est_f[aid] = prob.fuel_limit - (df / 2).max(0);
                est_t[aid] = (est_t[aid] + 6).min(prob.day_steps);
            } else {
                est_f[aid] -= df.max(0);
            }
            if balance_makespan && st.len[aid] >= 3 && ref_used[aid] == 0 {
                let rlen = st.len[aid] as usize;
                let eval_rt = |rt: &[i16]| -> (i32, i32) {
                    let mut ts = 0i32;
                    let mut tf = 0i32;
                    let mut cur = prob.agent_cell[aid];
                    for &sp_i in rt {
                        let dst = prob.spot_cell[sp_i as usize];
                        let um = if prob.p_steps(rmode, cur, dst) < INF_DIST {
                            rmode
                        } else {
                            0
                        };
                        let ls = prob.p_steps(um, cur, dst);
                        let lf = prob.p_fuel(um, cur, dst);
                        if ls >= INF_DIST {
                            return (INF_DIST, INF_DIST);
                        }
                        ts += ls;
                        tf += lf;
                        cur = dst;
                    }
                    (ts, tf)
                };
                let (mut cur_ts, mut cur_tf) = eval_rt(&st.route[aid][..rlen]);
                if cur_ts < INF_DIST {
                    for i in 0..rlen - 1 {
                        for j in i + 1..rlen {
                            let mut cand_rt = [0i16; MAX_SPOTS];
                            cand_rt[..rlen].copy_from_slice(&st.route[aid][..rlen]);
                            cand_rt[i..=j].reverse();
                            let (nts, ntf) = eval_rt(&cand_rt[..rlen]);
                            if nts < cur_ts && ntf <= prob.agent_fuel[aid] {
                                st.route[aid][..rlen].copy_from_slice(&cand_rt[..rlen]);
                                cur_ts = nts;
                                cur_tf = ntf;
                            }
                        }
                    }
                    est_t[aid] = cur_ts;
                    est_f[aid] = (prob.agent_fuel[aid] - cur_tf).max(0);
                }
            }
        } else {
            break;
        }
    }

    if !pack_extra_udons {
        return;
    }

    for _extra in 0..prob.num_spots {
        let mut best_ins: Option<(usize, usize, usize, i32, i32)> = None;
        let mut best_cost = INF_DIST;
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            let len = st.len[aid] as usize;
            if len >= MAX_SPOTS - 1 || est_t[aid] + 2 > prob.day_steps || est_f[aid] < 2 {
                continue;
            }
            for s in 0..prob.num_spots {
                if rem_stock[s] <= 0
                    || prob.agent_daily_coll[aid].get(s as i32)
                    || has_spot(st, aid, s)
                {
                    continue;
                }
                let sc = prob.spot_cell[s];
                for pos in 0..=len {
                    let prev_c = if pos == 0 {
                        prob.agent_cell[aid]
                    } else {
                        prob.spot_cell[st.route[aid][pos - 1] as usize]
                    };
                    let mut ds = prob.p_steps(0, prev_c, sc);
                    let mut df = prob.p_fuel(0, prev_c, sc);
                    if ds >= INF_DIST {
                        continue;
                    }
                    if pos < len {
                        let nxt_c = prob.spot_cell[st.route[aid][pos] as usize];
                        ds += prob.p_steps(0, sc, nxt_c) - prob.p_steps(0, prev_c, nxt_c);
                        df += prob.p_fuel(0, sc, nxt_c) - prob.p_fuel(0, prev_c, nxt_c);
                    }
                    if est_t[aid] + ds <= prob.day_steps && df <= est_f[aid] {
                        let cost = ds * 4 + df.max(0);
                        if cost < best_cost {
                            best_cost = cost;
                            best_ins = Some((aid, s, pos, ds, df));
                        }
                    }
                }
            }
        }
        if let Some((aid, s, pos, ds, df)) = best_ins {
            st.insert_visit(aid, pos, s as i16);
            rem_stock[s] -= 1;
            est_t[aid] += ds;
            est_f[aid] -= df.max(0);
        } else {
            break;
        }
    }
}

pub(super) fn init_island_candidate(
    prob: &SolverProblem,
    tid: usize,
    warm1_offsets: Option<&[i32]>,
    warm1_spots: Option<&[i32]>,
    warm2_offsets: Option<&[i32]>,
    warm2_spots: Option<&[i32]>,
    rng: &mut SplitMix64,
    st: &mut CandidateState,
) {
    st.len = [0; MAX_AGENTS];
    st.mid_refuel = [[-1; 2]; MAX_AGENTS];
    if prob.num_patrols == 0 || prob.num_spots == 0 {
        return;
    }

    if tid < 2 {
        if let (Some(wo), Some(ws)) = (warm1_offsets, warm1_spots) {
            apply_warm_seed(prob, wo, ws, tid == 1, st);
            return;
        }
    }
    let pack_u = (!prob.fragile_roads || (prob.horizon_min_steps > 78 && !prob.eve_of_bottleneck))
        && prob.day_steps >= 70
        && prob.fuel_limit >= 85;
    if tid == 2 {
        if let (Some(wo), Some(ws)) = (warm2_offsets, warm2_spots) {
            apply_warm_seed(prob, wo, ws, false, st);
        } else {
            init_regret2_candidate(prob, false, 0, pack_u, false, st);
        }
        return;
    }
    if tid == 3 {
        let rmode = if prob.fragile_roads && (prob.horizon_min_steps <= 76 || prob.eve_of_bottleneck)
        {
            3
        } else {
            0
        };
        init_regret2_candidate(prob, true, rmode, false, false, st);
        return;
    }
    if tid == 4 {
        init_regret2_candidate(prob, false, 0, pack_u, false, st);
        return;
    }
    if tid == 5 {
        let rmode = if prob.fragile_roads && (prob.horizon_min_steps <= 76 || prob.eve_of_bottleneck)
        {
            3
        } else {
            0
        };
        init_regret2_candidate(prob, true, rmode, false, true, st);
        return;
    }

    let mut rem_stock = [0i32; MAX_SPOTS];
    rem_stock[..prob.num_spots].copy_from_slice(&prob.spot_stock[..prob.num_spots]);
    let mut cur_cell = [0i32; MAX_AGENTS];
    let mut cur_t = [0i32; MAX_AGENTS];
    let mut cur_f = [0i32; MAX_AGENTS];
    let mut ref_used = [0usize; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        cur_cell[aid] = prob.agent_cell[aid];
        cur_f[aid] = prob.agent_fuel[aid];
        if prob.num_tankers > 0
            && (cur_f[aid] < 4 || ((tid & 1) == 1 && cur_f[aid] < prob.today_refuel_line))
        {
            st.mid_refuel[aid][ref_used[aid]] = 0;
            ref_used[aid] += 1;
            cur_f[aid] = prob.fuel_limit;
            let dt0 = prob.t_steps(prob.agent_cell[prob.tanker_ids[0]], cur_cell[aid]);
            cur_t[aid] =
                prob.day_steps.min(if dt0 >= INF_DIST { prob.day_steps } else { dt0 / 2 + 2 });
        }
    }

    let mut covered_chains = BitMask256::default();
    let mode = match tid % 4 {
        0 => 0usize,
        1 => 2usize,
        2 => 3usize,
        _ => 1usize,
    };

    for _round in 0..prob.num_spots {
        let mut any_added = false;
        let mut pi_order = [0usize; MAX_AGENTS];
        for i in 0..prob.num_patrols {
            pi_order[i] = i;
        }
        pi_order[..prob.num_patrols].sort_unstable_by_key(|&i| cur_t[prob.patrol_ids[i]]);

        for k in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi_order[k]];
            let mut cands = [(0.0f64, 0usize, 0i32, 0i32); MAX_SPOTS];
            let mut cc = 0usize;

            for s in 0..prob.num_spots {
                if rem_stock[s] <= 0 || prob.agent_daily_coll[aid].get(s as i32) {
                    continue;
                }
                let len = st.len[aid] as usize;
                let mut dup = false;
                for i in 0..len {
                    if st.route[aid][i] as usize == s {
                        dup = true;
                        break;
                    }
                }
                if dup {
                    continue;
                }

                let scell = prob.spot_cell[s];
                let mut ds = prob.p_steps(mode, cur_cell[aid], scell);
                let mut df = prob.p_fuel(mode, cur_cell[aid], scell);
                if ds >= INF_DIST || cur_t[aid] + ds > prob.day_steps {
                    continue;
                }
                if df > cur_f[aid] {
                    ds = prob.p_steps(1, cur_cell[aid], scell);
                    df = prob.p_fuel(1, cur_cell[aid], scell);
                    if ds >= INF_DIST || cur_t[aid] + ds > prob.day_steps || df > cur_f[aid] {
                        continue;
                    }
                }
                let ch = prob.spot_chain[s];
                let base_r = if !covered_chains.get(ch) {
                    if !prob.match_chain_mask.get(ch) || prob.rescue_priority_mask.get(ch) {
                        12_000.0
                    } else {
                        2_500.0
                    }
                } else {
                    10.0
                };
                let cost = (ds as f64 + 0.25 * df as f64).max(1.0);
                cands[cc] = (base_r / cost, s, ds, df);
                cc += 1;
            }
            if cc > 0 {
                cands[..cc].sort_unstable_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
                let pick = if cc > 1 && tid >= 4 { rng.rand_int(cc.min(3)) } else { 0 };
                let (_, chosen_s, ds, df) = cands[pick];
                let idx = st.len[aid] as usize;
                st.route[aid][idx] = chosen_s as i16;
                st.len[aid] += 1;
                rem_stock[chosen_s] -= 1;
                covered_chains.set(prob.spot_chain[chosen_s]);
                cur_cell[aid] = prob.spot_cell[chosen_s];
                cur_t[aid] += ds;
                cur_f[aid] -= df;
                any_added = true;
            } else if prob.num_tankers > 0
                && (tid % 2 == 1)
                && ref_used[aid] < 2
                && cur_f[aid] < prob.fuel_limit / 2
                && cur_t[aid] + 8 < prob.day_steps
            {
                st.mid_refuel[aid][ref_used[aid]] = st.len[aid] as i16;
                ref_used[aid] += 1;
                cur_f[aid] = prob.fuel_limit;
                cur_t[aid] += 6;
                any_added = true;
            }
        }
        if !any_added {
            break;
        }
    }
}
