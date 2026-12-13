use crate::grid::{BitMask256, GridInfo, INF_DIST, MAX_AGENTS, MAX_CELLS, MAX_CHAINS};
use crate::sim::{simulate_day_trace, FlatPlan};
use crate::wire::{make_emergency_wait_plan, MatchConfig};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TacticalStyle {
    Blitz,
    Balanced,
    Eco,
}

#[derive(Clone, Debug)]
pub struct SeedDayOut {
    pub plan: FlatPlan,
    pub spot_tours: Vec<Vec<i32>>,
}

mod sssp;
use sssp::*;

mod tour_eval;
use tour_eval::*;

#[allow(clippy::too_many_arguments)]
pub fn seed_day_fast(
    cfg: &MatchConfig,
    road_state: &[i32],
    spot_stocks: &[i32],
    match_collected_chains: &BitMask256,
    agent_types: &[i32],
    agent_cells: &[i32],
    agent_fuels: &[i32],
    current_day_1idx: i32,
    style: TacticalStyle,
) -> SeedDayOut {
    let na = cfg.num_agents.min(MAX_AGENTS);
    let n_days = cfg.day_steps.len() as i32;
    let day_idx = (current_day_1idx - 1).clamp(0, (n_days - 1).max(0)) as usize;
    let day_steps = cfg.day_steps.get(day_idx).copied().unwrap_or(0);

    if na == 0 || day_steps <= 0 || cfg.num_spots == 0 {
        return SeedDayOut {
            plan: make_emergency_wait_plan(na, day_steps.max(0)),
            spot_tours: vec![Vec::new(); na],
        };
    }

    let is_last_day = current_day_1idx >= n_days;
    let next_ds = if !is_last_day {
        cfg.day_steps.get(day_idx + 1).copied().unwrap_or(75)
    } else {
        0
    };
    let next2_ds = if (day_idx + 2) < cfg.day_steps.len() {
        cfg.day_steps[day_idx + 2]
    } else {
        next_ds
    };
    let eff_players = (cfg.players.max(1)) as f64;
    let eff_busy = if cfg.busy > 0.0 { cfg.busy } else { 4.0 };
    let fragile = !is_last_day && eff_busy * eff_players <= 2.5;
    let horizon_min_ds = next_ds.min(next2_ds);
    let sssp_next_ds = if fragile { horizon_min_ds } else { next_ds };
    let danger_line = if is_last_day {
        0
    } else {
        cfg.fuel_limit.min(((next_ds * 45) / 100).max(6))
    };

    let primary_mode = match style {
        TacticalStyle::Blitz => 0,
        TacticalStyle::Balanced => {
            if fragile && horizon_min_ds <= 76 {
                4
            } else {
                3
            }
        }
        TacticalStyle::Eco => 1,
    };

    let mut patrols = Vec::with_capacity(na);
    let mut tankers = Vec::with_capacity(na);
    for a in 0..na {
        if agent_types[a] == 0 {
            patrols.push(a);
        } else {
            tankers.push(a);
        }
    }
    if patrols.is_empty() {
        return SeedDayOut {
            plan: make_emergency_wait_plan(na, day_steps),
            spot_tours: vec![Vec::new(); na],
        };
    }

    let mut sssp = LazySssp::new(
        cfg,
        road_state,
        spot_stocks,
        agent_cells,
        is_last_day,
        sssp_next_ds,
        primary_mode,
    );

    let ns = cfg.num_spots.min(spot_stocks.len());
    let mut rem_stock = vec![0i32; ns];
    rem_stock.copy_from_slice(&spot_stocks[..ns]);

    // Lazy dense (ns + na) x (ns + na) slot-0 and slot-1 (steps, fuel) tables in L1 cache
    let m_nodes = ns + na;
    let mut node_cells = Vec::with_capacity(m_nodes);
    for s in 0..ns {
        node_cells.push(cfg.spot_cell[s]);
    }
    for a in 0..na {
        node_cells.push(agent_cells[a]);
    }
    let mut d0_vec = vec![(INF_DIST, INF_DIST); m_nodes * m_nodes];
    let mut d0_ready = vec![false; m_nodes];
    let mut d1_vec = vec![(INF_DIST, INF_DIST); m_nodes * m_nodes];
    let mut d1_ready = vec![false; m_nodes];

    let mut tour_fuels = [0; MAX_AGENTS];
    tour_fuels[..na].copy_from_slice(&agent_fuels[..na]);
    let tour_steps = [day_steps; MAX_AGENTS];

    let mut tours: Vec<Vec<usize>> = vec![Vec::new(); na];
    let mut in_tour = [BitMask256::default(); MAX_AGENTS];
    let mut min_s0 = [0i32; MAX_AGENTS];
    let mut cur_evals: Vec<RoutePlanEval> = (0..na)
        .map(|a| RoutePlanEval {
            steps: 0,
            end_fuel: tour_fuels[a],
            mid_refuel: [-1, -1],
            leg_slots: Vec::new(),
        })
        .collect();

    let min_end_f_cover = if is_last_day || !tankers.is_empty() {
        0
    } else {
        match style {
            TacticalStyle::Blitz => 2.min(cfg.fuel_limit),
            TacticalStyle::Balanced => (danger_line / 2).min(cfg.fuel_limit),
            TacticalStyle::Eco => danger_line.min(cfg.fuel_limit),
        }
    };
    let prefer_eco_pre = style == TacticalStyle::Eco || cfg.fuel_limit < 110;

    let mut cov_chains = BitMask256::default();

    // Seed any standing stocked spot on a patrol's start cell first (0 steps, 0 fuel!)
    for &aid in &patrols {
        let sp0 = cfg.cell_spot[agent_cells[aid] as usize];
        if sp0 >= 0 && (sp0 as usize) < ns && rem_stock[sp0 as usize] > 0 {
            let su = sp0 as usize;
            tours[aid].push(su);
            in_tour[aid].set(su as i32);
            rem_stock[su] -= 1;
            cov_chains.set(cfg.spot_chain[su]);
            min_s0[aid] = calc_tour_min_s0(
                &mut sssp,
                ns + aid,
                &tours[aid],
                m_nodes,
                &node_cells,
                &mut d0_vec,
                &mut d0_ready,
            );
            if let Some(ev) = eval_patrol_tour(
                &mut sssp,
                cfg,
                agent_cells[aid],
                tour_fuels[aid],
                tour_steps[aid],
                tankers.len(),
                min_end_f_cover,
                prefer_eco_pre,
                &tours[aid],
            ) {
                cur_evals[aid] = ev;
            }
        }
    }

    // Regret-2 GTSP chain-cover assignment across patrols
    let mut trial_route = Vec::with_capacity(32);
    for _iter in 0..cfg.num_chains {
        let mut best_regret = i64::MIN;
        let mut chosen: Option<(usize, usize, usize)> = None;

        for ch in 0..cfg.num_chains {
            if cov_chains.get(ch as i32) {
                continue;
            }
            let is_new_match = !match_collected_chains.get(ch as i32);
            let mut best1 = INF_DIST;
            let mut best2 = INF_DIST;
            let mut b1_choice: Option<(usize, usize, usize)> = None;

            for &aid in &patrols {
                let len = tours[aid].len();
                let base_steps = cur_evals[aid].steps;
                let base_end_f = cur_evals[aid].end_fuel;
                let base_min_s0 = min_s0[aid];
                let pure_slot0 = sssp.modes[0] != 1
                    && cur_evals[aid].mid_refuel[0] < 0
                    && cur_evals[aid].leg_slots.iter().all(|&sl| sl == 0);
                let mut best_p_delta = INF_DIST;
                let mut best_p_slot: Option<(usize, usize)> = None;

                for s in 0..ns {
                    if cfg.spot_chain[s] != ch as i32 || rem_stock[s] <= 0 || in_tour[aid].get(s as i32)
                    {
                        continue;
                    }
                    // Quick lower-bound filter + O(1) exact pure-slot0 shortcut via L1 d0 table
                    for pos in 0..=len {
                        let prev_id = if pos == 0 { ns + aid } else { tours[aid][pos - 1] };
                        if !d0_ready[prev_id] {
                            ensure_node_row(
                                &mut sssp,
                                0,
                                prev_id,
                                m_nodes,
                                &node_cells,
                                &mut d0_vec,
                                &mut d0_ready,
                            );
                        }
                        let (d_prev, f_prev) = d0_vec[prev_id * m_nodes + s];
                        if d_prev >= INF_DIST {
                            continue;
                        }
                        let (exact_ds, exact_df) = if pos < len {
                            let nxt_id = tours[aid][pos];
                            if !d0_ready[s] {
                                ensure_node_row(
                                    &mut sssp,
                                    0,
                                    s,
                                    m_nodes,
                                    &node_cells,
                                    &mut d0_vec,
                                    &mut d0_ready,
                                );
                            }
                            let (d_nxt, f_nxt) = d0_vec[s * m_nodes + nxt_id];
                            if d_nxt >= INF_DIST {
                                continue;
                            }
                            let (d_old, f_old) = d0_vec[prev_id * m_nodes + nxt_id];
                            (d_prev + d_nxt - d_old, f_prev + f_nxt - f_old)
                        } else {
                            (d_prev, f_prev)
                        };
                        let approx_delta = exact_ds.max(0);
                        if (approx_delta >= best_p_delta && best_p_slot.is_some())
                            || (sssp.modes[0] == 0 && base_min_s0 + exact_ds > tour_steps[aid])
                        {
                            continue;
                        }

                        if pure_slot0
                            && base_steps + exact_ds <= tour_steps[aid]
                            && base_end_f - exact_df >= min_end_f_cover
                        {
                            let real_delta = exact_ds.max(0);
                            if real_delta < best_p_delta {
                                best_p_delta = real_delta;
                                best_p_slot = Some((s, pos));
                            }
                            continue;
                        }

                        trial_route.clear();
                        trial_route.extend_from_slice(&tours[aid][..pos]);
                        trial_route.push(s);
                        trial_route.extend_from_slice(&tours[aid][pos..]);

                        if let Some((ev_steps, _, _)) = eval_patrol_tour_cost(
                            &mut sssp,
                            m_nodes,
                            &node_cells,
                            &mut d0_vec,
                            &mut d0_ready,
                            &mut d1_vec,
                            &mut d1_ready,
                            cfg.fuel_limit,
                            ns + aid,
                            tour_fuels[aid],
                            tour_steps[aid],
                            tankers.len(),
                            min_end_f_cover,
                            prefer_eco_pre,
                            &trial_route,
                        ) {
                            let real_delta = (ev_steps - base_steps).max(0);
                            if real_delta < best_p_delta {
                                best_p_delta = real_delta;
                                best_p_slot = Some((s, pos));
                            }
                        }
                    }
                }

                if let Some((s, pos)) = best_p_slot {
                    if best_p_delta < best1 {
                        best2 = best1;
                        best1 = best_p_delta;
                        b1_choice = Some((aid, s, pos));
                    } else if best_p_delta < best2 {
                        best2 = best_p_delta;
                    }
                }
            }

            if let Some(ch_info) = b1_choice {
                let d2_eff = if best2 >= INF_DIST { day_steps + 30 } else { best2 };
                let match_bonus = if is_new_match {
                    if style == TacticalStyle::Eco {
                        4_000_000i64
                    } else {
                        1_000_000i64
                    }
                } else {
                    0
                };
                let regret = ((d2_eff - best1).max(0) as i64) * 100 - (best1 as i64) + match_bonus;
                if regret > best_regret {
                    best_regret = regret;
                    chosen = Some(ch_info);
                }
            }
        }

        if let Some((aid, s, pos)) = chosen {
            tours[aid].insert(pos, s);
            if let Some(ev) = eval_patrol_tour(
                &mut sssp,
                cfg,
                agent_cells[aid],
                tour_fuels[aid],
                tour_steps[aid],
                tankers.len(),
                min_end_f_cover,
                prefer_eco_pre,
                &tours[aid],
            ) {
                cur_evals[aid] = ev;
                min_s0[aid] = calc_tour_min_s0(
                    &mut sssp,
                    ns + aid,
                    &tours[aid],
                    m_nodes,
                    &node_cells,
                    &mut d0_vec,
                    &mut d0_ready,
                );
                rem_stock[s] -= 1;
                in_tour[aid].set(s as i32);
                cov_chains.set(cfg.spot_chain[s]);
            } else {
                tours[aid].remove(pos);
                break;
            }
        } else {
            break;
        }
    }

    // Per-patrol 2-opt tour tightening
    for &aid in &patrols {
        if tours[aid].len() >= 3 {
            let mut improved = true;
            let mut guard = 0;
            while improved && guard < 16 {
                improved = false;
                guard += 1;
                let len = tours[aid].len();
                let cur_refs = (cur_evals[aid].mid_refuel[0] >= 0) as i32
                    + (cur_evals[aid].mid_refuel[1] >= 0) as i32;
                let cur_key = (cur_refs, cur_evals[aid].steps, -cur_evals[aid].end_fuel);
                let pure_slot0 = sssp.modes[0] != 1
                    && cur_refs == 0
                    && cur_evals[aid].leg_slots.iter().all(|&sl| sl == 0);
                'outer: for i in 0..len - 1 {
                    for j in i + 1..len {
                        trial_route.clear();
                        trial_route.extend_from_slice(&tours[aid]);
                        trial_route[i..=j].reverse();
                        let cost_opt = if pure_slot0 {
                            let mut fs = 0i32;
                            let mut ff = 0i32;
                            let mut prev_id = ns + aid;
                            let mut ok0 = true;
                            for &sp in &trial_route {
                                if !d0_ready[prev_id] {
                                    ensure_node_row(
                                        &mut sssp,
                                        0,
                                        prev_id,
                                        m_nodes,
                                        &node_cells,
                                        &mut d0_vec,
                                        &mut d0_ready,
                                    );
                                }
                                let (ds, df) = d0_vec[prev_id * m_nodes + sp];
                                if ds >= INF_DIST {
                                    ok0 = false;
                                    break;
                                }
                                fs += ds;
                                ff += df;
                                prev_id = sp;
                            }
                            if ok0 && fs <= tour_steps[aid] && tour_fuels[aid] - ff >= min_end_f_cover {
                                Some((fs, tour_fuels[aid] - ff, 0))
                            } else if ok0 && sssp.modes[0] == 0 && fs > tour_steps[aid] {
                                None
                            } else {
                                eval_patrol_tour_cost(
                                    &mut sssp,
                                    m_nodes,
                                    &node_cells,
                                    &mut d0_vec,
                                    &mut d0_ready,
                                    &mut d1_vec,
                                    &mut d1_ready,
                                    cfg.fuel_limit,
                                    ns + aid,
                                    tour_fuels[aid],
                                    tour_steps[aid],
                                    tankers.len(),
                                    min_end_f_cover,
                                    prefer_eco_pre,
                                    &trial_route,
                                )
                            }
                        } else {
                            eval_patrol_tour_cost(
                                &mut sssp,
                                m_nodes,
                                &node_cells,
                                &mut d0_vec,
                                &mut d0_ready,
                                &mut d1_vec,
                                &mut d1_ready,
                                cfg.fuel_limit,
                                ns + aid,
                                tour_fuels[aid],
                                tour_steps[aid],
                                tankers.len(),
                                min_end_f_cover,
                                prefer_eco_pre,
                                &trial_route,
                            )
                        };
                        if let Some((ns_t, nf_t, nrefs)) = cost_opt {
                            if (nrefs, ns_t, -nf_t) < cur_key {
                                if let Some(ev) = eval_patrol_tour(
                                    &mut sssp,
                                    cfg,
                                    agent_cells[aid],
                                    tour_fuels[aid],
                                    tour_steps[aid],
                                    tankers.len(),
                                    min_end_f_cover,
                                    prefer_eco_pre,
                                    &trial_route,
                                ) {
                                    tours[aid].clear();
                                    tours[aid].extend_from_slice(&trial_route);
                                    cur_evals[aid] = ev;
                                    min_s0[aid] = calc_tour_min_s0(
                                        &mut sssp,
                                        ns + aid,
                                        &tours[aid],
                                        m_nodes,
                                        &node_cells,
                                        &mut d0_vec,
                                        &mut d0_ready,
                                    );
                                    improved = true;
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Greedy extra Udon spot packing according to TacticalStyle
    let allow_extra = match style {
        TacticalStyle::Blitz => is_last_day || cfg.fuel_limit >= 85 || !tankers.is_empty(),
        TacticalStyle::Balanced => is_last_day || cfg.fuel_limit >= 100,
        TacticalStyle::Eco => is_last_day,
    };
    if allow_extra {
        let min_end_f_extra = if is_last_day {
            0
        } else if !tankers.is_empty() {
            match style {
                TacticalStyle::Blitz => (danger_line / 3).min(cfg.fuel_limit),
                _ => danger_line.min(cfg.fuel_limit),
            }
        } else {
            danger_line.max(6).min(cfg.fuel_limit)
        };
        let max_extra = if style == TacticalStyle::Blitz { ns } else { ns / 2 };
        for _ in 0..max_extra {
            let mut best_cost = INF_DIST;
            let mut best_add: Option<(usize, usize, usize)> = None;

            for &aid in &patrols {
                let len = tours[aid].len();
                let base_steps = cur_evals[aid].steps;
                let base_end_f = cur_evals[aid].end_fuel;
                let base_min_s0 = min_s0[aid];
                if base_steps + 2 > tour_steps[aid] {
                    continue;
                }
                let pure_slot0 = sssp.modes[0] != 1
                    && cur_evals[aid].mid_refuel[0] < 0
                    && cur_evals[aid].leg_slots.iter().all(|&sl| sl == 0);
                for s in 0..ns {
                    if rem_stock[s] <= 0 || in_tour[aid].get(s as i32) {
                        continue;
                    }
                    // Append at end or best insertion slot
                    for pos in 0..=len {
                        let prev_id = if pos == 0 { ns + aid } else { tours[aid][pos - 1] };
                        if !d0_ready[prev_id] {
                            ensure_node_row(
                                &mut sssp,
                                0,
                                prev_id,
                                m_nodes,
                                &node_cells,
                                &mut d0_vec,
                                &mut d0_ready,
                            );
                        }
                        let (d_prev, f_prev) = d0_vec[prev_id * m_nodes + s];
                        if d_prev >= INF_DIST {
                            continue;
                        }
                        let (exact_ds, exact_df) = if pos < len {
                            let nxt_id = tours[aid][pos];
                            if !d0_ready[s] {
                                ensure_node_row(
                                    &mut sssp,
                                    0,
                                    s,
                                    m_nodes,
                                    &node_cells,
                                    &mut d0_vec,
                                    &mut d0_ready,
                                );
                            }
                            let (d_nxt, f_nxt) = d0_vec[s * m_nodes + nxt_id];
                            if d_nxt >= INF_DIST {
                                continue;
                            }
                            let (d_old, f_old) = d0_vec[prev_id * m_nodes + nxt_id];
                            (d_prev + d_nxt - d_old, f_prev + f_nxt - f_old)
                        } else {
                            (d_prev, f_prev)
                        };
                        let approx_delta = exact_ds.max(0);
                        if approx_delta * 4 >= best_cost
                            || (sssp.modes[0] == 0 && base_min_s0 + exact_ds > tour_steps[aid])
                        {
                            continue;
                        }
                        if pure_slot0
                            && base_steps + exact_ds <= tour_steps[aid]
                            && base_end_f - exact_df >= min_end_f_extra
                        {
                            let cost = approx_delta * 4 + exact_df.max(0);
                            if cost < best_cost {
                                best_cost = cost;
                                best_add = Some((aid, s, pos));
                            }
                            continue;
                        }
                        trial_route.clear();
                        trial_route.extend_from_slice(&tours[aid][..pos]);
                        trial_route.push(s);
                        trial_route.extend_from_slice(&tours[aid][pos..]);
                        if let Some((ev_steps, ev_end_f, _)) = eval_patrol_tour_cost(
                            &mut sssp,
                            m_nodes,
                            &node_cells,
                            &mut d0_vec,
                            &mut d0_ready,
                            &mut d1_vec,
                            &mut d1_ready,
                            cfg.fuel_limit,
                            ns + aid,
                            tour_fuels[aid],
                            tour_steps[aid],
                            tankers.len(),
                            min_end_f_extra,
                            prefer_eco_pre,
                            &trial_route,
                        ) {
                            let delta_s = (ev_steps - base_steps).max(0);
                            let cost = delta_s * 4 + (base_end_f - ev_end_f).max(0);
                            if cost < best_cost {
                                best_cost = cost;
                                best_add = Some((aid, s, pos));
                            }
                        }
                    }
                }
            }
            if let Some((aid, s, pos)) = best_add {
                tours[aid].insert(pos, s);
                if let Some(ev) = eval_patrol_tour(
                    &mut sssp,
                    cfg,
                    agent_cells[aid],
                    tour_fuels[aid],
                    tour_steps[aid],
                    tankers.len(),
                    min_end_f_extra,
                    prefer_eco_pre,
                    &tours[aid],
                ) {
                    cur_evals[aid] = ev;
                    min_s0[aid] = calc_tour_min_s0(
                        &mut sssp,
                        ns + aid,
                        &tours[aid],
                        m_nodes,
                        &node_cells,
                        &mut d0_vec,
                        &mut d0_ready,
                    );
                    rem_stock[s] -= 1;
                    in_tour[aid].set(s as i32);
                } else {
                    tours[aid].remove(pos);
                    break;
                }
            } else {
                break;
            }
        }
    }

    // Materialize exact synchronized action sequences for patrols + tankers
    let mut acts: Vec<Vec<(i32, i32)>> = vec![Vec::with_capacity(128); na];
    let mut p_cell = [0i32; MAX_AGENTS];
    let mut p_t = [0i32; MAX_AGENTS];
    let mut p_f = [0i32; MAX_AGENTS];
    let mut p_idx = [0usize; MAX_AGENTS];
    let mut wave0_ok = [false; MAX_AGENTS];

    for &aid in &patrols {
        p_cell[aid] = agent_cells[aid];
        p_f[aid] = agent_fuels[aid];
        // If starting on a SMOOTH ROAD (step_cost == 1) with a stocked spot in tour[0], wait 1 step so t=1 harvests it!
        if !tours[aid].is_empty()
            && cfg.spot_cell[tours[aid][0]] == p_cell[aid]
            && sssp.grid.step_cost[p_cell[aid] as usize] == 1
            && day_steps >= 1
        {
            acts[aid].push((1, 1));
            p_t[aid] = 1;
        }
    }

    let mut tk_cell = [0i32; MAX_AGENTS];
    let mut tk_t = [0i32; MAX_AGENTS];
    for (ti, &tid) in tankers.iter().enumerate() {
        tk_cell[ti] = agent_cells[tid];
    }

    let sync_refuel = |acts: &mut [Vec<(i32, i32)>],
                       aid: usize,
                       tid: usize,
                       patrol_time: &mut i32,
                       tanker_time: &mut i32| {
        let meet = 1.max((*patrol_time).max(*tanker_time));
        if meet > day_steps {
            return false;
        }
        if *patrol_time < meet {
            acts[aid].push((1, meet - *patrol_time));
            *patrol_time = meet;
        }
        if *tanker_time < meet {
            acts[tid].push((1, meet - *tanker_time));
            *tanker_time = meet;
        }
        true
    };

    let emit_patrol_segment = |sssp_m: &mut LazySssp,
                               cur_c: &mut i32,
                               cur_t: &mut i32,
                               cur_f: &mut i32,
                               out_acts: &mut Vec<(i32, i32)>,
                               seg_spots: &[usize],
                               seg_slots: &[usize]|
     -> usize {
        let mut reached = 0usize;
        for (k, &sp) in seg_spots.iter().enumerate() {
            let dst = cfg.spot_cell[sp];
            if dst == *cur_c {
                reached += 1;
                continue;
            }
            let pref = seg_slots.get(k).copied().unwrap_or(0);
            let mut path_opt = sssp_m.path_dirs(pref, *cur_c, dst);
            if let Some((_, ds, df)) = path_opt.as_ref() {
                if *cur_t + *ds > day_steps || *df > *cur_f {
                    path_opt = None;
                }
            }
            if path_opt.is_none() {
                let alt = if pref == 1 { 0 } else { 1 };
                if let Some((dirs, ds, df)) = sssp_m.path_dirs(alt, *cur_c, dst) {
                    if *cur_t + ds <= day_steps && df <= *cur_f {
                        path_opt = Some((dirs, ds, df));
                    }
                }
            }
            let Some((dirs, _, _)) = path_opt else {
                break;
            };
            let mut ok = true;
            for d in dirs {
                let cu = *cur_c as usize;
                let sc = sssp_m.grid.step_cost[cu] as i32;
                let fc = sssp_m.grid.fuel_cost[cu] as i32;
                let nb = sssp_m.grid.neigh[cu][d as usize];
                if nb < 0 || *cur_t + sc > day_steps || *cur_f < fc {
                    ok = false;
                    break;
                }
                out_acts.push((0, d));
                *cur_t += sc;
                *cur_f -= fc;
                *cur_c = nb;
            }
            if !ok || *cur_c != dst {
                break;
            }
            reached += 1;
        }
        reached
    };

    // Two-wave mid-day refuel rendezvous
    if !tankers.is_empty() {
        for wave in 0..2 {
            let mut reqs: Vec<(usize, usize, i32, i32)> = Vec::new();
            for &aid in &patrols {
                let r = cur_evals[aid].mid_refuel[wave];
                if r < 0 {
                    continue;
                }
                let ru = (r as usize).min(tours[aid].len());
                if wave == 1 && (!wave0_ok[aid] || ru <= p_idx[aid]) {
                    continue;
                }
                let start_i = p_idx[aid];
                let seg_len = ru.saturating_sub(start_i);
                // Estimate arrival time at ru
                let mut est_t = p_t[aid];
                let mut prev = p_cell[aid];
                for k in 0..seg_len {
                    let sp = tours[aid][start_i + k];
                    let sl = cur_evals[aid].leg_slots.get(start_i + k).copied().unwrap_or(1);
                    let (ds, _) = sssp.dist(sl, prev, cfg.spot_cell[sp]);
                    if ds < INF_DIST {
                        est_t += ds;
                        prev = cfg.spot_cell[sp];
                    }
                }
                reqs.push((aid, ru, prev, est_t));
            }
            reqs.sort_unstable_by_key(|x| x.3);

            for (aid, ru, _, _) in reqs {
                let start_i = p_idx[aid];
                let seg_len = ru.saturating_sub(start_i);
                if seg_len > 0 {
                    let reached = emit_patrol_segment(
                        &mut sssp,
                        &mut p_cell[aid],
                        &mut p_t[aid],
                        &mut p_f[aid],
                        &mut acts[aid],
                        &tours[aid][start_i..ru],
                        &cur_evals[aid].leg_slots[start_i..ru],
                    );
                    p_idx[aid] = start_i + reached;
                }

                let mut best_ti: Option<usize> = None;
                let mut best_mc = p_cell[aid];

                if seg_len > 0 && p_idx[aid] > start_i {
                    let mut best_meet_t = INF_DIST;
                    let mc = p_cell[aid];
                    for ti in 0..tankers.len() {
                        let (dt, _) = sssp.dist(2, tk_cell[ti], mc);
                        if dt >= INF_DIST {
                            continue;
                        }
                        let t_meet = 1.max((tk_t[ti] + dt).max(p_t[aid]));
                        if t_meet <= day_steps && t_meet < best_meet_t {
                            best_meet_t = t_meet;
                            best_ti = Some(ti);
                            best_mc = mc;
                        }
                    }
                } else {
                    // Refuel at pos 0: evaluate start cells + spot cells for fastest rendezvous
                    let mut cands = Vec::with_capacity(ns + 4);
                    cands.push(p_cell[aid]);
                    for &tid in &tankers {
                        cands.push(agent_cells[tid]);
                    }
                    for s in 0..ns {
                        cands.push(cfg.spot_cell[s]);
                    }
                    let mut best_score = INF_DIST;
                    for ti in 0..tankers.len() {
                        for &mc in &cands {
                            let (dp, fp) = sssp.dist(1, p_cell[aid], mc);
                            let (dt, _) = sssp.dist(2, tk_cell[ti], mc);
                            if dp >= INF_DIST || dt >= INF_DIST || fp > p_f[aid] {
                                continue;
                            }
                            let t_meet = 1.max((p_t[aid] + dp).max(tk_t[ti] + dt));
                            if t_meet > day_steps || t_meet * 4 >= best_score {
                                continue;
                            }
                            let next_d = if p_idx[aid] < tours[aid].len() {
                                sssp.dist(0, mc, cfg.spot_cell[tours[aid][p_idx[aid]]]).0.min(500)
                            } else {
                                0
                            };
                            let sc = t_meet * 4 + next_d;
                            if sc < best_score {
                                best_score = sc;
                                best_mc = mc;
                                best_ti = Some(ti);
                            }
                        }
                    }
                }

                if let Some(ti) = best_ti {
                    let tid = tankers[ti];
                    if best_mc != p_cell[aid] {
                        if let Some((dirs, ds, df)) = sssp.path_dirs(1, p_cell[aid], best_mc) {
                            if p_t[aid] + ds <= day_steps && df <= p_f[aid] {
                                for d in dirs {
                                    acts[aid].push((0, d));
                                }
                                p_t[aid] += ds;
                                p_f[aid] -= df;
                                p_cell[aid] = best_mc;
                            }
                        }
                    }
                    if best_mc != tk_cell[ti] {
                        if let Some((dirs, dt, _)) = sssp.path_dirs(2, tk_cell[ti], best_mc) {
                            if tk_t[ti] + dt <= day_steps {
                                for d in dirs {
                                    acts[tid].push((0, d));
                                }
                                tk_t[ti] += dt;
                                tk_cell[ti] = best_mc;
                            }
                        }
                    }
                    if p_cell[aid] == best_mc
                        && tk_cell[ti] == best_mc
                        && sync_refuel(&mut acts, aid, tid, &mut p_t[aid], &mut tk_t[ti])
                    {
                        p_f[aid] = cfg.fuel_limit;
                        if wave == 0 {
                            wave0_ok[aid] = true;
                        }
                    }
                }
            }
        }
    }

    // Emit remaining suffix for each patrol
    for &aid in &patrols {
        let start_i = p_idx[aid];
        if start_i < tours[aid].len() {
            let slots_tail = if start_i < cur_evals[aid].leg_slots.len() {
                &cur_evals[aid].leg_slots[start_i..]
            } else {
                &[]
            };
            let reached = emit_patrol_segment(
                &mut sssp,
                &mut p_cell[aid],
                &mut p_t[aid],
                &mut p_f[aid],
                &mut acts[aid],
                &tours[aid][start_i..],
                slots_tail,
            );
            p_idx[aid] = start_i + reached;
        }
    }

    // Non-final day: unique-chain spot parking + tanker EOD sweep + off-road escape
    if !is_last_day {
        let mut chain_park_cnt = [0i32; MAX_CHAINS];
        for &aid in &patrols {
            let sp = cfg.cell_spot[p_cell[aid] as usize];
            if sp >= 0 {
                let ch = cfg.spot_chain[sp as usize] as usize;
                if ch < MAX_CHAINS {
                    chain_park_cnt[ch] += 1;
                }
            }
        }
        for &aid in &patrols {
            let cur = p_cell[aid];
            let rem = day_steps - p_t[aid];
            if rem < 2 || p_f[aid] < 2 {
                continue;
            }
            let cur_sp = cfg.cell_spot[cur as usize];
            let is_unique = cur_sp >= 0
                && (cfg.spot_chain[cur_sp as usize] as usize) < MAX_CHAINS
                && chain_park_cnt[cfg.spot_chain[cur_sp as usize] as usize] == 1;
            if !is_unique {
                let park_slot = if style == TacticalStyle::Blitz { 0 } else { 1 };
                let mut best_s: Option<(usize, i32, i32)> = None;
                let mut best_v = 0i64;
                for s in 0..ns {
                    let ch = cfg.spot_chain[s];
                    let chu = ch as usize;
                    if chu >= MAX_CHAINS || chain_park_cnt[chu] > 0 {
                        continue;
                    }
                    let dst = cfg.spot_cell[s];
                    let (ds, df) = sssp.dist(park_slot, cur, dst);
                    if ds < INF_DIST && ds <= rem && (p_f[aid] - df) >= danger_line.max(2) {
                        let mut val = 145_000i64 - (df as i64) * 3_500 - (ds as i64) * 40;
                        if !match_collected_chains.get(ch) && !cov_chains.get(ch) {
                            val += 220_000;
                        }
                        if val > best_v {
                            best_v = val;
                            best_s = Some((s, ds, df));
                        }
                    }
                }
                if let Some((bs, ds, df)) = best_s {
                    if let Some((dirs, _, _)) = sssp.path_dirs(park_slot, cur, cfg.spot_cell[bs]) {
                        if cur_sp >= 0 {
                            let och = cfg.spot_chain[cur_sp as usize] as usize;
                            if och < MAX_CHAINS {
                                chain_park_cnt[och] -= 1;
                            }
                        }
                        for d in dirs {
                            acts[aid].push((0, d));
                        }
                        p_t[aid] += ds;
                        p_f[aid] -= df;
                        p_cell[aid] = cfg.spot_cell[bs];
                        chain_park_cnt[cfg.spot_chain[bs] as usize] += 1;
                    }
                }
            }
            // Step off road if ending on a road cell without spot
            let cur2 = p_cell[aid] as usize;
            let sc2 = sssp.grid.step_cost[cur2] as i32;
            let fc2 = sssp.grid.fuel_cost[cur2] as i32;
            if cfg.cell_spot[cur2] < 0
                && sssp.grid.is_road[cur2] != 0
                && p_t[aid] + sc2 <= day_steps
                && p_f[aid] >= fc2 + 1
            {
                for d in 0..6 {
                    let nb = sssp.grid.neigh[cur2][d];
                    if nb >= 0 && sssp.grid.is_road[nb as usize] == 0 {
                        acts[aid].push((0, d as i32));
                        p_t[aid] += sc2;
                        p_f[aid] -= fc2;
                        p_cell[aid] = nb;
                        break;
                    }
                }
            }
        }

        // Exact DFS EOD sweep for tankers
        let mut eod_refueled = [false; MAX_AGENTS];
        for (ti, &tid) in tankers.iter().enumerate() {
            let mut tc = tk_cell[ti];
            let mut tt = tk_t[ti];
            if tt >= day_steps {
                continue;
            }
            let avail: Vec<usize> = patrols
                .iter()
                .copied()
                .filter(|&aid| !eod_refueled[aid] && (cfg.fuel_limit - p_f[aid]) > 2)
                .collect();
            let mut best_val = 0i64;
            let mut best_seq = [0usize; MAX_AGENTS];
            let mut best_len = 0usize;
            if !avail.is_empty() && avail.len() <= 8 {
                let empty_seq = [0usize; MAX_AGENTS];
                dfs_seed_eod_sweep(
                    &mut sssp,
                    cfg.fuel_limit,
                    day_steps,
                    danger_line,
                    tc,
                    tt,
                    &avail,
                    &p_cell,
                    &p_t,
                    &p_f,
                    0u8,
                    0i64,
                    &empty_seq,
                    0,
                    &mut best_val,
                    &mut best_seq,
                    &mut best_len,
                );
            }
            for &aid in &best_seq[..best_len] {
                if eod_refueled[aid] {
                    continue;
                }
                let end_c = p_cell[aid];
                let stop_t = p_t[aid];
                if let Some((dirs, dt, _)) = sssp.path_dirs(2, tc, end_c) {
                    if tt + dt <= day_steps {
                        for d in dirs {
                            acts[tid].push((0, d));
                        }
                        tt += dt;
                        tc = end_c;
                        let t_meet = 1.max(tt.max(stop_t));
                        if t_meet <= day_steps {
                            if tt < t_meet {
                                acts[tid].push((1, t_meet - tt));
                                tt = t_meet;
                            }
                            for &aj in &avail {
                                if !eod_refueled[aj] && p_cell[aj] == end_c && p_t[aj] <= t_meet {
                                    eod_refueled[aj] = true;
                                    p_f[aj] = cfg.fuel_limit;
                                }
                            }
                        }
                    }
                }
            }
            // Escape road at EOD for tanker
            let tcu = tc as usize;
            let sc_tk = sssp.grid.step_cost[tcu] as i32;
            if sssp.grid.is_road[tcu] != 0 && tt + sc_tk <= day_steps {
                for d in 0..6 {
                    let nb = sssp.grid.neigh[tcu][d];
                    if nb >= 0 && sssp.grid.is_road[nb as usize] == 0 {
                        acts[tid].push((0, d as i32));
                        tt += sc_tk;
                        break;
                    }
                }
            }
            tk_t[ti] = tt;
        }
    }

    // Pack into FlatPlan with trailing WAIT padding
    let mut plan = FlatPlan::default();
    let mut cursor = 0usize;
    for a in 0..na {
        plan.offsets[a] = cursor as i32;
        let used_t = if agent_types[a] == 0 {
            p_t[a]
        } else {
            let ti = tankers.iter().position(|&x| x == a).unwrap_or(0);
            tk_t[ti]
        };
        for &(k, v) in &acts[a] {
            if cursor >= plan.kinds.len() {
                plan.kinds.push(0);
                plan.vals.push(0);
            }
            plan.kinds[cursor] = k;
            plan.vals[cursor] = v;
            cursor += 1;
        }
        let rem = day_steps - used_t;
        if rem > 0 {
            if cursor >= plan.kinds.len() {
                plan.kinds.push(0);
                plan.vals.push(0);
            }
            plan.kinds[cursor] = 1;
            plan.vals[cursor] = rem;
            cursor += 1;
        }
    }
    plan.offsets[na] = cursor as i32;
    plan.total_len = cursor;

    let trace = simulate_day_trace(
        &sssp.grid,
        day_steps,
        cfg.fuel_limit,
        ns,
        na,
        &cfg.cell_spot,
        &cfg.spot_chain,
        &spot_stocks[..ns],
        &agent_types[..na],
        &agent_cells[..na],
        &agent_fuels[..na],
        None,
        &plan,
        true,
    );

    if !trace.valid {
        return SeedDayOut {
            plan: make_emergency_wait_plan(na, day_steps),
            spot_tours: vec![Vec::new(); na],
        };
    }

    // Extract dense spot_tours in chronological visit order from trace
    let mut spot_tours = vec![Vec::new(); na];
    for &aid in &patrols {
        let mut seen = BitMask256::default();
        let mut seq = Vec::with_capacity(tours[aid].len() + 2);
        for frame in trace.trace_cells.iter().skip(1) {
            let c = frame[aid] as usize;
            if c < cfg.cell_spot.len() {
                let sp = cfg.cell_spot[c];
                if sp >= 0 && (sp as usize) < ns && spot_stocks[sp as usize] > 0 && !seen.get(sp) {
                    seen.set(sp);
                    seq.push(sp);
                }
            }
        }
        spot_tours[aid] = seq;
    }

    SeedDayOut { plan, spot_tours }
}

#[cfg(test)]
mod tests;
