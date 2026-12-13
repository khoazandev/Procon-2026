use super::super::*;

#[test]
fn test_patrol_udon_beam_polish_repacks_full_budget_route_keeping_brands() {
    let terrain = vec![0i32; 36];
    let road_state = vec![0i32; 36];
    let mut cell_spot = vec![-1i32; 36];
    // East dense corridor (5 spots in 10 steps) vs south detour (2 spots in 10 steps), plus P1 corner.
    let spot_cell = [1i32, 2, 3, 4, 5, 18, 30, 29, 23];
    for (s, &c) in spot_cell.iter().enumerate() {
        cell_spot[c as usize] = s as i32;
    }
    let spot_chain = [0, 0, 1, 1, 0, 0, 1, 2, 2];
    let spot_stock = [4; 9];
    let agent_types = [0, 0];
    let agent_starts = [0, 35];
    let agent_fuels = [40, 40];
    let prob = SolverProblem::from_slices(
        6,
        6,
        10,
        40,
        9,
        3,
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
        &agent_types,
        &agent_starts,
        &agent_fuels,
        &[BitMask256::default(); 2],
        &[],
        None,
        2.0,
        4.0,
        8,
        1,
    );
    // Base plan: P0 spends all 10 steps going south 0->6->12->18->24->30 (0 slack, 2 udons, brands {0,1});
    // P1 collects {29, 23} (2 udons, brand {2}). Total = 3/3 brands, 4 udons.
    let base_plan = pack_and_pad_plan(
        &prob.grid,
        2,
        10,
        &agent_starts,
        &[
            vec![(0, 4), (0, 3), (0, 4), (0, 3), (0, 4)],
            vec![(0, 1), (0, 0), (1, 6)],
        ],
    )
    .unwrap();
    let tr0 = simulate_prob_trace(&prob, &base_plan);
    assert!(tr0.valid);
    assert_eq!(tr0.daily_chains, 3);
    assert_eq!(tr0.udons, 4);
    let sc0 = canonical_plan_score(&prob, &tr0);

    let boosted = patrol_udon_beam_polish(&prob, &base_plan, 100.0)
        .expect("beam should repack full-budget route into denser corridor");
    let tr1 = simulate_prob_trace(&prob, &boosted);
    assert!(tr1.valid, "repacked plan must remain strictly valid");
    assert_eq!(tr1.daily_chains, 3, "must preserve 100% daily brands");
    assert!(
        tr1.udons >= 7,
        "expected >= 7 udons after repacking (base 4, got {})",
        tr1.udons
    );
    assert!(canonical_plan_score(&prob, &tr1) > sc0);
}

#[test]
fn test_pairwise_udon_beam_repack_transfers_unique_brand_for_more_udons() {
    let terrain = vec![0i32; 7];
    let road_state = vec![0i32; 7];
    let mut cell_spot = vec![-1i32; 7];
    // 7x1 strip: Spot 0 at cell 4 (brand 0, stock=1) pins P0@3 away from dense west corridor {2,1,0}.
    let spot_cell = [4i32, 2, 1, 0, 6];
    for (s, &c) in spot_cell.iter().enumerate() {
        cell_spot[c as usize] = s as i32;
    }
    let spot_chain = [0, 1, 1, 1, 2];
    let spot_stock = [1, 2, 2, 2, 2];
    let agent_types = [0, 0];
    let agent_starts = [3, 5];
    let agent_fuels = [40, 40];
    let prob = SolverProblem::from_slices(
        7,
        1,
        6,
        40,
        5,
        3,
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
        &agent_types,
        &agent_starts,
        &agent_fuels,
        &[BitMask256::default(); 2],
        &[],
        None,
        3.0,
        6.0,
        8,
        1,
    );
    // Base plan: P0 does 3->4->3->2 (brand 0 stock=1 + brand 1 = 2 udons); P1 does 5->6 (brand 2 = 1 udon).
    let base_plan = pack_and_pad_plan(
        &prob.grid,
        2,
        6,
        &agent_starts,
        &[
            vec![(0, 2), (0, 5), (0, 5)],
            vec![(0, 2), (1, 4)],
        ],
    )
    .unwrap();
    let tr0 = simulate_prob_trace(&prob, &base_plan);
    assert!(tr0.valid);
    assert_eq!(tr0.daily_chains, 3);
    assert_eq!(tr0.udons, 3);

    // Single-patrol beam is stuck in a 1-patrol Nash equilibrium (Spot 0 stock=1 exhausted by P0).
    assert!(patrol_udon_beam_polish(&prob, &base_plan, 100.0).is_none());

    // Pairwise 2-patrol repack frees Spot 0 to P1 (5->6->5->4) so P0 sweeps 3->2->1->0 (5 udons, 3/3 brands).
    let repacked = patrol_udon_beam_polish_ext(
        &prob,
        &base_plan,
        200.0,
        UdonBeamOpts {
            seed: 7,
            deep: true,
            lock_eod: false,
            min_end_fuels: None,
            lock_tanker_cell: true,
            check_roads: true,
        },
    )
    .expect("pairwise repack should transfer brand 0 from P0 to P1");
    let tr1 = simulate_prob_trace(&prob, &repacked);
    assert!(tr1.valid);
    assert_eq!(tr1.daily_chains, 3);
    assert_eq!(tr1.udons, 5);
}

#[test]
fn test_post_lookahead_udon_locked_preserves_exact_eod_cells_and_fuels() {
    let terrain = vec![0i32; 5];
    let road_state = vec![0i32; 5];
    let mut cell_spot = vec![-1i32; 5];
    let spot_cell = [1i32, 2, 3, 4];
    for (s, &c) in spot_cell.iter().enumerate() {
        cell_spot[c as usize] = s as i32;
    }
    let spot_chain = [1, 0, 1, 1];
    let spot_stock = [2, 2, 2, 2];
    let agent_types = [0, 1];
    let agent_starts = [0, 2];
    let agent_fuels = [40, 40];
    let prob = SolverProblem::from_slices(
        5,
        1,
        10,
        40,
        4,
        2,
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
        &[6],
        None,
        3.0,
        6.0,
        8,
        1,
    );
    // Base plan: P0 goes 0->1->2 and waits 6 ticks with Tanker at cell 2 (2 udons, EOD cells [2,2], fuels [40,40]).
    let base_plan = pack_and_pad_plan(
        &prob.grid,
        2,
        10,
        &agent_starts,
        &[vec![(0, 2), (0, 2), (1, 6)], vec![(1, 10)]],
    )
    .unwrap();
    let tr0 = simulate_prob_trace(&prob, &base_plan);
    assert!(tr0.valid);
    assert_eq!(tr0.daily_chains, 2);
    assert_eq!(tr0.udons, 2);
    assert_eq!(&tr0.end_cells[..2], &[2, 2]);
    assert_eq!(&tr0.end_fuels[..2], &[40, 40]);

    let repacked = polish_post_lookahead_udon_locked(&prob, &base_plan, 200.0, 42, 1)
        .expect("EOD-locked polish should detour to cell 3 and return to cell 2 for +1 udon");
    let tr1 = simulate_prob_trace(&prob, &repacked);
    assert!(tr1.valid);
    assert!(lock_eod_preserved(&prob, &tr0, &tr1));
    assert_eq!(&tr1.end_cells[..2], &[2, 2]);
    assert_eq!(&tr1.end_fuels[..2], &[40, 40]);
    assert_eq!(tr1.daily_chains, 2);
    assert_eq!(tr1.udons, 3);

    let mut bad_cell = tr1.clone();
    bad_cell.end_cells[0] = 4;
    assert!(!lock_eod_preserved(&prob, &tr0, &bad_cell));

    let mut bad_fuel = tr1.clone();
    bad_fuel.end_fuels[0] = 39;
    assert!(!lock_eod_preserved(&prob, &tr0, &bad_fuel));

    // Expired absolute deadline must abort leg build, polish, and cleanup immediately.
    let expired = Instant::now()
        .checked_sub(Duration::from_millis(1))
        .unwrap_or_else(Instant::now);
    assert!(build_udon_beam_legs(&prob, expired).is_none());
    assert!(
        polish_post_lookahead_udon_locked_timed(&prob, &base_plan, expired, 42, 1, None)
            .is_none()
    );
    assert!(scavenge_patrol_tails_until(&prob, &base_plan, Some(expired)).is_none());
    assert!(decongest_roads_for_tomorrow_until(&prob, &base_plan, Some(expired)).is_none());
}

#[test]
fn test_lock_eod_preserved_includes_expected_rival_stays_and_calibrated_floor() {
    // 3x1 all-road line (internal terrain 3 = road), 4 players, busy=2.0, jam=4.0, Day 1 of 2.
    let terrain = [3i32, 3, 3];
    let road_state_smooth = [0i32, 0, 0];
    let cell_spot = [-1i32, 0, -1];
    let spot_cell = [1i32];
    let spot_chain = [0i32];
    let spot_stock = [2i32];
    let prob = SolverProblem::from_slices(
        3,
        1,
        10,
        40,
        1,
        1,
        1,
        1,
        2,
        &terrain,
        &road_state_smooth,
        &cell_spot,
        &spot_cell,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &[0],
        &[0],
        &[40],
        &[BitMask256::default()],
        &[10],
        None,
        2.0,
        4.0,
        4,
        1,
    );
    let mut orig = SimTraceResult {
        valid: true,
        stays: vec![0, 6, 0],
        ..Default::default()
    };
    orig.end_cells[0] = 1;
    orig.end_fuels[0] = 30;
    let mut cand = orig.clone();
    cand.stays[1] = 7;

    // With 4 players, busy=2.0, and 1 expected rival stay on cell 1:
    // orig crowd = (6 + 1)/4 = 1.75 < 2.0 (smooth), cand crowd = (7 + 1)/4 = 2.0 >= 2.0 (busy).
    let rivals = [0.0f32, 1.0, 0.0];
    assert!(
        !lock_eod_preserved_with_rivals(&prob, &orig, &cand, Some(&rivals)),
        "raising own stays 6->7 with 1 rival stay flips smooth->busy and must be rejected"
    );
    // Without rival stays on multiplayer, any increase in road stays must be rejected.
    assert!(!lock_eod_preserved_with_rivals(&prob, &orig, &cand, None));
    // Decreasing or matching road stays is always preserved.
    let mut safer = orig.clone();
    safer.stays[1] = 6;
    assert!(lock_eod_preserved_with_rivals(&prob, &orig, &safer, Some(&rivals)));
    assert!(lock_eod_preserved_with_rivals(&prob, &orig, &safer, None));

    // Calibrated background floor check: 0.75 * (2.0 * 4) * 1.0 = 6.0.
    // Raising own stays 1 -> 2 pushes calibrated flow 1.75 -> 2.0 even with rival_stays = 0.
    let mut orig_cal = orig.clone();
    orig_cal.stays = vec![0, 1, 0];
    let mut cand_cal = orig_cal.clone();
    cand_cal.stays[1] = 2;
    assert!(!lock_eod_preserved_with_rivals(
        &prob,
        &orig_cal,
        &cand_cal,
        Some(&[0.0f32, 0.0, 0.0]),
    ));

    // Busy observed road (step_cost=2 => obs=1): raising own stays 0 -> 1 escalates worse to jammed.
    let road_state_busy = [0i32, 1, 0];
    let prob_busy = SolverProblem::from_slices(
        3,
        1,
        10,
        40,
        1,
        1,
        1,
        1,
        2,
        &terrain,
        &road_state_busy,
        &cell_spot,
        &spot_cell,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &[0],
        &[0],
        &[40],
        &[BitMask256::default()],
        &[10],
        None,
        3.0,
        6.0,
        8,
        1,
    );
    let mut orig_b = orig.clone();
    orig_b.stays = vec![0, 0, 0];
    let mut cand_b = orig_b.clone();
    cand_b.stays[1] = 1;
    assert!(!lock_eod_preserved_with_rivals(
        &prob_busy,
        &orig_b,
        &cand_b,
        Some(&[0.0f32, 0.0, 0.0]),
    ));

    // Safe increase on 8-player smooth road (busy=3.0): crowd 2/8=0.25, cal (1+18)/8=2.375 < 3.0.
    let prob_safe = SolverProblem::from_slices(
        3,
        1,
        10,
        40,
        1,
        1,
        1,
        1,
        2,
        &terrain,
        &road_state_smooth,
        &cell_spot,
        &spot_cell,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &[0],
        &[0],
        &[40],
        &[BitMask256::default()],
        &[10],
        None,
        3.0,
        6.0,
        8,
        1,
    );
    assert!(lock_eod_preserved_with_rivals(
        &prob_safe,
        &orig_b,
        &cand_b,
        Some(&[0.0f32, 1.0, 0.0]),
    ));
}

#[test]
fn test_repack_locked_eod_target_candidates_packs_udons_with_fuel_floor_and_honors_deadline() {
    let terrain = vec![0i32; 6];
    let road_state = vec![0i32; 6];
    let cell_spot = [-1i32, 0, 1, 2, 3, -1];
    let spot_cell = [1i32, 2, 3, 4];
    let spot_chain = [0i32, 1, 1, 1];
    let spot_stock = [2i32, 2, 2, 2];
    let prob = SolverProblem::from_slices(
        6,
        1,
        16,
        40,
        4,
        2,
        1,
        1,
        2,
        &terrain,
        &road_state,
        &cell_spot,
        &spot_cell,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &[0],
        &[0],
        &[40],
        &[BitMask256::default()],
        &[20],
        None,
        3.0,
        6.0,
        8,
        1,
    );
    // Naked brand-only target skeleton: 0 -> 1 -> 2 -> 1 (2 udons, 2/2 brands, end cell=1, end fuel=37).
    let naked = pack_and_pad_plan(
        &prob.grid,
        1,
        16,
        &[0],
        &[vec![(0, 2), (0, 2), (0, 5), (1, 10)]],
    )
    .unwrap();
    let tr0 = simulate_prob_trace(&prob, &naked);
    assert!(tr0.valid);
    assert_eq!((tr0.daily_chains, tr0.udons, tr0.end_cells[0], tr0.end_fuels[0]), (2, 2, 1, 37));

    // Strict post-lookahead fuel lock (requires end_fuel >= 37) cannot spend fuel to add spots 2 & 3.
    assert!(polish_post_lookahead_udon_locked_timed(
        &prob,
        &naked,
        Instant::now() + Duration::from_millis(120),
        7,
        1,
        None,
    )
    .is_none());

    // Pre-rollout target-endpoint repacker with oracle fuel floor 30 packs all 4 udons while
    // preserving exact target EOD cell 1 and end_fuel >= 30.
    let mut floors = [0i32; MAX_AGENTS];
    floors[0] = 30;
    let repacked = repack_locked_eod_target_candidates(
        &prob,
        &[(naked.clone(), floors)],
        Instant::now() + Duration::from_millis(200),
        7,
        1,
        None,
    );
    assert_eq!(repacked.len(), 1);
    let (idx1, ref pl1, ref tr1, sc1) = repacked[0];
    assert_eq!(idx1, 0);
    assert!(tr1.valid);
    assert_eq!(tr1.daily_chains, 2);
    assert_eq!(tr1.udons, 4);
    assert_eq!(tr1.end_cells[0], 1);
    assert_eq!(tr1.end_fuels[0], 33);
    assert_eq!(sc1, canonical_plan_score(&prob, tr1));
    assert_eq!(simulate_prob_trace(&prob, pl1).udons, tr1.udons);

    // Tighter fuel floor 34 prevents visiting cell 4 (which costs 7 fuel -> 33),
    // stopping at cell 3 (3 udons, 35 fuel >= 34) while keeping exact EOD cell 1.
    let mut tighter_floors = [0i32; MAX_AGENTS];
    tighter_floors[0] = 34;
    let repacked_tight = repack_locked_eod_target_candidates(
        &prob,
        &[(naked.clone(), tighter_floors)],
        Instant::now() + Duration::from_millis(200),
        7,
        1,
        None,
    );
    assert_eq!(repacked_tight.len(), 1);
    let (_, _, ref tr2, _) = repacked_tight[0];
    assert!(tr2.valid);
    assert_eq!((tr2.daily_chains, tr2.udons, tr2.end_cells[0], tr2.end_fuels[0]), (2, 3, 1, 35));

    // Expired deadline returns empty immediately for both repacker and timed tanker sweep.
    let expired = Instant::now()
        .checked_sub(Duration::from_millis(1))
        .unwrap_or_else(Instant::now);
    assert!(upgrade_tanker_sweep_and_chase_until(&prob, &naked, Some(expired)).is_empty());
    assert!(repack_locked_eod_target_candidates(
        &prob,
        &[(naked, floors)],
        expired,
        7,
        1,
        None,
    )
    .is_empty());
}

#[test]
fn test_udon_lns_sa_improve_locks_brands_and_eod_and_honors_deadline() {
    let terrain = vec![0i32; 6];
    let road_state = vec![0i32; 6];
    let cell_spot = [-1i32, 0, 1, 2, 3, -1];
    let spot_cell = [1i32, 2, 3, 4];
    let spot_chain = [0i32, 1, 1, 1];
    let spot_stock = [2i32, 2, 2, 2];
    let prob = SolverProblem::from_slices(
        6,
        1,
        16,
        40,
        4,
        2,
        1,
        1,
        2,
        &terrain,
        &road_state,
        &cell_spot,
        &spot_cell,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &[0],
        &[0],
        &[40],
        &[BitMask256::default()],
        &[20],
        None,
        3.0,
        6.0,
        8,
        1,
    );
    // Suboptimal full-brand incumbent: 0 -> 1 -> 2 -> 1 (2/2 brands, 2 udons, EOD cell=1, fuel=37).
    let inc = pack_and_pad_plan(
        &prob.grid,
        1,
        16,
        &[0],
        &[vec![(0, 2), (0, 2), (0, 5), (1, 10)]],
    )
    .unwrap();
    let tr0 = simulate_prob_trace(&prob, &inc);
    assert!(tr0.valid);
    assert_eq!((tr0.daily_chains, tr0.udons, tr0.end_cells[0], tr0.end_fuels[0]), (2, 2, 1, 37));

    // 1. Expired deadline must return None immediately without running LNS iterations.
    let expired = Instant::now()
        .checked_sub(Duration::from_millis(1))
        .unwrap_or_else(Instant::now);
    let t_exp = Instant::now();
    assert!(udon_lns_sa_improve(
        &prob,
        &inc,
        expired,
        UdonLnsOpts {
            seed: 11,
            lock_eod: true,
            min_end_fuels: None,
            lock_tanker_cell: true,
            check_roads: true,
        },
        1,
        None,
    )
    .is_none());
    assert!(t_exp.elapsed() < Duration::from_millis(50));

    // 2. Strict fuel lock (end_fuel >= 37) must never violate fuel floor.
    assert!(udon_lns_sa_improve(
        &prob,
        &inc,
        Instant::now() + Duration::from_millis(40),
        UdonLnsOpts {
            seed: 13,
            lock_eod: true,
            min_end_fuels: None,
            lock_tanker_cell: true,
            check_roads: true,
        },
        1,
        None,
    )
    .is_none());

    // 3. With oracle fuel floor 30 and locked EOD cell 1, LNS+SA improves udons (2 -> 4)
    //    while locking brand set, EOD cell, fuel floor, and honoring the absolute deadline.
    let mut floors = [0i32; MAX_AGENTS];
    floors[0] = 30;
    let dl = Instant::now() + Duration::from_millis(160);
    let (_, tr_imp, hit_at) = udon_lns_sa_improve(
        &prob,
        &inc,
        dl,
        UdonLnsOpts {
            seed: 17,
            lock_eod: true,
            min_end_fuels: Some(floors),
            lock_tanker_cell: true,
            check_roads: true,
        },
        1,
        None,
    )
    .expect("udon_lns_sa_improve should pack extra udons under fuel floor 30");
    assert!(tr_imp.valid);
    assert_eq!(tr_imp.daily_chains, 2);
    assert_eq!(tr_imp.daily_chain_mask, tr0.daily_chain_mask);
    assert!(tr_imp.udons > tr0.udons, "expected udons > 2, got {}", tr_imp.udons);
    assert_eq!(tr_imp.end_cells[0], 1);
    assert!(tr_imp.end_fuels[0] >= 30);
    assert!(hit_at <= dl, "reported improvement timestamp must not exceed deadline");

    // 3b. Tighter fuel floor 34 allows 3 udons (end_fuel=35) while forbidding 4 udons (end_fuel=33).
    let mut tight_floors = [0i32; MAX_AGENTS];
    tight_floors[0] = 34;
    let dl_mid = Instant::now() + Duration::from_millis(120);
    let (_, tr_mid, at_mid) = udon_lns_sa_improve(
        &prob,
        &inc,
        dl_mid,
        UdonLnsOpts {
            seed: 23,
            lock_eod: true,
            min_end_fuels: Some(tight_floors),
            lock_tanker_cell: true,
            check_roads: true,
        },
        1,
        None,
    )
    .expect("udon_lns_sa_improve should pack 3 udons under fuel floor 34");
    assert!(tr_mid.valid);
    assert_eq!((tr_mid.daily_chains, tr_mid.udons, tr_mid.end_cells[0]), (2, 3, 1));
    assert!(tr_mid.end_fuels[0] >= 34);
    assert!(at_mid <= dl_mid);

    // 4. Last day (lock_eod = false): maximizes udons while locking brand set and honoring deadline.
    let prob_last = SolverProblem::from_slices(
        6,
        1,
        16,
        40,
        4,
        2,
        1,
        2,
        2,
        &terrain,
        &road_state,
        &cell_spot,
        &spot_cell,
        &spot_chain,
        &spot_stock,
        BitMask256::default(),
        &[0],
        &[0],
        &[40],
        &[BitMask256::default()],
        &[],
        None,
        3.0,
        6.0,
        8,
        1,
    );
    let dl_last = Instant::now() + Duration::from_millis(120);
    let (_, tr_last, at_last) = udon_lns_sa_improve(
        &prob_last,
        &inc,
        dl_last,
        UdonLnsOpts {
            seed: 19,
            lock_eod: false,
            min_end_fuels: None,
            lock_tanker_cell: false,
            check_roads: false,
        },
        1,
        None,
    )
    .expect("last-day udon LNS+SA should pack all 4 udons");
    assert!(tr_last.valid);
    assert_eq!(tr_last.daily_chains, 2);
    assert_eq!(tr_last.udons, 4);
    assert!(at_last <= dl_last);
}

#[test]
fn test_locked_eod_rejects_equal_count_brand_swap() {
    // 5x1 plain line: cell 0 = brand 1, cell 2 = brand 0 (start/EOD), cells 3 & 4 = brand 2.
    // With 8 steps, 2->1->0->1->2 collects {0, 1} (2 brands, 2 udons), while 2->3->4->3->2
    // collects {0, 2} (2 brands, 3 udons, identical end cell 2 and end fuel 36).
    let terrain = vec![0i32; 5];
    let road_state = vec![0i32; 5];
    let cell_spot = [1i32, -1, 0, 2, 3];
    let spot_cell = [2i32, 0, 3, 4];
    let spot_chain = [0i32, 1, 2, 2];
    let spot_stock = [2i32, 2, 2, 2];
    let build_prob = |day_steps: i32| {
        SolverProblem::from_slices(
            5,
            1,
            day_steps,
            40,
            4,
            3,
            1,
            1,
            2,
            &terrain,
            &road_state,
            &cell_spot,
            &spot_cell,
            &spot_chain,
            &spot_stock,
            BitMask256::default(),
            &[0],
            &[2],
            &[40],
            &[BitMask256::default()],
            &[12],
            None,
            3.0,
            6.0,
            4,
            1,
        )
    };

    let mut prob8 = build_prob(8);
    let orig_plan = pack_and_pad_plan(
        &prob8.grid,
        1,
        8,
        &[2],
        &[vec![(0, 5), (0, 5), (0, 2), (0, 2)]],
    )
    .unwrap();
    let swap_plan = pack_and_pad_plan(
        &prob8.grid,
        1,
        8,
        &[2],
        &[vec![(0, 2), (0, 2), (0, 5), (0, 5)]],
    )
    .unwrap();
    let orig_tr = simulate_prob_trace(&prob8, &orig_plan);
    let swap_tr = simulate_prob_trace(&prob8, &swap_plan);
    assert!(orig_tr.valid && swap_tr.valid);
    assert_eq!((orig_tr.daily_chains, orig_tr.udons, orig_tr.end_cells[0], orig_tr.end_fuels[0]), (2, 2, 2, 36));
    assert_eq!((swap_tr.daily_chains, swap_tr.udons, swap_tr.end_cells[0], swap_tr.end_fuels[0]), (2, 3, 2, 36));
    assert!(!swap_tr.daily_chain_mask.contains_all(&orig_tr.daily_chain_mask));

    let mut floors = [0i32; MAX_AGENTS];
    floors[0] = 30;
    assert!(!lock_eod_preserved(&prob8, &orig_tr, &swap_tr));
    assert!(!lock_eod_preserved_with_floors(
        &prob8,
        &orig_tr,
        &swap_tr,
        None,
        Some(&floors),
        false,
        false,
    ));
    assert!(
        polish_post_lookahead_udon_locked_timed(
            &prob8,
            &orig_plan,
            Instant::now() + Duration::from_millis(120),
            7,
            1,
            None,
        )
        .is_none(),
        "post-lookahead locked beam must reject equal-count brand swap"
    );
    assert!(
        repack_locked_eod_target_candidates(
            &prob8,
            &[(orig_plan, floors)],
            Instant::now() + Duration::from_millis(120),
            7,
            1,
            None,
        )
        .is_empty(),
        "robust repacker must reject equal-count brand swap"
    );
    prob8.is_last_day = true;
    assert!(!lock_eod_preserved_with_floors(
        &prob8,
        &orig_tr,
        &swap_tr,
        None,
        Some(&floors),
        false,
        false,
    ));

    // With 12 steps, visiting {0, 1, 2} (strict superset of {0, 1}) IS valid and accepted.
    let prob12 = build_prob(12);
    let orig12 = pack_and_pad_plan(
        &prob12.grid,
        1,
        12,
        &[2],
        &[vec![(0, 5), (0, 5), (0, 2), (0, 2), (1, 4)]],
    )
    .unwrap();
    let orig12_tr = simulate_prob_trace(&prob12, &orig12);
    let repacked = repack_locked_eod_target_candidates(
        &prob12,
        &[(orig12, floors)],
        Instant::now() + Duration::from_millis(150),
        7,
        1,
        None,
    );
    assert_eq!(repacked.len(), 1);
    let (_, _, ref tr_sup, _) = repacked[0];
    assert!(tr_sup.valid);
    assert!(tr_sup.daily_chain_mask.contains_all(&orig12_tr.daily_chain_mask));
    assert!(tr_sup.udons > orig12_tr.udons);
    assert_eq!(tr_sup.end_cells[0], 2);
    assert!(tr_sup.end_fuels[0] >= 30);
}
