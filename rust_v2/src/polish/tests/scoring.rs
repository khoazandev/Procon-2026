use super::super::*;

#[test]
fn akashi_terminal_is_on_only_on_large_non_final_days() {
    let terrain = [0; 32 * 32];
    let large = AkashiTerminal::for_day(false, 32, 32, &terrain, &[0]);
    assert_eq!(large.unwrap().deficit_weight, 480_000);
    assert!(AkashiTerminal::for_day(false, 16, 16, &terrain, &[0]).is_none());
    assert!(AkashiTerminal::for_day(true, 32, 32, &terrain, &[0]).is_none());
    assert_eq!(akashi_deficit_weight(24, 16), Some(480_000));
    assert_eq!(akashi_deficit_weight(16, 24), Some(480_000));
    assert_eq!(akashi_deficit_weight(23, 23), None);
}

#[test]
fn akashi_terminal_penalizes_fuel_shortfall_far_from_tanker() {
    let grid = GridInfo::new(6, 1, &[3, 0, 3, 0, 0, 0], &[0; 6]);
    let terminal = AkashiTerminal::new(&grid, &[0, 5], 160_000);
    let near = terminal.penalty(false, &[4], &[1], &[5]);
    let far = terminal.penalty(false, &[0], &[1], &[5]);
    // Leaving cells 0 through 4 costs seven fuel. The spot at cell 0 is excluded.
    assert_eq!(near, 0);
    assert_eq!(far, 160_000 * 6 + 17_066_667 + 213_333 * 6);
}

#[test]
fn akashi_terminal_penalty_is_zero_on_last_day() {
    let grid = GridInfo::new(2, 1, &[0, 0], &[0; 2]);
    let terminal = AkashiTerminal::new(&grid, &[1], 160_000);
    assert!(terminal.penalty(false, &[0], &[0], &[1]) > 0);
    assert_eq!(terminal.penalty(true, &[0], &[0], &[1]), 0);
}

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
    );
    assert_eq!(
        pen_legacy - pen_fixed,
        950_000,
        "polish flank_stage_pen must drop +950,000 east_p>=2 penalty when east spots span 24 > 20 rows"
    );

    let env_fixes = SoloFlankFixes { q4_tight76: true, ..SoloFlankFixes::default() };
    assert!(env_fixes.q4_tight76);
    assert_eq!(env_fixes.tight_flank_cap(), 76);
    assert_eq!(env_fixes.tight_reserve_cap(), 74);
    assert!(!crate::solver::solo_reserve_terminal_window(false, 73));
    assert!(crate::solver::solo_allow_terminal_post_loop(false, 73, 0, env_fixes));
    assert!(!crate::solver::solo_allow_terminal_post_loop(false, 73, 1, env_fixes));
}

#[test]
fn test_min_ef_bonus_capped_noop_cap_and_canonical_config_parity() {
    // 1. No-op exact equality for fl <= 85 with the low-fuel objective off (ext helpers with
    //    `false`) and for is_last_day == true (any fl)
    for fl in [40, 68, 80, 85] {
        assert_eq!(capped_min_ef_line_ext(false, fl, 29, 66, false), fl);
        for ef in [0, 12, fl] {
            assert_eq!(
                min_ef_bonus_capped_ext(false, fl, 29, 66, ef, false),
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

#[test]
fn test_timeuse_udon_scales_budget_params() {
    assert_eq!(udon_beam_width(10_000.0, false), 320);
    assert_eq!(udon_beam_width(50.0, true), 256);
    assert_eq!(udon_beam_width(1_000.0, true), 768);
    assert_eq!(udon_beam_width(5_000.0, true), 1_024);
    assert_eq!(stage2_budget_cap_ms(false), 250.0);
    assert_eq!(stage2_budget_cap_ms(true), 1_200.0);
}

#[test]
fn test_lowfuel_obj_caps_min_ef_for_k1_k2() {
    // Objective off (ext helpers with `false`) matches the uncapped fl <= 85 behavior.
    for fl in [40, 80, 85] {
        assert_eq!(capped_min_ef_line_ext(false, fl, 20, 45, false), fl);
        assert_eq!(
            min_ef_bonus_capped_ext(false, fl, 20, 45, fl, false),
            (fl as i64) * 14_000
        );
    }
    assert_eq!(lowfuel_tight_udon_w(true, false), 24_000);
    assert_eq!(lowfuel_tight_udon_w(false, false), 22_000);

    // Low-fuel objective enabled: caps min_ef at <= 80% of fuel_limit for K=1 (40) and K=2 (80).
    assert_eq!(capped_min_ef_line_ext(false, 40, 20, 45, true), 32);
    assert_eq!(capped_min_ef_line_ext(false, 40, 40, 157, true), 32);
    assert_eq!(capped_min_ef_line_ext(false, 40, 18, 41, true), 32);
    assert_eq!(
        min_ef_bonus_capped_ext(false, 40, 20, 45, 40, true),
        32 * 14_000 + 8 * 120
    );
    assert_eq!(
        min_ef_bonus_capped_ext(false, 40, 20, 45, 32, true),
        32 * 14_000
    );

    assert_eq!(capped_min_ef_line_ext(false, 80, 20, 45, true), 36);
    assert_eq!(capped_min_ef_line_ext(false, 80, 70, 157, true), 64);
    assert_eq!(capped_min_ef_line_ext(false, 80, 34, 76, true), 50);
    assert_eq!(capped_min_ef_line_ext(false, 80, 38, 85, true), 55);
    assert_eq!(capped_min_ef_line_ext(false, 80, 18, 41, true), 34);
    assert_eq!(
        min_ef_bonus_capped_ext(false, 80, 18, 41, 80, true),
        34 * 14_000 + 46 * 120
    );

    // High fuel (> 85) and last day are strictly unaffected.
    assert_eq!(
        capped_min_ef_line_ext(false, 120, 20, 45, true),
        capped_min_ef_line_ext(false, 120, 20, 45, false)
    );
    assert_eq!(
        min_ef_bonus_capped_ext(false, 120, 20, 45, 100, true),
        min_ef_bonus_capped_ext(false, 120, 20, 45, 100, false)
    );
    assert_eq!(capped_min_ef_line_ext(true, 40, 20, 45, true), 40);
    assert_eq!(
        min_ef_bonus_capped_ext(true, 40, 20, 45, 40, true),
        40 * 14_000
    );

    // Raised udon weight stays strictly below the SA starve + min_ef cliff (55_000 + 14_000).
    assert_eq!(lowfuel_tight_udon_w(true, true), 72_000);
    assert_eq!(lowfuel_tight_udon_w(false, true), 68_000);
    assert!(lowfuel_tight_udon_w(false, true) < 55_000 + 14_000);
}

#[test]
fn test_lowfuel_obj_canonical_score_prefers_surplus_udon_over_k1_k2_hoarding() {
    let terrain = vec![0i32; 5];
    let road_state = vec![0i32; 5];
    let cell_spot = [-1i32, 0, 1, -1, -1];
    let spot_cell = [1i32, 2];
    let spot_chain = [0i32, 0];
    let spot_stock = [2i32, 2];
    let build_prob = |fl: i32, start_f: i32, total_days: i32, future: &[i32]| {
        SolverProblem::from_slices(
            5,
            1,
            10,
            fl,
            2,
            1,
            1,
            1,
            total_days,
            &terrain,
            &road_state,
            &cell_spot,
            &spot_cell,
            &spot_chain,
            &spot_stock,
            BitMask256::default(),
            &[0],
            &[0],
            &[start_f],
            &[BitMask256::default()],
            future,
            None,
            3.0,
            6.0,
            8,
            1,
        )
    };

    // K=1 (fl=40, next_ds=157 => dl=40, stl=20, cap=32): 0->1 (hoard, f=39) vs 0->1->2->1 (+1 udon, f=37).
    let prob_k1 = build_prob(40, 40, 2, &[157]);
    let plan_hoard =
        pack_and_pad_plan(&prob_k1.grid, 1, 10, &[0], &[vec![(0, 2), (1, 8)]]).unwrap();
    let plan_udon = pack_and_pad_plan(
        &prob_k1.grid,
        1,
        10,
        &[0],
        &[vec![(0, 2), (0, 2), (0, 5), (1, 4)]],
    )
    .unwrap();
    let tr_h1 = simulate_prob_trace(&prob_k1, &plan_hoard);
    let tr_u1 = simulate_prob_trace(&prob_k1, &plan_udon);
    assert!(tr_h1.valid && tr_u1.valid);
    assert_eq!((tr_h1.udons, tr_h1.end_cells[0], tr_h1.end_fuels[0]), (1, 1, 39));
    assert_eq!((tr_u1.udons, tr_u1.end_cells[0], tr_u1.end_fuels[0]), (2, 1, 37));
    assert_eq!(
        canonical_plan_score_with_lowfuel(&prob_k1, &tr_u1, false)
            - canonical_plan_score_with_lowfuel(&prob_k1, &tr_h1, false),
        -35_000
    );
    assert_eq!(
        canonical_plan_score_with_lowfuel(&prob_k1, &tr_u1, true)
            - canonical_plan_score_with_lowfuel(&prob_k1, &tr_h1, true),
        40_760
    );

    // Starvation guard at K=1 (start_f=20 => 19 vs 17, both below stl=20): still penalizes burning starve fuel.
    let prob_k1_low = build_prob(40, 20, 2, &[157]);
    let tr_hl = simulate_prob_trace(&prob_k1_low, &plan_hoard);
    let tr_ul = simulate_prob_trace(&prob_k1_low, &plan_udon);
    assert_eq!((tr_hl.end_fuels[0], tr_ul.end_fuels[0]), (19, 17));
    assert_eq!(
        canonical_plan_score_with_lowfuel(&prob_k1_low, &tr_ul, true)
            - canonical_plan_score_with_lowfuel(&prob_k1_low, &tr_hl, true),
        -66_000
    );

    // K=2 (fl=80, Vmedium0 Day 1 => dl=20, stl=10, sl=80, cap=36): 79 vs 77 fuel.
    let prob_k2 = build_prob(80, 80, 7, &[45, 157, 138, 76, 85, 41]);
    let tr_h2 = simulate_prob_trace(&prob_k2, &plan_hoard);
    let tr_u2 = simulate_prob_trace(&prob_k2, &plan_udon);
    assert_eq!((tr_h2.end_fuels[0], tr_u2.end_fuels[0]), (79, 77));
    assert_eq!(
        canonical_plan_score_with_lowfuel(&prob_k2, &tr_u2, false)
            - canonical_plan_score_with_lowfuel(&prob_k2, &tr_h2, false),
        -12_400
    );
    assert_eq!(
        canonical_plan_score_with_lowfuel(&prob_k2, &tr_u2, true)
            - canonical_plan_score_with_lowfuel(&prob_k2, &tr_h2, true),
        63_360
    );
}

#[test]
fn test_lowfuel_lines_caps_tanker_lines_and_unblocks_k1_udons() {
    // Baseline K=1 (fl=40, next_ds=138): danger clamps to 40 (100% tank) and starve to 20 (50% tank).
    assert_eq!(
        compute_fuel_lines_ext(false, 40, 138, 340, true, false),
        (20, 40, 40)
    );
    // Low-fuel lines on a tanker fleet: sane tanker fractions (12, 22, 30) and cap 24.
    assert_eq!(
        compute_fuel_lines_ext(false, 40, 138, 340, true, true),
        (12, 22, 30)
    );
    assert_eq!(
        compute_fuel_lines_ext(false, 40, 41, 41, true, true),
        (12, 18, 28)
    );
    assert_eq!(
        capped_min_ef_line_with_flags(false, 40, 22, 138, true, true, true),
        24
    );
    assert_eq!(
        capped_min_ef_line_with_flags(false, 40, 18, 41, true, true, true),
        24
    );
    // No-tanker fleets and high-fuel (>= 85) fleets remain strictly unchanged.
    assert_eq!(
        compute_fuel_lines_ext(false, 40, 138, 340, false, true),
        (20, 40, 40)
    );
    assert_eq!(
        capped_min_ef_line_with_flags(false, 40, 40, 138, true, false, true),
        32
    );
    assert_eq!(
        compute_fuel_lines_ext(false, 104, 66, 600, true, true),
        compute_fuel_lines_ext(false, 104, 66, 600, true, false)
    );
    // Exact boundary at fuel_limit == 85: both fuel-line guard and min_ef bonus must stay unchanged
    // whether lowfuel_obj is off or on, while fuel_limit == 84 activates both consistently.
    assert_eq!(
        compute_fuel_lines_ext(false, 85, 138, 340, true, true),
        compute_fuel_lines_ext(false, 85, 138, 340, true, false)
    );
    assert_eq!(
        capped_min_ef_line_with_flags(false, 85, 38, 138, false, true, true),
        capped_min_ef_line_with_flags(false, 85, 38, 138, false, true, false)
    );
    assert_eq!(
        capped_min_ef_line_with_flags(false, 85, 38, 138, true, true, true),
        capped_min_ef_line_with_flags(false, 85, 38, 138, true, true, false)
    );
    assert_eq!(
        min_ef_bonus_capped_with_flags(false, 85, 38, 138, 70, false, true, true),
        min_ef_bonus_capped_with_flags(false, 85, 38, 138, 70, false, true, false)
    );
    assert_eq!(
        min_ef_bonus_capped_with_flags(false, 85, 38, 138, 70, true, true, true),
        min_ef_bonus_capped_with_flags(false, 85, 38, 138, 70, true, true, false)
    );
    assert!(
        compute_fuel_lines_ext(false, 84, 138, 340, true, true).1
            < compute_fuel_lines_ext(false, 84, 138, 340, true, false).1
    );
    assert!(
        capped_min_ef_line_with_flags(false, 84, 46, 138, true, true, true)
            < capped_min_ef_line_with_flags(false, 84, 46, 138, true, true, false)
    );

    // On K=1 tanker fleet (fl=40, next_ds=157), burning 2 fuel for +1 udon at 19->17 becomes
    // profitable (+13_000 vs -66_000), while burning below starve=12 (11->9) stays rejected (-66_000).
    let terrain = vec![0i32; 5];
    let road_state = vec![0i32; 5];
    let cell_spot = [-1i32, 0, 1, -1, -1];
    let spot_cell = [1i32, 2];
    let spot_chain = [0i32, 0];
    let spot_stock = [2i32, 2];
    let build_tk_prob = |start_f: i32, use_lines: bool| {
        let mut p = SolverProblem::from_slices(
            5,
            1,
            10,
            40,
            2,
            1,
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
            &[0, 1],
            &[0, 4],
            &[start_f, 40],
            &[BitMask256::default(); 2],
            &[157],
            None,
            3.0,
            6.0,
            8,
            1,
        );
        let (stl, dl, sl) = compute_fuel_lines_ext(false, 40, 157, 157, true, use_lines);
        p.starve_fuel_line = stl;
        p.danger_fuel_line = dl;
        p.safe_fuel_line = sl;
        p
    };
    let p_base = build_tk_prob(20, false);
    let p_lines = build_tk_prob(20, true);
    let plan_hoard = pack_and_pad_plan(
        &p_base.grid,
        2,
        10,
        &[0, 4],
        &[vec![(0, 2), (1, 8)], vec![(1, 10)]],
    )
    .unwrap();
    let plan_udon = pack_and_pad_plan(
        &p_base.grid,
        2,
        10,
        &[0, 4],
        &[vec![(0, 2), (0, 2), (0, 5), (1, 4)], vec![(1, 10)]],
    )
    .unwrap();
    let tr_h = simulate_prob_trace(&p_lines, &plan_hoard);
    let tr_u = simulate_prob_trace(&p_lines, &plan_udon);
    assert!(tr_h.valid && tr_u.valid);
    assert_eq!((tr_h.udons, tr_h.end_fuels[0]), (1, 19));
    assert_eq!((tr_u.udons, tr_u.end_fuels[0]), (2, 17));
    assert_eq!(
        canonical_plan_score_with_flags(&p_base, &tr_u, true, false)
            - canonical_plan_score_with_flags(&p_base, &tr_h, true, false),
        -66_000
    );
    assert_eq!(
        canonical_plan_score_with_flags(&p_lines, &tr_u, true, true)
            - canonical_plan_score_with_flags(&p_lines, &tr_h, true, true),
        13_000
    );

    let p_starve = build_tk_prob(12, true);
    let tr_hs = simulate_prob_trace(&p_starve, &plan_hoard);
    let tr_us = simulate_prob_trace(&p_starve, &plan_udon);
    assert_eq!((tr_hs.end_fuels[0], tr_us.end_fuels[0]), (11, 9));
    assert_eq!(
        canonical_plan_score_with_flags(&p_starve, &tr_us, true, true)
            - canonical_plan_score_with_flags(&p_starve, &tr_hs, true, true),
        -66_000
    );
    // Timed tanker sweep must produce variants when time remains and exit empty when expired.
    assert!(!upgrade_tanker_sweep_and_chase_until(
        &p_lines,
        &plan_udon,
        Some(Instant::now() + Duration::from_millis(120)),
    )
    .is_empty());
    let expired_sw = Instant::now()
        .checked_sub(Duration::from_millis(1))
        .unwrap_or_else(Instant::now);
    assert!(
        upgrade_tanker_sweep_and_chase_until(&p_lines, &plan_udon, Some(expired_sw)).is_empty()
    );
}

#[test]
fn test_time_scale_scaling_monotonic() {
    assert_eq!(time_scale_factor(42_000.0, false), 1.0);
    assert_eq!(time_scale_factor(2_000.0, true), 1.0);
    assert_eq!(time_scale_factor(5_000.0, true), 1.0);
    assert!((time_scale_factor(15_000.0, true) - 3.0).abs() < 1e-9);
    assert!((time_scale_factor(30_000.0, true) - 6.0).abs() < 1e-9);
    assert_eq!(time_scale_factor(42_000.0, true), 8.0);

    assert_eq!(udon_beam_width_ext(10_000.0, true, false), 1_024);
    assert_eq!(udon_beam_width_ext(10_000.0, true, true), 2_048);
    assert_eq!(stage2_budget_cap_ms_ext(false, false, 10_000.0), 250.0);
    assert!(
        stage2_budget_cap_ms_ext(false, true, 6_000.0)
            > stage2_budget_cap_ms_ext(false, true, 1_500.0)
    );
}
