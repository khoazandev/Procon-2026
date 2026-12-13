use super::*;

#[derive(Clone, Copy)]
pub(crate) struct UdonLnsOpts {
    pub seed: u64,
    pub lock_eod: bool,
    pub min_end_fuels: Option<[i32; MAX_AGENTS]>,
    pub lock_tanker_cell: bool,
    pub check_roads: bool,
}

pub(super) fn extract_patrol_spot_order(
    prob: &SolverProblem,
    tr: &SimTraceResult,
    aid: usize,
) -> Vec<usize> {
    let mut order = Vec::new();
    let mut seen = BitMask256::default();
    let n_cells = prob.grid.n;
    for row in &tr.trace_cells {
        let c = row[aid];
        if c < 0 || (c as usize) >= n_cells {
            continue;
        }
        let sp = prob.cell_spot[c as usize];
        if sp >= 0
            && (sp as usize) < prob.num_spots
            && tr.agent_collected_spots[aid].get(sp)
            && !prob.agent_daily_coll[aid].get(sp)
            && !seen.get(sp)
        {
            seen.set(sp);
            order.push(sp as usize);
        }
    }
    order
}

pub(super) fn lns_route_steps_and_fuel(
    prob: &SolverProblem,
    aid: usize,
    route: &[usize],
    locked_end: Option<i32>,
    mode: usize,
) -> (i32, i32) {
    let mut cur = prob.agent_cell[aid];
    let mut steps = 0i32;
    let mut fuel = 0i32;
    if let Some(&sp0) = route.first() {
        let c0 = prob.spot_cell[sp0];
        if c0 == cur
            && cur >= 0
            && (cur as usize) < prob.grid.n
            && prob.grid.step_cost[cur as usize] == 1
            && (route.len() > 1 || locked_end.is_some_and(|ec| ec != cur))
        {
            steps += 1;
        }
    }
    for &sp in route {
        let sc = prob.spot_cell[sp];
        if sc == cur {
            continue;
        }
        let ds = prob.p_steps(mode, cur, sc);
        let df = prob.p_fuel(mode, cur, sc);
        if ds >= INF_DIST {
            return (INF_DIST, INF_DIST);
        }
        steps = steps.saturating_add(ds);
        fuel = fuel.saturating_add(df.max(0));
        cur = sc;
    }
    if let Some(ec) = locked_end {
        if ec != cur {
            let ds = prob.p_steps(mode, cur, ec);
            let df = prob.p_fuel(mode, cur, ec);
            if ds >= INF_DIST {
                return (INF_DIST, INF_DIST);
            }
            steps = steps.saturating_add(ds);
            fuel = fuel.saturating_add(df.max(0));
        }
    }
    (steps, fuel)
}

pub(super) fn lns_two_opt_route(
    prob: &SolverProblem,
    aid: usize,
    route: &mut [usize],
    locked_end: Option<i32>,
    mode: usize,
    deadline: Instant,
) {
    let len = route.len();
    if len < 3 {
        return;
    }
    let mut cur_steps = lns_route_steps_and_fuel(prob, aid, route, locked_end, mode).0;
    if cur_steps >= INF_DIST {
        return;
    }
    for _ in 0..6 {
        if Instant::now() >= deadline {
            break;
        }
        let mut improved = false;
        for i in 0..(len - 1) {
            if Instant::now() >= deadline {
                return;
            }
            for j in (i + 1)..len {
                route[i..=j].reverse();
                let cand_steps = lns_route_steps_and_fuel(prob, aid, route, locked_end, mode).0;
                if cand_steps < cur_steps {
                    cur_steps = cand_steps;
                    improved = true;
                } else {
                    route[i..=j].reverse();
                }
            }
        }
        if !improved {
            break;
        }
    }
}

pub(super) fn materialize_patrol_route_actions(
    prob: &SolverProblem,
    aid: usize,
    route: &[usize],
    locked_end: Option<i32>,
    pref_mode: usize,
    tk_times: &[Vec<i32>],
) -> Option<Vec<(i32, i32)>> {
    let start_c = prob.agent_cell[aid];
    if start_c < 0 || (start_c as usize) >= prob.grid.n {
        return None;
    }
    let num_modes: usize = if prob.compact_apsp { 2 } else { 4 };
    let max_hops = prob.grid.n.min(ACT_SAFE_CAP);
    let mut cur_c = start_c;
    let mut cur_t = 0i32;
    let mut cur_f = prob.agent_fuel[aid];
    let mut acts: Vec<(i32, i32)> = Vec::new();

    if let Some(&sp0) = route.first() {
        if prob.spot_cell[sp0] == cur_c
            && prob.grid.step_cost[cur_c as usize] == 1
            && (route.len() > 1 || locked_end.is_some_and(|ec| ec != cur_c))
        {
            if cur_t + 1 > prob.day_steps {
                return None;
            }
            push_coalesced_act(&mut acts, 1, 1);
            cur_t += 1;
            if !tk_times.is_empty()
                && (cur_c as usize) < tk_times.len()
                && tk_times[cur_c as usize].binary_search(&cur_t).is_ok()
            {
                cur_f = prob.fuel_limit;
            }
        }
    }

    let mut targets: Vec<i32> = Vec::with_capacity(route.len() + 1);
    for &sp in route {
        targets.push(prob.spot_cell[sp]);
    }
    if let Some(ec) = locked_end {
        targets.push(ec);
    }

    let pref = pref_mode.min(num_modes - 1);
    let alt_offroad = if num_modes > 3 { 3 } else { 1 };
    let mode_order = [pref, 0usize, 1usize, alt_offroad];

    for dst_c in targets {
        if dst_c == cur_c {
            continue;
        }
        if dst_c < 0 || (dst_c as usize) >= prob.grid.n {
            return None;
        }
        // Optional short wait at cur_c for a passing tanker when fuel is running low.
        if !tk_times.is_empty()
            && (cur_c as usize) < tk_times.len()
            && cur_f < (prob.fuel_limit * 3) / 4
        {
            let leg_f = prob.p_fuel(pref, cur_c, dst_c);
            if leg_f < INF_DIST && cur_f < leg_f + 4 {
                let tks = &tk_times[cur_c as usize];
                let pos = tks.partition_point(|&x| x < cur_t);
                if let Some(&t_tk) = tks.get(pos) {
                    if t_tk >= cur_t && t_tk <= cur_t + 12 && t_tk <= prob.day_steps {
                        let w = t_tk - cur_t;
                        if w > 0 {
                            if acts.len() + 2 >= ACT_SAFE_CAP {
                                return None;
                            }
                            push_coalesced_act(&mut acts, 1, w);
                            cur_t = t_tk;
                        }
                        cur_f = prob.fuel_limit;
                    }
                }
            }
        }
        let mut chosen_mode: Option<usize> = None;
        for &m in &mode_order {
            let ds = prob.p_steps(m, cur_c, dst_c);
            let df = prob.p_fuel(m, cur_c, dst_c);
            if ds < INF_DIST && cur_t + ds <= prob.day_steps && df <= cur_f {
                chosen_mode = Some(m);
                break;
            }
        }
        let leg_start = acts.len();
        let mut arrival = None;
        for &m in chosen_mode.as_slice() {
            let (mut cell, mut t, mut fuel) = (cur_c, cur_t, cur_f);
            for _ in 0..max_hops {
                if cell == dst_c {
                    break;
                }
                let d = prob.p_dir(m, cell, dst_c);
                if !(0..6).contains(&d) {
                    break;
                }
                let cu = cell as usize;
                let step_cost = i32::from(prob.grid.step_cost[cu]);
                let arr_t = t + step_cost;
                let fc = i32::from(prob.grid.fuel_cost[cu]);
                let nb = prob.grid.neigh[cu][d as usize];
                if nb < 0 || arr_t > prob.day_steps || acts.len() + 2 >= ACT_SAFE_CAP {
                    break;
                }
                if fuel < fc {
                    break;
                }
                acts.push((0, i32::from(d)));
                t = arr_t;
                fuel -= fc;
                cell = nb;
                if tk_times
                    .get(cell as usize)
                    .is_some_and(|times| times.binary_search(&t).is_ok())
                {
                    fuel = prob.fuel_limit;
                }
            }
            if cell == dst_c {
                arrival = Some((t, fuel));
                break;
            }
            acts.truncate(leg_start);
        }
        (cur_t, cur_f) = arrival?;
        cur_c = dst_c;
    }
    Some(acts)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn lns_greedy_repair_routes(
    prob: &SolverProblem,
    targets: &[usize],
    routes: &mut [Vec<usize>],
    rem_stock: &mut [i32; MAX_SPOTS],
    must_chains: &mut BitMask256,
    locked_ends: &[Option<i32>],
    max_fuel_spend: &[i32],
    mode: usize,
    avoid_roads: bool,
    rng: &mut SplitMix64,
    deadline: Instant,
) -> bool {
    let nt = targets.len();
    if nt == 0 || nt > 2 {
        return false;
    }
    let n_spots = prob.num_spots.min(MAX_SPOTS);
    let mut est_t = [0i32; 2];
    let mut est_f = [0i32; 2];
    for ti in 0..nt {
        let aid = prob.patrol_ids[targets[ti]];
        let (st, fl) = lns_route_steps_and_fuel(prob, aid, &routes[ti], locked_ends[ti], mode);
        if st >= INF_DIST {
            return false;
        }
        est_t[ti] = st;
        est_f[ti] = fl;
    }

    let eval_insert = |ti: usize,
                       route: &[usize],
                       cur_t: i32,
                       cur_f: i32,
                       s: usize,
                       pos: usize|
     -> Option<(i32, i32)> {
        let aid = prob.patrol_ids[targets[ti]];
        let sc = prob.spot_cell[s];
        let prev_c = if pos == 0 {
            prob.agent_cell[aid]
        } else {
            prob.spot_cell[route[pos - 1]]
        };
        let nxt_c = if pos < route.len() {
            Some(prob.spot_cell[route[pos]])
        } else {
            locked_ends[ti]
        };
        let (d1, f1) = if prev_c == sc {
            (0, 0)
        } else {
            let d = prob.p_steps(mode, prev_c, sc);
            if d >= INF_DIST {
                return None;
            }
            (d, prob.p_fuel(mode, prev_c, sc).max(0))
        };
        let (delta_s, delta_f) = if let Some(nc) = nxt_c {
            let (d2, f2) = if sc == nc {
                (0, 0)
            } else {
                let d = prob.p_steps(mode, sc, nc);
                if d >= INF_DIST {
                    return None;
                }
                (d, prob.p_fuel(mode, sc, nc).max(0))
            };
            let (d0, f0) = if prev_c == nc {
                (0, 0)
            } else {
                let d = prob.p_steps(mode, prev_c, nc);
                if d >= INF_DIST {
                    return None;
                }
                (d, prob.p_fuel(mode, prev_c, nc).max(0))
            };
            (d1 + d2 - d0, f1 + f2 - f0)
        } else {
            (d1, f1)
        };
        if cur_t + delta_s > prob.day_steps {
            return None;
        }
        if prob.num_tankers == 0 && cur_f + delta_f > max_fuel_spend[ti] {
            return None;
        }
        Some((delta_s, delta_f))
    };

    // Phase A: restore every required brand dropped during destroy.
    let n_chains = prob.num_chains.min(MAX_CHAINS);
    for ch in 0..n_chains {
        if Instant::now() >= deadline {
            return false;
        }
        if !must_chains.get(ch as i32) {
            continue;
        }
        let mut best: Option<(i64, usize, usize, usize, i32, i32)> = None;
        for s in 0..n_spots {
            if prob.spot_chain[s] != ch as i32 || rem_stock[s] <= 0 {
                continue;
            }
            for ti in 0..nt {
                let aid = prob.patrol_ids[targets[ti]];
                if prob.agent_daily_coll[aid].get(s as i32)
                    || routes[ti].contains(&s)
                    || routes[ti].len() >= MAX_SPOTS - 2
                {
                    continue;
                }
                for pos in 0..=routes[ti].len() {
                    let Some((ds, df)) =
                        eval_insert(ti, &routes[ti], est_t[ti], est_f[ti], s, pos)
                    else {
                        continue;
                    };
                    let sc_cell = prob.spot_cell[s];
                    let road_p = if avoid_roads
                        && sc_cell >= 0
                        && (sc_cell as usize) < prob.grid.n
                        && prob.grid.is_road[sc_cell as usize] != 0
                    {
                        40
                    } else {
                        0
                    };
                    let cost = i64::from(ds) * 100 + i64::from(df.max(0)) * 8 + road_p
                        + (rng.next_u64() & 15) as i64;
                    if best.is_none_or(|b| cost < b.0) {
                        best = Some((cost, ti, pos, s, ds, df));
                    }
                }
            }
        }
        let Some((_, ti, pos, s, ds, df)) = best else {
            return false;
        };
        routes[ti].insert(pos, s);
        est_t[ti] += ds;
        est_f[ti] += df;
        rem_stock[s] -= 1;
        must_chains.w[ch >> 6] &= !(1u64 << (ch & 63));
    }

    // Phase B: greedy high-density udon reinsertion + 2-opt shortening (up to 2 rounds).
    for pass in 0..2usize {
        for _ in 0..16 {
            if Instant::now() >= deadline {
                break;
            }
            let mut best1: Option<(i64, usize, usize, usize, i32, i32)> = None;
            let mut best2: Option<(i64, usize, usize, usize, i32, i32)> = None;
            for s in 0..n_spots {
                if rem_stock[s] <= 0 {
                    continue;
                }
                let sc_cell = prob.spot_cell[s];
                let road_p = if avoid_roads
                    && sc_cell >= 0
                    && (sc_cell as usize) < prob.grid.n
                    && prob.grid.is_road[sc_cell as usize] != 0
                {
                    6_000i64
                } else {
                    0i64
                };
                for ti in 0..nt {
                    let aid = prob.patrol_ids[targets[ti]];
                    if prob.agent_daily_coll[aid].get(s as i32)
                        || routes[ti].contains(&s)
                        || routes[ti].len() >= MAX_SPOTS - 2
                    {
                        continue;
                    }
                    let mut p_best: Option<(i64, usize, i32, i32)> = None;
                    for pos in 0..=routes[ti].len() {
                        let Some((ds, df)) =
                            eval_insert(ti, &routes[ti], est_t[ti], est_f[ti], s, pos)
                        else {
                            continue;
                        };
                        let denom = i64::from(ds.max(0)) + 2;
                        let val = 120_000 / denom - i64::from(df.max(0)) * 250 - road_p
                            + (rng.next_u64() & 1023) as i64;
                        if p_best.is_none_or(|b| val > b.0) {
                            p_best = Some((val, pos, ds, df));
                        }
                    }
                    if let Some((val, pos, ds, df)) = p_best {
                        let item = (val, ti, pos, s, ds, df);
                        if best1.is_none_or(|b| val > b.0) {
                            best2 = best1;
                            best1 = Some(item);
                        } else if best2.is_none_or(|b| val > b.0) {
                            best2 = Some(item);
                        }
                    }
                }
            }
            let chosen = if best2.is_some() && rng.rand_int(100) < 15 {
                best2
            } else {
                best1
            };
            let Some((_, ti, pos, s, ds, df)) = chosen else {
                break;
            };
            routes[ti].insert(pos, s);
            est_t[ti] += ds;
            est_f[ti] += df;
            rem_stock[s] -= 1;
        }
        if pass == 0 && Instant::now() < deadline {
            let mut saved = false;
            for ti in 0..nt {
                let aid = prob.patrol_ids[targets[ti]];
                let before = est_t[ti];
                lns_two_opt_route(prob, aid, &mut routes[ti], locked_ends[ti], mode, deadline);
                let (st, fl) =
                    lns_route_steps_and_fuel(prob, aid, &routes[ti], locked_ends[ti], mode);
                est_t[ti] = st;
                est_f[ti] = fl;
                if st < before {
                    saved = true;
                }
            }
            if !saved {
                break;
            }
        }
    }
    true
}

/// Incumbent-starting udon-only LNS+SA engine (time-scaled budgets).
/// Locks the incumbent's brand set (and, when `opts.lock_eod && !prob.is_last_day`, locks patrol
/// EOD cells, fuel floors, and rival-aware road congestion), destroys `k` stops across 1-2 agents,
/// repairs greedily or via locked-EOD beam, accepts by SA on udons, and strictly honors `deadline`.
pub(crate) fn udon_lns_sa_improve(
    prob: &SolverProblem,
    base_plan: &FlatPlan,
    deadline: Instant,
    opts: UdonLnsOpts,
    num_threads: usize,
    rival_stays: Option<&[f32]>,
) -> Option<(FlatPlan, SimTraceResult, Instant)> {
    let t0 = Instant::now();
    let rem = deadline.saturating_duration_since(t0);
    if prob.num_patrols == 0
        || prob.num_spots == 0
        || prob.day_steps <= 0
        || prob.apsp_steps.is_empty()
        || prob.apsp_dir.is_empty()
        || rem < Duration::from_millis(12)
    {
        return None;
    }
    let collect_reserve = Duration::from_millis(6).min(rem / 4);
    let worker_deadline = deadline.checked_sub(collect_reserve).unwrap_or(t0);
    let orig_tr = simulate_prob_trace(prob, base_plan);
    if !orig_tr.valid || Instant::now() >= worker_deadline {
        return None;
    }

    let total_avail_stock: i32 = (0..prob.num_spots)
        .fold(0i32, |acc, s| acc.saturating_add(prob.spot_stock[s].max(0)));
    let udon_ceiling = total_avail_stock
        .min((prob.num_patrols as i32).saturating_mul(prob.day_steps.max(0)));
    if udon_ceiling > 0 && orig_tr.udons >= udon_ceiling {
        return None;
    }

    let required_chains = orig_tr.daily_chain_mask;
    let orig_new = orig_tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
    let orig_score = canonical_plan_score(prob, &orig_tr);
    let orig_key = (orig_new, orig_tr.daily_chains, orig_tr.udons, orig_score);
    let orig_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(base_plan, a))
        .collect();
    let orig_routes: Vec<Vec<usize>> = (0..prob.num_patrols)
        .map(|pi| extract_patrol_spot_order(prob, &orig_tr, prob.patrol_ids[pi]))
        .collect();

    let legs_opt = if udon_beam_ready(prob)
        && worker_deadline.saturating_duration_since(Instant::now()) >= Duration::from_millis(10)
    {
        build_udon_beam_legs(prob, worker_deadline)
    } else {
        None
    };
    if Instant::now() >= worker_deadline {
        return None;
    }

    let n_spots = prob.num_spots.min(MAX_SPOTS);
    let n_patrols = prob.num_patrols;
    let n_cells = prob.grid.n;
    let mut spot_chain_bit = [0u64; 64];
    let mut active_chains_u64 = 0u64;
    if n_spots <= 64 && prob.num_chains <= 64 {
        for s in 0..n_spots {
            let cb = udon_chain_bit(prob.spot_chain[s]);
            spot_chain_bit[s] = cb;
            if prob.spot_stock[s] > 0 {
                active_chains_u64 |= cb;
            }
        }
    }
    let match_chains_u64 = prob.match_chain_mask.w[0];
    let road_w: i64 = if prob.is_last_day {
        0
    } else if prob.jam_th * (prob.players.max(1) as f64) <= 2.5 {
        4_500
    } else if prob.fragile_roads || prob.eve_of_bottleneck {
        1_500
    } else {
        120
    };
    let num_modes: usize = if prob.compact_apsp { 2 } else { 4 };
    let budget_s = worker_deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64()
        .max(0.005);

    struct SharedLnsBest {
        key: (i32, i32, i32, i64),
        plan: FlatPlan,
        tr: SimTraceResult,
        routes: Vec<Vec<usize>>,
        acts: Vec<Vec<(i32, i32)>>,
        at: Instant,
        improved: bool,
    }

    let shared_best = Mutex::new(SharedLnsBest {
        key: orig_key,
        plan: base_plan.clone(),
        tr: orig_tr.clone(),
        routes: orig_routes.clone(),
        acts: orig_acts.clone(),
        at: t0,
        improved: false,
    });
    let best_udons_atomic = AtomicI32::new(orig_tr.udons);

    let brands_preserved = |tr: &SimTraceResult| -> bool {
        tr.valid
            && tr.daily_chains >= orig_tr.daily_chains
            && tr.daily_chain_mask.contains_all(&required_chains)
    };
    let eod_preserved = |tr: &SimTraceResult| -> bool {
        !opts.lock_eod
            || prob.is_last_day
            || lock_eod_preserved_with_floors(
                prob,
                &orig_tr,
                tr,
                rival_stays,
                opts.min_end_fuels.as_ref(),
                opts.lock_tanker_cell,
                opts.check_roads,
            )
    };

    let run_worker = |wi: usize| {
        let mut rng = SplitMix64::new(
            opts.seed ^ ((wi as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
        );
        let t_worker_start = Instant::now();
        let t_start_temp = match wi % 4 {
            0 => 0.45f64,
            1 => 0.90f64,
            2 => 1.50f64,
            _ => 2.20f64,
        };
        let t_end_temp = 0.08f64;
        let temp_ratio = t_end_temp / t_start_temp;

        let mut cur_plan = base_plan.clone();
        let mut cur_tr = orig_tr.clone();
        let mut cur_score = orig_score;
        let mut cur_routes = orig_routes.clone();
        let mut cur_acts = orig_acts.clone();
        let mut local_best_key = orig_key;
        let mut stag = 0u32;
        let mut reheat = 1.0f64;

        let mut arena: Vec<UdonBeamStep> = Vec::with_capacity(256 * 16);
        let mut frontier: Vec<UdonBeamNode> = Vec::with_capacity(256);
        let mut next_raw: Vec<UdonBeamNode> = Vec::with_capacity(256 * 8);
        let mut undom: Vec<UdonBeamNode> = Vec::with_capacity(256 * 4);

        while Instant::now() < worker_deadline {
            if udon_ceiling > 0 && best_udons_atomic.load(AtomicOrd::Relaxed) >= udon_ceiling {
                break;
            }
            stag += 1;
            let frac = (t_worker_start.elapsed().as_secs_f64() / budget_s).clamp(0.0, 1.0);
            reheat = (reheat * 0.985).max(1.0);
            let temp = (t_start_temp * temp_ratio.powf(frac) * reheat).min(t_start_temp * 1.5);

            // Periodic elite pull from global best (never restarts from a brand-only greedy).
            if stag >= 120 {
                stag = 0;
                reheat = 2.5;
                if let Ok(sb) = shared_best.lock() {
                    cur_plan = sb.plan.clone();
                    cur_tr = sb.tr.clone();
                    cur_score = sb.key.3;
                    cur_routes = sb.routes.clone();
                    cur_acts = sb.acts.clone();
                    if sb.key > local_best_key {
                        local_best_key = sb.key;
                    }
                }
            }

            let roll = rng.rand_int(100);
            let mut cand_plan_opt: Option<FlatPlan> = None;

            if roll >= 95 && (!opts.lock_eod || prob.is_last_day) {
                if let Some(scav) =
                    scavenge_patrol_tails_until(prob, &cur_plan, Some(worker_deadline))
                {
                    cand_plan_opt = Some(scav);
                }
            } else if roll >= 80 && legs_opt.is_some() {
                // Neighborhood 3: locked-EOD single-patrol beam repair from the SA-perturbed state.
                if let Some(ref legs) = legs_opt {
                    let pi = rng.rand_int(n_patrols);
                    let aid = prob.patrol_ids[pi];
                    let mut avail_mask = 0u64;
                    for s in 0..n_spots {
                        let si = s as i32;
                        let aid_took = cur_tr.agent_collected_spots[aid].get(si)
                            && !prob.agent_daily_coll[aid].get(si);
                        let end_st = cur_tr.end_spot_stocks.get(s).copied().unwrap_or(0);
                        if end_st + i32::from(aid_took) > 0 && !prob.agent_daily_coll[aid].get(si) {
                            avail_mask |= 1u64 << (s as u32);
                        }
                    }
                    if avail_mask != 0 {
                        let mut other_chains = 0u64;
                        let mut other_parked = 0u64;
                        let mut other_min_ef = prob.fuel_limit;
                        for opi in 0..n_patrols {
                            let oa = prob.patrol_ids[opi];
                            if oa == aid {
                                continue;
                            }
                            other_min_ef = other_min_ef.min(cur_tr.end_fuels[oa]);
                            let ec = cur_tr.end_cells[oa];
                            if ec >= 0 && (ec as usize) < n_cells && cur_tr.end_fuels[oa] >= 1 {
                                let esp = prob.cell_spot[ec as usize];
                                if esp >= 0 && (esp as usize) < n_spots {
                                    other_parked |= spot_chain_bit[esp as usize];
                                }
                            }
                            for s in 0..n_spots {
                                let si = s as i32;
                                if cur_tr.agent_collected_spots[oa].get(si)
                                    && !prob.agent_daily_coll[oa].get(si)
                                {
                                    other_chains |= spot_chain_bit[s];
                                }
                            }
                        }
                        let req_chains = required_chains.w[0] & !other_chains;
                        let missing_chains = active_chains_u64 & !cur_tr.daily_chain_mask.w[0];
                        let missing_new = missing_chains & !match_chains_u64;
                        let (tk_times, tk_end_cells) = build_tk_times_and_end_cells(prob, &cur_tr);
                        let locked_end =
                            (opts.lock_eod && !prob.is_last_day).then_some(orig_tr.end_cells[aid]);
                        let min_f = if opts.lock_eod {
                            opts.min_end_fuels
                                .map_or(orig_tr.end_fuels[aid], |fl| fl[aid])
                        } else {
                            cur_tr.end_fuels[aid]
                        };
                        let prof_pool: [(i64, i64); 5] = [
                            (16_000, 220_000),
                            (7_500, 450_000),
                            (26_000, 140_000),
                            (3_500, 700_000),
                            (38_000, 90_000),
                        ];
                        let prof = [prof_pool[rng.rand_int(prof_pool.len())]];
                        let rem_beam_ms = worker_deadline
                            .saturating_duration_since(Instant::now())
                            .as_secs_f64()
                            * 1_000.0;
                        let beam_w = if rem_beam_ms >= 300.0 { 256 } else { 128 };
                        let beam_dl = (Instant::now() + Duration::from_millis(30))
                            .min(worker_deadline);
                        let slots = run_single_patrol_udon_beam(
                            prob,
                            legs,
                            &spot_chain_bit,
                            road_w,
                            beam_w,
                            &prof,
                            pi,
                            aid,
                            avail_mask,
                            req_chains,
                            0,
                            missing_chains,
                            missing_new,
                            0,
                            other_parked,
                            other_min_ef,
                            &tk_times,
                            &tk_end_cells,
                            cur_tr.end_cells[aid],
                            min_f,
                            locked_end,
                            beam_dl,
                            &mut arena,
                            &mut frontier,
                            &mut next_raw,
                            &mut undom,
                        );
                        if !slots.is_empty() && Instant::now() < worker_deadline {
                            let pick = if slots.len() > 1 && rng.rand_int(4) == 0 {
                                rng.rand_int(slots.len().min(3))
                            } else {
                                0
                            };
                            if let Some(new_acts) = reconstruct_udon_beam_actions(
                                prob,
                                aid,
                                &arena,
                                slots[pick].arena_idx,
                                locked_end,
                            ) {
                                let saved = std::mem::replace(&mut cur_acts[aid], new_acts);
                                cand_plan_opt = pack_and_pad_plan(
                                    &prob.grid,
                                    prob.num_agents,
                                    prob.day_steps,
                                    &prob.agent_cell[..prob.num_agents],
                                    &cur_acts,
                                );
                                cur_acts[aid] = saved;
                            }
                        }
                    }
                }
            } else {
                // Neighborhoods 1 & 2: Destroy k stops from 1 or 2 patrols, repair greedily + 2-opt.
                let two_agents = n_patrols >= 2 && roll >= 45;
                let pi0 = rng.rand_int(n_patrols);
                let targets_arr = if two_agents {
                    let pi1 = (pi0 + 1 + rng.rand_int(n_patrols - 1)) % n_patrols;
                    [pi0, pi1]
                } else {
                    [pi0, pi0]
                };
                let nt = if two_agents { 2usize } else { 1usize };
                let targets = &targets_arr[..nt];

                let mut ch_cnt = [0i32; MAX_CHAINS];
                for rt in &cur_routes {
                    for &sp in rt {
                        let ch = prob.spot_chain[sp];
                        if ch >= 0 && (ch as usize) < MAX_CHAINS {
                            ch_cnt[ch as usize] += 1;
                        }
                    }
                }
                let mut rem_stock = [0i32; MAX_SPOTS];
                for s in 0..n_spots {
                    rem_stock[s] = cur_tr.end_spot_stocks.get(s).copied().unwrap_or(0).max(0);
                }
                let mut work_routes: Vec<Vec<usize>> =
                    targets.iter().map(|&pi| cur_routes[pi].clone()).collect();
                let mut must_chains = BitMask256::default();

                // Destroy k udon/route stops (or 0-destroy pure pack when slack exists).
                let pure_pack = rng.rand_int(100) < 15;
                if !pure_pack {
                    for ti in 0..nt {
                        let rlen = work_routes[ti].len();
                        if rlen == 0 {
                            continue;
                        }
                        let k_max = if two_agents { 4usize } else { 6usize };
                        let k_rm = rlen.min(1 + rng.rand_int(k_max));
                        let aid = prob.patrol_ids[targets[ti]];
                        let dup_first = rng.rand_int(100) < 70;
                        let seg_mode = !dup_first && rng.rand_int(2) == 0 && rlen >= 2;
                        if seg_mode {
                            let seg = k_rm.min(rlen);
                            let start = rng.rand_int(rlen - seg + 1);
                            for _ in 0..seg {
                                let sp = work_routes[ti].remove(start);
                                rem_stock[sp] += 1;
                                let ch = prob.spot_chain[sp];
                                if ch >= 0 && (ch as usize) < MAX_CHAINS {
                                    ch_cnt[ch as usize] -= 1;
                                    if ch_cnt[ch as usize] <= 0 && required_chains.get(ch) {
                                        must_chains.set(ch);
                                    }
                                }
                            }
                        } else {
                            for _ in 0..k_rm {
                                let clen = work_routes[ti].len();
                                if clen == 0 {
                                    break;
                                }
                                let mut best_pos = rng.rand_int(clen);
                                if dup_first {
                                    let mut best_det = i32::MIN;
                                    for idx in 0..clen {
                                        let sp = work_routes[ti][idx];
                                        let ch = prob.spot_chain[sp];
                                        let is_dup = ch >= 0
                                            && (ch as usize) < MAX_CHAINS
                                            && ch_cnt[ch as usize] > 1;
                                        let prev_c = if idx == 0 {
                                            prob.agent_cell[aid]
                                        } else {
                                            prob.spot_cell[work_routes[ti][idx - 1]]
                                        };
                                        let sc = prob.spot_cell[sp];
                                        let mut det = prob.p_steps(0, prev_c, sc).min(200);
                                        if idx + 1 < clen {
                                            let nc = prob.spot_cell[work_routes[ti][idx + 1]];
                                            det += prob.p_steps(0, sc, nc).min(200)
                                                - prob.p_steps(0, prev_c, nc).min(200);
                                        }
                                        if is_dup {
                                            det += 30;
                                        }
                                        det += rng.rand_int(12) as i32;
                                        if det > best_det {
                                            best_det = det;
                                            best_pos = idx;
                                        }
                                    }
                                }
                                let sp = work_routes[ti].remove(best_pos);
                                rem_stock[sp] += 1;
                                let ch = prob.spot_chain[sp];
                                if ch >= 0 && (ch as usize) < MAX_CHAINS {
                                    ch_cnt[ch as usize] -= 1;
                                    if ch_cnt[ch as usize] <= 0 && required_chains.get(ch) {
                                        must_chains.set(ch);
                                    }
                                }
                            }
                        }
                    }
                }

                let locked_ends: Vec<Option<i32>> = targets
                    .iter()
                    .map(|&pi| {
                        (opts.lock_eod && !prob.is_last_day)
                            .then_some(orig_tr.end_cells[prob.patrol_ids[pi]])
                    })
                    .collect();
                let max_fuel_spend: Vec<i32> = targets
                    .iter()
                    .map(|&pi| {
                        let aid = prob.patrol_ids[pi];
                        let min_f = if opts.lock_eod && !prob.is_last_day {
                            opts.min_end_fuels
                                .map_or(orig_tr.end_fuels[aid], |fl| fl[aid])
                        } else {
                            0
                        };
                        (prob.agent_fuel[aid] - min_f).max(0)
                    })
                    .collect();
                let mode = if num_modes > 3 && opts.lock_eod && opts.check_roads && rng.rand_int(3) == 0
                {
                    3usize
                } else if rng.rand_int(4) == 0 {
                    1usize
                } else {
                    0usize
                };
                if lns_greedy_repair_routes(
                    prob,
                    targets,
                    &mut work_routes,
                    &mut rem_stock,
                    &mut must_chains,
                    &locked_ends,
                    &max_fuel_spend,
                    mode,
                    opts.lock_eod && opts.check_roads && !prob.is_last_day,
                    &mut rng,
                    worker_deadline,
                ) && Instant::now() < worker_deadline
                {
                    let (tk_times, _) = build_tk_times_and_end_cells(prob, &cur_tr);
                    let mut trial_acts = cur_acts.clone();
                    let mut ok_mat = true;
                    for ti in 0..nt {
                        let aid = prob.patrol_ids[targets[ti]];
                        if let Some(a_vec) = materialize_patrol_route_actions(
                            prob,
                            aid,
                            &work_routes[ti],
                            locked_ends[ti],
                            mode,
                            &tk_times,
                        ) {
                            trial_acts[aid] = a_vec;
                        } else {
                            ok_mat = false;
                            break;
                        }
                    }
                    if ok_mat {
                        cand_plan_opt = pack_and_pad_plan(
                            &prob.grid,
                            prob.num_agents,
                            prob.day_steps,
                            &prob.agent_cell[..prob.num_agents],
                            &trial_acts,
                        );
                    }
                }
            }

            let Some(mut cand_plan) = cand_plan_opt else {
                continue;
            };
            if Instant::now() >= worker_deadline {
                break;
            }
            let mut tr = simulate_prob_trace(prob, &cand_plan);
            if !brands_preserved(&tr) {
                continue;
            }
            if !eod_preserved(&tr) {
                let cells_ok = (0..n_patrols).all(|pi| {
                    let aid = prob.patrol_ids[pi];
                    tr.end_cells[aid] == orig_tr.end_cells[aid]
                });
                if prob.num_tankers > 0
                    && !prob.is_last_day
                    && cells_ok
                    && tr.udons > cur_tr.udons
                    && worker_deadline.saturating_duration_since(Instant::now())
                        >= Duration::from_millis(4)
                {
                    let mut rescued: Option<(i32, i64, FlatPlan, SimTraceResult)> = None;
                    for sw in upgrade_tanker_sweep_and_chase_until(
                        prob,
                        &cand_plan,
                        Some(worker_deadline),
                    ) {
                        if Instant::now() >= worker_deadline {
                            break;
                        }
                        let tr_sw = simulate_prob_trace(prob, &sw);
                        if brands_preserved(&tr_sw) && eod_preserved(&tr_sw) {
                            let sc_sw = canonical_plan_score(prob, &tr_sw);
                            if rescued
                                .as_ref()
                                .is_none_or(|b| (tr_sw.udons, sc_sw) > (b.0, b.1))
                            {
                                rescued = Some((tr_sw.udons, sc_sw, sw, tr_sw));
                            }
                        }
                    }
                    if let Some((_, _, sw_pl, sw_tr)) = rescued {
                        cand_plan = sw_pl;
                        tr = sw_tr;
                    } else {
                        continue;
                    }
                } else {
                    continue;
                }
            }

            let cand_new = tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask);
            if cand_new < orig_new {
                continue;
            }
            let cand_sc = canonical_plan_score(prob, &tr);
            let cand_key = (cand_new, tr.daily_chains, tr.udons, cand_sc);

            let delta_udons = (tr.udons - cur_tr.udons) as f64;
            let score_nudge = ((cand_sc - cur_score) as f64 / 250_000.0).clamp(-0.35, 0.35);
            let delta = delta_udons + score_nudge;
            let accept = delta >= 0.0 || (temp > 1e-6 && rng.rand_f64() < (delta / temp).exp());

            let is_new_local_best = cand_key > local_best_key;
            if is_new_local_best {
                local_best_key = cand_key;
                stag = 0;
            }
            if accept {
                cur_plan = cand_plan.clone();
                cur_tr = tr.clone();
                cur_score = cand_sc;
                for a in 0..prob.num_agents {
                    cur_acts[a] = unpack_agent_actions(&cur_plan, a);
                }
                for pi in 0..n_patrols {
                    cur_routes[pi] = extract_patrol_spot_order(prob, &cur_tr, prob.patrol_ids[pi]);
                }
            }

            if is_new_local_best {
                let now_hit = Instant::now();
                if now_hit <= deadline {
                    if let Ok(mut sb) = shared_best.lock() {
                        if cand_key > sb.key {
                            sb.key = cand_key;
                            sb.plan = cand_plan;
                            sb.tr = tr;
                            sb.acts = (0..prob.num_agents)
                                .map(|a| unpack_agent_actions(&sb.plan, a))
                                .collect();
                            sb.routes = (0..n_patrols)
                                .map(|pi| {
                                    extract_patrol_spot_order(prob, &sb.tr, prob.patrol_ids[pi])
                                })
                                .collect();
                            sb.at = now_hit;
                            sb.improved = true;
                            best_udons_atomic.store(sb.tr.udons, AtomicOrd::Relaxed);
                            stag = 0;
                        } else if sb.key > local_best_key {
                            local_best_key = sb.key;
                        }
                    }
                }
            }
        }
    };

    let n_workers = if cfg!(test) {
        1usize
    } else {
        num_threads.clamp(1, 16)
    };
    if n_workers <= 1 {
        run_worker(0);
    } else {
        thread::scope(|scope| {
            let worker_ref = &run_worker;
            for wi in 0..n_workers {
                scope.spawn(move || worker_ref(wi));
            }
        });
    }

    let sb = shared_best.into_inner().unwrap();
    sb.improved.then_some((sb.plan, sb.tr, sb.at))
}
