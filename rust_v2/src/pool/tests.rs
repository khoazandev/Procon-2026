use super::*;

#[test]
fn regression_stitcher_prefers_stock_available_after_three_visits() {
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(r#"{
        "map":{"width":7,"height":1,"cells":[[0,0,0,0,0,0,0]]},
        "agents":[0,1,2,3],"daySteps":[10],"fuelLimits":20,
        "players":1,"busyThreshold":2,"jammedThreshold":4,
        "spots":[{"brand":0,"pos":4,"stocks":3},{"brand":0,"pos":5,"stocks":3},{"brand":0,"pos":6,"stocks":1}]
    }"#).unwrap()).unwrap();
    let mask = BitMask256::default();
    let prob = SolverProblem::from_config(
        &cfg, &[0; 7], None, &cfg.spot_stock, &mask, &[0; 4],
        &cfg.agent_starts, &[20; 4], 1, 0,
    );
    let mut chain = mask;
    chain.set(0);
    let mut visited = mask;
    visited.set(0);
    visited.set(1);
    let mut cands: Vec<_> = (0..4)
        .map(|slot| {
            let mut col = make_emergency_wait_column(slot);
            col.spot_mask = visited;
            col.chain_mask = chain;
            col.udon_count = 2;
            vec![col]
        })
        .collect();
    let mut alternate = make_emergency_wait_column(3);
    alternate.spot_mask.set(2);
    alternate.chain_mask = chain;
    alternate.udon_count = 1;
    let exhausted = cands[3][0].clone();
    cands[3].resize(24, exhausted);
    cands[3].push(alternate);

    let mut ctx = StitchDfsCtx {
        prob: &prob,
        cands: &cands,
        suffix_chain_union: &[chain, chain, chain, chain, mask],
        suffix_max_sum_chains: &[4, 3, 2, 1, 0],
        suffix_max_udons: &[8, 6, 4, 2, 0],
        stock_limits: StockLimits::new(&cfg.spot_stock, 4),
        oracle_tbl: &[0; MAX_CELLS],
        shared_bound: &AtomicI64::new(-1),
        deadline: Instant::now() + Duration::from_secs(1),
        branch_cap: 1,
        combos_evaluated: 0,
        timed_out: false,
        best_new_chains: 0,
        best_daily_chains: 0,
        top_k: Vec::new(),
    };
    ctx.dfs(0, &mut [0; MAX_AGENTS], mask, &VisitLayers::default(), 0, 0,
        &mut [RefuelReqSpec::default(); MAX_AGENTS], 0);
    assert_eq!(ctx.top_k[0].udons, 7);
}

#[test]
fn test_exact_set_packing_stitcher_recombines_two_suboptimal_plans_into_4_chains() {
    use crate::grid::BitMask256;
    use crate::json::parse_json;
    use crate::sim::simulate_day_trace;
    use crate::solver::SolverProblem;
    use crate::wire::{decode_wire_plan, parse_match_config};

    // 6x3 plain grid, 2 patrols at (0,1)=6 and (5,1)=11, 4 chains:
    // West spots: (0,0)=0 [brand 0], (1,0)=1 [brand 1]
    // East spots: (5,0)=5 [brand 2], (4,0)=4 [brand 3]
    let cfg_json = parse_json(r#"{
      "map": {
        "width": 6,
        "height": 3,
        "cells": [
          [0, 0, 0, 0, 0, 0],
          [0, 0, 0, 0, 0, 0],
          [0, 0, 0, 0, 0, 0]
        ]
      },
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 1, "y": 0, "brand": 1, "stocks": 1},
        {"id": 2, "x": 5, "y": 0, "brand": 2, "stocks": 1},
        {"id": 3, "x": 4, "y": 0, "brand": 3, "stocks": 1}
      ],
      "agents": [6, 11],
      "daySteps": [8],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &[0, 0], &cfg.agent_starts, &[20, 20], 1, 1,
    );

    // Plan A: Patrol 0 from (0,1) odd row -> dir 1 to (0,0), dir 2 to (1,0), wait 4s; Patrol 1 waits [-8] -> 2 chains
    let plan_a = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![1, 2, -4], vec![-8]]).unwrap();
    // Plan B: Patrol 0 waits [-8]; Patrol 1 from (5,1) odd row -> dir 1 to (5,0), dir 5 to (4,0), wait 4s -> 2 chains
    let plan_b = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![-8], vec![1, 5, -4]]).unwrap();

    let mut pool = RoutePool::new(prob.num_patrols);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_a, SOURCE_ALNS) >= 1);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_b, SOURCE_BEAM_LOCAL) >= 1);

    let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 15.0)
        .expect("stitcher must find combined solution");
    assert_eq!(stitched.daily_chains, 4, "stitched plan must combine Patrol 0 (Plan A) + Patrol 1 (Plan B) = 4 chains");

    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &[0, 0], &cfg.agent_starts, &[20, 20], None, &stitched.plan, true,
    );
    assert!(tr.valid && tr.daily_chains == 4);
}

#[test]
fn test_bitor_and_popcount_256_matches_portable_across_words() {
    use crate::grid::SplitMix64;

    let mut a = BitMask256::default();
    let mut b = BitMask256::default();
    assert_eq!(bitor_and_popcount_256(&a, &b), (BitMask256::default(), 0));

    a.set(0);
    a.set(63);
    a.set(128);
    b.set(63);
    b.set(64);
    b.set(255);
    let (u, cnt) = bitor_and_popcount_256(&a, &b);
    assert_eq!(cnt, 5);
    assert!(u.get(0) && u.get(63) && u.get(64) && u.get(128) && u.get(255));

    let mut rng = SplitMix64::new(0x1234_5678);
    for _ in 0..64 {
        let m1 = BitMask256 {
            w: [rng.next_u64(), rng.next_u64(), rng.next_u64(), rng.next_u64()],
        };
        let m2 = BitMask256 {
            w: [rng.next_u64(), rng.next_u64(), rng.next_u64(), rng.next_u64()],
        };
        let mut exp = m1;
        exp.bitor_assign(&m2);
        let (got_m, got_c) = bitor_and_popcount_256(&m1, &m2);
        assert_eq!(got_m, exp);
        assert_eq!(got_c, exp.popcount());
    }
}

#[test]
fn test_single_refuel_window_extraction_and_tanker_synthesis_recombination() {
    use crate::json::parse_json;
    use crate::sim::simulate_day_trace;
    use crate::wire::{decode_wire_plan, parse_match_config};

    let cfg_json = parse_json(r#"{
      "map": {
        "width": 6,
        "height": 1,
        "cells": [[0, 0, 0, 0, 0, 0]]
      },
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 5, "y": 0, "brand": 1, "stocks": 1}
      ],
      "agents": [2, 3, 2],
      "daySteps": [10],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let roles = [0, 0, 1];
    let fuels = [1, 1, 20];
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, &fuels, 1, 1,
    );

    let plan_a = decode_wire_plan(
        &prob.grid,
        &cfg.agent_starts,
        &[vec![-1, 5, 5, -5], vec![-10], vec![-10]],
    ).unwrap();
    let plan_b = decode_wire_plan(
        &prob.grid,
        &cfg.agent_starts,
        &[vec![-10], vec![-4, 2, 2, -2], vec![2, -8]],
    ).unwrap();

    let mut pool = RoutePool::new(prob.num_patrols);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_a, SOURCE_ALNS) >= 1);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_b, SOURCE_ALNS) >= 1);

    assert!(pool.columns_for(0).iter().any(|c| c.need_refuel_count == 1 && c.req_cell == 2));
    assert!(pool.columns_for(1).iter().any(|c| c.need_refuel_count == 1 && c.req_cell == 3));

    let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 15.0).unwrap();
    assert_eq!(stitched.daily_chains, 2);

    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
    );
    assert!(tr.valid, "stitched tanker plan invalid: err={}", tr.error_code);
    assert_eq!(tr.daily_chains, 2);
}

#[test]
fn test_multi_stock_spot_oracle_bonus_and_zero_step_guards() {
    use crate::json::parse_json;
    use crate::sim::simulate_day_trace;
    use crate::wire::{decode_wire_plan, parse_match_config};

    let cfg_json = parse_json(r#"{
      "map": {
        "width": 4,
        "height": 1,
        "cells": [[0, 0, 0, 0]]
      },
      "spots": [
        {"id": 0, "x": 1, "y": 0, "brand": 0, "stocks": 2}
      ],
      "agents": [0, 2],
      "daySteps": [6, 10],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &[0, 0], &cfg.agent_starts, &[20, 20], 1, 1,
    );

    let plan_end1 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, -4], vec![5, -4]]).unwrap();
    let plan_end3 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, -4], vec![5, 2, 2]]).unwrap();

    let mut pool = RoutePool::new(prob.num_patrols);
    pool.insert_from_flat_plan(&prob, None, &plan_end1, SOURCE_SEEDER);
    pool.insert_from_flat_plan(&prob, None, &plan_end3, SOURCE_SEEDER);
    pool.prune_dominated(8);

    let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, Some(&[(3, 2_000_000)]), 15.0).unwrap();
    assert_eq!(stitched.udons, 2, "both patrols must harvest multi-stock spot (stocks=2)");
    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &[0, 0], &cfg.agent_starts, &[20, 20], None, &stitched.plan, true,
    );
    assert!(tr.valid && tr.end_cells[1] == 3);

    // Guard 1: day_steps == 0
    let mut cfg_zero = cfg.clone();
    cfg_zero.day_steps[0] = 0;
    let prob_zero = SolverProblem::from_config(
        &cfg_zero, &rs, None, &cfg_zero.spot_stock, &BitMask256::default(),
        &[0, 0], &cfg_zero.agent_starts, &[20, 20], 1, 1,
    );
    let pool_zero = RoutePool::new(prob_zero.num_patrols);
    let st_zero = ExactSetPackingStitcher::stitch_best(&prob_zero, None, &pool_zero, None, 5.0).unwrap();
    let tr_zero = simulate_day_trace(
        &prob_zero.grid, 0, 20, prob_zero.num_spots, prob_zero.num_agents,
        &prob_zero.cell_spot[..prob_zero.grid.n], &prob_zero.spot_chain[..prob_zero.num_spots],
        &prob_zero.spot_stock[..prob_zero.num_spots], &[0, 0], &cfg_zero.agent_starts, &[20, 20],
        None, &st_zero.plan, true,
    );
    assert!(tr_zero.valid);

    // Guard 2: num_patrols == 0 (all tankers)
    let prob_all_tk = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &[1, 1], &cfg.agent_starts, &[20, 20], 1, 1,
    );
    let pool_tk = RoutePool::new(prob_all_tk.num_patrols);
    let st_tk = ExactSetPackingStitcher::stitch_best(&prob_all_tk, None, &pool_tk, None, 5.0).unwrap();
    let tr_tk = simulate_day_trace(
        &prob_all_tk.grid, prob_all_tk.day_steps, 20, prob_all_tk.num_spots, prob_all_tk.num_agents,
        &prob_all_tk.cell_spot[..prob_all_tk.grid.n], &prob_all_tk.spot_chain[..prob_all_tk.num_spots],
        &prob_all_tk.spot_stock[..prob_all_tk.num_spots], &[1, 1], &cfg.agent_starts, &[20, 20],
        None, &st_tk.plan, true,
    );
    assert!(tr_tk.valid);
}

#[test]
fn test_out_of_latest_t_order_single_tanker_multi_refuel_stitching() {
    use crate::json::parse_json;
    use crate::sim::simulate_day_trace;
    use crate::wire::{decode_wire_plan, parse_match_config};

    // 1D plain grid (width=7, height=1, each move = 2 steps, 1 fuel):
    // Cell A = 2, Cell B = 4 -> t_steps(B, A) = t_steps(A, B) = 4.
    // Tanker (agent 2) starts at B = 4 at t = 0.
    // Patrol 0 (agent 0) starts at cell 1 (fuel = 1), harvests Spot 0 at cell 0, needs refuel at A = 2 in [10, 12] (latest_t = 12).
    // Patrol 1 (agent 1) starts at cell 5 (fuel = 1), harvests Spot 1 at cell 6, needs refuel at B = 4 in [5, 13] (latest_t = 13).
    // Visiting B at t = 5 then A at t = 10 satisfies both windows (5 + 4 = 9 <= 10),
    // whereas visiting tightest latest_t (A at t = 10) first fails A -> B (10 + 4 = 14 > 13).
    let cfg_json = parse_json(r#"{
      "map": {
        "width": 7,
        "height": 1,
        "cells": [[0, 0, 0, 0, 0, 0, 0]]
      },
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 6, "y": 0, "brand": 1, "stocks": 1}
      ],
      "agents": [1, 5, 4],
      "daySteps": [16],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let roles = [0, 0, 1];
    let fuels = [1, 1, 20];
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, &fuels, 1, 1,
    );
    assert_eq!(prob.t_steps(4, 2), 4);
    assert_eq!(prob.t_steps(2, 4), 4);

    let plan_a = decode_wire_plan(
        &prob.grid,
        &cfg.agent_starts,
        &[vec![-8, 2, -1, 5, 5, -1], vec![-16], vec![5, 5, -12]],
    ).unwrap();
    let plan_b = decode_wire_plan(
        &prob.grid,
        &cfg.agent_starts,
        &[vec![-16], vec![-3, 5, -7, 2, 2], vec![-16]],
    ).unwrap();

    let mut pool = RoutePool::new(prob.num_patrols);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_a, SOURCE_ALNS) >= 1);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_b, SOURCE_ALNS) >= 1);

    let col_p0 = pool.columns_for(0).iter().find(|c| c.udon_count == 1).expect("Patrol 0 refuel column");
    assert_eq!((col_p0.req_cell, col_p0.req_earliest_t, col_p0.req_latest_t), (2, 10, 12));
    let col_p1 = pool.columns_for(1).iter().find(|c| c.udon_count == 1).expect("Patrol 1 refuel column");
    assert_eq!((col_p1.req_cell, col_p1.req_earliest_t, col_p1.req_latest_t), (4, 5, 13));

    let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 20.0).unwrap();
    assert_eq!(
        stitched.daily_chains, 2,
        "1 tanker at B=4 must visit B at t=5 (latest_t=13) BEFORE A=2 at t=10 (latest_t=12)"
    );

    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
    );
    assert!(tr.valid, "stitched out-of-latest_t-order tanker plan invalid: err={}", tr.error_code);
    assert_eq!(tr.daily_chains, 2);
}

#[test]
fn test_prune_dominated_preserves_distinct_spot_mask_branches_for_same_chain() {
    use crate::json::parse_json;
    use crate::sim::simulate_day_trace;
    use crate::wire::{decode_wire_plan, parse_match_config};

    let cfg_json = parse_json(r#"{
      "map": {
        "width": 5,
        "height": 1,
        "cells": [[0, 0, 0, 0, 0]]
      },
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 3, "y": 0, "brand": 0, "stocks": 1}
      ],
      "agents": [2, 4],
      "daySteps": [10],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &[0, 0], &cfg.agent_starts, &[20, 20], 1, 1,
    );

    let plan_p0_s2 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, 5, -6], vec![-10]]).unwrap();
    let plan_p0_s1 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![5, 5, 2, 2, -2], vec![-10]]).unwrap();
    let plan_p1_s2 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![-10], vec![5, -8]]).unwrap();

    let mut pool = RoutePool::new(prob.num_patrols);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_p0_s2, SOURCE_SEEDER) >= 1);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_p0_s1, SOURCE_ALNS) >= 1);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_p1_s2, SOURCE_BEAM_LOCAL) >= 1);

    pool.prune_dominated(16);

    assert!(
        pool.columns_for(0).iter().any(|c| c.spot_mask.get(0)),
        "prune_dominated must preserve slower branch spot s1 (spot_mask={{0}})"
    );
    assert!(
        pool.columns_for(0).iter().any(|c| c.spot_mask.get(1)),
        "prune_dominated must preserve faster branch spot s2 (spot_mask={{1}})"
    );

    let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 15.0).unwrap();
    assert_eq!(stitched.udons, 2, "stitcher must assign P0->s1 and P1->s2 for 2 udons");

    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &[0, 0], &cfg.agent_starts, &[20, 20], None, &stitched.plan, true,
    );
    assert!(tr.valid && tr.udons == 2);
}

#[test]
fn test_stitch_best_matches_exhaustive_oracle_with_stock_and_tanker() {
    use crate::json::parse_json;
    use crate::sim::simulate_day_trace;
    use crate::wire::{decode_wire_plan, parse_match_config};

    // 9x1 grid, 3 patrols (cells 1, 4, 7) + 1 tanker (cell 4):
    // Spots: s0@0(brand 0, stock 1), s1@2(brand 1, stock 2), s2@6(brand 2, stock 1), s3@8(brand 3, stock 1).
    // P0(fuel=2) and P1(fuel=2) have west refuel routes around cell 2 (early window),
    // while P2(fuel=1) has a tight east refuel route at cell 8 (t=8) requiring direct tanker dispatch.
    // Exhaustive brute-force over all combinations verifies stock contention + tanker feasibility + strict replay.
    let cfg_json = parse_json(r#"{
      "map": {
        "width": 9,
        "height": 1,
        "cells": [[0, 0, 0, 0, 0, 0, 0, 0, 0]]
      },
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 2, "y": 0, "brand": 1, "stocks": 2},
        {"id": 2, "x": 6, "y": 0, "brand": 2, "stocks": 1},
        {"id": 3, "x": 8, "y": 0, "brand": 3, "stocks": 1}
      ],
      "agents": [1, 4, 7, 4],
      "daySteps": [14],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let roles = [0, 0, 0, 1];
    let fuels = [2, 2, 1, 20];

    let mut match_already_done = BitMask256::default();
    match_already_done.set(1);

    for (case_idx, match_mask) in [BitMask256::default(), match_already_done].into_iter().enumerate() {
        let prob = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &match_mask,
            &roles, &cfg.agent_starts, &fuels, 1, 1,
        );

        let plans = vec![
            // P0->s0 (no refuel), P1->s1 (no refuel), P2->s3 (no refuel)
            decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![5, -12], vec![5, 5, -10], vec![2, -12], vec![-14]]).unwrap(),
            // P0->s1 (no refuel), P1->s2 (no refuel), P2->s2 (no refuel)
            decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, -12], vec![2, 2, -10], vec![5, -12], vec![-14]]).unwrap(),
            // P0->s1->s0 (refuel @2, tanker visits cell 2), P1->wait, P2->wait
            decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, -2, 5, 5, -6], vec![-14], vec![-14], vec![5, 5, -10]]).unwrap(),
            // P0->wait, P1->s1->s0 (refuel @2, tanker visits cell 2), P2->s3->s2 (refuel @8, tanker visits cell 8)
            decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![-14], vec![5, 5, 5, 5, -6], vec![-4, 2, -2, 5, 5, -2], vec![2, 2, 2, 2, -6]]).unwrap(),
        ];

        let mut raw_pool = RoutePool::new(prob.num_patrols);
        for pl in &plans {
            raw_pool.insert_from_flat_plan(&prob, None, pl, SOURCE_ALNS);
        }
        let mut pool = RoutePool::new(prob.num_patrols);
        for p in 0..prob.num_patrols {
            let mut cols: Vec<PatrolColumn> = raw_pool
                .columns_for(p)
                .iter()
                .filter(|c| c.udon_count > 0)
                .cloned()
                .collect();
            cols.sort_unstable_by(|a, b| {
                b.chain_mask
                    .popcount()
                    .cmp(&a.chain_mask.popcount())
                    .then_with(|| b.udon_count.cmp(&a.udon_count))
                    .then_with(|| b.need_refuel_count.cmp(&a.need_refuel_count))
            });
            for col in cols.into_iter().take(3) {
                pool.insert(col);
            }
        }
        let cands: Vec<Vec<PatrolColumn>> = (0..prob.num_patrols)
            .map(|p| pool.columns_for(p).to_vec())
            .collect();
        let total_cols: usize = cands.iter().map(|v| v.len()).sum();
        assert!(total_cols <= 14, "case {}: total_cols={} must stay <= 14", case_idx, total_cols);
        assert!(cands.iter().all(|v| v.len() >= 3));

        let stock_limits = StockLimits::new(&prob.spot_stock[..prob.num_spots], prob.num_patrols);
        let mut oracle_bb_best: Option<(i32, i32, i32)> = None;
        let mut oracle_strict_best: Option<(i32, i32, i32, i64)> = None;

        for (i0, c0) in cands[0].iter().enumerate() {
            for (i1, c1) in cands[1].iter().enumerate() {
                for (i2, c2) in cands[2].iter().enumerate() {
                    let mut reqs = [RefuelReqSpec::default(); MAX_AGENTS];
                    let mut rc = 0usize;
                    for (p_slot, col) in [(0usize, c0), (1usize, c1), (2usize, c2)] {
                        if col.need_refuel_count > 0 {
                            reqs[rc] = make_refuel_req_spec(&prob, p_slot, col);
                            rc += 1;
                        }
                    }
                    if rc > 0 && !check_tankers_feasible(&prob, &reqs[..rc]) {
                        continue;
                    }
                    let mut ch = c0.chain_mask;
                    ch.bitor_assign(&c1.chain_mask);
                    ch.bitor_assign(&c2.chain_mask);
                    let new_c = ch.popcount_andnot(&prob.match_chain_mask);
                    let daily_c = ch.popcount();
                    let mut visits = VisitLayers::default();
                    let mut udons = i32::from(c0.udon_count);
                    stock_limits.record(&mut visits, &c0.spot_mask, 0);
                    udons += i32::from(c1.udon_count) - stock_limits.duplicates(&visits, &c1.spot_mask, 1);
                    stock_limits.record(&mut visits, &c1.spot_mask, 1);
                    udons += i32::from(c2.udon_count) - stock_limits.duplicates(&visits, &c2.spot_mask, 2);
                    let bb_key = (new_c, daily_c, udons);
                    if oracle_bb_best.map_or(true, |b| bb_key > b) {
                        oracle_bb_best = Some(bb_key);
                    }

                    let mut sel = [0u16; MAX_AGENTS];
                    sel[0] = i0 as u16;
                    sel[1] = i1 as u16;
                    sel[2] = i2 as u16;
                    for eod in [false, true] {
                        if let Some(plan) = synthesize_stitched_flat_plan(&prob, &cands, &sel, eod) {
                            let tr = simulate_day_trace(
                                &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
                                &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
                                &roles, &cfg.agent_starts, &fuels, None, &plan, true,
                            );
                            if tr.valid && tr.error_code == 0 {
                                let sc = canonical_plan_score(&prob, &tr);
                                let mut tr_chains = prob.match_chain_mask;
                                // strictly verify daily/new chains & udons + canonical_score
                                let _ = &mut tr_chains;
                                let key = (
                                    tr.daily_chains, // daily_chains covers match + new consistently
                                    tr.udons,
                                    new_c.min(tr.daily_chains), // proxy tie-free check via sc below
                                    sc,
                                );
                                if oracle_strict_best.map_or(true, |b| (tr.daily_chains, tr.udons, sc) > (b.0, b.1, b.3)) {
                                    oracle_strict_best = Some(key);
                                }
                            }
                        }
                    }
                }
            }
        }

        let oracle_bb = oracle_bb_best.expect("at least one feasible combo");
        let oracle_strict = oracle_strict_best.expect("at least one strictly valid plan");
        assert_eq!(oracle_bb.1, 4, "case {}: oracle must cover all 4 daily chains", case_idx);

        let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 100.0).unwrap();
        let tr = simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
        );
        assert!(tr.valid && tr.error_code == 0, "case {}: strict replay failed err={}", case_idx, tr.error_code);
        assert_eq!(stitched.daily_chains, oracle_strict.0, "case {} daily_chains", case_idx);
        assert_eq!(stitched.udons, oracle_strict.1, "case {} udons", case_idx);
        assert_eq!(stitched.canonical_score, oracle_strict.3, "case {} canonical_score", case_idx);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reference_stitch_dfs_3043e14(
    ctx: &mut StitchDfsCtx<'_>,
    p: usize,
    sel: &mut [u16; MAX_AGENTS],
    curr_chains: BitMask256,
    visits: &VisitLayers,
    curr_udons: i32,
    curr_tie: i64,
    reqs: &mut [RefuelReqSpec; MAX_AGENTS],
    req_cnt: usize,
) {
    if ctx.timed_out {
        return;
    }
    if p == ctx.prob.num_patrols {
        ctx.combos_evaluated += 1;
        if (ctx.combos_evaluated & 127) == 0 {
            ctx.sync_global_bound();
            if Instant::now() >= ctx.deadline {
                ctx.timed_out = true;
            }
        }
        let daily_c = curr_chains.popcount();
        let new_c = curr_chains.popcount_andnot(&ctx.prob.match_chain_mask);
        ctx.push_leaf(TopCombo {
            sel: *sel,
            new_chains: new_c,
            daily_chains: daily_c,
            udons: curr_udons,
            tie_val: curr_tie,
        });
        return;
    }

    ctx.sync_global_bound();
    let cur_daily = curr_chains.popcount();
    let (max_union, union_daily) =
        bitor_and_popcount_256(&curr_chains, &ctx.suffix_chain_union[p]);
    let max_daily = union_daily.min(cur_daily + ctx.suffix_max_sum_chains[p]);
    let max_new = max_union.popcount_andnot(&ctx.prob.match_chain_mask);
    if max_new < ctx.best_new_chains
        || (max_new == ctx.best_new_chains && max_daily < ctx.best_daily_chains)
    {
        return;
    }
    if ctx.top_k.len() == 12
        && ctx.top_k[11].new_chains == ctx.best_new_chains
        && ctx.top_k[11].daily_chains == ctx.best_daily_chains
        && max_new == ctx.best_new_chains
        && max_daily == ctx.best_daily_chains
        && curr_udons + ctx.suffix_max_udons[p] < ctx.top_k[11].udons
    {
        return;
    }

    let shard = &ctx.cands[p];
    let mut curr_or_match = curr_chains;
    curr_or_match.bitor_assign(&ctx.prob.match_chain_mask);
    let mut ord = [((0, 0, 0), 0u16); STITCH_POOL_CAP];
    let mut ord_len = 0usize;
    for (ci, col) in shard.iter().enumerate().take(STITCH_POOL_CAP) {
        let mn = col.chain_mask.popcount_andnot(&curr_or_match);
        let md = col.chain_mask.popcount_andnot(&curr_chains);
        let marginal_udons =
            i32::from(col.udon_count) - ctx.stock_limits.duplicates(visits, &col.spot_mask, p);
        ord[ord_len] = ((mn, md, marginal_udons), ci as u16);
        ord_len += 1;
    }
    ord[..ord_len].sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let lim = ord_len.min(ctx.branch_cap);

    for &((_, _, marginal_udons), ci_u16) in &ord[..lim] {
        let ci = ci_u16 as usize;
        let col = &shard[ci];
        if ctx.timed_out {
            break;
        }
        ctx.combos_evaluated += 1;
        if (ctx.combos_evaluated & 255) == 0 && Instant::now() >= ctx.deadline {
            ctx.timed_out = true;
            break;
        }
        let mut next_req_cnt = req_cnt;
        if col.need_refuel_count > 0 {
            reqs[req_cnt] = make_refuel_req_spec(ctx.prob, p, col);
            next_req_cnt += 1;
            if !check_tankers_feasible(ctx.prob, &reqs[..next_req_cnt]) {
                continue;
            }
        }
        let (next_chains, _) = bitor_and_popcount_256(&curr_chains, &col.chain_mask);
        let next_udons = curr_udons + marginal_udons;
        let mut next_visits;
        let next_visits =
            if ctx.stock_limits.max_binding_capacity > 0 && p + 1 < ctx.prob.num_patrols {
                next_visits = *visits;
                ctx.stock_limits.record(&mut next_visits, &col.spot_mask, p);
                &next_visits
            } else {
                visits
            };
        let ec = col.end_cell as usize;
        let ob = if ec < MAX_CELLS { ctx.oracle_tbl[ec] } else { 0 };
        let next_tie = curr_tie + (col.continuation_val - col.road_risk_cost) + ob;
        sel[p] = ci as u16;
        reference_stitch_dfs_3043e14(
            ctx,
            p + 1,
            sel,
            next_chains,
            next_visits,
            next_udons,
            next_tie,
            reqs,
            next_req_cnt,
        );
    }
}

#[test]
fn test_stitch_dfs_optimized_matches_reference_exact_parity() {
    use crate::json::parse_json;
    use crate::wire::parse_match_config;

    // Deterministic parity suite covering:
    // - np = 3 and np = 4 patrols + 1 tanker with conflicting time windows (~50% failure rate)
    // - binding stock = 1, 2, 3 across patrols
    // - > 24 candidates per patrol so branch_cap = 8, 24, 64, 128 triggers partial selection & cutoffs
    // - identical (mn, md, marginal_udons) columns with distinct tie_val (stresses == w_key tie-break)
    let cfg_json = parse_json(r#"{
      "map": {"width": 12, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0,0,0,0]]},
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 1, "y": 0, "brand": 1, "stocks": 2},
        {"id": 2, "x": 2, "y": 0, "brand": 2, "stocks": 3},
        {"id": 3, "x": 3, "y": 0, "brand": 3, "stocks": 1},
        {"id": 4, "x": 4, "y": 0, "brand": 4, "stocks": 2},
        {"id": 5, "x": 5, "y": 0, "brand": 5, "stocks": 4},
        {"id": 6, "x": 6, "y": 0, "brand": 6, "stocks": 1},
        {"id": 7, "x": 7, "y": 0, "brand": 7, "stocks": 2}
      ],
      "agents": [0, 3, 6, 9, 5],
      "daySteps": [30],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let mut match_mask = BitMask256::default();
    match_mask.set(0);
    match_mask.set(4);

    let mut oracle_tbl = [0i64; MAX_CELLS];
    for c in 0..cfg.num_cells {
        oracle_tbl[c] = ((c as i64) * 37) % 111;
    }

    for (np, col_counts, cap_schedules) in [
        (3usize, vec![12usize, 14, 30], vec![vec![8], vec![24], vec![8, 24, 64, 128]]),
        (4usize, vec![6usize, 8, 12, 28], vec![vec![8], vec![24], vec![8, 24]]),
    ] {
        let mut cfg_np = cfg.clone();
        cfg_np.num_agents = np + 1;
        cfg_np.agent_starts.truncate(np + 1);
        let mut roles = vec![0i32; np];
        roles.push(1);
        let fuels = vec![20i32; np + 1];
        let prob = SolverProblem::from_config(
            &cfg_np, &rs, None, &cfg_np.spot_stock, &match_mask,
            &roles, &cfg_np.agent_starts, &fuels, 1, 0,
        );

        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15 ^ (np as u64);
        let mut next_u64 = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut cands: Vec<Vec<PatrolColumn>> = Vec::with_capacity(np);
        for (p, &cnt) in col_counts.iter().enumerate() {
            let mut v = Vec::with_capacity(cnt);
            for ci in 0..cnt {
                let mut col = make_emergency_wait_column(p as u8);
                // Force frequent duplicate (spot_mask, chain_mask) on penultimate slot to exercise == w_key tie-breaking
                let pat_idx = if p + 1 == np && (ci % 3) != 0 { ci / 3 } else { ci };
                let s_a = (pat_idx + p * 2 + (next_u64() as usize % 3)) % cfg.num_spots;
                let s_b = (s_a + 1 + (pat_idx % 4)) % cfg.num_spots;
                col.spot_mask.set(s_a as i32);
                col.spot_mask.set(s_b as i32);
                col.chain_mask.set(prob.spot_chain[s_a]);
                col.chain_mask.set(prob.spot_chain[s_b]);
                col.udon_count = 2 + ((pat_idx % 3) as u16);
                col.end_cell = ((ci * 5 + p) % cfg.num_cells) as u16;
                col.continuation_val = 1000 + (p as i64) * 50 + (ci as i64) * 19;
                col.road_risk_cost = ((ci * 7) % 13) as i64;
                col.steps_used = 24;
                // ~50% refuel columns, some overlapping/tight windows to trigger tanker rejections
                if (ci & 1) == 1 {
                    col.need_refuel_count = 1;
                    col.req_cell = if (ci % 4) == 1 { 0 } else { 11 };
                    col.req_earliest_t = 4 + ((ci as u16 * 3) % 12);
                    col.req_latest_t = col.req_earliest_t + ((ci as u16) % 5);
                }
                v.push(col);
            }
            cands.push(v);
        }

        let mut suffix_chain_union = vec![BitMask256::default(); np + 1];
        let mut suffix_max_sum_chains = vec![0i32; np + 1];
        let mut suffix_max_udons = vec![0i32; np + 1];
        for p in (0..np).rev() {
            let mut u = suffix_chain_union[p + 1];
            let mut max_c = 0i32;
            let mut max_u = 0i32;
            for c in &cands[p] {
                u.bitor_assign(&c.chain_mask);
                max_c = max_c.max(c.chain_mask.popcount());
                max_u = max_u.max(i32::from(c.udon_count));
            }
            suffix_chain_union[p] = u;
            suffix_max_sum_chains[p] = suffix_max_sum_chains[p + 1] + max_c;
            suffix_max_udons[p] = suffix_max_udons[p + 1] + max_u;
        }
        let stock_limits = StockLimits::new(&prob.spot_stock[..prob.num_spots], np);

        for caps in cap_schedules {
            let sb_ref = AtomicI64::new(-1);
            let sb_opt = AtomicI64::new(-1);
            let mut ctx_ref = StitchDfsCtx {
                prob: &prob,
                cands: &cands,
                suffix_chain_union: &suffix_chain_union,
                suffix_max_sum_chains: &suffix_max_sum_chains,
                suffix_max_udons: &suffix_max_udons,
                stock_limits,
                oracle_tbl: &oracle_tbl,
                shared_bound: &sb_ref,
                deadline: Instant::now() + Duration::from_secs(60),
                branch_cap: STITCH_POOL_CAP,
                combos_evaluated: 0,
                timed_out: false,
                best_new_chains: -1,
                best_daily_chains: -1,
                top_k: Vec::with_capacity(12),
            };
            let mut ctx_opt = StitchDfsCtx {
                prob: &prob,
                cands: &cands,
                suffix_chain_union: &suffix_chain_union,
                suffix_max_sum_chains: &suffix_max_sum_chains,
                suffix_max_udons: &suffix_max_udons,
                stock_limits,
                oracle_tbl: &oracle_tbl,
                shared_bound: &sb_opt,
                deadline: Instant::now() + Duration::from_secs(60),
                branch_cap: STITCH_POOL_CAP,
                combos_evaluated: 0,
                timed_out: false,
                best_new_chains: -1,
                best_daily_chains: -1,
                top_k: Vec::with_capacity(12),
            };

            for &cap in &caps {
                ctx_ref.branch_cap = cap;
                reference_stitch_dfs_3043e14(
                    &mut ctx_ref,
                    0,
                    &mut [0u16; MAX_AGENTS],
                    BitMask256::default(),
                    &VisitLayers::default(),
                    0,
                    0,
                    &mut [RefuelReqSpec::default(); MAX_AGENTS],
                    0,
                );
                ctx_opt.branch_cap = cap;
                ctx_opt.dfs(
                    0,
                    &mut [0u16; MAX_AGENTS],
                    BitMask256::default(),
                    &VisitLayers::default(),
                    0,
                    0,
                    &mut [RefuelReqSpec::default(); MAX_AGENTS],
                    0,
                );
            }

            assert_eq!(ctx_opt.best_new_chains, ctx_ref.best_new_chains, "np={} caps={:?}", np, caps);
            assert_eq!(ctx_opt.best_daily_chains, ctx_ref.best_daily_chains, "np={} caps={:?}", np, caps);
            let ref_keyed: Vec<_> = ctx_ref.top_k.iter()
                .map(|c| (c.sel[..np].to_vec(), c.new_chains, c.daily_chains, c.udons, c.tie_val))
                .collect();
            let opt_keyed: Vec<_> = ctx_opt.top_k.iter()
                .map(|c| (c.sel[..np].to_vec(), c.new_chains, c.daily_chains, c.udons, c.tie_val))
                .collect();
            assert_eq!(opt_keyed, ref_keyed, "np={} caps={:?} top_k parity mismatch", np, caps);
        }
    }
}

struct RefDfsGuard(bool);
impl RefDfsGuard {
    fn set(val: bool) -> Self {
        let prev = TEST_USE_REF_DFS.with(|c| {
            let p = c.get();
            c.set(val);
            p
        });
        Self(prev)
    }
}
impl Drop for RefDfsGuard {
    fn drop(&mut self) {
        TEST_USE_REF_DFS.with(|c| c.set(self.0));
    }
}

fn write_w5_counterexample_json(seed: u64, np: usize, nt: usize, caps: &[usize], ref_top_k: &[TopCombo], opt_top_k: &[TopCombo]) {
    let dir = std::path::Path::new(r"C:\Users\Lenovo\Desktop\Procon-2026\.bench\agy-research\20261201-six-cli\packing\results");
    let _ = std::fs::create_dir_all(dir);
    let fmt_tk = |v: &[TopCombo]| -> String {
        let items: Vec<String> = v.iter().map(|c| {
            format!(
                "{{\"sel\":{:?},\"nc\":{},\"dc\":{},\"udons\":{},\"tie_val\":{}}}",
                &c.sel[..np], c.new_chains, c.daily_chains, c.udons, c.tie_val
            )
        }).collect();
        format!("[{}]", items.join(","))
    };
    let body = format!(
        "{{\"seed\":{},\"np\":{},\"nt\":{},\"caps\":{:?},\"ref_top_k\":{},\"opt_top_k\":{}}}\n",
        seed, np, nt, caps, fmt_tk(ref_top_k), fmt_tk(opt_top_k)
    );
    let _ = std::fs::write(dir.join(format!("w5_counterexample_{}.json", seed)), body);
}

fn assert_flat_plan_eq(a: &FlatPlan, b: &FlatPlan, na: usize, ctx_msg: &str) {
    assert_eq!(&a.offsets[..=na], &b.offsets[..=na], "{}: offsets mismatch", ctx_msg);
    assert_eq!(a.total_len, b.total_len, "{}: total_len mismatch", ctx_msg);
    let tl = a.total_len;
    assert_eq!(&a.kinds[..tl], &b.kinds[..tl], "{}: kinds mismatch", ctx_msg);
    assert_eq!(&a.vals[..tl], &b.vals[..tl], "{}: vals mismatch", ctx_msg);
}

fn assert_stitch_best_end_to_end_parity(
    prob: &SolverProblem,
    pool: &RoutePool,
    oracle: Option<&[(u16, i64)]>,
    label: &str,
) -> StitchResult {
    let ref_res = {
        let _g = RefDfsGuard::set(true);
        ExactSetPackingStitcher::stitch_best(prob, None, pool, oracle, 60_000.0)
            .unwrap_or_else(|| panic!("{}: ref stitch_best returned None", label))
    };
    let opt_res = {
        let _g = RefDfsGuard::set(false);
        ExactSetPackingStitcher::stitch_best(prob, None, pool, oracle, 60_000.0)
            .unwrap_or_else(|| panic!("{}: opt stitch_best returned None", label))
    };

    assert_eq!(opt_res.daily_chains, ref_res.daily_chains, "{}: daily_chains", label);
    assert_eq!(opt_res.udons, ref_res.udons, "{}: udons", label);
    assert_eq!(opt_res.canonical_score, ref_res.canonical_score, "{}: canonical_score", label);
    assert_flat_plan_eq(&opt_res.plan, &ref_res.plan, prob.num_agents, &format!("{}: plan", label));
    assert_eq!(opt_res.alt_plans.len(), ref_res.alt_plans.len(), "{}: alt_plans len", label);
    for (idx, (oa, ra)) in opt_res.alt_plans.iter().zip(ref_res.alt_plans.iter()).enumerate() {
        assert_flat_plan_eq(oa, ra, prob.num_agents, &format!("{}: alt[{}]", label, idx));
    }

    let wire_ref = crate::wire::encode_wire_plan(prob.num_agents, &ref_res.plan);
    let wire_opt = crate::wire::encode_wire_plan(prob.num_agents, &opt_res.plan);
    assert_eq!(wire_opt, wire_ref, "{}: wire actions mismatch", label);

    let tr = crate::sim::simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &prob.agent_type[..prob.num_agents], &prob.agent_cell[..prob.num_agents], &prob.agent_fuel[..prob.num_agents],
        Some(&prob.agent_daily_coll[..prob.num_agents]), &opt_res.plan, true,
    );
    assert!(tr.valid && tr.error_code == 0, "{}: strict replay invalid err={}", label, tr.error_code);
    assert_eq!(tr.daily_chains, opt_res.daily_chains, "{}: trace daily_chains", label);
    assert_eq!(tr.udons, opt_res.udons, "{}: trace udons", label);
    opt_res
}

#[test]
fn test_w5_parity_fuzz_topk_exact_same_cap_no_deadline() {
    use crate::json::parse_json;
    use crate::wire::parse_match_config;

    let cfg_json = parse_json(r#"{
      "map": {"width": 16, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]]},
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 1, "y": 0, "brand": 1, "stocks": 2},
        {"id": 2, "x": 2, "y": 0, "brand": 2, "stocks": 3},
        {"id": 3, "x": 3, "y": 0, "brand": 3, "stocks": 0},
        {"id": 4, "x": 4, "y": 0, "brand": 4, "stocks": 5},
        {"id": 5, "x": 5, "y": 0, "brand": 5, "stocks": 1},
        {"id": 6, "x": 6, "y": 0, "brand": 6, "stocks": 2},
        {"id": 7, "x": 7, "y": 0, "brand": 7, "stocks": 4},
        {"id": 8, "x": 8, "y": 0, "brand": 8, "stocks": 1},
        {"id": 9, "x": 9, "y": 0, "brand": 9, "stocks": 2},
        {"id": 10, "x": 10, "y": 0, "brand": 10, "stocks": 3},
        {"id": 11, "x": 11, "y": 0, "brand": 11, "stocks": 2}
      ],
      "agents": [0, 3, 6, 9, 12, 5, 10],
      "daySteps": [32],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];

    for seed_idx in 0u64..300 {
        let np = 2 + (seed_idx as usize % 4);
        let nt = 1 + ((seed_idx as usize / 4) % 2);
        let mut cfg_s = cfg.clone();
        cfg_s.num_agents = np + nt;
        cfg_s.agent_starts = (0..np).map(|p| ((p * 3) % cfg.num_cells) as i32)
            .chain((0..nt).map(|t| if t == 0 { 4 } else { 11 }))
            .collect();
        let mut roles = vec![0i32; np];
        roles.extend(std::iter::repeat(1i32).take(nt));
        let fuels = vec![20i32; np + nt];

        let mut state = 0x517cc1b7_2722_0a95u64 ^ seed_idx.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut next_u64 = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let mut match_mask = BitMask256::default();
        if (seed_idx % 3) != 0 {
            let m0 = (next_u64() as usize) % cfg.num_spots;
            let m1 = (m0 + 3) % cfg.num_spots;
            match_mask.set(prob_chain_idx(&cfg, m0));
            match_mask.set(prob_chain_idx(&cfg, m1));
        }

        let prob = SolverProblem::from_config(
            &cfg_s, &rs, None, &cfg_s.spot_stock, &match_mask,
            &roles, &cfg_s.agent_starts, &fuels, 1, 0,
        );

        let mut oracle_tbl = [0i64; MAX_CELLS];
        if (seed_idx & 1) == 1 {
            for c in 0..cfg.num_cells {
                oracle_tbl[c] = ((next_u64() % 200) as i64) - 50;
            }
        }

        let counts: Vec<usize> = match np {
            2 => vec![28, 30],
            3 => vec![10, 12, 26],
            4 => vec![6, 9, 9, 26],
            _ => vec![4, 4, 5, 6, 26],
        };
        let mut cands: Vec<Vec<PatrolColumn>> = Vec::with_capacity(np);
        for (p, &cnt) in counts.iter().enumerate() {
            let mut v = Vec::with_capacity(cnt);
            for ci in 0..cnt {
                let mut col = make_emergency_wait_column(p as u8);
                // Force frequent duplicate (spot_mask, chain_mask, udon_count) keys across columns
                let base_pat = if ci % 3 != 0 { ci / 3 } else { ci };
                let s_a = (base_pat + p * 3 + (next_u64() as usize % 2)) % cfg.num_spots;
                let s_b = (s_a + 1 + (base_pat % 5)) % cfg.num_spots;
                let s_c = (s_b + 2 + ((seed_idx as usize + base_pat) % 4)) % cfg.num_spots;
                col.spot_mask.set(s_a as i32);
                col.spot_mask.set(s_b as i32);
                col.chain_mask.set(prob.spot_chain[s_a]);
                col.chain_mask.set(prob.spot_chain[s_b]);
                if (base_pat & 1) == 1 {
                    col.spot_mask.set(s_c as i32);
                    col.chain_mask.set(prob.spot_chain[s_c]);
                    col.udon_count = 3 + ((base_pat % 2) as u16);
                } else {
                    col.udon_count = 2;
                }
                // Half of duplicate groups also share identical tie_val, half differ
                if ci % 6 < 3 {
                    col.end_cell = ((base_pat * 3 + p) % cfg.num_cells) as u16;
                    col.continuation_val = 1000 + (base_pat as i64) * 31;
                    col.road_risk_cost = ((base_pat * 5) % 11) as i64;
                } else {
                    col.end_cell = ((ci * 5 + p) % cfg.num_cells) as u16;
                    col.continuation_val = 1000 + (ci as i64) * 19;
                    col.road_risk_cost = ((ci * 7) % 13) as i64;
                }
                col.steps_used = 24;
                if (next_u64() % 2) == 1 {
                    col.need_refuel_count = 1;
                    col.req_cell = match (ci + p + seed_idx as usize) % 4 {
                        0 => 0,
                        1 => 15,
                        2 => 4,
                        _ => 11,
                    };
                    let et = 4 + (((next_u64() as u16) % 12));
                    col.req_earliest_t = et;
                    col.req_latest_t = et + ((next_u64() as u16) % 6);
                }
                v.push(col);
            }
            cands.push(v);
        }

        let mut suffix_chain_union = vec![BitMask256::default(); np + 1];
        let mut suffix_max_sum_chains = vec![0i32; np + 1];
        let mut suffix_max_udons = vec![0i32; np + 1];
        for p in (0..np).rev() {
            let mut u = suffix_chain_union[p + 1];
            let mut max_c = 0i32;
            let mut max_u = 0i32;
            for c in &cands[p] {
                u.bitor_assign(&c.chain_mask);
                max_c = max_c.max(c.chain_mask.popcount());
                max_u = max_u.max(i32::from(c.udon_count));
            }
            suffix_chain_union[p] = u;
            suffix_max_sum_chains[p] = suffix_max_sum_chains[p + 1] + max_c;
            suffix_max_udons[p] = suffix_max_udons[p + 1] + max_u;
        }
        let stock_limits = StockLimits::new(&prob.spot_stock[..prob.num_spots], np);
        let far_deadline = Instant::now() + Duration::from_secs(3600);

        for caps in [vec![8usize], vec![24usize], vec![8usize, 24, 64, 128]] {
            let sb_ref = AtomicI64::new(-1);
            let sb_opt = AtomicI64::new(-1);
            let mut ctx_ref = StitchDfsCtx {
                prob: &prob, cands: &cands,
                suffix_chain_union: &suffix_chain_union,
                suffix_max_sum_chains: &suffix_max_sum_chains,
                suffix_max_udons: &suffix_max_udons,
                stock_limits, oracle_tbl: &oracle_tbl,
                shared_bound: &sb_ref, deadline: far_deadline,
                branch_cap: STITCH_POOL_CAP, combos_evaluated: 0, timed_out: false,
                best_new_chains: -1, best_daily_chains: -1,
                top_k: Vec::with_capacity(12),
            };
            let mut ctx_opt = StitchDfsCtx {
                prob: &prob, cands: &cands,
                suffix_chain_union: &suffix_chain_union,
                suffix_max_sum_chains: &suffix_max_sum_chains,
                suffix_max_udons: &suffix_max_udons,
                stock_limits, oracle_tbl: &oracle_tbl,
                shared_bound: &sb_opt, deadline: far_deadline,
                branch_cap: STITCH_POOL_CAP, combos_evaluated: 0, timed_out: false,
                best_new_chains: -1, best_daily_chains: -1,
                top_k: Vec::with_capacity(12),
            };

            for &cap in &caps {
                ctx_ref.branch_cap = cap;
                reference_stitch_dfs_3043e14(
                    &mut ctx_ref, 0, &mut [0u16; MAX_AGENTS], BitMask256::default(),
                    &VisitLayers::default(), 0, 0, &mut [RefuelReqSpec::default(); MAX_AGENTS], 0,
                );
                ctx_opt.branch_cap = cap;
                ctx_opt.dfs(
                    0, &mut [0u16; MAX_AGENTS], BitMask256::default(),
                    &VisitLayers::default(), 0, 0, &mut [RefuelReqSpec::default(); MAX_AGENTS], 0,
                );
            }

            let ref_keyed: Vec<_> = ctx_ref.top_k.iter()
                .map(|c| (c.sel[..np].to_vec(), c.new_chains, c.daily_chains, c.udons, c.tie_val))
                .collect();
            let opt_keyed: Vec<_> = ctx_opt.top_k.iter()
                .map(|c| (c.sel[..np].to_vec(), c.new_chains, c.daily_chains, c.udons, c.tie_val))
                .collect();
            if ctx_opt.best_new_chains != ctx_ref.best_new_chains
                || ctx_opt.best_daily_chains != ctx_ref.best_daily_chains
                || opt_keyed != ref_keyed
            {
                write_w5_counterexample_json(seed_idx, np, nt, &caps, &ctx_ref.top_k, &ctx_opt.top_k);
                panic!(
                    "W5 parity mismatch at seed={} np={} nt={} caps={:?}: best ref=({},{}) opt=({},{}), ref_k={:?} opt_k={:?}",
                    seed_idx, np, nt, caps,
                    ctx_ref.best_new_chains, ctx_ref.best_daily_chains,
                    ctx_opt.best_new_chains, ctx_opt.best_daily_chains,
                    ref_keyed, opt_keyed
                );
            }
        }
    }
}

fn prob_chain_idx(cfg: &crate::wire::MatchConfig, spot_id: usize) -> i32 {
    cfg.spot_chain[spot_id]
}

#[test]
fn test_w5_stitch_best_end_to_end_parity_multi_tanker_and_ties() {
    use crate::json::parse_json;
    use crate::wire::{decode_wire_plan, parse_match_config};

    // Fixture 1: 9x1, 3 patrols + 1 tanker with binding stocks and crossing tanker windows
    let cfg1 = parse_match_config(&parse_json(r#"{
      "map": {"width": 9, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0]]},
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 2, "y": 0, "brand": 1, "stocks": 2},
        {"id": 2, "x": 6, "y": 0, "brand": 2, "stocks": 1},
        {"id": 3, "x": 8, "y": 0, "brand": 3, "stocks": 1}
      ],
      "agents": [1, 4, 7, 4],
      "daySteps": [14],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap()).unwrap();
    let rs1 = vec![0i32; cfg1.num_cells];
    let roles1 = [0, 0, 0, 1];
    let fuels1 = [2, 2, 1, 20];
    let mut match_mask1 = BitMask256::default();
    match_mask1.set(1);
    for (idx, mm) in [BitMask256::default(), match_mask1].into_iter().enumerate() {
        let prob = SolverProblem::from_config(
            &cfg1, &rs1, None, &cfg1.spot_stock, &mm,
            &roles1, &cfg1.agent_starts, &fuels1, 1, 1,
        );
        let plans = vec![
            decode_wire_plan(&prob.grid, &cfg1.agent_starts, &[vec![5, -12], vec![5, 5, -10], vec![2, -12], vec![-14]]).unwrap(),
            decode_wire_plan(&prob.grid, &cfg1.agent_starts, &[vec![2, -12], vec![2, 2, -10], vec![5, -12], vec![-14]]).unwrap(),
            decode_wire_plan(&prob.grid, &cfg1.agent_starts, &[vec![2, -2, 5, 5, -6], vec![-14], vec![-14], vec![5, 5, -10]]).unwrap(),
            decode_wire_plan(&prob.grid, &cfg1.agent_starts, &[vec![-14], vec![5, 5, 5, 5, -6], vec![-4, 2, -2, 5, 5, -2], vec![2, 2, 2, 2, -6]]).unwrap(),
        ];
        let mut pool = RoutePool::new(prob.num_patrols);
        for pl in &plans {
            pool.insert_from_flat_plan(&prob, None, pl, SOURCE_ALNS);
        }
        let ob = [(0u16, 40_000i64), (2u16, 15_000i64)];
        let res = assert_stitch_best_end_to_end_parity(&prob, &pool, Some(&ob), &format!("fx1_mm{}", idx));
        assert_eq!(res.daily_chains, 4);
    }

    // Fixture 2: Tie-heavy symmetric 7x1 fixture (identical chain/spot/udon/tie across multiple schedules)
    let cfg2 = parse_match_config(&parse_json(r#"{
      "map": {"width": 7, "height": 1, "cells": [[0,0,0,0,0,0,0]]},
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 3, "y": 0, "brand": 1, "stocks": 2},
        {"id": 2, "x": 6, "y": 0, "brand": 2, "stocks": 1}
      ],
      "agents": [1, 3, 5],
      "daySteps": [12],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap()).unwrap();
    let rs2 = vec![0i32; cfg2.num_cells];
    let prob2 = SolverProblem::from_config(
        &cfg2, &rs2, None, &cfg2.spot_stock, &BitMask256::default(),
        &[0, 0, 0], &cfg2.agent_starts, &[20, 20, 20], 1, 1,
    );
    let plans2 = vec![
        decode_wire_plan(&prob2.grid, &cfg2.agent_starts, &[vec![5, 2, -8], vec![-12], vec![2, 5, -8]]).unwrap(),
        decode_wire_plan(&prob2.grid, &cfg2.agent_starts, &[vec![-2, 5, 2, -6], vec![-4, -8], vec![-2, 2, 5, -6]]).unwrap(),
        decode_wire_plan(&prob2.grid, &cfg2.agent_starts, &[vec![-4, 5, 2, -4], vec![-2, -10], vec![-4, 2, 5, -4]]).unwrap(),
    ];
    let mut pool2 = RoutePool::new(prob2.num_patrols);
    for pl in &plans2 {
        pool2.insert_from_flat_plan(&prob2, None, pl, SOURCE_ALNS);
    }
    // Also insert tie copies ending at same cell
    let base_c0 = pool2.columns_for(0).iter().find(|c| c.udon_count >= 1).unwrap().clone();
    for extra_wait in [1i16, 2, 3, 4] {
        let mut tc = base_c0.clone();
        tc.acts_kind = vec![1, 0, 0, 1];
        tc.acts_val = vec![extra_wait, 5, 2, (8 - extra_wait).max(0)];
        tc.route_hash = compute_route_hash(0, &tc.acts_kind, &tc.acts_val);
        pool2.insert(tc);
    }
    let res2 = assert_stitch_best_end_to_end_parity(&prob2, &pool2, None, "fx2_ties");
    assert_eq!(res2.daily_chains, 3);

    // Fixture 3: 2-tanker crossing-window fixture (3 patrols + 2 tankers on 11x1 grid)
    let cfg3 = parse_match_config(&parse_json(r#"{
      "map": {"width": 11, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0,0,0]]},
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 2, "y": 0, "brand": 1, "stocks": 2},
        {"id": 2, "x": 4, "y": 0, "brand": 2, "stocks": 1},
        {"id": 3, "x": 6, "y": 0, "brand": 3, "stocks": 1},
        {"id": 4, "x": 10, "y": 0, "brand": 4, "stocks": 1}
      ],
      "agents": [1, 5, 9, 3, 7],
      "daySteps": [14],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap()).unwrap();
    let rs3 = vec![0i32; cfg3.num_cells];
    let roles3 = [0, 0, 0, 1, 1];
    let fuels3 = [2, 2, 1, 20, 20];
    let prob3 = SolverProblem::from_config(
        &cfg3, &rs3, None, &cfg3.spot_stock, &BitMask256::default(),
        &roles3, &cfg3.agent_starts, &fuels3, 1, 1,
    );
    let plans3 = vec![
        // P0: s1@2 -> refuel@2 -> s0@0 (T0@3 -> cell 2 in 2 steps); P1: s2@4 -> s3@6; P2: s4@10
        decode_wire_plan(&prob3.grid, &cfg3.agent_starts, &[vec![2, -2, 5, 5, -6], vec![5, -2, 2, 2, -6], vec![2, -12], vec![5, -12], vec![-14]]).unwrap(),
        // P2 needs tight refuel at cell 10 (t=6..8) served by T1@7 -> 10 (6 steps), while P1/P0 also refuel
        decode_wire_plan(&prob3.grid, &cfg3.agent_starts, &[vec![5, -12], vec![5, -2, 2, 2, -6], vec![-4, 2, -2, 5, 5, -2], vec![2, -12], vec![2, 2, 2, -8]]).unwrap(),
        // Alternative zero-refuel single-spot columns
        decode_wire_plan(&prob3.grid, &cfg3.agent_starts, &[vec![5, -12], vec![2, -12], vec![2, -12], vec![-14], vec![-14]]).unwrap(),
    ];
    let mut pool3 = RoutePool::new(prob3.num_patrols);
    for pl in &plans3 {
        pool3.insert_from_flat_plan(&prob3, None, pl, SOURCE_ALNS);
    }
    let res3 = assert_stitch_best_end_to_end_parity(&prob3, &pool3, None, "fx3_2tankers");
    assert!(res3.daily_chains >= 4);
}

#[test]
fn test_w5_stitch_best_parity_when_high_estimate_strict_rejected() {
    use crate::json::parse_json;
    use crate::wire::{decode_wire_plan, parse_match_config};

    // Subcase A: No-tanker high-B&B bait column fails strict replay (fuel exhausted during moves)
    let cfg_a = parse_match_config(&parse_json(r#"{
      "map": {"width": 7, "height": 1, "cells": [[0,0,0,0,0,0,0]]},
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 3, "y": 0, "brand": 1, "stocks": 1},
        {"id": 2, "x": 6, "y": 0, "brand": 2, "stocks": 1}
      ],
      "agents": [1, 5],
      "daySteps": [10],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap()).unwrap();
    let rs_a = vec![0i32; cfg_a.num_cells];
    let prob_a = SolverProblem::from_config(
        &cfg_a, &rs_a, None, &cfg_a.spot_stock, &BitMask256::default(),
        &[0, 0], &cfg_a.agent_starts, &[2, 2], 1, 1,
    );
    let valid_a = decode_wire_plan(&prob_a.grid, &cfg_a.agent_starts, &[vec![5, -8], vec![2, -8]]).unwrap();
    let mut pool_a = RoutePool::new(prob_a.num_patrols);
    pool_a.insert_from_flat_plan(&prob_a, None, &valid_a, SOURCE_ALNS);

    let mut bait_a = make_emergency_wait_column(0);
    bait_a.spot_mask.set(0);
    bait_a.spot_mask.set(1);
    bait_a.chain_mask.set(prob_a.spot_chain[0]);
    bait_a.chain_mask.set(prob_a.spot_chain[1]);
    bait_a.udon_count = 10;
    bait_a.steps_used = 8;
    bait_a.end_cell = 5;
    bait_a.continuation_val = 9_999_999;
    bait_a.acts_kind = vec![0, 0, 0, 0, 1];
    bait_a.acts_val = vec![2, 2, 2, 2, 2]; // 4 East moves on fuel=2 -> strict reject
    bait_a.route_hash = compute_route_hash(0, &bait_a.acts_kind, &bait_a.acts_val);
    pool_a.insert(bait_a);

    // Bait (c=2+1? no {0,1}+{2}=3 would raise shared_bound; use {0}+{2}=2, udons=10+1=11) vs valid (c=2, u=2)
    // Wait: {0,1} + valid_p1({2}) = 3 chains! Instead set bait chain_mask = {0} + {2}? Or valid_p1={2}, bait={0,2}:
    // If bait_a has {0,2} (2 chains, 10 udons) + valid_p1({2}) => (2c, 11u) > valid (2c, 2u), so valid survives in top_k!
    let mut pool_a2 = RoutePool::new(prob_a.num_patrols);
    pool_a2.insert_from_flat_plan(&prob_a, None, &valid_a, SOURCE_ALNS);
    let mut bait_a2 = make_emergency_wait_column(0);
    bait_a2.spot_mask.set(0);
    bait_a2.chain_mask.set(prob_a.spot_chain[0]);
    bait_a2.udon_count = 10;
    bait_a2.steps_used = 8;
    bait_a2.end_cell = 5;
    bait_a2.continuation_val = 9_999_999;
    bait_a2.acts_kind = vec![0, 0, 0, 0, 1];
    bait_a2.acts_val = vec![2, 2, 2, 2, 2];
    bait_a2.route_hash = compute_route_hash(0, &bait_a2.acts_kind, &bait_a2.acts_val);
    pool_a2.insert(bait_a2);

    let res_a2 = assert_stitch_best_end_to_end_parity(&prob_a, &pool_a2, None, "strict_reject_no_tanker_incumbent");
    assert_eq!(res_a2.daily_chains, 2, "must reject 11-udon invalid bait and return 2-chain valid incumbent");
    assert_eq!(res_a2.udons, 2);

    // Higher-chain bait (3 > 2) also raises B&B bound identically in REF and OPT (0 valid combos survive)
    let res_a_hi = assert_stitch_best_end_to_end_parity(&prob_a, &pool_a, None, "strict_reject_no_tanker_hi_chain");
    assert_eq!(res_a_hi.daily_chains, 0);

    // Subcase B: 1-tanker bait passes check_tankers_feasible (req_cell=0 in [2..4]) but exhausts fuel moving East without refuel
    let cfg_b = parse_match_config(&parse_json(r#"{
      "map": {"width": 9, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0]]},
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 5, "y": 0, "brand": 1, "stocks": 1},
        {"id": 2, "x": 8, "y": 0, "brand": 2, "stocks": 1}
      ],
      "agents": [1, 7, 1],
      "daySteps": [12],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap()).unwrap();
    let rs_b = vec![0i32; cfg_b.num_cells];
    let prob_b = SolverProblem::from_config(
        &cfg_b, &rs_b, None, &cfg_b.spot_stock, &BitMask256::default(),
        &[0, 0, 1], &cfg_b.agent_starts, &[2, 2, 20], 1, 1,
    );
    let valid_b = decode_wire_plan(&prob_b.grid, &cfg_b.agent_starts, &[vec![5, -10], vec![2, -10], vec![-12]]).unwrap();
    let mut pool_b = RoutePool::new(prob_b.num_patrols);
    pool_b.insert_from_flat_plan(&prob_b, None, &valid_b, SOURCE_ALNS);

    let mut bait_b = make_emergency_wait_column(0);
    bait_b.spot_mask.set(0);
    bait_b.chain_mask.set(prob_b.spot_chain[0]);
    bait_b.udon_count = 9;
    bait_b.steps_used = 10;
    bait_b.end_cell = 4;
    bait_b.need_refuel_count = 1;
    bait_b.req_cell = 0; // T0@1 arrives at cell 0 at t=2 (feasible!)
    bait_b.req_earliest_t = 2;
    bait_b.req_latest_t = 4;
    bait_b.continuation_val = 9_999_999;
    bait_b.acts_kind = vec![0, 0, 0, 1];
    bait_b.acts_val = vec![2, 2, 2, 6]; // moves 1->2->3->4 (0 spots visited, fuel exhausted on 3rd move!)
    bait_b.route_hash = compute_route_hash(0, &bait_b.acts_kind, &bait_b.acts_val);
    pool_b.insert(bait_b);

    let res_b = assert_stitch_best_end_to_end_parity(&prob_b, &pool_b, None, "strict_reject_with_tanker");
    assert_eq!(res_b.daily_chains, 2, "must reject invalid tanker bait and keep 2-chain valid incumbent");
    assert_eq!(res_b.udons, 2);
}
