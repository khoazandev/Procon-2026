use super::*;

#[test]
fn test_chokudai_beam_generates_strict_valid_columns_on_final_m1() {
    use crate::grid::BitMask256;
    use crate::json::parse_json;
    use crate::pool::{ExactSetPackingStitcher, RoutePool, SOURCE_BEAM_LOCAL};
    use crate::repr::DayRepresentation;
    use crate::sim::simulate_day_trace;
    use crate::solver::SolverProblem;
    use crate::wire::parse_match_config;

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let fm1_s = std::fs::read_to_string(root.join("official/jp/maps/final_m1.json")).unwrap();
    let cfg = parse_match_config(&parse_json(&fm1_s).unwrap()).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let mut roles = vec![0i32; cfg.num_agents];
    roles[cfg.num_agents - 1] = 1; // 1 tanker
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];

    let repr = DayRepresentation::build(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, 1, None,
    );
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, &fuels, 1, 2,
    );

    let cols = ChokudaiBeamEngine::search_patrol_columns(
        &prob,
        &repr,
        &BeamConfig {
            max_width: 32,
            max_depth: 10,
            time_budget_ms: 35.0,
            seed: 2026,
            source_tag: SOURCE_BEAM_LOCAL,
            missed_chains_hint: BitMask256::default(),
        },
    );
    assert!(!cols.is_empty(), "ChokudaiBeamEngine must produce feasible PatrolColumns");
    let mut pool = RoutePool::new(prob.num_patrols);
    for c in cols {
        pool.insert(c);
    }
    let stitched = ExactSetPackingStitcher::stitch_best(&prob, Some(&repr), &pool, None, 20.0).unwrap();
    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
    );
    assert!(tr.valid, "stitched beam plan invalid err={}", tr.error_code);
    assert!(tr.daily_chains >= 8, "expected >=8 chains from 35ms beam on final_m1, got {}", tr.daily_chains);
}

#[test]
fn test_chokudai_beam_low_fuel_one_stop_refuel_and_zero_day_steps() {
    use crate::grid::BitMask256;
    use crate::json::parse_json;
    use crate::pool::{ExactSetPackingStitcher, RoutePool, SOURCE_BEAM_LOCAL};
    use crate::repr::DayRepresentation;
    use crate::sim::simulate_day_trace;
    use crate::solver::SolverProblem;
    use crate::wire::parse_match_config;

    let cfg_json = parse_json(r#"{
      "map": {
        "width": 6,
        "height": 1,
        "cells": [[0, 0, 0, 0, 0, 0]]
      },
      "spots": [
        {"id": 0, "x": 4, "y": 0, "brand": 0, "stocks": 1}
      ],
      "agents": [0, 0],
      "daySteps": [16, 16],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let roles = [0, 1];
    let fuels = [1, 20];
    let repr = DayRepresentation::build(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, 1, None,
    );
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, &fuels, 1, 1,
    );

    let cols = ChokudaiBeamEngine::search_patrol_columns(
        &prob,
        &repr,
        &BeamConfig {
            max_width: 16,
            max_depth: 6,
            time_budget_ms: 20.0,
            seed: 77,
            source_tag: SOURCE_BEAM_LOCAL,
            missed_chains_hint: BitMask256::default(),
        },
    );
    assert!(cols.iter().any(|c| c.need_refuel_count == 1 && c.udon_count >= 1));
    let mut pool = RoutePool::new(prob.num_patrols);
    for c in cols {
        pool.insert(c);
    }
    let st = ExactSetPackingStitcher::stitch_best(&prob, Some(&repr), &pool, None, 10.0).unwrap();
    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &roles, &cfg.agent_starts, &fuels, None, &st.plan, true,
    );
    assert!(tr.valid && tr.daily_chains == 1);

    // Zero day_steps guard
    let mut cfg0 = cfg.clone();
    cfg0.day_steps[0] = 0;
    let repr0 = DayRepresentation::build(
        &cfg0, &rs, None, &cfg0.spot_stock, &BitMask256::default(),
        &roles, &cfg0.agent_starts, 1, None,
    );
    let prob0 = SolverProblem::from_config(
        &cfg0, &rs, None, &cfg0.spot_stock, &BitMask256::default(),
        &roles, &cfg0.agent_starts, &fuels, 1, 1,
    );
    let cols0 = ChokudaiBeamEngine::search_patrol_columns(
        &prob0,
        &repr0,
        &BeamConfig {
            max_width: 8,
            max_depth: 4,
            time_budget_ms: 5.0,
            seed: 1,
            source_tag: SOURCE_BEAM_LOCAL,
            missed_chains_hint: BitMask256::default(),
        },
    );
    for c in &cols0 {
        assert!(c.acts_kind.is_empty());
    }

    let mut tgt = BitMask256::default();
    tgt.set(0);
    let expired = ChokudaiBeamEngine::seed_uncovered_chain_columns_until(
        &prob, Some(&repr), &tgt, SOURCE_BEAM_LOCAL, Some(Instant::now()),
    );
    assert!(expired.is_empty(), "an expired column phase must return no work");
    let forced = ChokudaiBeamEngine::seed_uncovered_chain_columns(
        &prob,
        Some(&repr),
        &tgt,
        SOURCE_BEAM_LOCAL,
    );
    assert!(
        forced.iter().any(|c| c.chain_mask.get(0)),
        "forced uncovered-chain seeding must cover brand 0"
    );
}

#[test]
fn test_chokudai_beam_selection_reserve_and_flag_off_first_pass_parity() {
    use crate::grid::BitMask256;
    use crate::json::parse_json;
    use crate::pool::SOURCE_BEAM_LOCAL;
    use crate::repr::DayRepresentation;
    use crate::solver::SolverProblem;
    use crate::wire::parse_match_config;

    assert_eq!(beam_selection_reserve_s(0.0), 0.0);
    assert!((beam_selection_reserve_s(0.002) - 0.0008).abs() < 1e-9);
    assert!((beam_selection_reserve_s(0.050) - 0.006).abs() < 1e-9);
    assert!((beam_selection_reserve_s(2.0) - 0.080).abs() < 1e-9);

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let fm1_s = std::fs::read_to_string(root.join("official/jp/maps/final_m1.json")).unwrap();
    let cfg = parse_match_config(&parse_json(&fm1_s).unwrap()).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let mut roles = vec![0i32; cfg.num_agents];
    roles[cfg.num_agents - 1] = 1;
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];

    let repr = DayRepresentation::build(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, 1, None,
    );
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, &fuels, 1, 2,
    );

    // Bounded arena selection: expired deadline aborts immediately; live deadline preserves
    // best solo and refuel representatives per brand without sorting the full arena.
    let make_node = |score: i64, chain: i32, need_refuel: u8, hash: u64| -> BeamArenaNode {
        let mut cm = BitMask256::default();
        if chain >= 0 {
            cm.set(chain);
        }
        BeamArenaNode {
            parent: u32::MAX,
            depth: 1,
            cur_node: 0,
            cur_cell: 0,
            steps: 2,
            fuel: 28,
            udon_count: 1,
            need_refuel,
            req_cell: if need_refuel > 0 { 2 } else { -1 },
            arc_u: u16::MAX,
            arc_v: u16::MAX,
            arc_slot: ACT_ROOT,
            wait_after: 0,
            spot_mask: BitMask256::default(),
            chain_mask: cm,
            chain_hash: hash,
            score,
        }
    };
    let mut synth = Vec::with_capacity(800);
    synth.push(make_node(0, -1, 0, 0));
    for k in 1..796usize {
        synth.push(make_node(k as i64 * 10, (k & 1) as i32, 0, k as u64));
    }
    let best_b0_solo = synth.len();
    synth.push(make_node(90_000, 0, 0, 0xA0));
    let best_b1_solo = synth.len();
    synth.push(make_node(95_000, 1, 0, 0xA1));
    let best_b0_ref = synth.len();
    synth.push(make_node(88_000, 0, 1, 0xB0));
    let best_b1_ref = synth.len();
    synth.push(make_node(91_000, 1, 1, 0xB1));
    let expired = Instant::now()
        .checked_sub(Duration::from_millis(1))
        .unwrap_or_else(Instant::now);
    assert!(
        select_arena_indices_bounded(&prob, &synth, 24, expired).is_empty(),
        "expired deadline must abort bounded arena selection immediately"
    );
    let picked = select_arena_indices_bounded(
        &prob,
        &synth,
        24,
        Instant::now() + Duration::from_secs(1),
    );
    assert!(picked.len() <= 24);
    assert!(picked.contains(&best_b0_solo));
    assert!(picked.contains(&best_b1_solo));
    assert!(picked.contains(&best_b0_ref));
    assert!(picked.contains(&best_b1_ref));

    // Scaled beam (max_width > 256) reserves column-selection time and bounds post-search work.
    let t_scaled = Instant::now();
    let scaled_cols = ChokudaiBeamEngine::search_patrol_columns(
        &prob,
        &repr,
        &BeamConfig {
            max_width: 320,
            max_depth: 12,
            time_budget_ms: 35.0,
            seed: 2026,
            source_tag: SOURCE_BEAM_LOCAL,
            missed_chains_hint: BitMask256::default(),
        },
    );
    let scaled_cap = if cfg!(debug_assertions) { 750 } else { 200 };
    assert!(
        t_scaled.elapsed() < Duration::from_millis(scaled_cap),
        "scaled beam overran tight 35ms cutoff during selection/reconstruction: {:?}",
        t_scaled.elapsed()
    );
    assert!(!scaled_cols.is_empty(), "scaled beam should still emit columns within reserve");
}
