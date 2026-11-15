use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::time::{Duration, Instant};

use crate::grid::{compute_sssp_mode, BitMask256, GridInfo, INF_DIST, MAX_AGENTS, MAX_CELLS};
use crate::seeder::{seed_day_fast, TacticalStyle};
use crate::sim::{simulate_day_trace, TrafficTracker};
use crate::solver::{pack_warm_tours, solve_day_core, SolverProblem};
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
) -> (Vec<(usize, Vec<usize>)>, Option<Vec<usize>>) {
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
            let mut bd = Vec::with_capacity(cfg.num_spots);
            let mut sd = Vec::with_capacity(cfg.num_spots);
            for s in 0..cfg.num_spots {
                let sc = cfg.spot_cell[s].max(0) as usize;
                bd.push(if sc < n { out_half[sc] } else { INF_DIST });
                sd.push(if sc < n { out_steps[sc] } else { INF_DIST });
            }
            blended_spot_steps.push(bd);
            smooth_spot_steps.push(sd);
        } else {
            blended_spot_steps.push(vec![INF_DIST; cfg.num_spots]);
            smooth_spot_steps.push(vec![INF_DIST; cfg.num_spots]);
        }
    }

    let mut results: Vec<(usize, Vec<usize>)> = Vec::with_capacity(max_r + 1);
    results.push((0, Vec::new()));

    let capped_r = max_r.min(na.saturating_sub(1));
    for r in 1..=capped_r {
        let mut best_comb: Option<Vec<usize>> = None;
        let mut best_key = (i64::MAX, i64::MAX);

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

            let key = (cost, c_tie);
            if key < best_key {
                best_key = key;
                best_comb = Some(comb);
            }
        }

        if let Some(bc) = best_comb {
            results.push((r, bc));
        }
    }

    // Secondary smooth-road 1-median candidate (when distinct from blended 1-median)
    let mut alt_smooth_1: Option<Vec<usize>> = None;
    if capped_r >= 1 {
        let mut best_a: Option<usize> = None;
        let mut best_key = (i64::MAX, i64::MAX);
        for a in 0..na {
            let cu = cfg.agent_starts[a].max(0) as usize;
            let mut cost = if cu < n { grid.step_cost[cu] as i64 } else { 0 };
            for s in 0..cfg.num_spots {
                let d = smooth_spot_steps[a][s];
                cost += if d >= INF_DIST { 1_000_000i64 } else { (d as i64) * 10 };
            }
            let key = (cost, center_sq[a]);
            if key < best_key {
                best_key = key;
                best_a = Some(a);
            }
        }
        if let Some(sa) = best_a {
            let cand1 = vec![sa];
            let primary1 = results.iter().find(|(kr, _)| *kr == 1).map(|(_, v)| v);
            if primary1 != Some(&cand1) {
                alt_smooth_1 = Some(cand1);
            }
        }
    }

    (results, alt_smooth_1)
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

pub fn allocate_fleet_roles(cfg: &MatchConfig, rollout_budget_ms: f64) -> Vec<i32> {
    allocate_fleet_roles_crowd(
        cfg,
        rollout_budget_ms,
        cfg.players >= 12 && rollout_budget_ms >= 40.0,
    )
}

pub fn allocate_fleet_roles_crowd(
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
    let (cand_sets, alt_smooth_1) = compute_k_median_tanker_sets(cfg, need_max_r);

    let mut eval_cands: Vec<(usize, Vec<usize>)> = Vec::new();
    for &r in &allowed_r {
        if let Some((_, tks)) = cand_sets.iter().find(|(kr, _)| *kr == r) {
            eval_cands.push((r, tks.clone()));
        }
        if r == 1 && rollout_budget_ms >= 200.0 {
            if let Some(ref alt1) = alt_smooth_1 {
                eval_cands.push((1, alt1.clone()));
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
        let blend_large_crowd = mc_opt.is_some() && cfg.num_cells >= 900 && cfg.players >= 12;

        let n_days = cfg.day_steps.len();
        let deep_rollout = rollout_budget_ms >= 200.0;
        let rollout_threads = if deep_rollout { 8 } else { 4 };
        let per_day_ms = if deep_rollout {
            ((rollout_budget_ms * 2.5) / ((eval_cands.len() * n_days).max(1) as f64))
                .clamp(48.0, 82.0)
        } else {
            (rollout_budget_ms / ((eval_cands.len() * n_days).max(1) as f64)).clamp(15.0, 55.0)
        };
        let deadline_mult = if deep_rollout { 4.2 } else { 1.6 };
        let deadline = Instant::now()
            + Duration::from_secs_f64((rollout_budget_ms * deadline_mult / 1000.0).max(0.10));

        let mut best_key: Option<(i32, i32, i32, i32)> = None;
        let mut best_roles: Option<Vec<i32>> = None;
        let eff_players = cfg.players.max(1);
        let (rollout_div, stays_scale) = if eff_players > 1 && cfg.num_cells < 900 {
            (1, eff_players)
        } else {
            (eff_players, 1)
        };

        for (idx_c, (r_cnt, tk_list)) in eval_cands.iter().enumerate() {
            if Instant::now() >= deadline && best_roles.is_some() {
                break;
            }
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
                let road_state =
                    tracker.compute_road_state(d, cfg.num_cells, &cfg.is_road, rollout_div);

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
                let (warm_offs, warm_spots) = pack_warm_tours(na, &seed_out.spot_tours);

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
                    rollout_threads,
                );

                let day_seed = 313u64 + (idx_c as u64) * 29 + (d as u64);
                let (plan, _metrics, _st, _iters) = solve_day_core(
                    &prob,
                    Some((&warm_offs, &warm_spots)),
                    None,
                    per_day_ms,
                    day_seed,
                    rollout_threads,
                );

                let mut tr = simulate_day_trace(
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
                    &plan,
                    true,
                );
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
                    let mc = mc_opt.as_ref().unwrap();
                    let ds_scale = (ds.max(0) as f32) / (day0_steps as f32);
                    for c in 0..cfg.num_cells.min(tr.stays.len()) {
                        if cfg.is_road[c] != 0 {
                            let rival_s = (mc.p50_stays[c].max(0.0) * ds_scale).round() as i32;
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

            let key = (
                match_chains.popcount(),
                daily_chains_sum,
                total_udons,
                -(*r_cnt as i32),
            );
            if best_key.map_or(true, |bk| key > bk) {
                best_key = Some(key);
                best_roles = Some(roles);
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
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mock_s = std::fs::read_to_string(root.join(".bench/vn/mock_contest_maps.json")).unwrap();
        let mock_j = crate::json::parse_json(&mock_s).unwrap();
        let maps = mock_j.get("maps").unwrap().as_arr().unwrap();
        let q02_cfg = crate::wire::parse_match_config(maps[1].get("config").unwrap()).unwrap();
        assert!(q02_cfg.num_cells >= 900 && q02_cfg.players >= 12);

        let roles_crowd = allocate_fleet_roles_crowd(&q02_cfg, 80.0, true);
        assert_eq!(roles_crowd.len(), q02_cfg.num_agents);
        assert!(roles_crowd.iter().all(|&r| r == 0 || r == 1));
    }
}
