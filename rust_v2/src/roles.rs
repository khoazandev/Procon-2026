use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrd};
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{compute_sssp_mode, BitMask256, GridInfo, INF_DIST, MAX_AGENTS, MAX_CELLS};
use crate::polish::{
    canonical_plan_score, scavenge_patrol_tails, score_config_plan, stage2_free_fuel_boost,
    upgrade_tanker_sweep_and_chase,
};
use crate::seeder::{seed_day_fast, TacticalStyle};
use crate::sim::{simulate_day_trace, TrafficTracker};
use crate::solver::{
    pack_warm_tours, solve_day_core_det, solve_day_core_det_islands, ApspCache, SolverProblem,
};
use crate::wire::{make_emergency_wait_plan, MatchConfig};

/// Expected match-wide tanker step cost in half-steps:
/// PLAIN = 4 (2.0s), MOUNTAIN = 6 (3.0s), ROAD = 3 (1.5s blending SMOOTH=1s & CONGESTED=2s).
fn compute_blended_half_steps(grid: &GridInfo, terrain: &[i32], src: usize, out: &mut [i32]) {
    let n = grid.n.min(out.len());
    out[..n].fill(INF_DIST);
    if src >= n || grid.is_pond[src] != 0 {
        return;
    }
    let mut heap = BinaryHeap::with_capacity(n * 2);
    out[src] = 0;
    heap.push(Reverse((0i32, src)));
    while let Some(Reverse((d, u))) = heap.pop() {
        if d > out[u] {
            continue;
        }
        let w = match terrain[u] {
            3 => 3,
            1 => 6,
            0 => 4,
            _ => continue,
        };
        let nd = d + w;
        for &nb in &grid.neigh[u] {
            if nb >= 0 {
                let v = nb as usize;
                if v < n && nd < out[v] {
                    out[v] = nd;
                    heap.push(Reverse((nd, v)));
                }
            }
        }
    }
}

fn compute_k_median_tanker_sets(
    cfg: &MatchConfig,
    max_r: usize,
) -> (Vec<(usize, Vec<usize>)>, Vec<(usize, Vec<usize>)>) {
    let na = cfg.num_agents.min(MAX_AGENTS);
    let n = cfg.num_cells;
    let smooth_rs = vec![0i32; n];
    let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &smooth_rs));
    let zero_pen: Box<[u64; MAX_CELLS]> = vec![0u64; MAX_CELLS]
        .into_boxed_slice()
        .try_into()
        .unwrap();

    let cx2 = cfg.width.max(1) as i64;
    let cy2 = cfg.height.max(1) as i64;
    let w_i64 = cfg.width.max(1) as i64;
    let mut center_sq = [0i64; MAX_AGENTS];
    for a in 0..na {
        let c = cfg.agent_starts[a].max(0) as i64;
        let x2 = (c % w_i64) * 2;
        let y2 = (c / w_i64) * 2;
        let dx = x2 - cx2;
        let dy = y2 - cy2;
        center_sq[a] = dx * dx + dy * dy;
    }

    let mut blended_spot_steps: Vec<Vec<i32>> = Vec::with_capacity(na);
    let mut smooth_spot_steps: Vec<Vec<i32>> = Vec::with_capacity(na);
    let mut patrol_spot_steps: Vec<Vec<i32>> = Vec::with_capacity(na);
    let mut patrol_spot_fuels: Vec<Vec<i32>> = Vec::with_capacity(na);
    let mut tk_ag_steps = [[INF_DIST; MAX_AGENTS]; MAX_AGENTS];
    let mut out_half = vec![INF_DIST; n];
    let mut out_steps = vec![INF_DIST; n];
    let mut out_fuel = vec![INF_DIST; n];
    let mut out_dir = vec![-1i8; n];

    for a in 0..na {
        let src = cfg.agent_starts[a].max(0) as usize;
        if src < n {
            compute_blended_half_steps(&grid, &cfg.terrain, src, &mut out_half);
            compute_sssp_mode(
                &grid,
                src,
                2,
                &zero_pen,
                &zero_pen,
                &mut out_steps,
                &mut out_fuel,
                &mut out_dir,
            );
            for b in 0..na {
                let b_c = cfg.agent_starts[b].max(0) as usize;
                tk_ag_steps[a][b] = if b_c < n { out_steps[b_c] } else { INF_DIST };
            }
            let mut bd = Vec::with_capacity(cfg.num_spots);
            let mut sd = Vec::with_capacity(cfg.num_spots);
            for s in 0..cfg.num_spots {
                let sc = cfg.spot_cell[s].max(0) as usize;
                bd.push(if sc < n { out_half[sc] } else { INF_DIST });
                sd.push(if sc < n { out_steps[sc] } else { INF_DIST });
            }
            blended_spot_steps.push(bd);
            smooth_spot_steps.push(sd);

            compute_sssp_mode(
                &grid,
                src,
                0,
                &zero_pen,
                &zero_pen,
                &mut out_steps,
                &mut out_fuel,
                &mut out_dir,
            );
            let mut ps = Vec::with_capacity(cfg.num_spots);
            let mut pf = Vec::with_capacity(cfg.num_spots);
            for s in 0..cfg.num_spots {
                let sc = cfg.spot_cell[s].max(0) as usize;
                ps.push(if sc < n { out_steps[sc] } else { INF_DIST });
                pf.push(if sc < n { out_fuel[sc] } else { INF_DIST });
            }
            patrol_spot_steps.push(ps);
            patrol_spot_fuels.push(pf);
        } else {
            blended_spot_steps.push(vec![INF_DIST; cfg.num_spots]);
            smooth_spot_steps.push(vec![INF_DIST; cfg.num_spots]);
            patrol_spot_steps.push(vec![INF_DIST; cfg.num_spots]);
            patrol_spot_fuels.push(vec![INF_DIST; cfg.num_spots]);
        }
    }

    let day0_steps = cfg.day_steps.first().copied().unwrap_or(60);
    let mut results: Vec<(usize, Vec<usize>)> = Vec::with_capacity(max_r + 1);
    let mut extra_cands: Vec<(usize, Vec<usize>)> = Vec::new();
    results.push((0, Vec::new()));

    let capped_r = max_r.min(na.saturating_sub(1));
    for r in 1..=capped_r {
        let mut best_comb: Option<Vec<usize>> = None;
        let mut best_key = (i64::MAX, i64::MAX);
        let mut scored_r: Vec<((i64, i64), i32, i64, Vec<usize>)> = Vec::new();

        // Enumerate all r-combinations of 0..na via bitmask (na <= MAX_AGENTS == 8)
        let total_masks = 1u32 << na;
        for mask in 1..total_masks {
            if mask.count_ones() as usize != r {
                continue;
            }
            let mut comb = Vec::with_capacity(r);
            let mut spawn_pen = 0i64;
            let mut c_tie = 0i64;
            for a in 0..na {
                if (mask & (1u32 << a)) != 0 {
                    comb.push(a);
                    c_tie += center_sq[a];
                    let cu = cfg.agent_starts[a].max(0) as usize;
                    if cu < n {
                        spawn_pen += grid.step_cost[cu] as i64;
                    }
                }
            }

            let mut cost = spawn_pen;
            for s in 0..cfg.num_spots {
                let mut min_d = INF_DIST;
                for &a in &comb {
                    let d = blended_spot_steps[a][s];
                    if d < min_d {
                        min_d = d;
                    }
                }
                let eff_d = if min_d >= INF_DIST {
                    1_000_000i64
                } else {
                    (min_d as i64) * 5
                };
                cost += eff_d;
            }

            // Also measure remaining patrols' Day-1 chain reachability & worst-chain distance
            let mut reach_mask = BitMask256::default();
            let mut patrol_chain_sum = 0i64;
            for ch in 0..cfg.num_chains {
                let mut best_pd = INF_DIST;
                for s in 0..cfg.num_spots {
                    if cfg.spot_chain[s] != ch as i32 || cfg.spot_stock[s] <= 0 {
                        continue;
                    }
                    for a in 0..na {
                        if (mask & (1u32 << a)) == 0 {
                            let ds_p = patrol_spot_steps[a][s];
                            let df_p = patrol_spot_fuels[a][s];
                            if ds_p <= day0_steps && df_p <= cfg.fuel_limit && ds_p < best_pd {
                                best_pd = ds_p;
                            }
                        }
                    }
                }
                if best_pd < INF_DIST {
                    reach_mask.set(ch as i32);
                    patrol_chain_sum += best_pd as i64;
                } else {
                    patrol_chain_sum += 500;
                }
            }

            let key = (cost, c_tie);
            if key < best_key {
                best_key = key;
                best_comb = Some(comb.clone());
            }
            scored_r.push((key, reach_mask.popcount(), patrol_chain_sum, comb));
        }

        if let Some(ref bc) = best_comb {
            results.push((r, bc.clone()));
        }

        if r == 1 {
            // Smooth-road 1-median
            let mut best_a: Option<usize> = None;
            let mut s_key = (i64::MAX, i64::MAX);
            for a in 0..na {
                let cu = cfg.agent_starts[a].max(0) as usize;
                let mut cost = if cu < n { grid.step_cost[cu] as i64 } else { 0 };
                for s in 0..cfg.num_spots {
                    let d = smooth_spot_steps[a][s];
                    cost += if d >= INF_DIST { 1_000_000i64 } else { (d as i64) * 10 };
                }
                let key = (cost, center_sq[a]);
                if key < s_key {
                    s_key = key;
                    best_a = Some(a);
                }
            }
            if let Some(sa) = best_a {
                let cand1 = vec![sa];
                if best_comb.as_ref() != Some(&cand1) {
                    extra_cands.push((1, cand1));
                }
            }
            // Add top patrol-coverage-preserving single-tanker placements ONLY if reasonably central
            // and able to reach every patrol within a bottleneck day on 32x32 maps!
            let min_ds = cfg.day_steps.iter().copied().min().unwrap_or(60);
            let max_tk_reach = (min_ds * 86) / 100;
            let max_allowed_tk_cost = if n < 700 {
                best_key.0.saturating_mul(160) / 100
            } else {
                best_key.0.saturating_mul(124) / 100
            };
            let max_r1_cands = if na <= 7 { 4usize } else { 3usize };
            scored_r.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.0.cmp(&b.0))
            });
            let mut added_r1 = 0usize;
            for (k_tk, _, _, comb) in scored_r {
                let tk0 = comb[0];
                let max_d_to_p = (0..na)
                    .filter(|&b| b != tk0)
                    .map(|b| tk_ag_steps[tk0][b])
                    .max()
                    .unwrap_or(0);
                let reach_ok = n < 700 || max_d_to_p <= max_tk_reach;
                if reach_ok
                    && k_tk.0 <= max_allowed_tk_cost
                    && best_comb.as_ref() != Some(&comb)
                    && !extra_cands.iter().any(|(kr, c)| *kr == 1 && c == &comb)
                {
                    extra_cands.push((1, comb));
                    added_r1 += 1;
                    if added_r1 >= max_r1_cands {
                        break;
                    }
                }
            }
        } else if r == 2 && na >= 6 {
            // Include top hemisphere-balanced 2-tanker placements (<= 112% of 2-median)
            let max_allowed_tk2 = best_key.0.saturating_mul(112) / 100;
            let max_r2_cands = if na >= 7 { 4usize } else { 3usize };
            scored_r.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.0.cmp(&b.0))
            });
            let mut added_r2 = 0usize;
            for (k_tk, _, _, comb) in scored_r {
                if k_tk.0 <= max_allowed_tk2
                    && best_comb.as_ref() != Some(&comb)
                    && !extra_cands.iter().any(|(kr, c)| *kr == 2 && c == &comb)
                {
                    extra_cands.push((2, comb));
                    added_r2 += 1;
                    if added_r2 >= max_r2_cands {
                        break;
                    }
                }
            }
        }
    }

    (results, extra_cands)
}

type RoleRankKey = (i32, i32, i32, i32, i32);

fn role_rank_key(unique: i32, daily: i32, udons: i32, tankers: usize, idx: usize) -> RoleRankKey {
    (unique, daily, udons, -(tankers as i32), -(idx as i32))
}

fn roles_vec_from_tankers(na: usize, tankers: &[usize]) -> Vec<i32> {
    let mut roles = vec![0i32; na];
    for &t in tankers {
        if t < na {
            roles[t] = 1;
        }
    }
    roles
}

fn emergency_center_roles(cfg: &MatchConfig, target_r: usize) -> Vec<i32> {
    let na = cfg.num_agents;
    let mut roles = vec![0i32; na];
    let r_pick = target_r.min(na.saturating_sub(1));
    if r_pick == 0 {
        return roles;
    }
    let w = cfg.width.max(1) as i64;
    let cx = (cfg.width / 2) as i64;
    let cy = (cfg.height / 2) as i64;
    let mut order: Vec<(bool, i64, usize)> = (0..na)
        .map(|a| {
            let c = cfg.agent_starts.get(a).copied().unwrap_or(0).max(0);
            let cu = c as usize;
            let is_pond = cfg.terrain.get(cu).copied().unwrap_or(2) == 2;
            let x = (c as i64) % w;
            let y = (c as i64) / w;
            let dx = x - cx;
            let dy = y - cy;
            (is_pond, dx * dx + dy * dy, a)
        })
        .collect();
    order.sort_unstable();
    for &(_, _, a) in order.iter().take(r_pick) {
        roles[a] = 1;
    }
    roles
}

pub fn allocate_fleet_roles(cfg: &MatchConfig, rollout_budget_ms: f64) -> Vec<i32> {
    let t_start = Instant::now();
    let clamped_ms = rollout_budget_ms.max(0.0);
    let deadline = t_start + Duration::from_secs_f64(clamped_ms / 1000.0);
    let max_threads = if cfg!(test) {
        1
    } else {
        thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8)
    };
    allocate_fleet_roles_bounded(
        cfg,
        deadline,
        clamped_ms,
        max_threads,
        cfg.players >= 6 && rollout_budget_ms >= 40.0,
        rollout_budget_ms < 40.0,
        rollout_budget_ms > 0.0,
    )
}

pub fn allocate_fleet_roles_crowd(
    cfg: &MatchConfig,
    rollout_budget_ms: f64,
    enable_mc_crowd: bool,
) -> Vec<i32> {
    let t_start = Instant::now();
    let clamped_ms = rollout_budget_ms.max(0.0);
    let deadline = t_start + Duration::from_secs_f64(clamped_ms / 1000.0);
    let max_threads = if cfg!(test) {
        1
    } else {
        thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8)
    };
    allocate_fleet_roles_bounded(
        cfg,
        deadline,
        clamped_ms,
        max_threads,
        enable_mc_crowd,
        rollout_budget_ms < 40.0,
        rollout_budget_ms > 0.0,
    )
}

pub fn allocate_fleet_roles_online(
    cfg: &MatchConfig,
    deadline: Instant,
    max_threads: usize,
    fast_only: bool,
) -> Vec<i32> {
    let t_start = Instant::now();
    let total_budget_ms = deadline.saturating_duration_since(t_start).as_secs_f64() * 1000.0;
    allocate_fleet_roles_bounded(
        cfg,
        deadline,
        total_budget_ms,
        max_threads,
        cfg.players >= 6 && !fast_only,
        fast_only || total_budget_ms < 40.0,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn allocate_fleet_roles_bounded(
    cfg: &MatchConfig,
    deadline: Instant,
    total_budget_ms: f64,
    max_threads: usize,
    enable_mc_crowd: bool,
    fast_only: bool,
    enforce_pre_heuristic_deadline: bool,
) -> Vec<i32> {
    let na = cfg.num_agents;
    if na <= 1 || cfg.day_steps.is_empty() {
        return vec![0; na];
    }
    let total_steps: i64 = cfg.day_steps.iter().map(|&x| x as i64).sum();
    let fl = cfg.fuel_limit as i64;
    if fl >= 2 * total_steps {
        return vec![0; na];
    }

    let max_ds = cfg.day_steps.iter().copied().max().unwrap_or(0);
    let max_r = if na == 2 {
        1
    } else {
        let cap = if na >= 7 && cfg.fuel_limit <= max_ds + 4 {
            3
        } else {
            2
        };
        cap.min(na / 2)
    };

    let allowed_r: Vec<usize> = if na >= 5 && total_steps * 5 > 9 * fl {
        vec![1, 2]
    } else if na >= 3 && total_steps > 2 * fl {
        vec![1]
    } else {
        (0..=max_r).collect()
    };
    let default_target_r = if allowed_r.len() == 1 {
        allowed_r[0]
    } else {
        (if na <= 6 { 1 } else { 2 }).min(max_r)
    };

    if enforce_pre_heuristic_deadline && Instant::now() >= deadline {
        return emergency_center_roles(cfg, default_target_r);
    }

    let need_max_r = allowed_r
        .iter()
        .copied()
        .max()
        .unwrap_or(max_r)
        .max(max_r);
    let (cand_sets, extra_cands) = compute_k_median_tanker_sets(cfg, need_max_r);

    let mut eval_cands: Vec<(usize, Vec<usize>)> = Vec::new();
    for &r in &allowed_r {
        if let Some((_, tks)) = cand_sets.iter().find(|(kr, _)| *kr == r) {
            eval_cands.push((r, tks.clone()));
        }
        if total_budget_ms >= 150.0 {
            for (kr, ec) in &extra_cands {
                if *kr == r && !eval_cands.iter().any(|(er, x)| *er == r && x == ec) {
                    eval_cands.push((r, ec.clone()));
                }
            }
        }
    }
    if eval_cands.is_empty() {
        eval_cands = cand_sets.clone();
    }
    if eval_cands.is_empty() {
        return emergency_center_roles(cfg, default_target_r);
    }

    let target_r = if eval_cands.len() == 1 {
        eval_cands[0].0
    } else {
        default_target_r
    };
    let (heur_r, heur_tks) = cand_sets
        .iter()
        .find(|(kr, _)| *kr == target_r)
        .cloned()
        .unwrap_or_else(|| eval_cands[0].clone());
    let heuristic_roles = roles_vec_from_tankers(na, &heur_tks);

    if enable_mc_crowd
        && cfg.players >= 6
        && !fast_only
        && fl * 2 >= total_steps
        && !eval_cands.iter().any(|(kr, _)| *kr == 0)
    {
        eval_cands.push((0, Vec::new()));
    }

    if fast_only || eval_cands.len() < 2 {
        return heuristic_roles;
    }

    if let Some(pos) = eval_cands
        .iter()
        .position(|(kr, tks)| *kr == heur_r && tks == &heur_tks)
    {
        if pos > 0 {
            let item = eval_cands.remove(pos);
            eval_cands.insert(0, item);
        }
    } else {
        eval_cands.insert(0, (heur_r, heur_tks));
    }

    let hard_stop = deadline
        .checked_sub(Duration::from_millis(5))
        .unwrap_or(deadline);
    if Instant::now() >= hard_stop {
        return heuristic_roles;
    }

    let eff_threads = max_threads.max(1);
    let day0_steps = cfg.day_steps[0].max(1);
    let mc_opt = if enable_mc_crowd
        && cfg.players >= 6
        && hard_stop.saturating_duration_since(Instant::now()) >= Duration::from_millis(90)
    {
        let smooth_rs = vec![0i32; cfg.num_cells];
        let smooth_grid = Box::new(GridInfo::new(
            cfg.width,
            cfg.height,
            &cfg.terrain,
            &smooth_rs,
        ));
        let m_rivals = (cfg.players.max(1).saturating_sub(1)) as f32;
        Some(crate::gpu_mc::run_crowd_monte_carlo(
            cfg,
            &smooth_grid,
            &[],
            m_rivals,
            day0_steps,
            2026,
            true,
            4.0,
        ))
    } else {
        None
    };
    let blend_large_crowd = mc_opt.is_some() && cfg.players >= 6;
    let mc_ref = mc_opt.as_ref();

    let n_days = cfg.day_steps.len();
    let eff_players = cfg.players.max(1);
    let (rollout_div, stays_scale) = if eff_players > 1 && !blend_large_crowd {
        (1, eff_players)
    } else {
        (eff_players, 1)
    };

    let num_cands = eval_cands.len();
    let mut stage1_results: Vec<Option<(RoleRankKey, Vec<i32>)>> = vec![None; num_cands];
    let s1_guard = if cfg.num_cells > 450 {
        Duration::from_millis(4)
    } else {
        Duration::ZERO
    };
    let s1_stop = hard_stop.checked_sub(s1_guard).unwrap_or(hard_stop);

    let eval_stage1_cand = |idx_c: usize| -> Option<(RoleRankKey, Vec<i32>)> {
        if Instant::now() >= s1_stop {
            return None;
        }
        let (r_cnt, ref tk_list) = eval_cands[idx_c];
        let roles = roles_vec_from_tankers(na, tk_list);
        let mut agent_cells = cfg.agent_starts.clone();
        let mut agent_fuels = vec![cfg.fuel_limit; na];
        let mut match_chains = BitMask256::default();
        let mut daily_chains_sum = 0i32;
        let mut total_udons = 0i32;
        let mut tracker = TrafficTracker::new(cfg.busy, cfg.jammed);
        let mut prev_stays_raw: Option<Vec<i32>> = None;

        for d in 1..=n_days {
            if Instant::now() >= s1_stop {
                return None;
            }
            let ds = cfg.day_steps[d - 1];
            let road_state =
                tracker.compute_road_state(d, cfg.num_cells, &cfg.is_road, rollout_div);
            let grid = Box::new(GridInfo::new(
                cfg.width,
                cfg.height,
                &cfg.terrain,
                &road_state,
            ));

            let seed_out = seed_day_fast(
                cfg,
                &road_state,
                &cfg.spot_stock,
                &match_chains,
                &roles,
                &agent_cells,
                &agent_fuels,
                d as i32,
                TacticalStyle::Blitz,
            );
            if Instant::now() >= s1_stop {
                return None;
            }
            let mut best_tr = simulate_day_trace(
                &grid,
                ds,
                cfg.fuel_limit,
                cfg.num_spots,
                na,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                &roles,
                &agent_cells,
                &agent_fuels,
                None,
                &seed_out.plan,
                true,
            );
            let best_sc = if best_tr.valid {
                score_config_plan(
                    cfg,
                    prev_stays_raw.as_deref(),
                    &match_chains,
                    &roles,
                    d as i32,
                    &best_tr,
                )
            } else {
                i64::MIN / 2
            };

            if Instant::now() >= s1_stop {
                return None;
            }
            let seed_bal = seed_day_fast(
                cfg,
                &road_state,
                &cfg.spot_stock,
                &match_chains,
                &roles,
                &agent_cells,
                &agent_fuels,
                d as i32,
                TacticalStyle::Balanced,
            );
            if Instant::now() >= s1_stop {
                return None;
            }
            let tr_bal = simulate_day_trace(
                &grid,
                ds,
                cfg.fuel_limit,
                cfg.num_spots,
                na,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                &roles,
                &agent_cells,
                &agent_fuels,
                None,
                &seed_bal.plan,
                true,
            );
            if tr_bal.valid {
                let sc_bal = score_config_plan(
                    cfg,
                    prev_stays_raw.as_deref(),
                    &match_chains,
                    &roles,
                    d as i32,
                    &tr_bal,
                );
                if !best_tr.valid || sc_bal > best_sc {
                    best_tr = tr_bal;
                }
            }

            if !best_tr.valid {
                let wait_p = make_emergency_wait_plan(na, ds);
                best_tr = simulate_day_trace(
                    &grid,
                    ds,
                    cfg.fuel_limit,
                    cfg.num_spots,
                    na,
                    &cfg.cell_spot,
                    &cfg.spot_chain,
                    &cfg.spot_stock,
                    &roles,
                    &agent_cells,
                    &agent_fuels,
                    None,
                    &wait_p,
                    true,
                );
            }

            let mut cur_stays = vec![0i32; cfg.num_cells];
            if blend_large_crowd {
                let mc = mc_ref.unwrap();
                let ds_scale = (ds.max(0) as f32) / (day0_steps as f32);
                for c in 0..cfg.num_cells.min(best_tr.stays.len()) {
                    if cfg.is_road[c] != 0 {
                        let jam_damp = if road_state[c] == 2 { 0.65f32 } else { 1.0f32 };
                        let rival_s =
                            (mc.p50_stays[c].max(0.0) * ds_scale * jam_damp).round() as i32;
                        cur_stays[c] = best_tr.stays[c].saturating_add(rival_s);
                    }
                }
                tracker.record_stays(d, &cur_stays, &cfg.is_road);
            } else {
                tracker.record_stays(d, &best_tr.stays, &cfg.is_road);
                for c in 0..cfg.num_cells.min(best_tr.stays.len()) {
                    if cfg.is_road[c] != 0 && best_tr.stays[c] > 0 {
                        cur_stays[c] = best_tr.stays[c].saturating_mul(stays_scale);
                    }
                }
            }
            prev_stays_raw = Some(cur_stays);

            agent_cells.copy_from_slice(&best_tr.end_cells[..na]);
            agent_fuels.copy_from_slice(&best_tr.end_fuels[..na]);
            match_chains.bitor_assign(&best_tr.daily_chain_mask);
            daily_chains_sum += best_tr.daily_chains;
            total_udons += best_tr.udons;
        }

        if Instant::now() >= hard_stop {
            return None;
        }
        let uniq_c = match_chains.popcount();
        let key = role_rank_key(uniq_c, daily_chains_sum, total_udons, r_cnt, idx_c);
        Some((key, roles))
    };

    if eff_threads == 1 {
        for (idx_c, slot) in stage1_results.iter_mut().enumerate() {
            if Instant::now() >= hard_stop {
                break;
            }
            *slot = eval_stage1_cand(idx_c);
        }
    } else {
        let next_idx = AtomicUsize::new(0);
        let worker_cnt = eff_threads.min(num_cands);
        let partial: Vec<std::sync::Mutex<Option<(RoleRankKey, Vec<i32>)>>> =
            (0..num_cands).map(|_| std::sync::Mutex::new(None)).collect();
        let partial_ref = &partial;
        let next_ref = &next_idx;
        let eval_ref = &eval_stage1_cand;
        thread::scope(|scope| {
            for _ in 0..worker_cnt {
                scope.spawn(move || loop {
                    if Instant::now() >= hard_stop {
                        break;
                    }
                    let idx_c = next_ref.fetch_add(1, AtomicOrd::Relaxed);
                    if idx_c >= num_cands {
                        break;
                    }
                    let res = eval_ref(idx_c);
                    if let Ok(mut g) = partial_ref[idx_c].lock() {
                        *g = res;
                    }
                });
            }
        });
        for (idx_c, m) in partial.into_iter().enumerate() {
            stage1_results[idx_c] = m.into_inner().unwrap_or(None);
        }
    }

    let mut best_roles = heuristic_roles.clone();
    let mut stage1_ranked: Vec<usize> = Vec::new();
    if stage1_results[0].is_some() {
        let mut completed: Vec<(usize, RoleRankKey)> = stage1_results
            .iter()
            .enumerate()
            .filter_map(|(i, opt)| opt.as_ref().map(|(k, _)| (i, *k)))
            .collect();
        completed.sort_unstable_by(|a, b| b.1.cmp(&a.1));
        if let Some(&(top_idx, _)) = completed.first() {
            if let Some((_, ref r_vec)) = stage1_results[top_idx] {
                best_roles = r_vec.clone();
            }
        }
        stage1_ranked = completed.into_iter().map(|(i, _)| i).collect();
    }

    // Stage 2: Deadline-Bounded Core SA + Tanker Polish Rollout on Top Finalists
    let rem_ms = hard_stop.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
    let min_per_finalist = if cfg.num_cells <= 100 {
        12.0
    } else if cfg.num_cells <= 450 {
        40.0
    } else if eff_threads == 1 {
        420.0
    } else {
        85.0
    };

    if rem_ms >= 2.0 * min_per_finalist {
        let max_fin = ((rem_ms / min_per_finalist).floor() as usize).clamp(2, num_cands.min(4));
        let mut finalists: Vec<usize> = Vec::with_capacity(max_fin);
        finalists.push(0);
        // Always include the top Stage-1 challenger with the heuristic tanker count `heur_r`
        // (e.g. hemisphere-balanced `PTPPPTP` on `final_m1` or alternative 1-tanker on `r1_m5`)
        // before different-`r` candidates can crowd out `finalists`.
        if let Some(&same_r_idx) = stage1_ranked
            .iter()
            .find(|&&idx_c| idx_c != 0 && eval_cands[idx_c].0 == heur_r)
        {
            if finalists.len() < max_fin {
                finalists.push(same_r_idx);
            }
        }
        for &idx_c in &stage1_ranked {
            if finalists.len() >= max_fin {
                break;
            }
            if !finalists.contains(&idx_c) {
                finalists.push(idx_c);
            }
        }
        for idx_c in 0..num_cands {
            if finalists.len() >= max_fin {
                break;
            }
            if !finalists.contains(&idx_c) {
                finalists.push(idx_c);
            }
        }

        let threads_per_cand = if eff_threads == 1 {
            1
        } else {
            (eff_threads / 2).clamp(1, 4)
        };
        let islands_s2: usize = 4;
        let iters_s2: u64 = if cfg!(test) {
            160
        } else if cfg.num_cells <= 450 {
            1_100
        } else if eff_threads == 1 {
            360
        } else {
            850
        };
        let compact_s2_apsp = cfg.num_cells > 450;
        let apsp_cache = ApspCache::new();
        let d1_road = vec![0i32; cfg.num_cells];
        let d1_fuels = vec![cfg.fuel_limit; na];
        let d1_chains = BitMask256::default();
        let mut d1_prob = SolverProblem::from_config(
            cfg,
            &d1_road,
            None,
            &cfg.spot_stock,
            &d1_chains,
            &heuristic_roles,
            &cfg.agent_starts,
            &d1_fuels,
            1,
            0,
        );
        let d1_ready = d1_prob.precompute_apsp_cached_until(
            eff_threads.min(16),
            Some(hard_stop),
            compact_s2_apsp,
            &apsp_cache,
        );
        drop(d1_prob);

        let mut s2_results: Vec<Option<(RoleRankKey, Vec<i32>)>> = vec![None; finalists.len()];
        {
            let eval_stage2_finalist =
                |orig_idx: usize, fin_stop: Instant| -> Option<(RoleRankKey, Vec<i32>)> {
                if Instant::now() >= fin_stop {
                    return None;
                }
                let (r_cnt, ref tk_list) = eval_cands[orig_idx];
                let roles = roles_vec_from_tankers(na, tk_list);
                let mut agent_cells = cfg.agent_starts.clone();
                let mut agent_fuels = vec![cfg.fuel_limit; na];
                let mut match_chains = BitMask256::default();
                let mut daily_chains_sum = 0i32;
                let mut total_udons = 0i32;
                let mut tracker = TrafficTracker::new(cfg.busy, cfg.jammed);
                let mut prev_stays_raw: Option<Vec<i32>> = None;

                for d in 1..=n_days {
                    if Instant::now() >= fin_stop {
                        return None;
                    }
                    let ds = cfg.day_steps[d - 1];
                    let road_state = tracker.compute_road_state(
                        d,
                        cfg.num_cells,
                        &cfg.is_road,
                        rollout_div,
                    );

                    let seed_out = seed_day_fast(
                        cfg,
                        &road_state,
                        &cfg.spot_stock,
                        &match_chains,
                        &roles,
                        &agent_cells,
                        &agent_fuels,
                        d as i32,
                        TacticalStyle::Blitz,
                    );
                    if Instant::now() >= fin_stop {
                        return None;
                    }
                    let seed_bal = seed_day_fast(
                        cfg,
                        &road_state,
                        &cfg.spot_stock,
                        &match_chains,
                        &roles,
                        &agent_cells,
                        &agent_fuels,
                        d as i32,
                        TacticalStyle::Balanced,
                    );
                    if Instant::now() >= fin_stop {
                        return None;
                    }
                    let (warm_offs, warm_spots) = pack_warm_tours(na, &seed_out.spot_tours);
                    let (warm2_offs, warm2_spots) = pack_warm_tours(na, &seed_bal.spot_tours);

                    let mut prob = SolverProblem::from_config(
                        cfg,
                        &road_state,
                        prev_stays_raw.as_deref(),
                        &cfg.spot_stock,
                        &match_chains,
                        &roles,
                        &agent_cells,
                        &agent_fuels,
                        d as i32,
                        0,
                    );
                    if !prob.precompute_apsp_cached_until(
                        threads_per_cand,
                        Some(fin_stop),
                        compact_s2_apsp,
                        &apsp_cache,
                    ) {
                        return None;
                    }
                    let now_d = Instant::now();
                    if now_d >= fin_stop {
                        return None;
                    }
                    let rem_to_fin_ms =
                        fin_stop.saturating_duration_since(now_d).as_secs_f64() * 1000.0;
                    let rem_days = (n_days - d + 1).max(1) as f64;
                    let day_rem_ms = rem_to_fin_ms / rem_days;
                    let cap_ms = Some((day_rem_ms * 0.82).max(2.0).min(rem_to_fin_ms));
                    let day_seed = 313u64 + (r_cnt as u64) * 97 + (d as u64);

                    let raw_plan = solve_day_core_det_islands(
                        &prob,
                        Some((&warm_offs, &warm_spots)),
                        Some((&warm2_offs, &warm2_spots)),
                        iters_s2,
                        cap_ms,
                        day_seed,
                        islands_s2,
                        threads_per_cand,
                    );

                    let mut best_tr = simulate_day_trace(
                        &prob.grid,
                        ds,
                        cfg.fuel_limit,
                        cfg.num_spots,
                        na,
                        &cfg.cell_spot,
                        &cfg.spot_chain,
                        &cfg.spot_stock,
                        &roles,
                        &agent_cells,
                        &agent_fuels,
                        None,
                        &raw_plan,
                        true,
                    );
                    let mut best_plan_day = raw_plan;
                    let mut best_sc = if best_tr.valid {
                        canonical_plan_score(&prob, &best_tr)
                    } else {
                        i64::MIN / 2
                    };

                    for sp in [&seed_out.plan, &seed_bal.plan] {
                        let tr_s = simulate_day_trace(
                            &prob.grid,
                            ds,
                            cfg.fuel_limit,
                            cfg.num_spots,
                            na,
                            &cfg.cell_spot,
                            &cfg.spot_chain,
                            &cfg.spot_stock,
                            &roles,
                            &agent_cells,
                            &agent_fuels,
                            None,
                            sp,
                            true,
                        );
                        if tr_s.valid {
                            let sc = canonical_plan_score(&prob, &tr_s);
                            if !best_tr.valid || sc > best_sc {
                                best_sc = sc;
                                best_tr = tr_s;
                                best_plan_day = sp.clone();
                            }
                        }
                    }

                    if best_tr.valid && prob.num_tankers > 0 && Instant::now() < fin_stop {
                        for sw_p in upgrade_tanker_sweep_and_chase(&prob, &best_plan_day) {
                            if Instant::now() >= fin_stop {
                                break;
                            }
                            let tr_sw = simulate_day_trace(
                                &prob.grid,
                                ds,
                                cfg.fuel_limit,
                                cfg.num_spots,
                                na,
                                &cfg.cell_spot,
                                &cfg.spot_chain,
                                &cfg.spot_stock,
                                &roles,
                                &agent_cells,
                                &agent_fuels,
                                None,
                                &sw_p,
                                true,
                            );
                            if tr_sw.valid {
                                let sc = canonical_plan_score(&prob, &tr_sw);
                                if sc > best_sc {
                                    best_sc = sc;
                                    best_tr = tr_sw;
                                    best_plan_day = sw_p;
                                }
                            }
                        }
                    }
                    if best_tr.valid && Instant::now() < fin_stop {
                        if let Some(scav_p) = scavenge_patrol_tails(&prob, &best_plan_day) {
                            if Instant::now() < fin_stop {
                                let tr_sc = simulate_day_trace(
                                    &prob.grid,
                                    ds,
                                    cfg.fuel_limit,
                                    cfg.num_spots,
                                    na,
                                    &cfg.cell_spot,
                                    &cfg.spot_chain,
                                    &cfg.spot_stock,
                                    &roles,
                                    &agent_cells,
                                    &agent_fuels,
                                    None,
                                    &scav_p,
                                    true,
                                );
                                if tr_sc.valid {
                                    let sc = canonical_plan_score(&prob, &tr_sc);
                                    if sc > best_sc {
                                        best_sc = sc;
                                        best_tr = tr_sc;
                                        best_plan_day = scav_p;
                                    }
                                }
                            }
                        }
                    }
                    if best_tr.valid && cfg.num_cells <= 450 && !cfg!(test) {
                        let rem_boost_ms =
                            fin_stop.saturating_duration_since(Instant::now()).as_secs_f64()
                                * 1000.0;
                        if rem_boost_ms >= 8.0 {
                            let boost_ms = (rem_boost_ms * 0.12).clamp(1.5, 3.0);
                            if let Some(fb_p) = stage2_free_fuel_boost(
                                &prob,
                                &best_plan_day,
                                boost_ms,
                                day_seed ^ 0xA5A5,
                            ) {
                                if Instant::now() < fin_stop {
                                    let tr_fb = simulate_day_trace(
                                        &prob.grid,
                                        ds,
                                        cfg.fuel_limit,
                                        cfg.num_spots,
                                        na,
                                        &cfg.cell_spot,
                                        &cfg.spot_chain,
                                        &cfg.spot_stock,
                                        &roles,
                                        &agent_cells,
                                        &agent_fuels,
                                        None,
                                        &fb_p,
                                        true,
                                    );
                                    if tr_fb.valid && canonical_plan_score(&prob, &tr_fb) > best_sc {
                                        best_tr = tr_fb;
                                    }
                                }
                            }
                        }
                    }

                    if !best_tr.valid {
                        let wait_p = make_emergency_wait_plan(na, ds);
                        best_tr = simulate_day_trace(
                            &prob.grid,
                            ds,
                            cfg.fuel_limit,
                            cfg.num_spots,
                            na,
                            &cfg.cell_spot,
                            &cfg.spot_chain,
                            &cfg.spot_stock,
                            &roles,
                            &agent_cells,
                            &agent_fuels,
                            None,
                            &wait_p,
                            true,
                        );
                    }

                    let mut cur_stays = vec![0i32; cfg.num_cells];
                    if blend_large_crowd {
                        let mc = mc_ref.unwrap();
                        let ds_scale = (ds.max(0) as f32) / (day0_steps as f32);
                        for c in 0..cfg.num_cells.min(best_tr.stays.len()) {
                            if cfg.is_road[c] != 0 {
                                let jam_damp = if road_state[c] == 2 { 0.65f32 } else { 1.0f32 };
                                let rival_s = (mc.p50_stays[c].max(0.0) * ds_scale * jam_damp)
                                    .round()
                                    as i32;
                                cur_stays[c] = best_tr.stays[c].saturating_add(rival_s);
                            }
                        }
                        tracker.record_stays(d, &cur_stays, &cfg.is_road);
                    } else {
                        tracker.record_stays(d, &best_tr.stays, &cfg.is_road);
                        for c in 0..cfg.num_cells.min(best_tr.stays.len()) {
                            if cfg.is_road[c] != 0 && best_tr.stays[c] > 0 {
                                cur_stays[c] = best_tr.stays[c].saturating_mul(stays_scale);
                            }
                        }
                    }
                    prev_stays_raw = Some(cur_stays);

                    agent_cells.copy_from_slice(&best_tr.end_cells[..na]);
                    agent_fuels.copy_from_slice(&best_tr.end_fuels[..na]);
                    match_chains.bitor_assign(&best_tr.daily_chain_mask);
                    daily_chains_sum += best_tr.daily_chains;
                    total_udons += best_tr.udons;
                }

                if Instant::now() >= hard_stop {
                    return None;
                }
                let uniq_c = match_chains.popcount();
                let key = role_rank_key(uniq_c, daily_chains_sum, total_udons, r_cnt, orig_idx);
                Some((key, roles))
            };

            if d1_ready && Instant::now() < hard_stop {
                if eff_threads == 1 {
                    for (fin_pos, &orig_idx) in finalists.iter().enumerate() {
                        let now = Instant::now();
                        if now >= hard_stop {
                            break;
                        }
                        let rem_fin = (finalists.len() - fin_pos).max(1) as f64;
                        let slice_s =
                            hard_stop.saturating_duration_since(now).as_secs_f64() / rem_fin;
                        let fin_stop = (now + Duration::from_secs_f64(slice_s)).min(hard_stop);
                        s2_results[fin_pos] = eval_stage2_finalist(orig_idx, fin_stop);
                    }
                } else {
                    let batch_sz = (eff_threads / threads_per_cand.max(1)).max(1);
                    let num_waves = finalists.len().div_ceil(batch_sz).max(1);
                    for (w_idx, (f_chunk, out_chunk)) in finalists
                        .chunks(batch_sz)
                        .zip(s2_results.chunks_mut(batch_sz))
                        .enumerate()
                    {
                        let now = Instant::now();
                        if now >= hard_stop {
                            break;
                        }
                        let rem_waves = (num_waves - w_idx).max(1) as f64;
                        let slice_s =
                            hard_stop.saturating_duration_since(now).as_secs_f64() / rem_waves;
                        let fin_stop = (now + Duration::from_secs_f64(slice_s)).min(hard_stop);
                        let eval_ref = &eval_stage2_finalist;
                        thread::scope(|scope| {
                            for (&orig_idx, out_slot) in f_chunk.iter().zip(out_chunk.iter_mut()) {
                                scope.spawn(move || {
                                    *out_slot = eval_ref(orig_idx, fin_stop);
                                });
                            }
                        });
                    }
                }
            }
        }
        apsp_cache.drop_async();

        if s2_results.first().and_then(|x| x.as_ref()).is_some()
            && s2_results.iter().skip(1).any(|x| x.is_some())
        {
            let mut best_s2_key: Option<RoleRankKey> = None;
            let mut best_s2_roles: Option<Vec<i32>> = None;
            for (k, r_vec) in s2_results.into_iter().flatten() {
                if best_s2_key.map_or(true, |bk| k > bk) {
                    best_s2_key = Some(k);
                    best_s2_roles = Some(r_vec);
                }
            }
            if let Some(chosen) = best_s2_roles {
                return chosen;
            }
        }
    }

    best_roles
}

pub fn allocate_fleet_roles_offline(cfg: &MatchConfig) -> Vec<i32> {
    allocate_fleet_roles_offline_inner(cfg, 250.0, cfg.players >= 6)
}

fn allocate_fleet_roles_offline_inner(
    cfg: &MatchConfig,
    rollout_budget_ms: f64,
    enable_mc_crowd: bool,
) -> Vec<i32> {
    let na = cfg.num_agents;
    if na <= 1 || cfg.day_steps.is_empty() {
        return vec![0; na];
    }
    let total_steps: i64 = cfg.day_steps.iter().map(|&x| x as i64).sum();
    let fl = cfg.fuel_limit as i64;
    if fl >= 2 * total_steps {
        return vec![0; na];
    }

    let max_ds = cfg.day_steps.iter().copied().max().unwrap_or(0);
    let max_r = if na == 2 {
        1
    } else {
        let cap = if na >= 7 && cfg.fuel_limit <= max_ds + 4 {
            3
        } else {
            2
        };
        cap.min(na / 2)
    };

    let allowed_r: Vec<usize> = if na >= 5 && total_steps * 5 > 9 * fl {
        vec![1, 2]
    } else if na >= 3 && total_steps > 2 * fl {
        vec![1]
    } else {
        (0..=max_r).collect()
    };

    let need_max_r = allowed_r
        .iter()
        .copied()
        .max()
        .unwrap_or(max_r)
        .max(max_r);
    let (cand_sets, extra_cands) = compute_k_median_tanker_sets(cfg, need_max_r);

    let mut eval_cands: Vec<(usize, Vec<usize>)> = Vec::new();
    for &r in &allowed_r {
        if let Some((_, tks)) = cand_sets.iter().find(|(kr, _)| *kr == r) {
            eval_cands.push((r, tks.clone()));
        }
        if rollout_budget_ms >= 150.0 {
            for (kr, ec) in &extra_cands {
                if *kr == r && !eval_cands.iter().any(|(er, x)| *er == r && x == ec) {
                    eval_cands.push((r, ec.clone()));
                }
            }
        }
    }
    if eval_cands.is_empty() {
        eval_cands = cand_sets.clone();
    }

    let use_mc = enable_mc_crowd && cfg.players >= 6 && rollout_budget_ms >= 40.0;
    if use_mc && fl * 2 >= total_steps && !eval_cands.iter().any(|(kr, _)| *kr == 0) {
        eval_cands.push((0, Vec::new()));
    }

    if rollout_budget_ms >= 40.0 && eval_cands.len() >= 2 {
        let day0_steps = cfg.day_steps[0].max(1);
        let mc_opt = if use_mc {
            let smooth_rs = vec![0i32; cfg.num_cells];
            let smooth_grid =
                Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &smooth_rs));
            let m_rivals = (cfg.players.max(1).saturating_sub(1)) as f32;
            Some(crate::gpu_mc::run_crowd_monte_carlo(
                cfg,
                &smooth_grid,
                &[],
                m_rivals,
                day0_steps,
                2026,
                cfg!(test),
                8.0,
            ))
        } else {
            None
        };
        let blend_large_crowd = mc_opt.is_some() && cfg.players >= 6;

        let n_days = cfg.day_steps.len();
        let deep_rollout = rollout_budget_ms >= 200.0;
        let hw_threads = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(8)
            .clamp(4, 16);
        let num_cands = eval_cands.len().max(1);
        let threads_per_cand = if cfg!(test) {
            1
        } else if deep_rollout {
            // Always >= 4 islands so tid=3 (selective Refuel-Regret2) evaluates 6P+1T accurately!
            (hw_threads / num_cands).clamp(4, 6)
        } else {
            (hw_threads / num_cands).clamp(2, 4)
        };
        let iters_per_island: u64 = if cfg!(test) {
            220
        } else if deep_rollout {
            if na >= 7 { 5_200 } else { 4_200 }
        } else {
            750
        };
        let cap_day_ms: Option<f64> = if deep_rollout && !cfg!(test) {
            None
        } else {
            Some((rollout_budget_ms / (n_days.max(1) as f64)).clamp(15.0, 55.0))
        };

        let eff_players = cfg.players.max(1);
        let (rollout_div, stays_scale) = if eff_players > 1 && !blend_large_crowd {
            (1, eff_players)
        } else {
            (eff_players, 1)
        };

        let mut cand_results: Vec<Option<(RoleRankKey, Vec<i32>)>> =
            vec![None; num_cands];
        let mc_ref = mc_opt.as_ref();

        // Evaluate candidate role vectors in 4-candidate waves (4 * 4 = 16 threads, zero OS thrashing!)
        let batch_sz = (hw_threads / threads_per_cand.max(1)).clamp(2, 8);
        for (b_idx, (c_chunk, out_chunk)) in eval_cands
            .chunks(batch_sz)
            .zip(cand_results.chunks_mut(batch_sz))
            .enumerate()
        {
            let base_idx = b_idx * batch_sz;
            thread::scope(|scope| {
                for (off_c, ((r_cnt, tk_list), out_slot)) in
                    c_chunk.iter().zip(out_chunk.iter_mut()).enumerate()
                {
                    let idx_c = base_idx + off_c;
                    scope.spawn(move || {
                        let roles = roles_vec_from_tankers(na, tk_list);
                        let mut agent_cells = cfg.agent_starts.clone();
                        let mut agent_fuels = vec![cfg.fuel_limit; na];
                        let mut match_chains = BitMask256::default();
                        let mut daily_chains_sum = 0i32;
                        let mut total_udons = 0i32;
                        let mut tracker = TrafficTracker::new(cfg.busy, cfg.jammed);
                        let mut prev_stays_raw: Option<Vec<i32>> = None;

                        for d in 1..=n_days {
                            let ds = cfg.day_steps[d - 1];
                            let road_state = tracker.compute_road_state(
                                d,
                                cfg.num_cells,
                                &cfg.is_road,
                                rollout_div,
                            );

                            let seed_out = seed_day_fast(
                                cfg,
                                &road_state,
                                &cfg.spot_stock,
                                &match_chains,
                                &roles,
                                &agent_cells,
                                &agent_fuels,
                                d as i32,
                                TacticalStyle::Blitz,
                            );
                            let seed_bal = seed_day_fast(
                                cfg,
                                &road_state,
                                &cfg.spot_stock,
                                &match_chains,
                                &roles,
                                &agent_cells,
                                &agent_fuels,
                                d as i32,
                                TacticalStyle::Balanced,
                            );
                            let (warm_offs, warm_spots) = pack_warm_tours(na, &seed_out.spot_tours);
                            let (warm2_offs, warm2_spots) =
                                pack_warm_tours(na, &seed_bal.spot_tours);

                            let prob = SolverProblem::from_config(
                                cfg,
                                &road_state,
                                prev_stays_raw.as_deref(),
                                &cfg.spot_stock,
                                &match_chains,
                                &roles,
                                &agent_cells,
                                &agent_fuels,
                                d as i32,
                                threads_per_cand,
                            );

                            let day_seed = 313u64 + (*r_cnt as u64) * 97 + (d as u64);
                            let raw_plan = solve_day_core_det(
                                &prob,
                                Some((&warm_offs, &warm_spots)),
                                Some((&warm2_offs, &warm2_spots)),
                                iters_per_island,
                                cap_day_ms,
                                day_seed,
                                threads_per_cand,
                            );

                            let mut best_tr = simulate_day_trace(
                                &prob.grid,
                                ds,
                                cfg.fuel_limit,
                                cfg.num_spots,
                                na,
                                &cfg.cell_spot,
                                &cfg.spot_chain,
                                &cfg.spot_stock,
                                &roles,
                                &agent_cells,
                                &agent_fuels,
                                None,
                                &raw_plan,
                                true,
                            );
                            let mut best_plan_day = raw_plan;
                            let mut best_sc = if best_tr.valid {
                                canonical_plan_score(&prob, &best_tr)
                            } else {
                                i64::MIN / 2
                            };

                            // Fast Tanker sweep + tail scavenge + Stage 2 fuel boost so 1-tanker fleets evaluate accurately
                            if best_tr.valid && prob.num_tankers > 0 {
                                for sw_p in upgrade_tanker_sweep_and_chase(&prob, &best_plan_day) {
                                    let tr_sw = simulate_day_trace(
                                        &prob.grid,
                                        ds,
                                        cfg.fuel_limit,
                                        cfg.num_spots,
                                        na,
                                        &cfg.cell_spot,
                                        &cfg.spot_chain,
                                        &cfg.spot_stock,
                                        &roles,
                                        &agent_cells,
                                        &agent_fuels,
                                        None,
                                        &sw_p,
                                        true,
                                    );
                                    if tr_sw.valid {
                                        let sc = canonical_plan_score(&prob, &tr_sw);
                                        if sc > best_sc {
                                            best_sc = sc;
                                            best_tr = tr_sw;
                                            best_plan_day = sw_p;
                                        }
                                    }
                                }
                            }
                            if best_tr.valid {
                                if let Some(scav_p) = scavenge_patrol_tails(&prob, &best_plan_day) {
                                    let tr_sc = simulate_day_trace(
                                        &prob.grid,
                                        ds,
                                        cfg.fuel_limit,
                                        cfg.num_spots,
                                        na,
                                        &cfg.cell_spot,
                                        &cfg.spot_chain,
                                        &cfg.spot_stock,
                                        &roles,
                                        &agent_cells,
                                        &agent_fuels,
                                        None,
                                        &scav_p,
                                        true,
                                    );
                                    if tr_sc.valid {
                                        let sc = canonical_plan_score(&prob, &tr_sc);
                                        if sc > best_sc {
                                            best_sc = sc;
                                            best_tr = tr_sc;
                                            best_plan_day = scav_p;
                                        }
                                    }
                                }
                            }
                            if best_tr.valid && !cfg!(test) && deep_rollout && prob.num_tankers > 0 {
                                let boost_ms = if na >= 7 { 10.0 } else { 6.0 };
                                if let Some(b_p) =
                                    stage2_free_fuel_boost(&prob, &best_plan_day, boost_ms, day_seed)
                                {
                                    let tr_b = simulate_day_trace(
                                        &prob.grid,
                                        ds,
                                        cfg.fuel_limit,
                                        cfg.num_spots,
                                        na,
                                        &cfg.cell_spot,
                                        &cfg.spot_chain,
                                        &cfg.spot_stock,
                                        &roles,
                                        &agent_cells,
                                        &agent_fuels,
                                        None,
                                        &b_p,
                                        true,
                                    );
                                    if tr_b.valid && canonical_plan_score(&prob, &tr_b) > best_sc {
                                        best_tr = tr_b;
                                    }
                                }
                            }

                            let mut tr = best_tr;
                            if !tr.valid {
                                tr = simulate_day_trace(
                                    &prob.grid,
                                    ds,
                                    cfg.fuel_limit,
                                    cfg.num_spots,
                                    na,
                                    &cfg.cell_spot,
                                    &cfg.spot_chain,
                                    &cfg.spot_stock,
                                    &roles,
                                    &agent_cells,
                                    &agent_fuels,
                                    None,
                                    &seed_out.plan,
                                    true,
                                );
                            }
                            if !tr.valid {
                                let wait_p = make_emergency_wait_plan(na, ds);
                                tr = simulate_day_trace(
                                    &prob.grid,
                                    ds,
                                    cfg.fuel_limit,
                                    cfg.num_spots,
                                    na,
                                    &cfg.cell_spot,
                                    &cfg.spot_chain,
                                    &cfg.spot_stock,
                                    &roles,
                                    &agent_cells,
                                    &agent_fuels,
                                    None,
                                    &wait_p,
                                    true,
                                );
                            }

                            let mut cur_stays = vec![0i32; cfg.num_cells];
                            if blend_large_crowd {
                                let mc = mc_ref.unwrap();
                                let ds_scale = (ds.max(0) as f32) / (day0_steps as f32);
                                for c in 0..cfg.num_cells.min(tr.stays.len()) {
                                    if cfg.is_road[c] != 0 {
                                        let jam_damp =
                                            if road_state[c] == 2 { 0.65f32 } else { 1.0f32 };
                                        let rival_s = (mc.p50_stays[c].max(0.0)
                                            * ds_scale
                                            * jam_damp)
                                            .round()
                                            as i32;
                                        cur_stays[c] = tr.stays[c].saturating_add(rival_s);
                                    }
                                }
                                tracker.record_stays(d, &cur_stays, &cfg.is_road);
                            } else {
                                tracker.record_stays(d, &tr.stays, &cfg.is_road);
                                for c in 0..cfg.num_cells.min(tr.stays.len()) {
                                    if cfg.is_road[c] != 0 && tr.stays[c] > 0 {
                                        cur_stays[c] = tr.stays[c].saturating_mul(stays_scale);
                                    }
                                }
                            }
                            prev_stays_raw = Some(cur_stays);

                            agent_cells.copy_from_slice(&tr.end_cells[..na]);
                            agent_fuels.copy_from_slice(&tr.end_fuels[..na]);
                            match_chains.bitor_assign(&tr.daily_chain_mask);
                            daily_chains_sum += tr.daily_chains;
                            total_udons += tr.udons;
                        }

                        let uniq_c = match_chains.popcount();
                        let key = role_rank_key(uniq_c, daily_chains_sum, total_udons, *r_cnt, idx_c);
                        *out_slot = Some((key, roles));
                    });
                }
            });
        }

        let mut best_key: Option<RoleRankKey> = None;
        let mut best_roles: Option<Vec<i32>> = None;
        for item in cand_results.into_iter().flatten() {
            if best_key.map_or(true, |bk| item.0 > bk) {
                best_key = Some(item.0);
                best_roles = Some(item.1);
            }
        }

        if let Some(chosen) = best_roles {
            return chosen;
        }
    }

    let target_r = if eval_cands.len() == 1 {
        eval_cands[0].0
    } else {
        (if na <= 6 { 1 } else { 2 }).min(max_r)
    };
    if let Some((_, tks)) = cand_sets.iter().find(|(kr, _)| *kr == target_r) {
        return roles_vec_from_tankers(na, tks);
    }
    roles_vec_from_tankers(na, &eval_cands[0].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regression_role_rollout_ranks_by_contest_score() {
        assert!(role_rank_key(32, 300, 300, 2, 1) > role_rank_key(31, 305, 400, 1, 0));
        assert!(role_rank_key(32, 301, 301, 2, 1) > role_rank_key(32, 300, 400, 1, 0));
        assert!(role_rank_key(32, 300, 301, 2, 1) > role_rank_key(32, 300, 300, 1, 0));
    }

    #[test]
    fn test_allocate_fleet_roles_abundant_fuel_single_agent_and_rollout() {
        let raw = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [80, 80],
          "fuelLimits": 90,
          "players": 4,
          "busyThreshold": 4,
          "jammedThreshold": 8,
          "agents": [0, 5, 10, 15],
          "spots": [
            {"pos": 3, "brand": 0, "stocks": 4},
            {"pos": 7, "brand": 1, "stocks": 4},
            {"pos": 12, "brand": 2, "stocks": 4},
            {"pos": 18, "brand": 3, "stocks": 4},
            {"pos": 21, "brand": 4, "stocks": 4},
            {"pos": 24, "brand": 5, "stocks": 4}
          ],
          "map": {
            "width": 5,
            "height": 5,
            "cells": [
              [0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0]
            ]
          }
        }"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();

        // Multi-r rollout (allowed_r = [0, 1, 2] since 90 < 2*160 and 160 <= 2*90)
        let roles_rollout = allocate_fleet_roles(&cfg, 60.0);
        assert_eq!(roles_rollout.len(), 4);
        assert!(roles_rollout.iter().all(|&r| r == 0 || r == 1));

        // Tight fuel (fuel=30, sum_steps=160 > 2*30) -> must assign 1 central tanker
        let mut tight_cfg = cfg.clone();
        tight_cfg.fuel_limit = 30;
        let roles_tight = allocate_fleet_roles(&tight_cfg, 60.0);
        let tk_cnt: i32 = roles_tight.iter().sum();
        assert_eq!(tk_cnt, 1, "expected 1 tanker on tight fuel");

        // Abundant fuel (fuel >= 2 * sum_steps = 320) -> all patrols (0)
        let mut rich_cfg = cfg.clone();
        rich_cfg.fuel_limit = 320;
        assert_eq!(allocate_fleet_roles(&rich_cfg, 60.0), vec![0, 0, 0, 0]);

        // Single agent -> always [0]
        let mut one_cfg = tight_cfg.clone();
        one_cfg.num_agents = 1;
        one_cfg.agent_starts = vec![0];
        assert_eq!(allocate_fleet_roles(&one_cfg, 60.0), vec![0]);
    }

    #[test]
    fn test_allocate_fleet_roles_avoids_mountain_trapped_tanker_spawn() {
        // Agent 0 at cell 0 surrounded by MOUNTAIN (wire code 2 -> 3 steps),
        // Agent 1 at cell 4 on SMOOTH ROAD (wire code 1 -> 1 step) leading to spots
        let raw = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [90, 90],
          "fuelLimits": 40,
          "players": 2,
          "busyThreshold": 4,
          "jammedThreshold": 8,
          "agents": [0, 4, 20],
          "spots": [
            {"pos": 12, "brand": 0, "stocks": 4},
            {"pos": 13, "brand": 1, "stocks": 4}
          ],
          "map": {
            "width": 5,
            "height": 5,
            "cells": [
              [2, 2, 0, 1, 1],
              [2, 2, 1, 1, 1],
              [0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0]
            ]
          }
        }"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
        let roles = allocate_fleet_roles(&cfg, 0.0);
        assert_eq!(roles.iter().sum::<i32>(), 1);
        assert_eq!(roles[0], 0, "mountain-trapped agent 0 must not be chosen as tanker");
        assert_eq!(roles[1], 1, "fast road-connected agent 1 should be chosen as tanker");
    }

    #[test]
    fn test_allocate_fleet_roles_replenishes_daily_stocks_across_days() {
        // 1x9 PLAIN map (step_cost=2, fuel_cost=1), 2 agents (allowed_r = [0, 1]), 5 days,
        // 4 spots (0, 3, 5, 8) all with stocks=1 and fuelLimits=12.
        // Without daily replenishment, Day 1 depletes all stocks to 0 so Days 2..5 yield 0 for both
        // r=0 and r=1, causing tie-breaker -r to wrongly select r=0 (0 tankers).
        // With daily replenishment, r=0 has only 2*12=24 total fuel across 5 days (cannot sweep all 4
        // spots on all 5 days), whereas r=1 sweeps 0<->8 (8 fuel/day) + EOD tanker refuel every day!
        let raw = r#"{
          "daySeconds": [30.0, 30.0, 30.0, 30.0, 30.0],
          "daySteps": [40, 40, 40, 40, 40],
          "fuelLimits": 12,
          "players": 1,
          "busyThreshold": 4,
          "jammedThreshold": 8,
          "agents": [4, 4],
          "spots": [
            {"pos": 0, "brand": 0, "stocks": 1},
            {"pos": 3, "brand": 1, "stocks": 1},
            {"pos": 5, "brand": 2, "stocks": 1},
            {"pos": 8, "brand": 3, "stocks": 1}
          ],
          "map": {
            "width": 9,
            "height": 1,
            "cells": [
              [0, 0, 0, 0, 0, 0, 0, 0, 0]
            ]
          }
        }"#;
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
        assert_eq!(cfg.day_steps.len(), 5);
        assert!(cfg.spot_stock.iter().all(|&s| s == 1));

        let roles = allocate_fleet_roles(&cfg, 400.0);
        assert_eq!(roles.len(), 2);
        assert_eq!(
            roles.iter().sum::<i32>(),
            1,
            "daily stock replenishment must allow r=1 tanker rollout to beat r=0 over 5 days"
        );
    }

    #[test]
    fn test_allocate_fleet_roles_crowd_large_20_team_map() {
        let mock_s = std::fs::read_to_string(
            crate::wire::test_repo_root().join(".bench/vn/mock_contest_maps.json"),
        )
        .unwrap();
        let mock_j = crate::json::parse_json(&mock_s).unwrap();
        let maps = mock_j.get("maps").unwrap().as_arr().unwrap();
        let q02_cfg = crate::wire::parse_match_config(maps[1].get("config").unwrap()).unwrap();
        assert!(q02_cfg.num_cells >= 900 && q02_cfg.players >= 12);

        let roles_crowd = allocate_fleet_roles_crowd(&q02_cfg, 80.0, true);
        assert_eq!(roles_crowd.len(), q02_cfg.num_agents);
        assert!(roles_crowd.iter().all(|&r| r == 0 || r == 1));
    }

    #[test]
    fn test_allocate_fleet_roles_respects_wall_deadline_on_final_m1() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let raw = std::fs::read_to_string(root.join("official/jp/maps/final_m1.json")).unwrap();
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
        assert_eq!(cfg.num_agents, 7);

        let t0 = Instant::now();
        let r0 = allocate_fleet_roles(&cfg, 0.0);
        let ms0 = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(r0.len(), 7);
        assert!(r0.iter().all(|&r| r == 0 || r == 1));
        assert!(r0.iter().sum::<i32>() >= 1);

        let t80 = Instant::now();
        let r80 = allocate_fleet_roles(&cfg, 80.0);
        let ms80 = t80.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(r80.len(), 7);
        assert!(r80.iter().all(|&r| r == 0 || r == 1));
        let cap80 = if cfg!(debug_assertions) { 150.0 } else { 80.0 };
        assert!(
            ms80 < cap80,
            "allocate_fleet_roles(80ms) exceeded wall deadline ({:.1}ms): {:.2}ms",
            cap80,
            ms80
        );

        let t350 = Instant::now();
        let r350 = allocate_fleet_roles(&cfg, 350.0);
        let ms350 = t350.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(r350.len(), 7);
        assert!(r350.iter().all(|&r| r == 0 || r == 1));
        let cap350 = if cfg!(debug_assertions) { 420.0 } else { 350.0 };
        assert!(
            ms350 < cap350,
            "allocate_fleet_roles(350ms) exceeded wall deadline ({:.1}ms): {:.2}ms",
            cap350,
            ms350
        );

        if !cfg!(debug_assertions) {
            let t80_mt = Instant::now();
            let r80_mt =
                allocate_fleet_roles_online(&cfg, Instant::now() + Duration::from_millis(80), 8, false);
            let ms80_mt = t80_mt.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(r80_mt.len(), 7);
            assert!(ms80_mt < 80.0, "online 8-thread 80ms took {:.2}ms", ms80_mt);

            let t350_mt = Instant::now();
            let r350_mt = allocate_fleet_roles_online(
                &cfg,
                Instant::now() + Duration::from_millis(350),
                8,
                false,
            );
            let ms350_mt = t350_mt.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(r350_mt.len(), 7);
            assert!(ms350_mt < 350.0, "online 8-thread 350ms took {:.2}ms", ms350_mt);
            println!(
                "[final_m1 release timings] 0ms={:.3}ms (roles={:?}), 80ms_1t={:.3}ms (roles={:?}), 350ms_1t={:.3}ms (roles={:?}), 80ms_8t={:.3}ms (roles={:?}), 350ms_8t={:.3}ms (roles={:?})",
                ms0, r0, ms80, r80, ms350, r350, ms80_mt, r80_mt, ms350_mt, r350_mt
            );
        } else {
            println!(
                "[final_m1 debug timings] 0ms={:.3}ms (roles={:?}), 80ms={:.3}ms (roles={:?}), 350ms={:.3}ms (roles={:?})",
                ms0, r0, ms80, r80, ms350, r350
            );
        }
    }

    #[test]
    fn test_allocate_fleet_roles_online_expired_deadline_and_single_thread() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let raw = std::fs::read_to_string(root.join("official/jp/maps/final_m1.json")).unwrap();
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();

        let t_exp = Instant::now();
        let r_exp = allocate_fleet_roles_online(&cfg, Instant::now(), 1, false);
        let ms_exp = t_exp.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(r_exp.len(), cfg.num_agents);
        assert!(r_exp.iter().all(|&r| r == 0 || r == 1));
        assert!(r_exp.iter().sum::<i32>() >= 1);
        assert!(
            ms_exp < 15.0,
            "expired-deadline online role fallback took {:.2}ms (>= 15.0ms)",
            ms_exp
        );

        let t_120 = Instant::now();
        let r_120 =
            allocate_fleet_roles_online(&cfg, Instant::now() + Duration::from_millis(120), 1, false);
        let ms_120 = t_120.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(r_120.len(), cfg.num_agents);
        assert!(r_120.iter().all(|&r| r == 0 || r == 1));
        assert!(r_120.iter().sum::<i32>() >= 1);
        assert!(
            ms_120 < 160.0,
            "120ms single-thread online role alloc took {:.2}ms (>= 160.0ms)",
            ms_120
        );
    }

    #[test]
    fn test_allocate_fleet_roles_online_stage2_cache_determinism_and_fallback() {
        let w = 10i32;
        let h = 8i32;
        let n = (w * h) as usize;
        let mut terrain = vec![0i32; n];
        terrain[24] = 3;
        terrain[25] = 3;
        terrain[35] = 3;
        terrain[36] = 1;
        terrain[44] = 2;
        let is_road: Vec<u8> = terrain.iter().map(|&t| if t == 3 { 1 } else { 0 }).collect();
        let spot_cells = vec![2i32, 7, 15, 52, 61, 77];
        let mut cell_spot = vec![-1i32; n];
        let mut spots = Vec::with_capacity(spot_cells.len());
        let mut spot_chain = Vec::with_capacity(spot_cells.len());
        let mut spot_stock = Vec::with_capacity(spot_cells.len());
        for (i, &pos) in spot_cells.iter().enumerate() {
            cell_spot[pos as usize] = i as i32;
            spot_chain.push(i as i32);
            spot_stock.push(2);
            spots.push(crate::wire::SpotDef {
                spot_id: i,
                pos,
                brand: i as i32,
                dense_chain: i as i32,
                stocks: 2,
            });
        }
        let cfg = MatchConfig {
            width: w,
            height: h,
            num_cells: n,
            terrain: terrain.clone(),
            is_road,
            spots,
            num_spots: spot_cells.len(),
            num_chains: spot_cells.len(),
            chain_ids_sorted: (0..spot_cells.len() as i32).collect(),
            cell_spot,
            spot_cell: spot_cells.clone(),
            spot_chain: spot_chain.clone(),
            spot_stock,
            num_agents: 5,
            agent_starts: vec![11, 18, 33, 50, 68],
            day_steps: vec![42, 42, 42],
            day_seconds: vec![5.0, 5.0, 5.0],
            fuel_limit: 52,
            players: 8,
            busy: 2.0,
            jammed: 4.0,
            starts_at: 0.0,
            base_chain_dist: crate::grid::build_base_chain_dist(
                w,
                h,
                &terrain,
                spot_cells.len(),
                spot_cells.len(),
                &spot_cells,
                &spot_chain,
            ),
        };

        let t_exp = Instant::now();
        let r_exp = allocate_fleet_roles_online(&cfg, t_exp, 4, false);
        assert!(t_exp.elapsed().as_secs_f64() * 1000.0 < 20.0);
        assert_eq!(r_exp.len(), 5);
        assert!(r_exp.iter().all(|&r| r == 0 || r == 1));
        assert!(r_exp.iter().sum::<i32>() >= 1);

        let r_fast = allocate_fleet_roles_online(&cfg, Instant::now() + Duration::from_secs(2), 4, true);
        assert_eq!(r_fast.len(), 5);
        assert!(r_fast.iter().sum::<i32>() >= 1);

        let r_t1 = allocate_fleet_roles_online(&cfg, Instant::now() + Duration::from_secs(5), 1, false);
        let r_t4 = allocate_fleet_roles_online(&cfg, Instant::now() + Duration::from_secs(5), 4, false);
        let r_t4_b = allocate_fleet_roles_online(&cfg, Instant::now() + Duration::from_secs(5), 4, false);
        assert_eq!(r_t1, r_t4);
        assert_eq!(r_t4, r_t4_b);
    }
}
