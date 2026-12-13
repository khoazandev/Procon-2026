use super::super::*;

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
    let variants = solo_terminal_variants(&prob, &wait, &base, &missing, SoloFlankFixes::default());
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

    let park = SoloFlankFixes { outlier_park: true, ..SoloFlankFixes::default() };
    {
        let vars_off = solo_terminal_variants(
            &prob, &base_plan, &tr_base, &BitMask256::default(), SoloFlankFixes::default(),
        );
        assert!(
            vars_off.iter().all(|vp| {
                let tr = simulate_prob_trace(&prob, vp);
                !tr.valid || (0..3).all(|a| hex_cell_dist(20, tr.end_cells[a], 58) > 6)
            }),
            "without outlier_park, outlier cell 58 must remain unguarded"
        );
    }

    let vars = {
        prob.matheuristic_mode = false;
        let vars_non_mh = solo_terminal_variants(
            &prob, &base_plan, &tr_base, &BitMask256::default(), SoloFlankFixes::resolve(false, false),
        );
        assert!(
            vars_non_mh.iter().all(|vp| {
                let tr = simulate_prob_trace(&prob, vp);
                !tr.valid || (0..3).all(|a| hex_cell_dist(20, tr.end_cells[a], 58) > 6)
            }),
            "when matheuristic_mode is false, outlier_park must not fire"
        );
        prob.matheuristic_mode = true;
        solo_terminal_variants(&prob, &base_plan, &tr_base, &BitMask256::default(), park)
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
        "solo_terminal_variants with outlier_park must emit a valid full-chain plan anchoring a patrol within hd <= 2 of outlier cell 58"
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
fn test_stage2_free_fuel_boost_until_honors_cutoff() {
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
    let base_plan = pack_and_pad_plan(
        &prob.grid,
        2,
        90,
        &cfg.agent_starts,
        &[vec![(0, 2), (0, 2), (0, 2), (1, 86)], vec![(1, 90)]],
    )
    .unwrap();

    let expired = Instant::now()
        .checked_sub(Duration::from_millis(1))
        .unwrap_or_else(Instant::now);
    assert!(stage2_free_fuel_boost_until(&prob, &base_plan, expired, 2026).is_none());
    assert!(
        stage2_free_fuel_boost_until(
            &prob,
            &base_plan,
            Instant::now() + Duration::from_millis(1),
            2026
        )
        .is_none()
    );

    let cutoff = Instant::now() + Duration::from_millis(120);
    let (boosted, sc, validated_at) =
        stage2_free_fuel_boost_until_scored(&prob, &base_plan, cutoff, 2026)
            .expect("stage2 boost should complete within live cutoff");
    let tr = simulate_prob_trace(&prob, &boosted);
    assert!(tr.valid);
    assert_eq!(tr.daily_chains, 2);
    assert_eq!(sc, canonical_plan_score(&prob, &tr));
    assert!(
        validated_at <= cutoff,
        "validated plan must finish by the absolute cutoff"
    );
}
