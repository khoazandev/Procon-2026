use super::*;
use crate::grid::BitMask256;
use crate::wire::parse_match_config;

fn next_perm(a: &mut [usize]) -> bool {
    if a.len() < 2 {
        return false;
    }
    let mut i = a.len() - 2;
    while a[i] >= a[i + 1] {
        if i == 0 {
            return false;
        }
        i -= 1;
    }
    let mut j = a.len() - 1;
    while a[j] <= a[i] {
        j -= 1;
    }
    a.swap(i, j);
    a[i + 1..].reverse();
    true
}

#[test]
fn test_held_karp_matches_bruteforce_and_packs_valid_plans() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../official/jp/maps/final_m1.json");
    let raw = std::fs::read_to_string(&path).expect("read final_m1.json");
    let jv = crate::json::parse_json(&raw).expect("parse json");
    let cfg = parse_match_config(&jv).expect("parse final_m1.json");
    let road_state = vec![0i32; cfg.num_cells];
    let roles = vec![0, 0, 0, 1, 0, 0, 0]; // PPPTPPP (6P+1T)
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];
    let prob = SolverProblem::from_config(
        &cfg,
        &road_state,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        4,
    );

    // 1. Verify exact Held-Karp optimality against all 7! = 5040 permutations
    let aid = prob.patrol_ids[0];
    let spots: Vec<u16> = (0..7).map(|i| (i * 5) as u16).collect();
    let mut scratch = HkScratch::new();
    let (hk_s, hk_f, hk_end, hk_ord) =
        solve_patrol_held_karp(&prob, aid, &spots, 0, true, &mut scratch);
    assert_eq!(hk_ord.len(), spots.len());

    let mut perm: Vec<usize> = (0..spots.len()).collect();
    let mut bf_best = (i32::MAX, i32::MAX);
    loop {
        let mut s = 0i32;
        let mut f = 0i32;
        let mut cur = prob.agent_cell[aid];
        for &idx in &perm {
            let sc = prob.spot_cell[spots[idx] as usize];
            s += prob.p_steps(0, cur, sc);
            f += prob.p_fuel(0, cur, sc);
            cur = sc;
        }
        if (s, f) < bf_best {
            bf_best = (s, f);
        }
        if !next_perm(&mut perm) {
            break;
        }
    }
    assert_eq!((hk_s, hk_f), bf_best, "Held-Karp must match exact brute-force optimum");
    assert_eq!(hk_end, prob.spot_cell[*hk_ord.last().unwrap() as usize]);

    // Verify reconstructed order actually achieves (hk_s, hk_f)
    let mut rec_s = 0i32;
    let mut rec_f = 0i32;
    let mut cur = prob.agent_cell[aid];
    for &sp in &hk_ord {
        let sc = prob.spot_cell[sp as usize];
        rec_s += prob.p_steps(0, cur, sc);
        rec_f += prob.p_fuel(0, cur, sc);
        cur = sc;
    }
    assert_eq!((rec_s, rec_f), bf_best);

    // 2. Verify end-to-end partition packer produces strictly valid high-coverage plans
    let plans = run_held_karp_vrp_pack(&prob, None, 120.0, Some(3_000), 2026, 4);
    assert!(!plans.is_empty(), "HK-VRP must return at least one verified plan");
    let tr = simulate_day_trace(
        &prob.grid,
        prob.day_steps,
        prob.fuel_limit,
        prob.num_spots,
        prob.num_agents,
        &prob.cell_spot[..prob.grid.n],
        &prob.spot_chain[..prob.num_spots],
        &prob.spot_stock[..prob.num_spots],
        &prob.agent_type[..prob.num_agents],
        &prob.agent_cell[..prob.num_agents],
        &prob.agent_fuel[..prob.num_agents],
        None,
        &plans[0],
        true,
    );
    assert!(tr.valid, "Best HK-VRP plan must be strictly valid");
    assert!(
        tr.daily_chains >= 22,
        "Expected >= 22/25 chains on final_m1 Day 1 PPPTPPP, got {}",
        tr.daily_chains
    );
}

#[test]
fn audit_fix_hk_cache_respects_tour_order() {
    let spots = [1, 4, 6, 12, 18, 22, 25, 32, 35, 39, 43, 46, 52, 56, 59, 62];
    let mut cell_spot = [-1; 64];
    for (spot, &cell) in spots.iter().enumerate() {
        cell_spot[cell as usize] = spot as i32;
    }
    let problem = SolverProblem::from_slices(
        8, 8, 60, 200, 16, 16, 3, 1, 4, &[0; 64], &[0; 64], &cell_spot,
        &spots, &(0..16).collect::<Vec<_>>(), &[1; 16], BitMask256::default(),
        &[0, 0, 0], &[27, 0, 63], &[200; 3], &[BitMask256::default(); 3],
        &[50; 3], None, 2.0, 4.0, 1, 1,
    );
    let mut scratch = HkScratch::new();
    let first = eval_patrol_hk(&problem, 0, &(0..11).collect::<Vec<_>>(), 0, 0, &mut scratch);
    let reordered = [9, 5, 6, 2, 7, 0, 3, 10, 8, 1, 4];
    let cached = eval_patrol_hk(&problem, 0, &reordered, 0, 0, &mut scratch);
    let fresh = eval_patrol_hk(&problem, 0, &reordered, 0, 0, &mut HkScratch::new());
    assert_ne!((first.steps, first.fuel), (fresh.steps, fresh.fuel));
    assert_eq!((cached.steps, cached.fuel), (fresh.steps, fresh.fuel));
}

#[test]
fn test_eval_cache_slot_size_is_64_bytes() {
    assert_eq!(std::mem::size_of::<EvalCacheSlot>(), 64);
}

#[test]
fn test_production_default_single_ov_split_strictly_solo_vn() {
    // Production defaults (`is_test_build = false`): ON for solo VN, OFF for multi-team JP or non-matheuristic
    assert!(resolve_single_ov_split_enabled(true, 1, false));
    assert!(!resolve_single_ov_split_enabled(true, 2, false));
    assert!(!resolve_single_ov_split_enabled(true, 10, false));
    assert!(!resolve_single_ov_split_enabled(false, 1, false));
    // Test build defaults (`is_test_build = true`): off, so unit tests opt in explicitly
    assert!(!resolve_single_ov_split_enabled(true, 1, true));
}

#[test]
fn test_single_overload_split_ejection_clears_one_overloaded_patrol_into_two_small_slacks() {
    let w = 20i32;
    let h = 12i32;
    let n = (w * h) as usize;
    let mut terrain = vec![2i32; n];
    let road_state = vec![0i32; n];
    {
        let mut carve = |x: i32, y: i32, t: i32| {
            terrain[(y * w + x) as usize] = t;
        };
        for x in 1..=11 {
            carve(x, 0, 0);
        }
        carve(1, 0, 1);
        for x in 1..=8 {
            carve(x, 3, 0);
        }
        carve(1, 3, 1);
        for y in 0..=5 {
            carve(8, y, 0);
        }
        for x in 8..=13 {
            carve(x, 5, 0);
        }
        carve(12, 0, 0);
        carve(13, 0, 1);
        for y in 1..=5 {
            carve(13, y, 0);
        }
    }

    let cell = |x: i32, y: i32| y * w + x;
    let spot_cells = [
        cell(6, 0),  // 0: sp_0 (P0)
        cell(8, 0),  // 1: s_a  (P1 -> P0)
        cell(8, 3),  // 2: s_b  (P1 -> P2)
        cell(13, 5), // 3: c_core (P1)
        cell(6, 3),  // 4: sp_2 (P2)
    ];
    let mut cell_spot = vec![-1i32; n];
    for (i, &c) in spot_cells.iter().enumerate() {
        cell_spot[c as usize] = i as i32;
    }
    let spot_chain = [0, 1, 2, 3, 4];
    let spot_stock = [2; 5];
    let agent_type = [0, 0, 0];
    let agent_cell = [cell(1, 0), cell(11, 0), cell(1, 3)];
    let agent_fuel = [8, 100, 8];
    let coll = [BitMask256::default(); 3];
    let mut prob = SolverProblem::from_slices(
        w,
        h,
        16,
        100,
        5,
        5,
        3,
        1,
        5,
        &terrain,
        &road_state,
        &cell_spot,
        &spot_cells,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &agent_type,
        &agent_cell,
        &agent_fuel,
        &coll,
        &[16],
        None,
        4.0,
        8.0,
        1,
        1,
    );
    prob.matheuristic_mode = true;
    prob.precompute_apsp(1);

    let view = ActiveProblemView::build(&prob);
    let build_init = |sc: &mut HkScratch| -> PartitionState {
        let mut st = PartitionState::new(3, view.nc);
        for (p, sps) in [&[0u16][..], &[1, 2, 3][..], &[4][..]].into_iter().enumerate() {
            for &sp in sps {
                let cidx = view.spot_to_cidx[sp as usize] as usize;
                st.add_chain(&view, p, cidx, sp);
            }
            st.p_eval[p] = eval_patrol_hk(&prob, p, &st.p_spots[p], 0, 0, sc);
        }
        st
    };

    let mut scratch = HkScratch::new();
    let st_init = build_init(&mut scratch);
    assert_eq!(st_init.p_eval[0].eff_steps, 11, "P0 must have 11/16 steps (5 slack)");
    assert_eq!(st_init.p_eval[1].eff_steps, 24, "P1 must have 24/16 steps (+8 overflow)");
    assert_eq!(st_init.p_eval[2].eff_steps, 11, "P2 must have 11/16 steps (5 slack)");

    // 1. Control: without single_ov_split, Passes 1-3 stall
    {
        let mut st_off = build_init(&mut scratch);
        let imp_off = polish_spots_vnd_ext(
            &prob,
            &view,
            &mut st_off,
            0,
            0,
            prob.day_steps,
            0,
            6,
            false,
            Instant::now() + Duration::from_secs(1),
            &mut scratch,
        );
        assert!(!imp_off, "Passes 1-3 must stall when neither P0 nor P2 has >= 8 slack alone without single_ov_split");
        assert!(st_off.p_eval.iter().any(|e| e.eff_steps > 16));
    }

    // 2. Enabled: single_ov_split splits 1 spot to P0 and 1 spot to P2 -> 5/5 chains
    let mut st_on = build_init(&mut scratch);
    let imp_on = polish_spots_vnd_ext(
        &prob,
        &view,
        &mut st_on,
        0,
        0,
        prob.day_steps,
        0,
        6,
        true,
        Instant::now() + Duration::from_secs(1),
        &mut scratch,
    );
    assert!(imp_on, "Pass 4 split ejection must improve the stalled ov_cnt==1 partition");
    for p in 0..3 {
        assert!(
            st_on.p_eval[p].eff_steps <= 16 && st_on.p_eval[p].f_over == 0,
            "patrol {p} remained overloaded: steps={} f_over={}",
            st_on.p_eval[p].eff_steps,
            st_on.p_eval[p].f_over
        );
    }
    let snap = PartitionSnap {
        key: (1, st_on.cov_cnt, st_on.new_match_cnt, 0, 0, 0, 0),
        hash: compute_partition_hash(&st_on.p_spots),
        p_spots: st_on.p_spots.clone(),
        p_modes: st_on.p_eval.iter().map(|e| e.best_mode).collect(),
        p_need_rf: st_on.p_eval.iter().map(|e| e.need_rf).collect(),
    };
    let cand = build_candidate_from_snap_ext(&prob, &snap, false, false, &mut scratch);
    let mut ws = DecodeWorkspace::new();
    let mut plan = FlatPlan::default();
    let mut metrics = DecodedMetrics::default();
    decode_and_score(&prob, &cand, &mut ws, &mut plan, &mut metrics);
    let tr = crate::polish::simulate_prob_trace(&prob, &plan);
    assert!(tr.valid);
    assert_eq!(tr.daily_chains, 5);
}

#[test]
fn test_single_overload_three_hop_vnd_chain_clears_distant_slack() {
    let w = 32i32;
    let h = 8i32;
    let n = (w * h) as usize;
    let terrain = vec![0i32; n];
    let road_state = vec![0i32; n];
    let cell = |x: i32, y: i32| y * w + x;
    let spot_cells = [
        cell(4, 2),  // 0: P0 core
        cell(10, 2), // 1: P0 -> P1
        cell(20, 2), // 2: P1 -> P2
        cell(30, 2), // 3: P2 -> P3
        cell(30, 6), // 4: P3 core
    ];
    let mut cell_spot = vec![-1i32; n];
    for (i, &c) in spot_cells.iter().enumerate() {
        cell_spot[c as usize] = i as i32;
    }
    let spot_chain = [0, 1, 2, 3, 4];
    let spot_stock = [2; 5];
    let agent_type = [0, 0, 0, 0];
    let agent_cell = [cell(0, 2), cell(12, 2), cell(22, 2), cell(30, 4)];
    let agent_fuel = [100; 4];
    let coll = [BitMask256::default(); 4];
    let mut prob = SolverProblem::from_slices(
        w,
        h,
        16,
        100,
        5,
        5,
        4,
        1,
        5,
        &terrain,
        &road_state,
        &cell_spot,
        &spot_cells,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &agent_type,
        &agent_cell,
        &agent_fuel,
        &coll,
        &[16],
        None,
        4.0,
        8.0,
        1,
        1,
    );
    prob.matheuristic_mode = true;
    prob.precompute_apsp(1);

    let view = ActiveProblemView::build(&prob);
    let build_init = |sc: &mut HkScratch| -> PartitionState {
        let mut st = PartitionState::new(4, view.nc);
        for (p, sps) in [&[0u16, 1][..], &[2][..], &[3][..], &[4][..]].into_iter().enumerate() {
            for &sp in sps {
                let cidx = view.spot_to_cidx[sp as usize] as usize;
                st.add_chain(&view, p, cidx, sp);
            }
            st.p_eval[p] = eval_patrol_hk(&prob, p, &st.p_spots[p], 0, 0, sc);
        }
        st
    };
    let mut scratch = HkScratch::new();
    {
        let mut st_off = build_init(&mut scratch);
        assert!(!polish_spots_vnd_ext(
            &prob,
            &view,
            &mut st_off,
            0,
            0,
            prob.day_steps,
            0,
            6,
            false,
            Instant::now() + Duration::from_secs(1),
            &mut scratch,
        ));
    }

    let mut st_on = build_init(&mut scratch);
    assert!(polish_spots_vnd_ext(
        &prob,
        &view,
        &mut st_on,
        0,
        0,
        prob.day_steps,
        0,
        6,
        true,
        Instant::now() + Duration::from_secs(1),
        &mut scratch,
    ));
    assert!(st_on.p_eval.iter().all(|e| e.eff_steps <= 16));
}
