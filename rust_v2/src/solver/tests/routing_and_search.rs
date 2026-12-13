use super::super::*;
use super::{corridor_with_target, road_corridor};

#[test]
fn test_sota_zero_budget_keeps_the_valid_wait_plan() {
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(include_str!(
        "../../../../official/jp/maps/sample_16.json"
    )).unwrap()).unwrap();
    let roads = vec![0; cfg.num_cells];
    let roles = vec![0; cfg.num_agents];
    let fuel = vec![cfg.fuel_limit; cfg.num_agents];
    let summary = solve_day_matheuristic(
        &cfg, &roads, None, &cfg.spot_stock, &BitMask256::default(), &roles,
        &cfg.agent_starts, &fuel, 1, 0.0, 1, 1, MatheuristicOptions::default(),
    );
    assert_eq!(summary.iterations, 0);
    assert!(summary.plan.kinds[..summary.plan.total_len].iter().all(|&kind| kind == 1));
    let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &roads);
    assert!(crate::sim::simulate_day_trace(
        &grid, cfg.day_steps[0], cfg.fuel_limit, cfg.num_spots, cfg.num_agents,
        &cfg.cell_spot, &cfg.spot_chain, &cfg.spot_stock, &roles, &cfg.agent_starts,
        &fuel, None, &summary.plan, true,
    ).valid);
}

#[test]
fn test_sota_compact_path_tables_keep_fast_and_minimum_fuel_paths() {
    let full = road_corridor(7, Some(3), 8, 12);
    let mut compact = road_corridor(7, Some(3), 8, 12);
    assert!(compact.precompute_apsp_until(1, None, true));
    assert_eq!(compact.apsp_steps.len() * 2, full.apsp_steps.len());
    for from in 0..8 {
        for to in 0..8 {
            for mode in 0..4 {
                let reference = mode & 1;
                assert_eq!(compact.p_steps(mode, from, to), full.p_steps(reference, from, to));
                assert_eq!(compact.p_fuel(mode, from, to), full.p_fuel(reference, from, to));
                assert_eq!(compact.p_dir(mode, from, to), full.p_dir(reference, from, to));
            }
            assert_eq!(compact.t_steps(from, to), full.t_steps(from, to));
            assert_eq!(compact.t_dir(from, to), full.t_dir(from, to));
        }
    }
}

#[test]
fn solo_repair_inserts_a_missing_chain_and_respects_an_expired_window() {
    let prob = road_corridor(4, None, 20, 20);
    let wait = crate::wire::make_emergency_wait_plan(1, 4);
    let trace = crate::polish::simulate_prob_trace(&prob, &wait);
    assert!(trace.valid && trace.daily_chains == 0);
    let mut stock_chains = BitMask256::default();
    stock_chains.set(0);
    let state = CandidateState::default();
    assert!(repair_solo_coverage(&prob, &state, &stock_chains, Instant::now(), &trace).is_none());
    let (_, repaired) = repair_solo_coverage(
        &prob, &state, &stock_chains, Instant::now() + Duration::from_secs(1), &trace,
    ).unwrap();
    assert!(repaired.valid && repaired.daily_chain_mask.get(0));
}

#[test]
fn solo_route_reversal_shortens_the_route_and_tracks_its_rendezvous() {
    let prob = SolverProblem::from_slices(
        8, 1, 15, 30, 3, 3, 1, 1, 1,
        &[3; 8], &[0; 8], &[-1, -1, 0, 2, -1, -1, 1, -1], &[2, 6, 3],
        &[0, 1, 2], &[1, 1, 1], BitMask256::default(), &[0], &[0], &[30],
        &[BitMask256::default()], &[], None, 10.0, 40.0, 1, 1,
    );
    let mut state = CandidateState::default();
    state.len[0] = 3;
    state.route[0][..3].copy_from_slice(&[0, 1, 2]);
    state.mid_refuel[0][0] = 2;
    let mut exact = state.clone();
    assert!(order_short_solo_route(&prob, &mut exact, 0, Instant::now() + Duration::from_secs(1)));
    assert_eq!(exact.route[0][..3], [0, 2, 1]);
    assert_eq!(exact.mid_refuel[0][0], 3);
    shorten_solo_route(&prob, &mut state, 0);
    assert_eq!(state.route[0][..3], [0, 2, 1]);
    assert_eq!(state.mid_refuel[0][0], 3);
}

#[test]
fn test_sota_intercept_reaches_spot_beyond_initial_fuel() {
    let prob = road_corridor(7, Some(3), 8, 12);
    let mut st = CandidateState::default();
    st.len[0] = 1;
    st.mid_refuel[0][0] = 1;
    let mut plan = FlatPlan::default();
    let mut metrics = DecodedMetrics::default();
    decode_and_score(&prob, &st, &mut DecodeWorkspace::new(), &mut plan, &mut metrics);
    assert!(metrics.valid);
    assert_eq!(metrics.actual_refuel[0][0], 1, "the requested leg must be completed in the refuel wave");
    let tr = crate::sim::simulate_day_trace(
        &prob.grid, 7, 12, 1, 2, &prob.cell_spot[..8], &[0], &[1], &[0, 1],
        &[0, 3], &[8, 12], None, &plan, true,
    );
    assert!(tr.valid);
    assert_eq!(tr.trace_cells[3][..2], [3, 3]);
    assert_eq!(tr.trace_fuels[3][0], 12);
    assert_eq!(tr.end_cells[0], 7);
    assert_eq!(tr.end_fuels[0], 4);
    assert_eq!(tr.udons, 1);
}

#[test]
fn test_sota_intercept_does_not_truncate_at_128_moves() {
    for (steps, tanker, meet_t) in [(140, 258, Some(129)), (255, 259, Some(130)), (140, 259, None)] {
        let prob = corridor_with_target(260, 140, steps, Some(tanker), 258, 260);
        let mut st = CandidateState::default();
        st.len[0] = 1;
        st.mid_refuel[0][0] = 1;
        let mut plan = FlatPlan::default();
        let mut metrics = DecodedMetrics::default();
        decode_and_score(&prob, &st, &mut DecodeWorkspace::new(), &mut plan, &mut metrics);
        let tr = crate::sim::simulate_day_trace(
            &prob.grid, steps, 260, 1, 2, &prob.cell_spot[..260], &[0], &[1],
            &[0, 1], &[0, tanker], &[258, 260], None, &plan, true,
        );
        assert!(metrics.valid && tr.valid);
        if let Some(mt) = meet_t {
            assert_eq!(tr.trace_cells[mt][..2], [129, 129]);
            assert_eq!(tr.trace_fuels[mt][0], 260);
            assert_eq!((tr.end_cells[0], tr.end_fuels[0], tr.udons), (140, 238, 1));
        } else {
            assert_eq!(metrics.actual_refuel[0][0], -1);
            assert_eq!(tr.udons, 0);
        }
    }
}

#[test]
fn regret2_insertions_keep_the_original_refuel_spot() {
    // The new chain at cell 5 requires a refuel. A nearer stop is inserted before it.
    let mut matched = BitMask256::default();
    matched.set(1);
    let mut prob = SolverProblem::from_slices(
        9, 1, 30, 20, 2, 2, 2, 1, 1,
        &[3; 9], &[0; 9], &[-1, -1, 1, -1, -1, 0, -1, -1, -1],
        &[5, 2], &[0, 1], &[1, 1], matched, &[0, 1], &[0, 0], &[8, 20],
        &[BitMask256::default(); 2], &[], None, 10.0, 40.0, 1, 1,
    );
    prob.today_refuel_line = 0;
    let mut state = CandidateState::default();
    init_regret2_candidate(&prob, true, 0, false, false, &mut state);
    assert_eq!(state.route[0][..state.len[0] as usize], [1, 0]);
    assert_eq!(state.mid_refuel[0], [2, -1]);
}

#[test]
fn compact_tanker_move_uses_the_dedicated_tanker_path() {
    let mut prob = SolverProblem::from_slices(
        5, 3, 30, 30, 0, 0, 2, 1, 1,
        &[0, 3, 3, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        &[0; 15], &[-1; 15], &[], &[], &[], BitMask256::default(),
        &[0, 1], &[0, 0], &[25, 30], &[BitMask256::default(); 2],
        &[], None, 10.0, 40.0, 1, 1,
    );
    prob.fragile_roads = true;
    prob.is_last_day = false;
    assert!(prob.precompute_apsp_until(1, None, true));
    assert_ne!(prob.p_dir(1, 0, 4), prob.t_dir(0, 4));
    let mut kinds = [0; 30];
    let mut vals = [0; 30];
    let mut time = 0;
    let mut count = 0;
    assert_eq!(
        append_tanker_moves_until(
            &prob, 0, 4, 30, &mut time, &mut kinds, &mut vals, &mut count, 30,
        ),
        4
    );
    assert_eq!(vals[0], i32::from(prob.t_dir(0, 4)));
    assert_eq!(time, prob.t_steps(0, 4));
}

#[test]
fn test_sota_route_edits_keep_each_anchored_visit() {
    let mut st = CandidateState::default();
    st.route[0][..4].copy_from_slice(&[0, 1, 2, 3]);
    st.len[0] = 4;
    st.mid_refuel[0] = [2, 4];
    st.insert_visit(0, 1, 4);
    assert_eq!(st.mid_refuel[0], [3, 5]);
    st.reverse_visits(0, 1, 4);
    assert_eq!(st.mid_refuel[0], [2, 4]);
    assert_eq!(st.route[0][..5], [0, 3, 2, 1, 4]);
    st.rotate_visits(0, 1, 4);
    assert_eq!(st.mid_refuel[0], [3, 5]);
    st.mid_refuel[0][0] = 0;
    st.replace_visit(0, 4, 5);
    assert_eq!(st.mid_refuel[0], [0, -1]);
}

#[test]
fn test_sota_archive_keeps_a_tail_visit_that_redecodes() {
    let prob = road_corridor(7, None, 20, 20);
    let st = CandidateState::default();
    let mut plan = FlatPlan::default();
    let mut metrics = DecodedMetrics::default();
    let mut ws = DecodeWorkspace::new();
    decode_and_score(&prob, &st, &mut ws, &mut plan, &mut metrics);
    assert_eq!(metrics.udons, 1);
    let (updated, _, result) = rewrite_elite_tail(&prob, &st, &plan, &metrics, &mut ws).unwrap();
    assert_eq!(updated.len[0], 1);
    assert_eq!(updated.route[0][0], 0);
    assert!(result.valid && result.objective >= metrics.objective);
}

#[test]
fn test_sota_removing_visit_clears_its_refuel_anchor() {
    let mut prob = road_corridor(7, Some(3), 8, 12);
    prob.num_spots = 2;
    prob.spot_cell[1] = 6;
    prob.cell_spot[6] = 1;
    prob.spot_stock[1] = 1;
    let mut src = CandidateState::default();
    src.len[0] = 2;
    src.route[0][..2].copy_from_slice(&[0, 1]);
    src.mid_refuel[0] = [1, -1];
    let mut dst = CandidateState::default();
    let mut seen = [false; 2];
    for seed in 0..16 {
        assert!(mutate_candidate(&prob, &src, &mut dst, 1, &mut SplitMix64::new(seed)));
        assert_eq!(dst.len[0], 1);
        let retained = dst.route[0][0] as usize;
        seen[retained] = true;
        assert_eq!(dst.mid_refuel[0], [if retained == 0 { 1 } else { -1 }, -1]);
    }
    assert_eq!(seen, [true, true]);
}

#[test]
fn test_sota_unavailable_operator_does_not_insert_a_visit() {
    let prob = road_corridor(7, None, 20, 20);
    let src = CandidateState::default();
    let mut dst = CandidateState::default();
    for op in [2, 3, 4, 6, 7] {
        assert!(!mutate_candidate(&prob, &src, &mut dst, op, &mut SplitMix64::new(1)), "operator {op}");
        assert_eq!(dst.len[0], 0);
    }
}

#[test]
fn test_decode_workspace_is_heap_backed_under_512_bytes() {
    assert!(
        std::mem::size_of::<DecodeWorkspace>() < 512,
        "DecodeWorkspace stack size {} >= 512",
        std::mem::size_of::<DecodeWorkspace>()
    );
    let ws = DecodeWorkspace::new();
    assert_eq!(ws.p_kind.len(), MAX_AGENTS);
    assert_eq!(ws.p_kind[0].len(), MAX_ACT_PER_AGENT);
}

#[test]
fn test_solve_day_core_on_mock_contest_q01_255_steps_strict_valid() {
    let mock_s = std::fs::read_to_string(
        crate::wire::test_repo_root().join("official/vn/maps/mock_contest_maps.json"),
    )
    .unwrap();
    let mock_j = crate::json::parse_json(&mock_s).unwrap();
    let q01 = &mock_j.get("maps").unwrap().as_arr().unwrap()[0];
    let cfg = crate::wire::parse_match_config(q01.get("config").unwrap()).unwrap();

    let max_ds = cfg.day_steps.iter().copied().max().unwrap();
    assert_eq!(max_ds, 255);

    let na = cfg.num_agents;
    let mut agent_type = vec![0i32; na];
    if na >= 2 {
        agent_type[na - 1] = 1; // last agent tanker
    }
    let agent_fuel = vec![cfg.fuel_limit; na];
    let road_state = vec![0i32; cfg.num_cells];
    let daily_coll = vec![BitMask256::default(); na];

    let prob = SolverProblem::from_slices(
        cfg.width,
        cfg.height,
        max_ds,
        cfg.fuel_limit,
        cfg.num_spots,
        cfg.num_chains,
        na,
        1,
        cfg.day_steps.len() as i32,
        &cfg.terrain,
        &road_state,
        &cfg.cell_spot,
        &cfg.spot_cell,
        &cfg.spot_chain,
        &cfg.spot_stock,
        BitMask256::default(),
        &agent_type,
        &cfg.agent_starts,
        &agent_fuel,
        &daily_coll,
        &cfg.day_steps[1..],
        None,
        cfg.busy,
        cfg.jammed,
        cfg.players,
        2,
    );

    let (plan, metrics, _st, _iters) = solve_day_core(&prob, None, None, 25.0, 42, 4);
    assert!(metrics.valid);
    assert!(metrics.daily_chains > 0);

    let trace1 = crate::sim::simulate_day_trace(
        &prob.grid,
        max_ds,
        cfg.fuel_limit,
        cfg.num_spots,
        na,
        &cfg.cell_spot,
        &cfg.spot_chain,
        &cfg.spot_stock,
        &agent_type,
        &cfg.agent_starts,
        &agent_fuel,
        None,
        &plan,
        true,
    );
    assert!(trace1.valid, "strict trace failed err={}", trace1.error_code);
    assert_eq!(trace1.udons, metrics.udons);
    assert_eq!(trace1.daily_chains, metrics.daily_chains);

    let wire = crate::wire::encode_wire_plan(na, &plan);
    let dec = crate::wire::decode_wire_plan(&prob.grid, &cfg.agent_starts, &wire).unwrap();
    let trace2 = crate::sim::simulate_day_trace(
        &prob.grid,
        max_ds,
        cfg.fuel_limit,
        cfg.num_spots,
        na,
        &cfg.cell_spot,
        &cfg.spot_chain,
        &cfg.spot_stock,
        &agent_type,
        &cfg.agent_starts,
        &agent_fuel,
        None,
        &dec,
        true,
    );
    assert!(trace2.valid);
    assert_eq!(trace2.udons, trace1.udons);
    assert_eq!(trace2.daily_chains, trace1.daily_chains);
    assert_eq!(trace2.end_cells, trace1.end_cells);
    assert_eq!(trace2.end_fuels, trace1.end_fuels);
    assert_eq!(trace2.stays, trace1.stays);
}

#[test]
fn test_op9_gtsp_swaps_to_closer_branch_of_same_chain() {
    let terrain = [0i32; 256];
    let road_state = [0i32; 256];
    let mut cell_spot = [-1i32; 256];
    cell_spot[240] = 0; // far branch of chain 0 (row 15, col 0)
    cell_spot[2] = 1; // near branch of chain 0 (row 0, col 2)
    let spot_cell = [240i32, 2i32];
    let spot_chain = [0i32, 0i32];
    let spot_stock = [4i32, 4i32];
    let agent_type = [0i32];
    let agent_cell = [1i32]; // right next to cell 2!
    let agent_fuel = [50i32];
    let daily_coll = [BitMask256::default()];

    let prob = SolverProblem::from_slices(
        16,
        16,
        30, // 30 steps: cell 240 takes all 30 steps (15 fuel), cell 2 takes 2 steps (1 fuel)!
        50,
        2,
        1,
        1,
        1,
        1,
        &terrain,
        &road_state,
        &cell_spot,
        &spot_cell,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &agent_type,
        &agent_cell,
        &agent_fuel,
        &daily_coll,
        &[],
        None,
        4.0,
        8.0,
        2,
        1,
    );
    assert!(prob.has_multi_spot_chains);

    // Verify 1-spot-per-chain map disables has_multi_spot_chains and Op 9 returns false
    let mut cell_spot_1 = [-1i32; 256];
    cell_spot_1[2] = 0;
    let prob_1spot = SolverProblem::from_slices(
        16,
        16,
        30,
        50,
        1,
        1,
        1,
        1,
        1,
        &terrain,
        &road_state,
        &cell_spot_1,
        &[2i32],
        &[0i32],
        &[4i32],
        BitMask256::default(),
        &agent_type,
        &agent_cell,
        &agent_fuel,
        &daily_coll,
        &[],
        None,
        4.0,
        8.0,
        2,
        1,
    );
    assert!(!prob_1spot.has_multi_spot_chains);
    let mut s1 = CandidateState::default();
    s1.len[0] = 1;
    s1.route[0][0] = 0;
    let mut d1 = CandidateState::default();
    assert!(!mutate_candidate(
        &prob_1spot,
        &s1,
        &mut d1,
        9,
        &mut SplitMix64::new(1)
    ));

    let mut src = CandidateState::default();
    src.len[0] = 1;
    src.route[0][0] = 0;

    let mut dst = CandidateState::default();
    let mut rng = SplitMix64::new(2026);
    let ok = mutate_candidate(&prob, &src, &mut dst, 9, &mut rng);
    assert!(ok, "Op 9 GTSP swap should succeed");
    assert_eq!(dst.len[0], 1);
    assert_eq!(dst.route[0][0], 1, "Op 9 must swap far spot 0 to closer branch spot 1");

    let mut ws = Box::new(DecodeWorkspace::new());
    let mut plan_src = FlatPlan::default();
    let mut m_src = DecodedMetrics::default();
    decode_and_score(&prob, &src, &mut ws, &mut plan_src, &mut m_src);

    let mut plan_dst = FlatPlan::default();
    let mut m_dst = DecodedMetrics::default();
    decode_and_score(&prob, &dst, &mut ws, &mut plan_dst, &mut m_dst);

    assert!(m_dst.valid);
    assert!(
        m_dst.objective > m_src.objective,
        "dst objective {} must exceed src objective {}",
        m_dst.objective,
        m_src.objective
    );
}

#[test]
fn test_mock_contest_q01_255_steps_526_fuel_no_overflow_and_full_chains() {
    let mock_s = std::fs::read_to_string(
        crate::wire::test_repo_root().join("official/vn/maps/mock_contest_maps.json"),
    )
    .unwrap();
    let mock_j = crate::json::parse_json(&mock_s).unwrap();
    let maps = mock_j.get("maps").unwrap().as_arr().unwrap();

    let find_cfg = |target_name: &str| -> crate::wire::MatchConfig {
        for m in maps {
            if m.get("name").and_then(|v| v.as_str()) == Some(target_name) {
                return crate::wire::parse_match_config(m.get("config").unwrap()).unwrap();
            }
        }
        panic!("map {} not found", target_name);
    };

    let cfg_q01 = find_cfg("Q01");
    let cfg_q18 = find_cfg("Q18");

    // Verify abundant fuel on Q01 -> 0 tankers
    let mut cfg_q01_rich = cfg_q01.clone();
    let q01_sum_steps: i32 = cfg_q01.day_steps.iter().sum();
    assert_eq!(q01_sum_steps, 1716);
    cfg_q01_rich.fuel_limit = 2 * q01_sum_steps;
    let roles_rich = crate::roles::allocate_fleet_roles(&cfg_q01_rich, 120.0);
    assert_eq!(roles_rich.iter().sum::<i32>(), 0);

    // Actual Q01 (fuel=468 < 2*1716) -> 1 tanker; Q18 (fuel=68 < 2*905) -> 1 tanker
    let roles_q01 = crate::roles::allocate_fleet_roles(&cfg_q01, 120.0);
    assert_eq!(roles_q01.iter().sum::<i32>(), 1, "Q01 must assign 1 tanker");
    let roles_q18 = crate::roles::allocate_fleet_roles(&cfg_q18, 120.0);
    assert_eq!(roles_q18.iter().sum::<i32>(), 1, "Q18 must assign 1 tanker");

    // Test Q01 on its 255-step day (day 8, 1-indexed) and Q18 on its 206-step day (day 4, 1-indexed)
    for (label, cfg, roles, day_1idx, expected_steps) in [
        ("Q01", &cfg_q01, &roles_q01, 8i32, 255i32),
        ("Q18", &cfg_q18, &roles_q18, 4i32, 206i32),
    ] {
        let ds = cfg.day_steps[(day_1idx - 1) as usize];
        assert_eq!(ds, expected_steps);
        let road_state = vec![0i32; cfg.num_cells];
        let agent_fuels = vec![cfg.fuel_limit; cfg.num_agents];
        let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &road_state));

        let mut seed_out = None;
        let mut seed_ms = f64::MAX;
        for _ in 0..8 {
            let t_seed = Instant::now();
            let out = crate::seeder::seed_day_fast(
                cfg,
                &road_state,
                &cfg.spot_stock,
                &BitMask256::default(),
                roles,
                &cfg.agent_starts,
                &agent_fuels,
                day_1idx,
                crate::seeder::TacticalStyle::Blitz,
            );
            let ms = t_seed.elapsed().as_secs_f64() * 1000.0;
            if ms < seed_ms {
                seed_ms = ms;
            }
            seed_out = Some(out);
            if seed_ms < 15.0 {
                break;
            }
        }
        let seed_out = seed_out.unwrap();
        assert!(
            seed_ms < 15.0,
            "{}: seed_day_fast took {:.2}ms >= 15.0ms",
            label,
            seed_ms
        );

        let seed_trace = crate::sim::simulate_day_trace(
            &grid,
            ds,
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_agents,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            roles,
            &cfg.agent_starts,
            &agent_fuels,
            None,
            &seed_out.plan,
            true,
        );
        assert!(
            seed_trace.valid,
            "{}: seed_day_fast strict trace invalid err={}",
            label, seed_trace.error_code
        );
        assert!(
            seed_trace.daily_chains >= 15,
            "{}: seed_day_fast daily_chains={} < 15",
            label,
            seed_trace.daily_chains
        );

        let full = solve_day_full(
            cfg,
            &road_state,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            roles,
            &cfg.agent_starts,
            &agent_fuels,
            day_1idx,
            250.0,
            2026,
            4,
        );
        let full_trace = crate::sim::simulate_day_trace(
            &grid,
            ds,
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_agents,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            roles,
            &cfg.agent_starts,
            &agent_fuels,
            None,
            &full.plan,
            true,
        );
        assert!(
            full_trace.valid,
            "{}: solve_day_full strict trace invalid err={}",
            label, full_trace.error_code
        );
        assert!(
            full_trace.daily_chains >= 15,
            "{}: solve_day_full daily_chains={} < 15",
            label,
            full_trace.daily_chains
        );
        assert_eq!(full.daily_chains, full_trace.daily_chains);
        assert_eq!(full.udons, full_trace.udons);
    }
}

#[test]
fn test_solve_day_matheuristic_early_stop_and_2pc_cluster_integration() {
    let prac_s = std::fs::read_to_string(
        crate::wire::test_repo_root().join("official/vn/maps/practice_maps.json"),
    )
    .unwrap();
    let prac_j = crate::json::parse_json(&prac_s).unwrap();
    let q2 = &prac_j.get("maps").unwrap().as_arr().unwrap()[1]; // Q2: 32 chains, fast ceiling hit
    let cfg = crate::wire::parse_match_config(q2.get("config").unwrap()).unwrap();
    let roles = crate::roles::allocate_fleet_roles(&cfg, 80.0);
    let rs = vec![0i32; cfg.num_cells];
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];

    // 1. Verify Adaptive Early-Stop stops well before a 1500ms budget once 32/32 ceiling plateaus.
    // Early stop runs without lookahead, as in the two-day rollout solves that enable it.
    let t0 = Instant::now();
    let res_es = solve_day_matheuristic_impl(
        &cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        1500.0,
        2026,
        4,
        MatheuristicOptions {
            enable_early_stop: true,
            ..MatheuristicOptions::default()
        },
        false,
    );
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(res_es.daily_chains, cfg.num_chains as i32);
    let max_ms = if cfg!(debug_assertions) { 2500.0 } else { 1100.0 };
    assert!(
        elapsed_ms < max_ms,
        "Adaptive Early-Stop must save response time on ceiling hit (took {:.1}ms / 1500ms, max {:.1}ms)",
        elapsed_ms,
        max_ms
    );

    // 2. Verify 2-PC loopback Commander + Worker integration inside solve_day_matheuristic
    let cmd = crate::cluster::ClusterCommander::bind("127.0.0.1:0").unwrap();
    let worker = crate::cluster::spawn_worker_background(cmd.local_addr(), 2);
    let tw = Instant::now();
    while cmd.connected_workers() == 0 && tw.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let q2_raw = crate::json::to_json_string(q2.get("config").unwrap());
    cmd.broadcast_match_init(99, &q2_raw, &roles);

    let res_2pc = solve_day_matheuristic(
        &cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        if cfg!(debug_assertions) { 2500.0 } else { 900.0 },
        2026,
        4,
        MatheuristicOptions {
            commander: Some(&cmd),
            match_epoch: 99,
            enable_gpu_mc: true,
            enable_early_stop: false,
            ..MatheuristicOptions::default()
        },
    );
    worker.stop();
    cmd.shutdown();

    let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);
    let tr = crate::sim::simulate_day_trace(
        &g,
        cfg.day_steps[0],
        cfg.fuel_limit,
        cfg.num_spots,
        cfg.num_agents,
        &cfg.cell_spot,
        &cfg.spot_chain,
        &cfg.spot_stock,
        &roles,
        &cfg.agent_starts,
        &fuels,
        None,
        &res_2pc.plan,
        true,
    );
    assert!(tr.valid, "2-PC matheuristic strict trace failed err={}", tr.error_code);
    assert!(res_2pc.iterations > 0, "2-PC integration must exercise the search, even in a debug build");
    assert_eq!(tr.daily_chains, cfg.num_chains as i32);
}

#[test]
fn test_educate_patrol_route_layered_branch_dp_and_2opt() {
    // 1x10 smooth road corridor: patrol starts at 0.
    // Chain 0 has spots at cell 9 (bad) and cell 2 (near).
    // Chain 1 has spot at cell 6. Chain 2 has spot at cell 4.
    // Initial suboptimal route: [spot 0 (cell 9), spot 2 (cell 6), spot 3 (cell 4)]
    // Educate must switch Chain 0 branch from cell 9 -> cell 2 AND 2-opt reorder to [cell 2, cell 4, cell 6]!
    let prob = SolverProblem::from_slices(
        10,
        1,
        30,
        40,
        4,
        3,
        1,
        1,
        1,
        &[3; 10],
        &[0; 10],
        &[-1, -1, 1, -1, 3, -1, 2, -1, -1, 0],
        &[9, 2, 6, 4],
        &[0, 0, 1, 2],
        &[1, 1, 1, 1],
        BitMask256::default(),
        &[0],
        &[0],
        &[40],
        &[BitMask256::default()],
        &[],
        None,
        10.0,
        40.0,
        1,
        1,
    );
    let mut st = CandidateState::default();
    st.len[0] = 3;
    st.route[0][..3].copy_from_slice(&[0, 2, 3]);
    let mut assigned_cnt = [0i32; MAX_SPOTS];
    assigned_cnt[0] = 1;
    assigned_cnt[2] = 1;
    assigned_cnt[3] = 1;
    educate_patrol_route(&prob, &mut st, 0, &mut assigned_cnt);
    assert_eq!(&st.route[0][..3], &[1, 3, 2]);
    assert_eq!(assigned_cnt[0], 0);
    assert_eq!(assigned_cnt[1], 1);
}

#[test]
fn test_optimistic_screen_soundness_and_soft_tanker_staging() {
    let cfg = crate::wire::parse_match_config(
        &crate::json::parse_json(include_str!("../../../../official/jp/maps/sample_16.json")).unwrap(),
    )
    .unwrap();
    let roads = vec![0; cfg.num_cells];
    let mut roles = vec![0; cfg.num_agents];
    if cfg.num_agents >= 2 {
        roles[1] = 1;
    }
    let mut fuels = vec![95; cfg.num_agents];
    fuels[0] = 38;
    let prob = SolverProblem::from_config(
        &cfg,
        &roads,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        1,
    );
    // Verify soft tanker staging targets a patrol at danger_fuel_line (< soft_line) instead of hub
    let soft_line = prob.safe_fuel_line.min((prob.fuel_limit * 75) / 100);
    if prob.num_patrols >= 2 && prob.num_tankers >= 1 && prob.danger_fuel_line < soft_line {
        let p_cells = [prob.agent_cell[prob.patrol_ids[0]], prob.agent_cell[prob.patrol_ids[1]]];
        let p_fuels = [prob.danger_fuel_line, prob.fuel_limit];
        let tc = prob.agent_cell[prob.tanker_ids[0]];
        if tc != p_cells[0] && prob.t_steps(tc, p_cells[0]) < INF_DIST {
            let stg = pick_eod_tanker_stage_target(&prob, tc, &p_cells, &p_fuels);
            assert_eq!(stg, p_cells[0]);
        }
    }
    // Verify screened upper bound never falsely rejects any candidate at its exact objective
    let mut ws = DecodeWorkspace::new();
    let mut st = CandidateState::default();
    let mut cand = CandidateState::default();
    let mut rng = SplitMix64::new(0x2026_0421);
    init_regret2_candidate(&prob, false, 0, true, false, &mut st);
    let mut plan = FlatPlan::default();
    let mut m_full = DecodedMetrics::default();
    let mut m_scr = DecodedMetrics::default();
    for k in 0..32 {
        if mutate_candidate(&prob, &st, &mut cand, k % 9, &mut rng) {
            decode_and_score(&prob, &cand, &mut ws, &mut plan, &mut m_full);
            if m_full.valid {
                decode_and_score_screened(
                    &prob,
                    &cand,
                    &mut ws,
                    &mut plan,
                    &mut m_scr,
                    m_full.objective,
                );
                assert!(
                    m_scr.valid && m_scr.objective == m_full.objective,
                    "screened decode falsely rejected valid candidate with obj={}",
                    m_full.objective
                );
            }
        }
    }
}

#[test]
fn test_compute_chain_scarcity_bonus_and_regret2_priority() {
    let mut match_mask = BitMask256::default();
    match_mask.set(1);
    let prob = SolverProblem::from_slices(
        5, 1, 10, 20, 4, 4, 2, 1, 2,
        &[0; 5], &[0; 5],
        &[0, -1, 1, 2, 3],
        &[0, 2, 3, 4],
        &[0, 1, 2, 3],
        &[1, 1, 1, 1],
        match_mask,
        &[0, 0], &[1, 3], &[20, 20],
        &[BitMask256::default(); 2],
        &[10], None, 4.0, 8.0, 1, 1,
    );
    let mut pool = crate::pool::RoutePool::new(prob.num_patrols);
    let mut c_tight = crate::pool::PatrolColumn {
        patrol_slot: 0,
        spot_mask: BitMask256::default(),
        chain_mask: BitMask256::default(),
        udon_count: 1,
        steps_used: 9,
        end_cell: 3,
        end_fuel: 15,
        need_refuel_count: 0,
        req_cell: -1,
        req_earliest_t: 0,
        req_latest_t: 0,
        road_risk_cost: 0,
        continuation_val: 0,
        acts_kind: vec![1],
        acts_val: vec![10],
        route_hash: 0,
        source_tag: crate::pool::SOURCE_ALNS,
    };
    c_tight.spot_mask.set(2);
    c_tight.chain_mask.set(2);
    c_tight.chain_mask.set(3);
    assert!(pool.insert(c_tight.clone()));

    let mut c_other = c_tight;
    c_other.patrol_slot = 1;
    c_other.spot_mask = BitMask256::default();
    c_other.spot_mask.set(3);
    c_other.chain_mask = BitMask256::default();
    c_other.chain_mask.set(3);
    assert!(pool.insert(c_other));

    let mut missed = BitMask256::default();
    missed.set(0);
    missed.set(1);
    let bonus = compute_chain_scarcity_bonus(&prob, &pool, &missed);
    assert_eq!(bonus[0], 20_000_000, "uncollected missed chain gets 20M");
    assert_eq!(bonus[1], 8_000_000, "match-collected missed chain gets 8M");
    assert_eq!(bonus[2], 3_500_000, "single-shard >=88% steps chain gets 3.5M");
    assert_eq!(bonus[3], 0, "multi-shard covered chain gets 0");
}

#[test]
fn test_solve_day_core_det_islands_single_thread_matches_four_thread_islands() {
    let prob = road_corridor(7, Some(3), 8, 12);
    let warm = ([0, 1, 1], [0]);
    let p_1t_4isl = solve_day_core_det_islands(
        &prob,
        Some((&warm.0, &warm.1)),
        None,
        64,
        None,
        2026,
        4,
        1,
    );
    let p_4t_4isl = solve_day_core_det_islands(
        &prob,
        Some((&warm.0, &warm.1)),
        None,
        64,
        None,
        2026,
        4,
        4,
    );
    assert_eq!(p_1t_4isl.offsets, p_4t_4isl.offsets);
    assert_eq!(p_1t_4isl.total_len, p_4t_4isl.total_len);
    let tl = p_1t_4isl.total_len;
    assert_eq!(p_1t_4isl.kinds[..tl], p_4t_4isl.kinds[..tl]);
    assert_eq!(p_1t_4isl.vals[..tl], p_4t_4isl.vals[..tl]);
}

#[test]
fn test_two_tier_early_stop_preserves_tight_budget_and_unlocks_generous_exploitation() {
    let make_cfg = |stock: i32| -> crate::wire::MatchConfig {
        let terrain = vec![0i32; 4];
        let is_road = vec![0u8; 4];
        let spot_cell = vec![2i32];
        let spot_chain = vec![0i32];
        let spot_stock = vec![stock];
        let mut cell_spot = vec![-1i32; 4];
        cell_spot[2] = 0;
        crate::wire::MatchConfig {
            width: 4,
            height: 1,
            num_cells: 4,
            terrain: terrain.clone(),
            is_road,
            spots: vec![crate::wire::SpotDef {
                spot_id: 0,
                pos: 2,
                brand: 0,
                dense_chain: 0,
                stocks: stock,
            }],
            num_spots: 1,
            num_chains: 1,
            chain_ids_sorted: vec![0],
            cell_spot,
            spot_cell: spot_cell.clone(),
            spot_chain: spot_chain.clone(),
            spot_stock,
            num_agents: 1,
            agent_starts: vec![0],
            day_steps: vec![6, 6],
            day_seconds: vec![10.0, 10.0],
            fuel_limit: 60,
            players: 2,
            busy: 2.0,
            jammed: 4.0,
            starts_at: 0.0,
            base_chain_dist: crate::grid::build_base_chain_dist(
                4,
                1,
                &terrain,
                1,
                1,
                &spot_cell,
                &spot_chain,
            ),
        }
    };

    let rs = vec![0i32; 4];
    let roles = vec![0i32];
    let fuels = vec![60i32];
    let empty_mask = BitMask256::default();

    // 1. Zero-stock (udon_ceiling == 0) uses Tier-1 fast stop even on a > 4500ms budget.
    // Early stop runs without lookahead, as in the two-day rollout solves that enable it.
    let cfg_zero = make_cfg(0);
    let t_zero = Instant::now();
    let res_zero = solve_day_matheuristic_impl(
        &cfg_zero,
        &rs,
        None,
        &cfg_zero.spot_stock,
        &empty_mask,
        &roles,
        &cfg_zero.agent_starts,
        &fuels,
        1,
        4_800.0,
        42,
        2,
        MatheuristicOptions {
            enable_early_stop: true,
            ..MatheuristicOptions::default()
        },
        false,
    );
    let ms_zero = t_zero.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((res_zero.daily_chains, res_zero.udons), (0, 0));
    assert!(
        ms_zero < 3_000.0,
        "zero-stock Tier-1 fast stop took {:.1}ms / 4800ms",
        ms_zero
    );

    // 2. Tight budget (<= 4500ms) preserves Tier-1 fast stop
    let cfg_stock = make_cfg(10);
    let t_tight = Instant::now();
    let res_tight = solve_day_matheuristic_impl(
        &cfg_stock,
        &rs,
        None,
        &cfg_stock.spot_stock,
        &empty_mask,
        &roles,
        &cfg_stock.agent_starts,
        &fuels,
        1,
        600.0,
        42,
        2,
        MatheuristicOptions {
            enable_early_stop: true,
            ..MatheuristicOptions::default()
        },
        false,
    );
    let ms_tight = t_tight.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((res_tight.daily_chains, res_tight.udons), (1, 1));
    let tight_cap = if cfg!(debug_assertions) { 1_200.0 } else { 550.0 };
    assert!(
        ms_tight < tight_cap,
        "tight-budget Tier-1 fast stop took {:.1}ms (cap {:.1}ms)",
        ms_tight,
        tight_cap
    );

    // 3. Direct Tier-2 Wave-1 policy check: udon saturation fast-stops at ~400ms,
    // while unsaturated udons require Tier-2 convergence floor (>= 1750ms at 5000ms budget)
    let prob = SolverProblem::from_config(
        &cfg_stock,
        &rs,
        None,
        &cfg_stock.spot_stock,
        &empty_mask,
        &roles,
        &cfg_stock.agent_starts,
        &fuels,
        1,
        1,
    );
    let t_sat = Instant::now();
    let (_, m_sat, _, _, _, es_sat) = solve_day_core_ext(
        &prob,
        None,
        None,
        None,
        1.0,
        5_000.0,
        42,
        2,
        Some(EarlyStopPolicy::Tier2Wave1 {
            chain_ceiling: 1,
            udon_ceiling: 1,
        }),
    );
    let ms_sat = t_sat.elapsed().as_secs_f64() * 1000.0;
    assert!(es_sat);
    assert_eq!((m_sat.daily_chains, m_sat.udons), (1, 1));
    assert!(
        ms_sat < 1_300.0,
        "saturated Tier-2 Wave 1 must fast-stop near 400ms, took {:.1}ms",
        ms_sat
    );

    let t_unsat = Instant::now();
    let (_, m_unsat, _, _, _, es_unsat) = solve_day_core_ext(
        &prob,
        None,
        None,
        None,
        1.0,
        5_000.0,
        42,
        2,
        Some(EarlyStopPolicy::Tier2Wave1 {
            chain_ceiling: 1,
            udon_ceiling: 6,
        }),
    );
    let ms_unsat = t_unsat.elapsed().as_secs_f64() * 1000.0;
    assert!(es_unsat);
    assert_eq!((m_unsat.daily_chains, m_unsat.udons), (1, 1));
    assert!(
        ms_unsat >= 1_700.0 && ms_unsat < 3_500.0,
        "unsaturated Tier-2 Wave 1 must wait for Tier-2 convergence (took {:.1}ms)",
        ms_unsat
    );

    // 4. End-to-end generous budget (> 4500ms) with udons < udon_ceiling (1 < 6)
    // unlocks Wave 2 exploitation (min 1400ms Wave 1 + min 600ms Wave 2) yet still converges early
    let t_gen = Instant::now();
    let res_gen = solve_day_matheuristic_impl(
        &cfg_stock,
        &rs,
        None,
        &cfg_stock.spot_stock,
        &empty_mask,
        &roles,
        &cfg_stock.agent_starts,
        &fuels,
        1,
        4_600.0,
        42,
        2,
        MatheuristicOptions {
            enable_early_stop: true,
            ..MatheuristicOptions::default()
        },
        false,
    );
    let ms_gen = t_gen.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((res_gen.daily_chains, res_gen.udons), (1, 1));
    let grid = GridInfo::new(cfg_stock.width, cfg_stock.height, &cfg_stock.terrain, &rs);
    let tr_gen = crate::sim::simulate_day_trace(
        &grid,
        cfg_stock.day_steps[0],
        cfg_stock.fuel_limit,
        cfg_stock.num_spots,
        cfg_stock.num_agents,
        &cfg_stock.cell_spot,
        &cfg_stock.spot_chain,
        &cfg_stock.spot_stock,
        &roles,
        &cfg_stock.agent_starts,
        &fuels,
        None,
        &res_gen.plan,
        true,
    );
    assert!(tr_gen.valid, "generous Tier-2 plan must be strict valid (err={})", tr_gen.error_code);
    assert!(
        ms_gen >= 1_900.0 && ms_gen < 4_400.0,
        "generous Tier-2 with udons < ceiling must unlock Wave 2 exploitation yet finish before budget (took {:.1}ms / 4600ms)",
        ms_gen
    );
}

#[test]
fn test_udon_ruin_repair_preserves_brands_and_packs_extra_udons() {
    // 9x3 grid: y=1 is a smooth road highway (step=1, fuel=2), y=0 and y=2 are plain (step=2, fuel=1).
    let mut terrain = [0i32; 27];
    for x in 0..9 {
        terrain[9 + x] = 3;
    }
    let road_state = [0i32; 27];
    let spot_cell = [8i32, 18, 0, 1, 19, 26, 25, 7];
    let spot_chain = [0i32, 1, 0, 0, 1, 1, 1, 0];
    let spot_stock = [2i32; 8];
    let mut cell_spot = [-1i32; 27];
    for (s, &c) in spot_cell.iter().enumerate() {
        cell_spot[c as usize] = s as i32;
    }
    let agent_type = [0i32, 0];
    let agent_cell = [9i32, 17];
    let agent_fuel = [60i32, 60];
    let daily_coll = [BitMask256::default(); 2];

    let prob = SolverProblem::from_slices(
        9,
        3,
        9,
        60,
        8,
        2,
        2,
        1,
        1,
        &terrain,
        &road_state,
        &cell_spot,
        &spot_cell,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &agent_type,
        &agent_cell,
        &agent_fuel,
        &daily_coll,
        &[],
        None,
        4.0,
        8.0,
        2,
        1,
    );

    // Crossed initial ceiling-brand state: P0->spot 0 (9 steps), P1->spot 1 (8 steps).
    let mut src = CandidateState::default();
    src.len[0] = 1;
    src.route[0][0] = 0;
    src.len[1] = 1;
    src.route[1][0] = 1;

    let mut ws = Box::new(DecodeWorkspace::new());
    let mut plan_src = FlatPlan::default();
    let mut m_src = DecodedMetrics::default();
    decode_and_score(&prob, &src, &mut ws, &mut plan_src, &mut m_src);
    assert!(m_src.valid);
    assert_eq!(m_src.daily_chains, 2);
    assert_eq!(m_src.udons, 2);
    let tr_src = crate::polish::simulate_prob_trace(&prob, &plan_src);
    let sc_src = crate::polish::canonical_plan_score(&prob, &tr_src);

    let mut best_udons = m_src.udons;
    let mut best_sc = sc_src;
    let mut dst = CandidateState::default();
    let mut plan_dst = FlatPlan::default();
    let mut m_dst = DecodedMetrics::default();
    for seed in 1u64..=8 {
        let mut rng = SplitMix64::new(seed * 97 + 13);
        assert!(mutate_candidate(&prob, &src, &mut dst, OP_UDON_RUIN_REPAIR, &mut rng));
        decode_and_score(&prob, &dst, &mut ws, &mut plan_dst, &mut m_dst);
        assert!(m_dst.valid);
        assert_eq!(
            m_dst.daily_chains, 2,
            "OP_UDON_RUIN_REPAIR must preserve 2/2 brands (seed={seed})"
        );
        let tr_dst = crate::polish::simulate_prob_trace(&prob, &plan_dst);
        assert!(tr_dst.valid);
        best_udons = best_udons.max(tr_dst.udons);
        best_sc = best_sc.max(crate::polish::canonical_plan_score(&prob, &tr_dst));
    }
    assert!(
        best_udons >= 6,
        "OP_UDON_RUIN_REPAIR should pack >= 6 udons from crossed 2-udon start, got {best_udons}"
    );
    assert!(best_sc > sc_src);

    // Verify SA core with udon_ruin_chain_ceiling improves udons and records best_reached_us.
    let t_core = Instant::now();
    let out = solve_day_core_with_opts(
        &prob,
        None,
        None,
        Some(&src),
        0.08,
        40.0,
        2026,
        1,
        None,
        CoreSearchOpts {
            udon_ruin_chain_ceiling: Some(2),
            udon_focus_from_incumbent: false,
            ..CoreSearchOpts::default()
        },
    );
    let elapsed_us = t_core.elapsed().as_micros() as u64;
    assert!(out.metrics.valid);
    assert_eq!(out.metrics.daily_chains, 2);
    assert!(
        out.metrics.udons >= 6,
        "SA core with udon_ruin_chain_ceiling should reach >= 6 udons, got {}",
        out.metrics.udons
    );
    assert!(out.best_reached_us <= elapsed_us + 50_000);
}
