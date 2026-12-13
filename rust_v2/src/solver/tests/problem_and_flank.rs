use super::super::*;
use super::road_corridor;

#[test]
fn test_solo_flank_corner_span_skips_ns_east_concentration_penalty() {
    let gw = 32;
    let gh = 32;
    let mut spots = Vec::with_capacity(25);
    for i in 0..10 {
        spots.push((2 + i) * gw + 4);
        spots.push((18 + i) * gw + 4);
    }
    spots.push(3 * gw + 30);
    spots.push(21 * gw + 24);
    spots.push(23 * gw + 26);
    spots.push(25 * gw + 28);
    spots.push(27 * gw + 31);
    let stocks = vec![1; spots.len()];
    let patrols = [6 * gw + 4, 23 * gw + 4, 3 * gw + 30, 27 * gw + 31];

    let legacy = SoloFlankFixes::default();
    let wide = SoloFlankFixes { corner_span: true, ..legacy };
    let shortlist_state = eval_patrol_flank_state(
        gw, gh, (gw * gh) as usize, spots.len(), &spots, &stocks, &patrols,
        |pc, sc| hex_cell_dist(gw, pc, sc) * 2,
    );
    let legacy_map = SoloSpotFlankMap::build(gw, gh, spots.len(), &spots, &stocks, legacy);
    let wide_map = SoloSpotFlankMap::build(gw, gh, spots.len(), &spots, &stocks, wide);
    assert_eq!(
        endpoint_flank_rank_penalty(&legacy_map, &shortlist_state, legacy)
            - endpoint_flank_rank_penalty(&wide_map, &shortlist_state, wide),
        1_200_000,
    );

    let pen_legacy = compute_solo_lookahead_flank_pen(
        gw,
        gh,
        (gw * gh) as usize,
        spots.len(),
        &spots,
        &stocks,
        &patrols,
        None,
        SoloFlankFixes::default(),
    );
    let pen_fixed = compute_solo_lookahead_flank_pen(
        gw,
        gh,
        (gw * gh) as usize,
        spots.len(),
        &spots,
        &stocks,
        &patrols,
        None,
        SoloFlankFixes {
            corner_span: true,
            ..SoloFlankFixes::default()
        },
    );
    assert_eq!(pen_legacy - pen_fixed, 28, "y_span=24>20 must not pay +28 east_p>=2 penalty");

    let mut compact_spots = spots.clone();
    compact_spots[20] = 20 * gw + 30;
    let pen_compact = compute_solo_lookahead_flank_pen(
        gw,
        gh,
        (gw * gh) as usize,
        compact_spots.len(),
        &compact_spots,
        &stocks,
        &patrols,
        None,
        SoloFlankFixes {
            corner_span: true,
            ..SoloFlankFixes::default()
        },
    );
    assert!(pen_compact >= 28, "compact single-corner east cluster must keep east_p>=2 penalty");
}

#[test]
fn compact_paths_reuse_unchanged_sources_and_refresh_changed_costs() {
    let terrain = [0, 3, 3, 0, 0, 0, 0, 0];
    let road_state = [0; 8];
    let make_problem = || SolverProblem::from_slices(
        4, 2, 66, 100, 1, 1, 2, 3, 10,
        &terrain, &road_state, &[-1, -1, -1, 0, -1, -1, -1, -1],
        &[3], &[0], &[1], BitMask256::default(), &[0, 1], &[0, 4],
        &[100, 100], &[BitMask256::default(); 2], &[90],
        None, 1.0, 2.0, 1, 0,
    );
    let mut reused = make_problem();
    assert_eq!(reused.precompute_sources_apsp_until(None), Some(3));
    reused.agent_cell[1] = 5;
    reused.agent_fuel[0] = 47;
    reused.road_pen.fill(0);
    assert_eq!(
        reused.precompute_sources_apsp_until(None),
        Some(1),
        "an unchanged road profile only needs the newly requested source",
    );
    let mut cold = make_problem();
    cold.agent_cell[1] = 5;
    assert_eq!(cold.precompute_sources_apsp_until(None), Some(3));
    let assert_current_rows_match = |left: &SolverProblem, right: &SolverProblem| {
        for src in [0, 3, 5] {
            for dst in 0..8 {
                for mode in 0..2 {
                    assert_eq!(left.p_steps(mode, src, dst), right.p_steps(mode, src, dst));
                    assert_eq!(left.p_fuel(mode, src, dst), right.p_fuel(mode, src, dst));
                    assert_eq!(left.p_dir(mode, src, dst), right.p_dir(mode, src, dst));
                }
                assert_eq!(left.t_steps(src, dst), right.t_steps(src, dst));
                assert_eq!(left.t_dir(src, dst), right.t_dir(src, dst));
            }
        }
    };
    assert_current_rows_match(&reused, &cold);
    let jammed = [0, 2, 0, 0, 0, 0, 0, 0];
    for problem in [&mut reused, &mut cold] {
        problem.grid = GridInfo::new(4, 2, &terrain, &jammed);
        problem.road_pen.fill(0);
    }
    assert_eq!(reused.precompute_sources_apsp_until(None), Some(3));
    assert_eq!(cold.precompute_sources_apsp_until(None), Some(3));
    assert_current_rows_match(&reused, &cold);

    reused.prev_road_stays[2] = 5;
    reused.road_pen.fill(0);
    assert_eq!(reused.precompute_sources_apsp_until(None), Some(3));
    let mut changed_cost = make_problem();
    changed_cost.agent_cell[1] = 5;
    changed_cost.grid = GridInfo::new(4, 2, &terrain, &jammed);
    changed_cost.prev_road_stays[2] = 5;
    assert_eq!(changed_cost.precompute_sources_apsp_until(None), Some(3));
    assert_current_rows_match(&reused, &changed_cost);
}

#[test]
fn test_solo_flank_sparse_corner_quadrant_penalizes_28_steps_and_pond_apsp() {
    let gw = 32;
    let gh = 32;
    let ne_spot = 3 * gw + 30;
    let near_patrol = 3 * gw + 16;
    assert_eq!(hex_cell_dist(gw, near_patrol, ne_spot) * 2, 28);
    let spots = [ne_spot];
    let stocks = [1];
    let patrols = [near_patrol, 8 * gw + 4, 24 * gw + 4, 26 * gw + 22];

    let pen_legacy = compute_solo_lookahead_flank_pen(
        gw,
        gh,
        (gw * gh) as usize,
        1,
        &spots,
        &stocks,
        &patrols,
        None,
        SoloFlankFixes::default(),
    );
    let pen_fixed = compute_solo_lookahead_flank_pen(
        gw,
        gh,
        (gw * gh) as usize,
        1,
        &spots,
        &stocks,
        &patrols,
        None,
        SoloFlankFixes {
            corner_span: true,
            ..SoloFlankFixes::default()
        },
    );
    assert_eq!(pen_legacy, 0, "legacy q_th=32 misses sparse corner spot 28 steps away");
    assert_eq!(pen_fixed, 8, "q_th=22 penalizes sparse corner spot at 28 steps by 28 - 20 = 8");

    let pond_patrol = 3 * gw + 22;
    assert_eq!(hex_cell_dist(gw, pond_patrol, ne_spot) * 2, 16);
    let mut terrain = vec![0i32; (gw * gh) as usize];
    for py in 0..10 {
        terrain[(py * gw + 26) as usize] = 2;
    }
    let road_state = vec![0i32; (gw * gh) as usize];
    let mut cell_spot = vec![-1i32; (gw * gh) as usize];
    cell_spot[ne_spot as usize] = 0;
    let agent_cells = [pond_patrol, 8 * gw + 4, 24 * gw + 4, 26 * gw + 22, 16 * gw + 16];
    let mut np = SolverProblem::from_slices(
        gw,
        gh,
        70,
        100,
        1,
        1,
        5,
        2,
        10,
        &terrain,
        &road_state,
        &cell_spot,
        &spots,
        &[0],
        &stocks,
        BitMask256::default(),
        &[0, 0, 0, 0, 1],
        &agent_cells,
        &[100; 5],
        &[BitMask256::default(); 5],
        &[85],
        None,
        1.0,
        2.0,
        1,
        0,
    );
    assert!(np.precompute_sources_apsp_until(None).is_some());
    assert!(np.p_steps(0, pond_patrol, ne_spot) >= 26);
    let pen_apsp = compute_solo_lookahead_flank_pen(
        gw,
        gh,
        (gw * gh) as usize,
        1,
        &spots,
        &stocks,
        &agent_cells[..4],
        Some(&np),
        SoloFlankFixes {
            corner_span: true,
            ..SoloFlankFixes::default()
        },
    );
    assert!(pen_apsp >= 6, "pond-detour APSP step distance must incur positive flank_pen");
}

#[test]
fn test_hk_jam_guard_tight_tomorrow_outranks_noisy_lower_chain_jam_spike() {
    {
        let fixes_off = SoloFlankFixes::default();
        let off_a = solo_lookahead_hk_jam_score(
            true, fixes_off, 7, 65, 64, 110, false, 32, 25, 29, -44, 21, 17, 73, 70,
        );
        let off_b = solo_lookahead_hk_jam_score(
            true, fixes_off, 7, 65, 64, 110, false, 32, 26, 28, -23, 31, 17, 62, 70,
        );
        assert!(
            off_a - 15 < off_b,
            "baseline without hk_jam_guard inverts A and B under 15-pt aux offset"
        );
    }
    let fixes_on = SoloFlankFixes { hk_jam_guard: true, ..SoloFlankFixes::default() };
    let net_a = solo_lookahead_hk_jam_score(
        true, fixes_on, 7, 65, 64, 110, false, 32, 25, 29, -44, 21, 17, 73, 70,
    );
    let net_b = solo_lookahead_hk_jam_score(
        true, fixes_on, 7, 65, 64, 110, false, 32, 26, 28, -23, 31, 17, 62, 70,
    );
    assert!(net_a > net_b);
    assert!(
        net_a - 15 > net_b,
        "under hk_jam_guard on next_day_steps=64, (hk_feas=29, nov=-44, jams_next=21) must strictly outrank (hk_feas=28, nov=-23, jams_next=31) even with aux penalty: net_a={net_a}, net_b={net_b}"
    );
    let non_mh_a = solo_lookahead_hk_jam_score(
        false, fixes_on, 7, 65, 64, 110, false, 32, 25, 29, -44, 21, 17, 73, 70,
    );
    let non_mh_b = solo_lookahead_hk_jam_score(
        false, fixes_on, 7, 65, 64, 110, false, 32, 26, 28, -23, 31, 17, 62, 70,
    );
    assert!(non_mh_a - 15 < non_mh_b, "matheuristic_mode=false must guard hk_jam_guard");
}

#[test]
fn test_outlier_park_matheuristic_anchors_cross_patrol_eod_near_outlier() {
    let mut spots_json = String::new();
    let spot_coords = [(21, 0), (23, 0), (26, 2), (27, 2), (28, 2), (29, 2), (46, 0)];
    for (i, &(x, y)) in spot_coords.iter().enumerate() {
        if i > 0 {
            spots_json.push(',');
        }
        let pos = y * 47 + x;
        spots_json.push_str(&format!(r#"{{"pos": {pos}, "brand": {i}, "stocks": 1}}"#));
    }
    let mut row0 = vec!["0"; 47];
    for cell in &mut row0[24..=45] {
        *cell = "2";
    }
    let mut row1 = vec!["3"; 47];
    row1[46] = "2";
    let mut row2 = vec!["2"; 47];
    for cell in &mut row2[26..=30] {
        *cell = "0";
    }
    for cell in &mut row2[31..=46] {
        *cell = "1";
    }
    let mut row3 = vec!["3"; 47];
    for cell in &mut row3[26..=46] {
        *cell = "2";
    }
    let raw = format!(
        r#"{{
          "daySeconds": [30.0, 30.0, 30.0],
          "daySteps": [80, 90, 65],
          "fuelLimits": 100,
          "players": 1,
          "busyThreshold": 1.0,
          "jammedThreshold": 2.0,
          "agents": [46, 120, 122, 123],
          "spots": [{spots_json}],
          "map": {{
            "width": 47,
            "height": 4,
            "cells": [[{}], [{}], [{}], [{}]]
          }}
        }}"#,
        row0.join(","),
        row1.join(","),
        row2.join(","),
        row3.join(","),
    );
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
    let mut roads = vec![0i32; cfg.num_cells];
    let mut prev_stays = vec![0i32; cfg.num_cells];
    for c in 0..cfg.num_cells {
        if cfg.is_road[c] != 0 {
            roads[c] = 2;
            prev_stays[c] = 12;
        }
    }
    let roles = vec![0, 0, 0, 1];
    let agent_cells = [46, 120, 122, 123];
    let fuels = [85, 32, 32, 100];

    let mut prob = SolverProblem::from_config(
        &cfg,
        &roads,
        Some(&prev_stays),
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &agent_cells,
        &fuels,
        2,
        1,
    );
    assert!(
        find_outlier_spots(&prob).is_empty(),
        "find_outlier_spots must require prob.matheuristic_mode"
    );
    prob.matheuristic_mode = true;
    let mut unguarded_st = CandidateState::default();
    unguarded_st.len[0] = 3;
    unguarded_st.route[0][..3].copy_from_slice(&[6, 1, 0]);
    unguarded_st.len[1] = 2;
    unguarded_st.route[1][..2].copy_from_slice(&[2, 3]);
    unguarded_st.len[2] = 2;
    unguarded_st.route[2][..2].copy_from_slice(&[4, 5]);
    let mut ws0 = DecodeWorkspace::new();
    ws0.preserve_route_endpoints = true;
    let mut pl0 = FlatPlan::default();
    let mut mt0 = DecodedMetrics::default();
    decode_and_score(&prob, &unguarded_st, &mut ws0, &mut pl0, &mut mt0);
    let tr0 = crate::polish::simulate_prob_trace(&prob, &pl0);
    assert!(tr0.valid && tr0.daily_chains == 7);
    assert!((0..3).all(|a| hex_cell_dist(cfg.width, tr0.end_cells[a], 46) > 6));

    let outliers = find_outlier_spots(&prob);
    assert_eq!(outliers, vec![6], "cell 46 (spot 6) must be identified as the unique outlier spot");

    {
        let mut ep_off = Vec::new();
        let mut bs = crate::polish::canonical_plan_score(&prob, &tr0);
        let mut bp = pl0.clone();
        let mut bt = tr0.clone();
        push_outlier_endpoint_cands(
            &prob,
            SoloFlankFixes::default(),
            &unguarded_st,
            &tr0,
            &outliers,
            &BitMask256::default(),
            7,
            7,
            Instant::now() + Duration::from_secs(1),
            Instant::now() + Duration::from_secs(1),
            &mut ws0,
            &mut pl0,
            &mut mt0,
            &mut bs,
            &mut bp,
            &mut bt,
            &mut ep_off,
        );
        assert!(ep_off.is_empty(), "Part A must be gated behind outlier_park");
    }

    let mut ep_on = Vec::new();
    let mut bs = crate::polish::canonical_plan_score(&prob, &tr0);
    let mut bp = pl0.clone();
    let mut bt = tr0.clone();
    push_outlier_endpoint_cands(
        &prob,
        SoloFlankFixes { outlier_park: true, ..SoloFlankFixes::default() },
        &unguarded_st,
        &tr0,
        &outliers,
        &BitMask256::default(),
        7,
        7,
        Instant::now() + Duration::from_secs(1),
        Instant::now() + Duration::from_secs(1),
        &mut ws0,
        &mut pl0,
        &mut mt0,
        &mut bs,
        &mut bp,
        &mut bt,
        &mut ep_on,
    );
    assert!(
        ep_on.iter().any(|(_, _, tr)| {
            tr.valid
                && tr.daily_chains == 7
                && (0..3).any(|a| hex_cell_dist(cfg.width, tr.end_cells[a], 46) <= 2)
        }),
        "Part A cross-patrol outlier endpoint reassignment must construct a valid 7-chain plan anchored within hd <= 2 of cell 46"
    );

    prob.next_day_steps = 73;
    let mut ep_73_no_q4 = Vec::new();
    push_outlier_endpoint_cands(
        &prob,
        SoloFlankFixes {
            outlier_park: true,
            q4_tight76: false,
            ..SoloFlankFixes::default()
        },
        &unguarded_st,
        &tr0,
        &outliers,
        &BitMask256::default(),
        7,
        7,
        Instant::now() + Duration::from_secs(1),
        Instant::now() + Duration::from_secs(1),
        &mut ws0,
        &mut pl0,
        &mut mt0,
        &mut bs,
        &mut bp,
        &mut bt,
        &mut ep_73_no_q4,
    );
    assert!(ep_73_no_q4.is_empty(), "without q4_tight76, next_day_steps=73 must stay gated off");

    let mut ep_73_q4 = Vec::new();
    push_outlier_endpoint_cands(
        &prob,
        SoloFlankFixes {
            outlier_park: true,
            q4_tight76: true,
            ..SoloFlankFixes::default()
        },
        &unguarded_st,
        &tr0,
        &outliers,
        &BitMask256::default(),
        7,
        7,
        Instant::now() + Duration::from_secs(1),
        Instant::now() + Duration::from_secs(1),
        &mut ws0,
        &mut pl0,
        &mut mt0,
        &mut bs,
        &mut bp,
        &mut bt,
        &mut ep_73_q4,
    );
    assert!(
        !ep_73_q4.is_empty(),
        "with q4_tight76 active, next_day_steps=73 (<= 74) must trigger push_outlier_endpoint_cands"
    );
    prob.next_day_steps = 65;

    let summary = solve_day_matheuristic(
        &cfg,
        &roads,
        Some(&prev_stays),
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &agent_cells,
        &fuels,
        2,
        800.0,
        2026,
        1,
        MatheuristicOptions::default(),
    );
    let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &roads);
    let tr = crate::sim::simulate_day_trace(
        &grid,
        cfg.day_steps[1],
        cfg.fuel_limit,
        cfg.num_spots,
        cfg.num_agents,
        &cfg.cell_spot,
        &cfg.spot_chain,
        &cfg.spot_stock,
        &roles,
        &agent_cells,
        &fuels,
        None,
        &summary.plan,
        true,
    );
    assert!(tr.valid, "strict trace must remain valid (err={})", tr.error_code);
    assert_eq!(tr.daily_chains, 7, "must preserve all 7 chains today");
    let outlier_cell = 46;
    let min_hd = (0..3)
        .map(|a| hex_cell_dist(cfg.width, tr.end_cells[a], outlier_cell))
        .min()
        .unwrap();
    assert!(
        min_hd <= 2,
        "outlier_park must anchor a patrol within hd <= 2 of outlier spot cell 46 (end_cells={:?}, min_hd={min_hd})",
        &tr.end_cells[..4]
    );
}

#[test]
fn test_solo_flank_fixes_production_defaults() {
    // Production (`is_test_build = false`): all four fixes on in matheuristic mode.
    assert_eq!(SoloFlankFixes::resolve(false, false), SoloFlankFixes::default());
    assert_eq!(SoloFlankFixes::resolve(true, true), SoloFlankFixes::default());
    let prod = SoloFlankFixes::resolve(true, false);
    assert_eq!(
        prod,
        SoloFlankFixes {
            q4_tight76: true,
            corner_span: true,
            outlier_park: true,
            hk_jam_guard: true,
        }
    );
    assert_eq!(prod.tight_flank_cap(), 76);
    assert_eq!(prod.tight_reserve_cap(), 74);

    // Synergy check: 32x32 grid with NE outlier (30, 3) and SE cluster up to (31, 27) (24-row span):
    // anchoring (30, 3) while keeping another patrol at (31, 27) must incur flank_pen == 0!
    let gw = 32;
    let gh = 32;
    let mut spots = Vec::with_capacity(25);
    for i in 0..10 {
        spots.push((2 + i) * gw + 4);
        spots.push((18 + i) * gw + 4);
    }
    spots.push(3 * gw + 30);
    spots.push(21 * gw + 24);
    spots.push(23 * gw + 26);
    spots.push(25 * gw + 28);
    spots.push(27 * gw + 31);
    let stocks = vec![1; spots.len()];
    let anchored_patrols = [6 * gw + 4, 23 * gw + 4, 3 * gw + 30, 27 * gw + 31];
    let fpen = compute_solo_lookahead_flank_pen(
        gw,
        gh,
        (gw * gh) as usize,
        spots.len(),
        &spots,
        &stocks,
        &anchored_patrols,
        None,
        prod,
    );
    assert_eq!(fpen, 0, "production VN_COMBO default must give flank_pen == 0 when NE (30,3) and SE (31,27) are both anchored");
    let smap = SoloSpotFlankMap::build(gw, gh, spots.len(), &spots, &stocks, prod);
    let spen = crate::polish::compute_solo_stage_flank_pen(
        &smap,
        gw,
        gh,
        (gw * gh) as usize,
        spots.len(),
        &spots,
        &stocks,
        &anchored_patrols,
    );
    assert_eq!(spen, 0, "polish stage flank pen must also be 0 for NE (30,3) + SE (31,27) under production default");
}

#[test]
fn test_apsp_cache_bit_exact_key_isolation_and_hub_fallback() {
    let w = 8i32;
    let h = 8i32;
    let n = (w * h) as usize;
    let mut terrain = vec![0i32; n];
    for r in [9usize, 10, 11, 20, 28] {
        terrain[r] = 3;
    }
    terrain[19] = 1;
    terrain[36] = 2;

    let spot_cell = vec![2i32, 53];
    let spot_chain = vec![0i32, 1];
    let spot_stock = vec![2i32, 1];
    let mut cell_spot = vec![-1i32; n];
    cell_spot[spot_cell[0] as usize] = 0;
    cell_spot[spot_cell[1] as usize] = 1;

    let mut road_state = vec![0i32; n];
    road_state[10] = 1;
    let mut prev_stays = vec![0i32; n];
    prev_stays[11] = 20;

    let make_prob = |rs: &[i32],
                     prs: &[i32],
                     stk: &[i32],
                     sc: &[i32],
                     cs: &[i32],
                     types: &[i32],
                     cells: &[i32],
                     fuels: &[i32],
                     chains: BitMask256,
                     day: i32,
                     math_mode: bool| {
        let mut p = SolverProblem::from_slices(
            w,
            h,
            70,
            100,
            sc.len(),
            2,
            types.len(),
            day,
            4,
            &terrain,
            rs,
            cs,
            sc,
            &spot_chain,
            stk,
            chains,
            types,
            cells,
            fuels,
            &[BitMask256::default(); 2],
            &[64, 70],
            Some(prs),
            1.0,
            3.0,
            4,
            0,
        );
        p.matheuristic_mode = math_mode;
        p
    };

    let cache = ApspCache::new();
    for compact in [false, true] {
        let mut p_ref = make_prob(
            &road_state,
            &prev_stays,
            &spot_stock,
            &spot_cell,
            &cell_spot,
            &[0, 1],
            &[1, 60],
            &[90, 90],
            BitMask256::default(),
            2,
            true,
        );
        assert!(p_ref.precompute_apsp_until(1, None, compact));

        let mut p_c1 = make_prob(
            &road_state,
            &prev_stays,
            &spot_stock,
            &spot_cell,
            &cell_spot,
            &[0, 1],
            &[1, 60],
            &[90, 90],
            BitMask256::default(),
            2,
            true,
        );
        assert!(p_c1.precompute_apsp_cached_until(1, None, compact, &cache));

        assert_eq!(p_c1.compact_apsp, p_ref.compact_apsp);
        assert_eq!(*p_c1.apsp_steps, *p_ref.apsp_steps);
        assert_eq!(*p_c1.apsp_fuel, *p_ref.apsp_fuel);
        assert_eq!(*p_c1.apsp_dir, *p_ref.apsp_dir);
        assert_eq!(*p_c1.tk_steps, *p_ref.tk_steps);
        assert_eq!(*p_c1.tk_dir, *p_ref.tk_dir);
        assert_eq!(*p_c1.nearest_spots, *p_ref.nearest_spots);
        assert_eq!(p_c1.tanker_hub_cell, p_ref.tanker_hub_cell);
        assert_eq!(p_c1.relay_cnt, p_ref.relay_cnt);
        assert_eq!(p_c1.relay_cells, p_ref.relay_cells);
    }
    assert_eq!(cache.len_ready(), 2);

    // Cache hit when only role/cell/fuel/match_chains differ
    let mut mask_diff = BitMask256::default();
    mask_diff.set(0);
    let mut p_same = make_prob(
        &road_state,
        &prev_stays,
        &spot_stock,
        &spot_cell,
        &cell_spot,
        &[1, 0],
        &[15, 40],
        &[40, 20],
        mask_diff,
        2,
        true,
    );
    let mut p_orig = make_prob(
        &road_state,
        &prev_stays,
        &spot_stock,
        &spot_cell,
        &cell_spot,
        &[0, 1],
        &[1, 60],
        &[90, 90],
        BitMask256::default(),
        2,
        true,
    );
    assert!(p_orig.precompute_apsp_cached_until(1, None, true, &cache));
    assert!(p_same.precompute_apsp_cached_until(1, None, true, &cache));
    assert_eq!(cache.len_ready(), 2);
    assert!(Arc::ptr_eq(&p_orig.apsp_steps, &p_same.apsp_steps));

    // Cache misses when road_state, prev_stays, spot_stock, spot_cell, or relay_grid_mode change
    let mut rs_var = road_state.clone();
    rs_var[20] = 2;
    let mut p_rs = make_prob(
        &rs_var, &prev_stays, &spot_stock, &spot_cell, &cell_spot, &[0, 1], &[1, 60], &[90, 90],
        BitMask256::default(), 2, true,
    );
    assert!(p_rs.precompute_apsp_cached_until(1, None, true, &cache));
    assert_eq!(cache.len_ready(), 3);
    assert!(!Arc::ptr_eq(&p_orig.apsp_steps, &p_rs.apsp_steps));

    let mut prs_var = prev_stays.clone();
    prs_var[28] = 25;
    let mut p_prs = make_prob(
        &road_state, &prs_var, &spot_stock, &spot_cell, &cell_spot, &[0, 1], &[1, 60], &[90, 90],
        BitMask256::default(), 2, true,
    );
    assert!(p_prs.precompute_apsp_cached_until(1, None, true, &cache));
    assert_eq!(cache.len_ready(), 4);

    let mut p_stk = make_prob(
        &road_state, &prev_stays, &[0, 1], &spot_cell, &cell_spot, &[0, 1], &[1, 60], &[90, 90],
        BitMask256::default(), 2, true,
    );
    assert!(p_stk.precompute_apsp_cached_until(1, None, true, &cache));
    assert_eq!(cache.len_ready(), 5);

    let sc_var = vec![3i32, 53];
    let mut cs_var = vec![-1i32; n];
    cs_var[3] = 0;
    cs_var[53] = 1;
    let mut p_sc = make_prob(
        &road_state, &prev_stays, &spot_stock, &sc_var, &cs_var, &[0, 1], &[1, 60], &[90, 90],
        BitMask256::default(), 2, true,
    );
    assert!(p_sc.precompute_apsp_cached_until(1, None, true, &cache));
    assert_eq!(cache.len_ready(), 6);

    let mut p_relay = make_prob(
        &road_state, &prev_stays, &spot_stock, &spot_cell, &cell_spot, &[0, 1], &[1, 60], &[90, 90],
        BitMask256::default(), 2, false,
    );
    assert!(p_relay.precompute_apsp_cached_until(1, None, true, &cache));
    assert_eq!(cache.len_ready(), 7);
    assert_ne!(p_relay.relay_cells, p_orig.relay_cells);

    // Degenerate all-road map: hub fallback depends on agent_cell[patrol_ids[0]] even on cache hit
    let deg_cache = ApspCache::new();
    let all_road = vec![3i32; n];
    let mut deg_cs = vec![-1i32; n];
    deg_cs[10] = 0;
    let mut d_a = SolverProblem::from_slices(
        w, h, 40, 80, 1, 1, 2, 1, 2, &all_road, &vec![0; n], &deg_cs, &[10], &[0], &[1],
        BitMask256::default(), &[0, 1], &[5, 55], &[80, 80], &[BitMask256::default(); 2], &[40],
        None, 10.0, 20.0, 1, 0,
    );
    let mut d_b = SolverProblem::from_slices(
        w, h, 40, 80, 1, 1, 2, 1, 2, &all_road, &vec![0; n], &deg_cs, &[10], &[0], &[1],
        BitMask256::default(), &[1, 0], &[5, 55], &[80, 80], &[BitMask256::default(); 2], &[40],
        None, 10.0, 20.0, 1, 0,
    );
    assert!(d_a.precompute_apsp_cached_until(1, None, true, &deg_cache));
    assert!(d_b.precompute_apsp_cached_until(1, None, true, &deg_cache));
    assert_eq!(deg_cache.len_ready(), 1);
    assert!(Arc::ptr_eq(&d_a.apsp_steps, &d_b.apsp_steps));
    assert_eq!(d_a.tanker_hub_cell, 5);
    assert_eq!(d_b.tanker_hub_cell, 55);
}

#[test]
fn test_apsp_cache_concurrent_dedup_and_abort_recovery() {
    let p0 = road_corridor(7, Some(3), 8, 12);
    let key = ApspCacheKey {
        w: p0.grid.w,
        h: p0.grid.h,
        step_cost: p0.grid.step_cost[..p0.grid.n].to_vec(),
        fuel_cost: p0.grid.fuel_cost[..p0.grid.n].to_vec(),
        is_pond: p0.grid.is_pond[..p0.grid.n].to_vec(),
        is_road: p0.grid.is_road[..p0.grid.n].to_vec(),
        spot_cell: p0.spot_cell[..p0.num_spots].to_vec(),
        road_pen: p0.road_pen[..p0.grid.n].to_vec(),
        tk_road_pen: p0.road_pen[..p0.grid.n].to_vec(),
        spot_bonus: p0.spot_bonus[..p0.grid.n].to_vec(),
        compact: true,
        relay_grid_mode: false,
    };

    // 4 concurrent callers must run compute() only once and share one Arc
    let cache = ApspCache::new();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let barrier = std::sync::Barrier::new(4);
    let res_arcs: std::sync::Mutex<Vec<Arc<CachedApsp>>> = std::sync::Mutex::new(Vec::new());
    thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                barrier.wait();
                let entry = cache
                    .get_or_compute(key.clone(), Some(Instant::now() + Duration::from_secs(2)), || {
                        calls.fetch_add(1, AtomicOrd::SeqCst);
                        thread::sleep(Duration::from_millis(15));
                        p0.compute_apsp_tables(&p0.road_pen, 1, None, true)
                    })
                    .expect("concurrent cache compute must succeed");
                res_arcs.lock().unwrap().push(entry);
            });
        }
    });
    assert_eq!(calls.load(AtomicOrd::SeqCst), 1);
    let arcs = res_arcs.into_inner().unwrap();
    assert_eq!(arcs.len(), 4);
    for a in &arcs[1..] {
        assert!(Arc::ptr_eq(&arcs[0], a));
    }

    // Leader abort on expired deadline must clear InFlight so waiter recomputes cleanly
    let cache2 = ApspCache::new();
    let calls2 = std::sync::atomic::AtomicUsize::new(0);
    let entered = std::sync::Mutex::new(false);
    let entered_cv = std::sync::Condvar::new();
    thread::scope(|s| {
        s.spawn(|| {
            let r1 = cache2.get_or_compute(key.clone(), None, || {
                calls2.fetch_add(1, AtomicOrd::SeqCst);
                {
                    let mut g = entered.lock().unwrap();
                    *g = true;
                    entered_cv.notify_all();
                }
                thread::sleep(Duration::from_millis(20));
                None
            });
            assert!(r1.is_none());
        });
        s.spawn(|| {
            let mut g = entered.lock().unwrap();
            while !*g {
                g = entered_cv.wait(g).unwrap();
            }
            drop(g);
            let r2 = cache2
                .get_or_compute(key.clone(), Some(Instant::now() + Duration::from_secs(2)), || {
                    calls2.fetch_add(1, AtomicOrd::SeqCst);
                    p0.compute_apsp_tables(&p0.road_pen, 1, None, true)
                })
                .expect("waiter must recover and compute after aborted leader");
            assert!(r2.compact_apsp);
        });
    });
    assert_eq!(calls2.load(AtomicOrd::SeqCst), 2);
    assert_eq!(cache2.len_ready(), 1);
}

#[test]
fn test_solver_problem_from_config_reuses_static_base_chain_dist_exactly() {
    let cfg = crate::wire::parse_match_config(
        &crate::json::parse_json(include_str!("../../../../official/jp/maps/sample_16.json"))
            .unwrap(),
    )
    .unwrap();
    let mut roads = vec![0; cfg.num_cells];
    for (c, &is_r) in cfg.is_road.iter().enumerate() {
        if is_r != 0 && c % 3 == 0 {
            roads[c] = 2;
        }
    }
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];
    let roles = vec![0; cfg.num_agents];
    let mut daily_coll = vec![BitMask256::default(); cfg.num_agents];
    let prob_cfg = SolverProblem::from_config(
        &cfg,
        &roads,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        0,
    );
    let prob_raw = SolverProblem::from_slices(
        cfg.width,
        cfg.height,
        cfg.day_steps[0],
        cfg.fuel_limit,
        cfg.num_spots,
        cfg.num_chains,
        cfg.num_agents,
        1,
        cfg.day_steps.len() as i32,
        &cfg.terrain,
        &roads,
        &cfg.cell_spot,
        &cfg.spot_cell,
        &cfg.spot_chain,
        &cfg.spot_stock,
        BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        &mut daily_coll,
        &cfg.day_steps[1..],
        None,
        cfg.busy,
        cfg.jammed,
        cfg.players,
        0,
    );
    assert_eq!(prob_cfg.base_chain_dist, prob_raw.base_chain_dist);

    // Verify matching-dimension cfg.base_chain_dist is reused verbatim instead of recomputed
    let mut cfg_sentinel = cfg.clone();
    cfg_sentinel.base_chain_dist = vec![42u8; cfg.num_cells * cfg.num_chains];
    let prob_sentinel = SolverProblem::from_config(
        &cfg_sentinel,
        &roads,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        0,
    );
    assert_eq!(prob_sentinel.base_chain_dist, cfg_sentinel.base_chain_dist);
}

#[test]
fn test_evaluate_state_fast_caps_surplus_min_end_fuel() {
    let mut cell_spot = [-1i32; 12];
    cell_spot[1] = 0;
    cell_spot[10] = 1;
    let prob = SolverProblem::from_slices(
        12,
        1,
        40,
        208,
        2,
        1,
        1,
        1,
        2,
        &[0; 12],
        &[0; 12],
        &cell_spot,
        &[1, 10],
        &[0, 0],
        &[1, 1],
        BitMask256::default(),
        &[0],
        &[0],
        &[208],
        &[BitMask256::default()],
        &[147],
        None,
        2.0,
        4.0,
        2,
        1,
    );
    assert_eq!(prob.danger_fuel_line, 66);

    let mut st_1udon = CandidateState::default();
    st_1udon.len[0] = 1;
    st_1udon.route[0][0] = 0;

    let mut st_2udon = CandidateState::default();
    st_2udon.len[0] = 2;
    st_2udon.route[0][0] = 0;
    st_2udon.route[0][1] = 1;

    let mut ws = Box::new(DecodeWorkspace::new());
    ws.preserve_route_endpoints = true;
    let mut plan_1 = FlatPlan::default();
    let mut m_1 = DecodedMetrics::default();
    decode_and_score(&prob, &st_1udon, &mut ws, &mut plan_1, &mut m_1);

    let mut plan_2 = FlatPlan::default();
    let mut m_2 = DecodedMetrics::default();
    decode_and_score(&prob, &st_2udon, &mut ws, &mut plan_2, &mut m_2);

    assert!(m_1.valid && m_2.valid);
    assert_eq!((m_1.daily_chains, m_1.udons, m_1.end_fuel_sum), (1, 1, 207));
    assert_eq!((m_2.daily_chains, m_2.udons, m_2.end_fuel_sum), (1, 2, 198));

    let expected_delta = 85_000i64 - 9 * 120
        + (crate::polish::min_ef_bonus_capped(
            false,
            208,
            prob.danger_fuel_line,
            147,
            198,
        ) - crate::polish::min_ef_bonus_capped(
            false,
            208,
            prob.danger_fuel_line,
            147,
            207,
        ));
    assert_eq!(m_2.objective - m_1.objective, expected_delta);

    if crate::polish::ENABLE_SHARED_MIN_EF_CAP {
        assert!(
            m_2.objective > m_1.objective,
            "capped surplus min_ef must let +1 udon beat conserving 9 surplus fuel ({} > {})",
            m_2.objective,
            m_1.objective
        );
    } else {
        assert!(
            m_2.objective < m_1.objective,
            "uncapped min_ef * 14_000 must outweigh +1 udon when saving 9 fuel ({} < {})",
            m_2.objective,
            m_1.objective
        );
    }
}

#[test]
fn test_time_trace_tracks_earliest_best_per_phase_and_formats_line() {
    let t0 = Instant::now();
    let mut tt = DayTimeTrace::new(3, t0, true);
    tt.w1_restarts = 6;
    tt.w1_best_restart = 4;

    tt.record_phase(
        "seeds",
        t0,
        t0 + Duration::from_millis(20),
        Some(t0 + Duration::from_millis(20)),
    );
    tt.record_phase(
        "wave1",
        t0 + Duration::from_millis(25),
        t0 + Duration::from_millis(1_025),
        Some(t0 + Duration::from_millis(425)),
    );
    tt.record_phase(
        "polish",
        t0 + Duration::from_millis(1_030),
        t0 + Duration::from_millis(1_530),
        None,
    );

    // Polish ties Wave 1 at a later timestamp -> earliest timestamp (wave1 @ 425ms) must win.
    tt.consider_global("polish", 500, t0 + Duration::from_millis(1_530));
    tt.consider_global("wave1", 500, t0 + Duration::from_millis(425));
    tt.consider_global("stitch", 500, t0 + Duration::from_millis(1_028));
    assert_eq!(tt.best_phase, "wave1");
    assert!((tt.best_ms - 425.0).abs() < 1e-3);

    // Strict improvement updates phase and timestamp.
    tt.consider_global("post_udon", 600, t0 + Duration::from_millis(1_800));
    assert_eq!(tt.best_phase, "post_udon");
    assert!((tt.best_ms - 1_800.0).abs() < 1e-3);

    let line = tt.format_line(2_000.0, 16, 55, 600);
    assert!(
        line.contains("[time-trace] day=3 total_ms=2000.0 best_ms=1800.0 best_phase=post_udon ch=16 u=55 sc=600 w1_r=4/6"),
        "unexpected time-trace header: {line}"
    );
    assert!(line.contains("wave1=425.0(400.0/1000.0)"), "missing wave1 phase: {line}");
    assert!(line.contains("polish=keep(0.0/500.0)"), "missing polish keep entry: {line}");

    // Deliberate lookahead switch overrides global tracking even with a lower today score.
    tt.override_global("lookahead", 550, t0 + Duration::from_millis(1_900));
    assert_eq!(tt.best_phase, "lookahead");
    assert!((tt.best_ms - 1_900.0).abs() < 1e-3);
}

#[test]
fn test_solo_budget_reserves_and_hk_probe_budget() {
    assert_eq!(solo_budget_reserves(30_000.0, 65, true, true), (340.0, 280.0, 560.0));
    assert!((solo_hk_probe_budget_ms(90.0, 65) - 15.0).abs() < 1e-9);
}

#[test]
fn test_time_scale_caps_tail_reserve_and_absolute_deadline() {
    // Flag-off keeps exact legacy fixed caps.
    assert_eq!(time_scale_phase_caps(42_000.0, false, false, false), (800.0, 500.0, 1_800.0, 192));
    assert_eq!(time_scale_phase_caps(42_000.0, true, true, false), (9_000.0, 500.0, 1_800.0, 192));

    // Flag-on scales polish, stitch, beam ms, and beam width monotonically with day budget (bounded).
    let c5 = time_scale_phase_caps(5_000.0, false, false, true);
    let c15 = time_scale_phase_caps(15_000.0, false, false, true);
    let c30 = time_scale_phase_caps(30_000.0, false, false, true);
    let c42 = time_scale_phase_caps(42_000.0, false, false, true);
    assert!(c5.0 < c15.0 && c15.0 < c30.0 && c30.0 <= c42.0 && c42.0 <= 14_000.0);
    assert!(c5.1 < c15.1 && c15.1 < c30.1 && c30.1 <= c42.1 && c42.1 <= 4_000.0);
    assert!(c5.2 < c15.2 && c15.2 <= c30.2 && c30.2 <= c42.2 && c42.2 <= 6_000.0);
    assert!(c5.3 < c15.3 && c15.3 < c30.3 && c30.3 <= c42.3 && c42.3 <= 1_024);

    // Tail reserve: zero when off or < 1.5s; bounded <= next_day_reserve / 3 when lookahead active.
    assert_eq!(
        time_scale_udon_tail_reserve(Duration::from_secs(42), true, Duration::from_secs(21), false, false),
        Duration::ZERO
    );
    assert_eq!(
        time_scale_udon_tail_reserve(Duration::from_millis(1_000), true, Duration::from_millis(500), false, true),
        Duration::ZERO
    );
    let t2 = time_scale_udon_tail_reserve(Duration::from_secs(2), true, Duration::from_secs(1), false, true);
    let t5 = time_scale_udon_tail_reserve(Duration::from_secs(5), true, Duration::from_millis(2_500), false, true);
    let t15 = time_scale_udon_tail_reserve(Duration::from_secs(15), true, Duration::from_millis(7_500), false, true);
    let t42 = time_scale_udon_tail_reserve(Duration::from_secs(42), true, Duration::from_secs(21), false, true);
    assert!(t2 <= Duration::from_secs(1) / 3);
    assert!(t2 < t5 && t5 < t15 && t15 < t42 && t42 <= Duration::from_secs(6));
    let t_last42 = time_scale_udon_tail_reserve(Duration::from_secs(42), false, Duration::ZERO, true, true);
    assert!(t_last42 >= Duration::from_secs(9) && t_last42 <= Duration::from_secs(10));

    // Absolute day deadline enforcement for incumbent-focused SA core + full day solver.
    let raw = r#"{
      "daySeconds": [5.0, 5.0],
      "daySteps": [16, 16],
      "fuelLimits": 40,
      "players": 4,
      "busyThreshold": 3.0,
      "jammedThreshold": 6.0,
      "agents": [0],
      "spots": [
        {"pos": 1, "brand": 0, "stocks": 2},
        {"pos": 2, "brand": 1, "stocks": 2},
        {"pos": 3, "brand": 1, "stocks": 2},
        {"pos": 4, "brand": 1, "stocks": 2}
      ],
      "map": {
        "width": 6,
        "height": 1,
        "cells": [[0, 0, 0, 0, 0, 0]]
      }
    }"#;
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let roles = [0i32];
    let fuels = [40i32];
    let empty = BitMask256::default();
    let prob = SolverProblem::from_slices(
        cfg.width,
        cfg.height,
        16,
        40,
        cfg.num_spots,
        cfg.num_chains,
        cfg.num_agents,
        2,
        2,
        &cfg.terrain,
        &rs,
        &cfg.cell_spot,
        &cfg.spot_cell,
        &cfg.spot_chain,
        &cfg.spot_stock,
        empty,
        &roles,
        &cfg.agent_starts,
        &fuels,
        &[empty],
        &[],
        None,
        cfg.busy,
        cfg.jammed,
        cfg.players,
        1,
    );
    let mut inc_st = CandidateState::default();
    inc_st.len[0] = 2;
    inc_st.route[0][0] = 0;
    inc_st.route[0][1] = 1;
    let t_core = Instant::now();
    let out = solve_day_core_with_opts(
        &prob,
        None,
        None,
        Some(&inc_st),
        0.25,
        45.0,
        2026,
        1,
        None,
        CoreSearchOpts {
            udon_ruin_chain_ceiling: Some(2),
            udon_focus_from_incumbent: true,
            ..CoreSearchOpts::default()
        },
    );
    assert!(out.metrics.valid);
    assert_eq!(out.metrics.daily_chains, 2);
    assert!(out.metrics.udons >= 2);
    let core_cap = if cfg!(debug_assertions) { 500 } else { 200 };
    assert!(
        t_core.elapsed() < Duration::from_millis(core_cap),
        "udon-focused SA core overran tight 45ms budget: {:?}",
        t_core.elapsed()
    );

    let t_day = Instant::now();
    let abs_dl = t_day + Duration::from_millis(75);
    let summary = solve_day_matheuristic(
        &cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &empty,
        &roles,
        &cfg.agent_starts,
        &fuels,
        2,
        5_000.0,
        2026,
        1,
        MatheuristicOptions {
            deadline: Some(abs_dl),
            ..MatheuristicOptions::default()
        },
    );
    assert_eq!(summary.daily_chains, 2);
    let day_cap = if cfg!(debug_assertions) { 800 } else { 300 };
    assert!(
        t_day.elapsed() < Duration::from_millis(day_cap),
        "solve_day_matheuristic ignored explicit absolute deadline (took {:?})",
        t_day.elapsed()
    );
}
