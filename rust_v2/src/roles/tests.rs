use super::*;

#[test]
fn regression_role_rollout_ranks_by_contest_score() {
    assert!(role_rank_key(32, 300, 300, 2, 1) > role_rank_key(31, 305, 400, 1, 0));
    assert!(role_rank_key(32, 301, 301, 2, 1) > role_rank_key(32, 300, 400, 1, 0));
    assert!(role_rank_key(32, 300, 300, 1, 1) > role_rank_key(32, 300, 301, 2, 0));
    assert!(role_rank_key(32, 300, 301, 1, 1) > role_rank_key(32, 300, 300, 1, 0));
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
        crate::wire::test_repo_root().join("official/vn/maps/mock_contest_maps.json"),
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

#[test]
fn test_role_deadline_cutoffs_baseline_and_strict() {
    // Production baseline cutoffs.
    assert_eq!(
        role_deadline_cutoffs(350.0, 8, false),
        (5, Duration::ZERO, Duration::ZERO)
    );
    assert_eq!(
        role_finalist_day_cap_ms(10.0, 3.0, false),
        Some(3.0)
    );
    assert_eq!(
        role_finalist_day_cap_ms(1.0, 10.0, false),
        Some(2.0)
    );

    // Strict-deadline cutoffs (test harness).
    assert_eq!(
        role_deadline_cutoffs(350.0, 8, true),
        (12, Duration::from_millis(8), Duration::from_millis(4))
    );
    assert_eq!(
        role_deadline_cutoffs(80.0, 8, true),
        (5, Duration::from_millis(8), Duration::from_millis(4))
    );
    assert_eq!(
        role_deadline_cutoffs(350.0, 1, true),
        (5, Duration::from_millis(8), Duration::from_millis(4))
    );
    assert_eq!(role_finalist_day_cap_ms(10.0, 3.5, true), None);
    assert_eq!(role_finalist_day_cap_ms(10.0, 5.0, true), Some(3.0));
}
