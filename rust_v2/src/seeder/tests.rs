use super::*;
use crate::grid::GridInfo;
use crate::sim::simulate_day_trace;

#[test]
fn test_seed_day_fast_styles_produce_valid_plans_and_spot_tours() {
    let mock_s = std::fs::read_to_string(
        crate::wire::test_repo_root().join("official/vn/maps/mock_contest_maps.json"),
    )
    .unwrap();
    let mock_j = crate::json::parse_json(&mock_s).unwrap();
    let maps = mock_j.get("maps").unwrap().as_arr().unwrap();
    let cfg = crate::wire::parse_match_config(maps[0].get("config").unwrap()).unwrap();

    let na = cfg.num_agents;
    let mut agent_types = vec![0i32; na];
    agent_types[na - 1] = 1;
    let agent_fuels = vec![cfg.fuel_limit; na];
    let road_state = vec![0i32; cfg.num_cells];
    let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &road_state));

    for style in [TacticalStyle::Blitz, TacticalStyle::Balanced, TacticalStyle::Eco] {
        let out = seed_day_fast(
            &cfg,
            &road_state,
            &cfg.spot_stock,
            &BitMask256::default(),
            &agent_types,
            &cfg.agent_starts,
            &agent_fuels,
            1,
            style,
        );
        assert_eq!(out.spot_tours.len(), na);
        assert!(out.spot_tours[na - 1].is_empty(), "tanker spot tour must be empty");
        let total_tour_spots: usize = out.spot_tours[..na - 1].iter().map(|t| t.len()).sum();
        assert!(total_tour_spots >= 15, "expected >=15 spots in tour, got {}", total_tour_spots);

        let tr = simulate_day_trace(
            &grid,
            cfg.day_steps[0],
            cfg.fuel_limit,
            cfg.num_spots,
            na,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &agent_types,
            &cfg.agent_starts,
            &agent_fuels,
            None,
            &out.plan,
            true,
        );
        assert!(tr.valid, "seed plan invalid for {:?}: err={}", style, tr.error_code);
        assert!(tr.daily_chains >= 15, "expected >=15 daily_chains, got {}", tr.daily_chains);
    }
}

#[test]
fn test_lazy_sssp_diamond_tie_break_reaches_distant_target() {
    // 8x3 hex map where two paths from src=8 ((0,1) PLAIN) reach target mid=2 ((2,0) PLAIN spot)
    // with identical composite key dist_k[2] = 515:
    //   Upper (popped earlier at d=322): 8 -> 0 (MOUNTAIN spot: 128) -> 1 (MOUNTAIN: 194) -> 2 (193) = 515, (steps=8, fuel=5)
    //   Lower (popped later at d=387):  8 -> 16 -> 17 -> 10 -> 2 (129+129+129+128) = 515, (steps=8, fuel=4)
    // Lower path pushes node 2 a second time with strictly better fuel tie-break (4 < 5).
    // Without settled-node tracking, popping node 2 twice decrements rem_targets (4 -> 2 -> 1 -> 0)
    // prematurely before reaching far_spot=7 ((7,0) PLAIN spot at dist_k=1159).
    let raw = r#"{
      "daySeconds": [30.0],
      "daySteps": [90],
      "fuelLimits": 100,
      "players": 1,
      "busyThreshold": 4,
      "jammedThreshold": 8,
      "agents": [8],
      "spots": [
        {"pos": 0, "brand": 0, "stocks": 1},
        {"pos": 2, "brand": 1, "stocks": 1},
        {"pos": 7, "brand": 2, "stocks": 1}
      ],
      "map": {
        "width": 8,
        "height": 3,
        "cells": [
          [2, 2, 0, 0, 0, 0, 0, 0],
          [0, 3, 0, 3, 3, 3, 3, 3],
          [0, 0, 3, 3, 3, 3, 3, 3]
        ]
      }
    }"#;
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
    let road_state = vec![0i32; cfg.num_cells];
    let mut sssp = LazySssp::new(
        &cfg,
        &road_state,
        &cfg.spot_stock,
        &cfg.agent_starts,
        true,
        0,
        0,
    );
    assert_eq!(sssp.num_targets, 4);
    assert_eq!(
        sssp.dist(0, 8, 2),
        (8, 4),
        "equal-nd fuel tie-break must select lower PLAIN path (8 steps, 4 fuel)"
    );
    assert_eq!(
        sssp.dist(0, 8, 7),
        (18, 9),
        "LazySssp must not exit prematurely on duplicate tie-break pop before distant target 7"
    );
}
