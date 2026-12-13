use super::super::*;

#[test]
fn udon_refit_requires_all_brand_forecasts_to_hold() {
    let base = RobustPreview {
        today_daily: 25,
        today_udons: 111,
        forecast_daily: 25,
        worst_daily: 25,
        slack_daily: 25,
        pess_brand_slack: 24,
        pess_min_fuel: 59,
        today_score: 252518279670,
    };
    let extra = RobustPreview {
        today_udons: 112,
        pess_brand_slack: 10,
        pess_min_fuel: 38,
        today_score: 252515237330,
        ..base
    };
    assert!(udon_refit_preserves_forecast(base, extra));
    for regressed in [
        RobustPreview { today_daily: 24, ..extra },
        RobustPreview { forecast_daily: 24, ..extra },
        RobustPreview { worst_daily: 24, ..extra },
        RobustPreview { slack_daily: 24, ..extra },
        base,
    ] {
        assert!(!udon_refit_preserves_forecast(base, regressed));
    }
}

#[test]
fn two_day_robust_roads_preserve_jams_and_apply_tight_day_busy_floor() {
    assert!(!is_ultra_tight_eve(6, 41, 16, 20, 400, false));
    assert!(is_ultra_tight_eve(6, 41, 16, 20, 400, true));
    assert!(!is_ultra_tight_eve(5, 85, 16, 20, 400, true));
    assert!(!is_ultra_tight_eve(5, 96, 16, 32, 1024, true));

    let raw = r#"{
      "daySeconds": [30.0, 30.0],
      "daySteps": [85, 41],
      "fuelLimits": 80,
      "players": 8,
      "busyThreshold": 3.0,
      "jammedThreshold": 6.0,
      "agents": [0, 1],
      "spots": [
        {"pos": 0, "brand": 0, "stocks": 2},
        {"pos": 2, "brand": 1, "stocks": 2}
      ],
      "map": {
        "width": 4,
        "height": 2,
        "cells": [[0, 1, 1, 1], [1, 0, 0, 0]]
      }
    }"#;
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
    // Cells 1, 2, 3, 4 are roads (wire terrain 1 -> internal road).
    let prev_stays = vec![0.0; cfg.num_cells];
    let rival_stays = vec![0.0; cfg.num_cells];
    let own_prev = vec![0i32; cfg.num_cells];
    let mut own_today = vec![0i32; cfg.num_cells];
    let mut observed = vec![0i32; cfg.num_cells];
    observed[1] = 2; // observed jam must NOT be capped down to 1
    observed[2] = 1; // observed busy + own stay must escalate to 2
    own_today[2] = 1;
    observed[3] = 0; // quiet road gets busy floor (1) on tight_next=true, stays 0 on tight_next=false

    let (f_gen, w_gen) = build_robust_next_day_roads(
        &cfg, &prev_stays, &own_today, &rival_stays, &own_prev, &observed, false,
    );
    assert_eq!(f_gen[1], 2);
    assert_eq!(w_gen[1], 2);
    assert_eq!(w_gen[2], 2);
    assert_eq!(w_gen[3], 0);
    assert_eq!(w_gen[0], 0); // plain cell stays 0

    let (_, w_tight) = build_robust_next_day_roads(
        &cfg, &prev_stays, &own_today, &rival_stays, &own_prev, &observed, true,
    );
    assert_eq!(w_tight[1], 2);
    assert_eq!(w_tight[2], 2);
    assert_eq!(w_tight[3], 1);
    assert_eq!(w_tight[4], 1);
    assert_eq!(w_tight[0], 0);

    // Even with own_today=0, an observed-busy road-spot cell (cell 2) escalates to 2 on tight_next=true.
    own_today[2] = 0;
    let (_, w_spot_jam) = build_robust_next_day_roads(
        &cfg, &prev_stays, &own_today, &rival_stays, &own_prev, &observed, true,
    );
    assert_eq!(w_spot_jam[2], 2);
}

#[test]
fn two_day_robust_tradeoff_keeps_vhard0_high_udon_incumbent_unless_cheap_or_cliff() {
    // Vhard0 Day 3 pattern (C=24, U=72): incumbent gets full 24/24 on forecast and 23/24
    // under extreme congestion (gap=1), while a pruned EOD-target candidate drops 37 udons
    // (72 -> 35) to reach 24/24 worst_daily.
    let vhard_inc = Some(RobustPreview {
        today_daily: 24,
        today_udons: 72,
        forecast_daily: 24,
        worst_daily: 23,
        slack_daily: 23,
        pess_brand_slack: 0,
        pess_min_fuel: 16,
        today_score: 2_410_756_240,
    });
    let vhard_pruned = Some(RobustPreview {
        today_daily: 24,
        today_udons: 35,
        forecast_daily: 24,
        worst_daily: 24,
        slack_daily: 24,
        pess_brand_slack: 4,
        pess_min_fuel: 16,
        today_score: 2_407_400_000,
    });
    let vhard_cheap_survivor = Some(RobustPreview {
        today_daily: 24,
        today_udons: 60,
        forecast_daily: 24,
        worst_daily: 24,
        slack_daily: 24,
        pess_brand_slack: 4,
        pess_min_fuel: 16,
        today_score: 2_409_650_000,
    });
    let vhard_cliff_inc = Some(RobustPreview {
        today_daily: 24,
        today_udons: 72,
        forecast_daily: 24,
        worst_daily: 22, // worst gap == 2: genuine congestion cliff
        slack_daily: 22,
        pess_brand_slack: 0,
        pess_min_fuel: 16,
        today_score: 2_410_756_240,
    });

    // Tradeoff keeps the 72-udon incumbent under both step_slack > 0 and step_slack == 0.
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vhard_inc, vhard_pruned], true, true, 24, 72),
        0
    );
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vhard_inc, vhard_pruned], true, false, 24, 72),
        0
    );

    // When a low-cost survivor (-12 udons) achieves 24/24 worst + slack, tradeoff takes it.
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(
            &[vhard_inc, vhard_pruned, vhard_cheap_survivor],
            true,
            true,
            24,
            72,
        ),
        2
    );

    // When the incumbent suffers a >= 2 brand worst-case cliff, tradeoff hard-switches even at -37 udons.
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vhard_cliff_inc, vhard_pruned], true, true, 24, 72),
        1
    );

    // Vmedium0 Day 1 pattern (C=16, U=52): do not dump 21 udons purely for slack_daily 15 -> 16
    // when worst_daily is already full 16/16, and do not dump 28 udons for +1 tick of pess_brand_slack.
    let vm_d1_inc = Some(RobustPreview {
        today_daily: 16,
        today_udons: 52,
        forecast_daily: 16,
        worst_daily: 16,
        slack_daily: 15,
        pess_brand_slack: 0,
        pess_min_fuel: 16,
        today_score: 161_606_700_000,
    });
    let vm_d1_pruned = Some(RobustPreview {
        today_daily: 16,
        today_udons: 31,
        forecast_daily: 16,
        worst_daily: 16,
        slack_daily: 16,
        pess_brand_slack: 6,
        pess_min_fuel: 16,
        today_score: 161_604_800_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vm_d1_inc, vm_d1_pruned], true, true, 16, 52),
        0
    );

    let vm_d1_high = Some(RobustPreview {
        today_daily: 16,
        today_udons: 50,
        forecast_daily: 16,
        worst_daily: 16,
        slack_daily: 16,
        pess_brand_slack: 4,
        pess_min_fuel: 16,
        today_score: 161_606_740_000,
    });
    let vm_d1_low_slackier = Some(RobustPreview {
        today_daily: 16,
        today_udons: 22,
        forecast_daily: 16,
        worst_daily: 16,
        slack_daily: 16,
        pess_brand_slack: 5,
        pess_min_fuel: 16,
        today_score: 161_604_030_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vm_d1_high, vm_d1_low_slackier], true, true, 16, 52),
        0
    );

    // Pareto safety on non-tight low-fuel days: a lower-robustness candidate with worse
    // Stage-1 fuel/traffic score must never overturn a healthy incumbent via raw udons.
    let healthy_inc = Some(RobustPreview {
        today_daily: 16,
        today_udons: 40,
        forecast_daily: 16,
        worst_daily: 16,
        slack_daily: 16,
        pess_brand_slack: 8,
        pess_min_fuel: 16,
        today_score: 1_606_500_000,
    });
    let starved_cand = Some(RobustPreview {
        today_daily: 16,
        today_udons: 52,
        forecast_daily: 16,
        worst_daily: 15,
        slack_daily: 15,
        pess_brand_slack: 0,
        pess_min_fuel: 2,
        today_score: 1_603_000_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[healthy_inc, starved_cand], false, false, 16, 52),
        0
    );

    // Scaling on small udon-potential days (C=6, U=8): refuses a 50% udon drop (8 -> 4),
    // accepts a small 25% drop (8 -> 6).
    let tiny_inc = Some(RobustPreview {
        today_daily: 6,
        today_udons: 8,
        forecast_daily: 6,
        worst_daily: 5,
        slack_daily: 5,
        pess_brand_slack: 0,
        pess_min_fuel: 8,
        today_score: 600_800_000,
    });
    let tiny_expensive = Some(RobustPreview {
        today_daily: 6,
        today_udons: 4,
        forecast_daily: 6,
        worst_daily: 6,
        slack_daily: 6,
        pess_brand_slack: 2,
        pess_min_fuel: 8,
        today_score: 600_400_000,
    });
    let tiny_cheap = Some(RobustPreview {
        today_daily: 6,
        today_udons: 6,
        forecast_daily: 6,
        worst_daily: 6,
        slack_daily: 6,
        pess_brand_slack: 2,
        pess_min_fuel: 8,
        today_score: 600_600_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[tiny_inc, tiny_expensive], true, true, 6, 8),
        0
    );
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[tiny_inc, tiny_expensive, tiny_cheap], true, true, 6, 8),
        2
    );

    // Incumbent preview timeout falls back safely to 0.
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[None, vhard_pruned], true, true, 24, 72),
        0
    );
}

#[test]
fn two_day_robust_tradeoff_preserves_vmedium0_day6_112_survivor() {
    // Vmedium0 Day 6 canonical case (C=16): incumbent has forecast=15, worst=14; a survivor
    // reaches forecast=16 even at lower Day-6 udons. Tier 1 must always select the survivor.
    let vm_d6_inc = Some(RobustPreview {
        today_daily: 16,
        today_udons: 35,
        forecast_daily: 15,
        worst_daily: 14,
        slack_daily: 14,
        pess_brand_slack: 0,
        pess_min_fuel: 16,
        today_score: 1_603_500_000,
    });
    let vm_d6_survivor = Some(RobustPreview {
        today_daily: 16,
        today_udons: 18,
        forecast_daily: 16,
        worst_daily: 15,
        slack_daily: 16,
        pess_brand_slack: 4,
        pess_min_fuel: 16,
        today_score: 1_601_800_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vm_d6_inc, vm_d6_survivor], true, true, 16, 35),
        1
    );

    // Sub-case: no candidate hits forecast=16 (both forecast=15), survivor improves worst 14 -> 15.
    // Because forecast < ceiling, Tier 2 hard-protects every worst_daily brand.
    let vm_d6_f15_survivor = Some(RobustPreview {
        today_daily: 16,
        today_udons: 20,
        forecast_daily: 15,
        worst_daily: 15,
        slack_daily: 15,
        pess_brand_slack: 4,
        pess_min_fuel: 16,
        today_score: 1_602_000_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vm_d6_inc, vm_d6_f15_survivor], true, true, 16, 35),
        1
    );

    // Sub-case: incumbent hits forecast=16 but collapses to worst=14 (gap == 2).
    // Tier 2 hard-rejects the >= 2 brand worst-case cliff.
    let vm_d6_fragile_f16 = Some(RobustPreview {
        today_daily: 16,
        today_udons: 35,
        forecast_daily: 16,
        worst_daily: 14,
        slack_daily: 14,
        pess_brand_slack: 0,
        pess_min_fuel: 16,
        today_score: 1_603_500_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vm_d6_fragile_f16, vm_d6_survivor], true, true, 16, 35),
        1
    );

    // Sub-case: two forecast=16, worst=15 survivors differing in slack_daily (15 -> 16) at small
    // udon cost (28 -> 24, -4 udons) prefers the 4-step slack-certified survivor.
    let vm_d6_unslack = Some(RobustPreview {
        today_daily: 16,
        today_udons: 28,
        forecast_daily: 16,
        worst_daily: 15,
        slack_daily: 15,
        pess_brand_slack: 0,
        pess_min_fuel: 16,
        today_score: 1_602_800_000,
    });
    let vm_d6_slacked = Some(RobustPreview {
        today_daily: 16,
        today_udons: 24,
        forecast_daily: 16,
        worst_daily: 15,
        slack_daily: 16,
        pess_brand_slack: 4,
        pess_min_fuel: 16,
        today_score: 1_602_400_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vm_d6_unslack, vm_d6_slacked], true, true, 16, 30),
        1
    );

    // `one_fewer` today (today=15) cannot beat a full-forecast incumbent (today=16, f=16),
    // but CAN win when it gains >= +2 forecast brands tomorrow (f=14 -> 16).
    let one_fewer = Some(RobustPreview {
        today_daily: 15,
        today_udons: 30,
        forecast_daily: 16,
        worst_daily: 16,
        slack_daily: 16,
        pess_brand_slack: 4,
        pess_min_fuel: 16,
        today_score: 1_503_000_000,
    });
    let f14_inc = Some(RobustPreview {
        today_daily: 16,
        today_udons: 35,
        forecast_daily: 14,
        worst_daily: 13,
        slack_daily: 13,
        pess_brand_slack: 0,
        pess_min_fuel: 16,
        today_score: 1_603_500_000,
    });
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[vm_d6_fragile_f16, one_fewer], true, true, 16, 35),
        0
    );
    assert_eq!(
        select_two_day_full_preview_robust_tradeoff(&[f14_inc, one_fewer], true, true, 16, 35),
        1
    );
}

#[test]
fn two_day_robust_tradeoff_preview_evaluates_true_forecast_separately_from_worse() {
    // 10x1 all-road line: under smooth forecast (1 step/road, 10 steps), patrol reaches both
    // spots (pos 3 and pos 9 -> 2/2 brands); under all_busy / worse (2 steps/road, 8..10 steps),
    // patrol reaches only pos 3 (6 steps <= 8, 1/2 brands).
    let raw = r#"{
      "daySeconds": [30.0, 30.0],
      "daySteps": [10, 10],
      "fuelLimits": 40,
      "players": 8,
      "busyThreshold": 3.0,
      "jammedThreshold": 6.0,
      "agents": [0],
      "spots": [
        {"pos": 3, "brand": 0, "stocks": 1},
        {"pos": 9, "brand": 1, "stocks": 1}
      ],
      "map": {
        "width": 10,
        "height": 1,
        "cells": [[1, 1, 1, 1, 1, 1, 1, 1, 1, 1]]
      }
    }"#;
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
    let roads = vec![0i32; cfg.num_cells];
    let prev_stays = vec![0i32; cfg.num_cells];
    let mut match_chains = BitMask256::default();
    match_chains.set(0);
    match_chains.set(1);
    let roles = [0i32];

    let mut today = crate::sim::SimTraceResult {
        valid: true,
        daily_chains: 2,
        daily_chain_mask: match_chains,
        udons: 2,
        stays: vec![0i32; cfg.num_cells],
        ..Default::default()
    };
    today.end_cells[0] = 0;
    today.end_fuels[0] = 40;

    let now = Instant::now();
    let sel = NextDaySelection {
        cfg: &cfg,
        road_state: &roads,
        prev_road_stays: &prev_stays,
        match_collected_chains: &match_chains,
        agent_types: &roles,
        day: 1,
        reserve: Duration::from_millis(500),
        deadline: now + Duration::from_millis(900),
        seed: 42,
        threads: 1,
    };

    // Forecast is evaluated separately at full (next_ds, end_fuels),
    // exposing forecast_daily == 2 while keeping worst_daily == 1 and slack_daily == 1.
    let t1 = Instant::now();
    let sc_tradeoff = FullRolloutScenarios {
        previous_stays: vec![0.0; cfg.num_cells],
        rival_stays: vec![0.0; cfg.num_cells],
        deadline: t1 + Duration::from_millis(360),
        pessimistic_split: Some(t1 + Duration::from_millis(180)),
    };
    let tf = sel
        .preview_full_scenarios_robust(&today, &sc_tradeoff, 1, true, true, 2, 4)
        .expect("tradeoff robust preview should complete");
    assert_eq!((tf.forecast_daily, tf.worst_daily, tf.slack_daily), (2, 1, 1));

    // When step_slack == 0 and pessimistic_split is None (< 650ms left), a single replay must
    // evaluate the pessimistic (worse + pess_fuels) case, never copy forecast-only (2) into worst_daily!
    let t2 = Instant::now();
    let sc_single = FullRolloutScenarios {
        previous_stays: vec![0.0; cfg.num_cells],
        rival_stays: vec![0.0; cfg.num_cells],
        deadline: t2 + Duration::from_millis(200),
        pessimistic_split: None,
    };
    let s = sel
        .preview_full_scenarios_robust(&today, &sc_single, 1, true, true, 0, 4)
        .expect("single-replay robust preview should run pessimistic scenario");
    assert_eq!((s.forecast_daily, s.worst_daily, s.slack_daily), (1, 1, 1));

    // With step_slack > 0 and pessimistic_split == None:
    // - >= 60ms splits forecast + worse and never copies forecast into worst_daily
    // - < 60ms runs the single pessimistic replay at eff_ds instead of forecast-only.
    let t3 = Instant::now();
    let sc_tf_split = FullRolloutScenarios {
        previous_stays: vec![0.0; cfg.num_cells],
        rival_stays: vec![0.0; cfg.num_cells],
        deadline: t3 + Duration::from_millis(320),
        pessimistic_split: None,
    };
    let ts = sel
        .preview_full_scenarios_robust(&today, &sc_tf_split, 1, true, true, 2, 4)
        .expect("tradeoff no-split >=60ms should run both forecast and worse");
    assert_eq!((ts.forecast_daily, ts.worst_daily, ts.slack_daily), (2, 1, 1));

    let t4 = Instant::now();
    let sc_tf_tight = FullRolloutScenarios {
        previous_stays: vec![0.0; cfg.num_cells],
        rival_stays: vec![0.0; cfg.num_cells],
        deadline: t4 + Duration::from_millis(45),
        pessimistic_split: None,
    };
    let tt = sel
        .preview_full_scenarios_robust(&today, &sc_tf_tight, 1, true, true, 2, 4)
        .expect("tradeoff tight single replay should run pessimistic scenario");
    assert_eq!((tt.forecast_daily, tt.worst_daily, tt.slack_daily), (1, 1, 1));

    // Verify immediate expired-deadline abort and optional extra-slack launch guard.
    let expired = Instant::now().checked_sub(Duration::from_millis(1)).unwrap_or_else(Instant::now);
    let sc_exp = FullRolloutScenarios {
        previous_stays: vec![0.0; cfg.num_cells],
        rival_stays: vec![0.0; cfg.num_cells],
        deadline: expired,
        pessimistic_split: None,
    };
    assert!(sel
        .preview_full_scenarios_robust(&today, &sc_exp, 1, true, true, 2, 4)
        .is_none());

    let base = Instant::now();
    assert!(robust_extra_slack_deadline(base, base + Duration::from_millis(8)).is_none());
    assert!(robust_extra_slack_deadline(base, base + Duration::from_millis(59)).is_none());
    let slack_dl = robust_extra_slack_deadline(base, base + Duration::from_millis(60))
        .expect("60ms remaining should allow extra slack with replay reserve");
    assert_eq!((base + Duration::from_millis(60)).duration_since(slack_dl), ROBUST_SLACK_REPLAY_RESERVE);
}

#[test]
fn two_day_shortlist_robust_prioritizes_oracle_survivors_over_far_garbage() {
    let raw = r#"{
      "daySeconds": [30.0, 30.0],
      "daySteps": [40, 16],
      "fuelLimits": 20,
      "players": 8,
      "busyThreshold": 3.0,
      "jammedThreshold": 6.0,
      "agents": [0, 14],
      "spots": [
        {"pos": 0,  "brand": 0, "stocks": 2},
        {"pos": 3,  "brand": 1, "stocks": 2},
        {"pos": 6,  "brand": 2, "stocks": 2},
        {"pos": 14, "brand": 3, "stocks": 2},
        {"pos": 17, "brand": 4, "stocks": 2},
        {"pos": 20, "brand": 5, "stocks": 2}
      ],
      "map": {
        "width": 7,
        "height": 3,
        "cells": [
          [0, 1, 1, 0, 1, 1, 0],
          [3, 3, 3, 3, 3, 3, 3],
          [0, 1, 1, 0, 1, 1, 0]
        ]
      }
    }"#;
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
    let roles = [0, 0];
    let busy = robust_eod::all_busy_roads(&cfg);
    let ora = robust_eod::CongestedNextDayOracle::build(&cfg, &busy);
    let mut match_chains = BitMask256::default();
    let mut all_mask = BitMask256::default();
    for ch in 0..6 {
        match_chains.set(ch);
        all_mask.set(ch);
    }
    let make_trace = |c0: i32, c1: i32, f0: i32, f1: i32| {
        let mut tr = crate::sim::SimTraceResult {
            valid: true,
            daily_chains: 6,
            daily_chain_mask: all_mask,
            ..Default::default()
        };
        tr.end_cells[0] = c0;
        tr.end_cells[1] = c1;
        tr.end_fuels[0] = f0;
        tr.end_fuels[1] = f1;
        tr
    };
    let incumbent = make_trace(3, 17, 20, 20); // midpoint trap (4/6 tomorrow)
    let far_garbage = make_trace(2, 16, 0, 0); // huge fuel-diff separation=48, but 0/6 tomorrow
    let opt_endpoints = make_trace(0, 14, 20, 20); // smaller separation=24, but 6/6 with 4-step slack!
    let candidates = vec![
        (9_000, FlatPlan::default(), far_garbage),
        (1_000, FlatPlan::default(), opt_endpoints),
    ];
    // Uninformed spatial shortlist picks far_garbage (idx 0) over opt_endpoints (idx 1).
    assert_eq!(
        two_day_shortlist(cfg.width, cfg.num_agents, &match_chains, &incumbent, &candidates, 2),
        vec![None, Some(0)]
    );
    // Oracle-guided robust shortlist picks opt_endpoints (idx 1) instead.
    assert_eq!(
        two_day_shortlist_robust(
            &cfg,
            &roles,
            &match_chains,
            &incumbent,
            &candidates,
            &ora,
            &ora,
            16,
            4,
            4,
            2,
            Instant::now() + Duration::from_secs(2),
        ),
        vec![None, Some(1)]
    );
    // Expired deadline must stop immediately and retain only the incumbent.
    let expired = Instant::now()
        .checked_sub(Duration::from_millis(1))
        .unwrap_or_else(Instant::now);
    assert!(
        eval_trace_robust_oracle(
            &cfg,
            &roles,
            &incumbent,
            &ora,
            &ora,
            16,
            4,
            4,
            Some(expired),
        )
        .is_none()
    );
    assert_eq!(
        two_day_shortlist_robust(
            &cfg,
            &roles,
            &match_chains,
            &incumbent,
            &candidates,
            &ora,
            &ora,
            16,
            4,
            4,
            2,
            expired,
        ),
        vec![None]
    );
}

#[test]
fn compute_brand_step_slack_tracks_last_new_brand_tick() {
    let raw = r#"{
      "daySeconds": [30.0],
      "daySteps": [10],
      "fuelLimits": 40,
      "players": 1,
      "busyThreshold": 3.0,
      "jammedThreshold": 6.0,
      "agents": [0, 3],
      "spots": [
        {"pos": 1, "brand": 0, "stocks": 2},
        {"pos": 2, "brand": 1, "stocks": 2},
        {"pos": 3, "brand": 1, "stocks": 2}
      ],
      "map": {
        "width": 4,
        "height": 1,
        "cells": [[0, 0, 0, 0]]
      }
    }"#;
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
    let roles = [0, 1]; // agent 0 = patrol, agent 1 = tanker
    let mut trace = crate::sim::SimTraceResult {
        valid: true,
        daily_chains: 2,
        ..Default::default()
    };
    // Tick 0: start; patrol collects brand 0 at tick 2, brand 1 at tick 6,
    // and duplicate brand-1 spot at tick 9 (must NOT reduce brand slack).
    for tick in 0..=10 {
        let mut row = [0i32; MAX_AGENTS];
        row[0] = match tick {
            2 => 1,
            6 => 2,
            9 => 3,
            _ => 0,
        };
        row[1] = 3; // tanker sitting on spot 2 must not count as collection
        trace.trace_cells.push(row);
    }
    assert_eq!(compute_brand_step_slack(&cfg, &roles, 10, &trace), 4);
}

#[test]
fn two_day_diverse_dedupes_on_active_cells_and_fuels() {
    let mut incumbent = crate::sim::SimTraceResult::default();
    incumbent.end_cells[0] = 3;
    incumbent.end_fuels[0] = 4;
    let mut different_inactive = incumbent.clone();
    different_inactive.end_cells[1] = 9;
    assert!(two_day_end_seen(1, &different_inactive, [&incumbent]));
    let mut more_fuel = incumbent.clone();
    more_fuel.end_fuels[0] += 1;
    assert!(!two_day_end_seen(1, &more_fuel, [&incumbent]));
    assert!(two_day_end_seen(1, &more_fuel, [&incumbent, &more_fuel]));
}

#[test]
fn two_day_shortlist_dedupes_exact_active_end_states_among_chain_ties() {
    let mut match_chains = BitMask256::default();
    match_chains.set(0);
    match_chains.set(2);
    let mut incumbent = crate::sim::SimTraceResult {
        valid: true,
        daily_chains: 2,
        ..Default::default()
    };
    incumbent.daily_chain_mask.set(0);
    incumbent.daily_chain_mask.set(1);
    let mut same = incumbent.clone();
    same.end_cells[1] = 8; // The inactive agent does not distinguish this state.
    let mut richer = incumbent.clone();
    richer.end_fuels[0] = 1;
    let mut farther = incumbent.clone();
    farther.end_cells[0] = 10;
    let mut no_new_chain = farther.clone();
    no_new_chain.daily_chain_mask = match_chains;
    let mut fewer_daily = farther.clone();
    fewer_daily.daily_chain_mask = BitMask256::default();
    fewer_daily.daily_chain_mask.set(1);
    fewer_daily.daily_chains = 1;
    let mut invalid = farther.clone();
    invalid.valid = false;
    let candidates = [
        (0, same),
        (1, richer.clone()),
        (2, richer),
        (3, farther),
        (4, no_new_chain),
        (5, fewer_daily),
        (6, invalid),
    ].map(|(score, trace)| (score, FlatPlan::default(), trace));
    assert_eq!(
        two_day_shortlist(16, 1, &match_chains, &incumbent, &candidates, 6),
        vec![None, Some(3), Some(2)],
    );
}

#[test]
fn rollout_never_trades_a_match_new_chain() {
    for relax in [false, true] {
        assert!(!rollout_candidate_admissible(3, 20, 2, 25, relax));
        assert!(!rollout_candidate_admissible(3, 20, 4, 20, relax));
        assert!(rollout_candidate_admissible(3, 20, 3, 20, relax));
    }
}

#[test]
fn rollout_admits_one_fewer_daily_chain_only_when_relaxed() {
    assert!(!rollout_candidate_admissible(0, 20, 0, 19, false));
    assert!(rollout_candidate_admissible(0, 20, 0, 19, true));
    assert!(!rollout_candidate_admissible(0, 20, 0, 18, true));
    assert!(rollout_candidate_admissible(0, 20, 0, 21, true));
}

#[test]
fn rollout_wrapper_accepts_what_the_selector_admits() {
    assert!(rollout_accepts_pick(0, 20, 0, 20));
    assert!(rollout_accepts_pick(1, 18, 0, 20));
    assert!(!rollout_accepts_pick(0, 19, 0, 20));
    assert!(!rollout_accepts_pick(0, 21, 1, 20));

    let best_score = 2_000_000_000;
    let min_score = best_score - 35_000_000;
    assert!(rollout_within_score_margin(min_score, best_score));
    assert!(!rollout_within_score_margin(min_score - 1, best_score));
}

#[test]
fn test_crowd_rollout_never_replaces_higher_verified_new_chains() {
    let cells = vec!["0"; 16 * 4].join(",");
    let raw = format!(r#"{{"problem":{{"width":16,"height":4,"players":2,
        "cells":[{cells}],"agentStarts":[0],"daySteps":[20,10],
        "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
        "spots":[{{"x":1,"y":0,"brand":0,"stocks":3}},
                 {{"x":2,"y":0,"brand":1,"stocks":3}},
                 {{"x":14,"y":0,"brand":2,"stocks":3}},
                 {{"x":15,"y":0,"brand":3,"stocks":3}}]}}}}"#);
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
    let roads = vec![0i32; cfg.num_cells];
    let roles = [0i32];
    let starts = [0i32];
    let fuels = [40i32];
    let match_mask = BitMask256::default();
    let prob = SolverProblem::from_config(
        &cfg,
        &roads,
        None,
        &cfg.spot_stock,
        &match_mask,
        &roles,
        &starts,
        &fuels,
        1,
        1,
    );
    let wait_plan = crate::wire::make_emergency_wait_plan(1, 20);

    let mut tr0 = crate::sim::SimTraceResult::default();
    tr0.valid = true;
    tr0.daily_chains = 2;
    tr0.udons = 2;
    tr0.daily_chain_mask.set(0);
    tr0.daily_chain_mask.set(1);
    tr0.end_cells[0] = 0;
    tr0.end_fuels[0] = 8;
    tr0.stays = vec![0i32; cfg.num_cells];
    let sc0 = crate::polish::canonical_plan_score(&prob, &tr0);

    let mut tr1 = crate::sim::SimTraceResult::default();
    tr1.valid = true;
    tr1.daily_chains = 1;
    tr1.udons = 1;
    tr1.daily_chain_mask.set(0);
    tr1.end_cells[0] = 13;
    tr1.end_fuels[0] = 40;
    tr1.stays = vec![0i32; cfg.num_cells];
    let sc1 = crate::polish::canonical_plan_score(&prob, &tr1);

    let mut tr0_alt = tr0.clone();
    tr0_alt.end_cells[0] = 13;
    tr0_alt.end_fuels[0] = 24;
    let sc0_alt = crate::polish::canonical_plan_score(&prob, &tr0_alt);

    let deadline = Instant::now() + Duration::from_secs(1);
    // Single candidate in top_tier ((2, 2)) vs lower chain tr1 ((1, 1)): returns None (keeps tr0, never picks tr1).
    let cands_single = vec![(sc0, wait_plan.clone(), tr0.clone()), (sc1, wait_plan.clone(), tr1.clone())];
    assert_eq!(
        select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_single, deadline, 1,
        ),
        None
    );

    // Two distinct end-states in top_tier ((2, 2)) + lower chain tr1 ((1, 1)): rollout picks among (2, 2) only!
    let cands = vec![
        (sc0, wait_plan.clone(), tr0.clone()),
        (sc0_alt, wait_plan.clone(), tr0_alt.clone()),
        (sc1, wait_plan.clone(), tr1.clone()),
    ];
    let picked = select_crowd_fast_rollout(
        &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands, deadline, 1,
    );
    assert_eq!(picked, Some(1));

    let cands_rev = vec![
        (sc1, wait_plan.clone(), tr1.clone()),
        (sc0, wait_plan.clone(), tr0.clone()),
        (sc0_alt, wait_plan.clone(), tr0_alt.clone()),
    ];
    let picked_rev = select_crowd_fast_rollout(
        &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_rev, deadline, 1,
    );
    assert_eq!(picked_rev, Some(2));

    let mut match_mask_ch1 = BitMask256::default();
    match_mask_ch1.set(1);
    let prob_ch1 = SolverProblem::from_config(
        &cfg, &roads, None, &cfg.spot_stock, &match_mask_ch1, &roles, &starts, &fuels, 1, 1,
    );
    let sc0_ch1 = crate::polish::canonical_plan_score(&prob_ch1, &tr0);
    let sc0_alt_ch1 = crate::polish::canonical_plan_score(&prob_ch1, &tr0_alt);
    let sc1_ch1 = crate::polish::canonical_plan_score(&prob_ch1, &tr1);
    let cands_daily = vec![
        (sc0_ch1, wait_plan.clone(), tr0),
        (sc0_alt_ch1, wait_plan.clone(), tr0_alt),
        (sc1_ch1, wait_plan.clone(), tr1.clone()),
    ];
    assert_eq!(
        select_crowd_fast_rollout(
            &cfg, &prob_ch1, None, &cfg.spot_stock, &roles, 1, &cands_daily, deadline, 1,
        ),
        Some(1)
    );

    let mut tr_tie_weak = crate::sim::SimTraceResult::default();
    tr_tie_weak.valid = true;
    tr_tie_weak.daily_chains = 1;
    tr_tie_weak.udons = 2;
    tr_tie_weak.daily_chain_mask.set(0);
    tr_tie_weak.end_cells[0] = 0;
    tr_tie_weak.end_fuels[0] = 8;
    tr_tie_weak.stays = vec![0i32; cfg.num_cells];
    let sc_tie_weak = crate::polish::canonical_plan_score(&prob, &tr_tie_weak);
    let cands_tie = vec![(sc_tie_weak, wait_plan.clone(), tr_tie_weak), (sc1, wait_plan, tr1)];
    assert_eq!(
        select_crowd_fast_rollout(
            &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_tie, deadline, 1,
        ),
        Some(1)
    );
}

#[test]
fn test_crowd_traffic_two_day_team_average_thresholds() {
    let raw = r#"{"problem":{"width":4,"height":1,"players":2,
        "cells":[1,1,1,0],"agentStarts":[0],"daySteps":[20,20,20],
        "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
        "spots":[{"x":3,"y":0,"brand":0,"stocks":2}]}}"#;
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
    assert_eq!(cfg.players, 2);
    assert_eq!(cfg.busy, 1.0);
    assert_eq!(cfg.jammed, 2.0);

    let d_minus_1 = [0.0, 1.0, 2.0, 2.0];
    let d_own = [1, 1, 2, 2];
    let d_opp = [0.0, 0.0, 0.0, 0.0];
    assert_eq!(
        classify_two_day_crowd_traffic(&cfg, &d_minus_1, &d_own, &d_opp),
        vec![0, 1, 2, 0]
    );

    let d_own_split = [0, 0, 1, 2];
    let d_opp_split = [1.0, 1.0, 1.0, 0.0];
    assert_eq!(
        classify_two_day_crowd_traffic(&cfg, &d_minus_1, &d_own_split, &d_opp_split),
        vec![0, 1, 2, 0]
    );
}

#[test]
fn test_crowd_rollout_expired_deadline_returns_none() {
    let cells = vec!["0"; 8 * 4].join(",");
    let raw = format!(r#"{{"problem":{{"width":8,"height":4,"players":2,
        "cells":[{cells}],"agentStarts":[0],"daySteps":[20,20],
        "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
        "spots":[{{"x":2,"y":0,"brand":0,"stocks":2}},
                 {{"x":6,"y":0,"brand":1,"stocks":2}}]}}}}"#);
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
    let roads = vec![0i32; cfg.num_cells];
    let roles = [0i32];
    let starts = [0i32];
    let fuels = [40i32];
    let match_mask = BitMask256::default();
    let prob = SolverProblem::from_config(
        &cfg,
        &roads,
        None,
        &cfg.spot_stock,
        &match_mask,
        &roles,
        &starts,
        &fuels,
        1,
        1,
    );
    let wait_plan = crate::wire::make_emergency_wait_plan(1, 20);
    let mut tr0 = crate::sim::SimTraceResult::default();
    tr0.valid = true;
    tr0.daily_chains = 1;
    tr0.daily_chain_mask.set(0);
    tr0.end_cells[0] = 2;
    tr0.end_fuels[0] = 36;
    tr0.stays = vec![0i32; cfg.num_cells];

    let mut tr1 = tr0.clone();
    tr1.end_cells[0] = 6;
    tr1.end_fuels[0] = 24;

    let cands = vec![(100, wait_plan.clone(), tr0), (95, wait_plan, tr1)];
    let expired = Instant::now() - Duration::from_millis(1);
    let t0 = Instant::now();
    let picked = select_crowd_fast_rollout(
        &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands, expired, 1,
    );
    assert_eq!(picked, None);
    assert!(t0.elapsed() < Duration::from_millis(5));
}

#[test]
fn test_crowd_rollout_blocks_fuel_starved_candidate_and_single_state() {
    let cells = vec!["0"; 16 * 4].join(",");
    let raw = format!(r#"{{"problem":{{"width":16,"height":4,"players":2,
        "cells":[{cells}],"agentStarts":[0],"daySteps":[20,10],
        "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
        "spots":[{{"x":1,"y":0,"brand":0,"stocks":3}},
                 {{"x":2,"y":0,"brand":1,"stocks":3}},
                 {{"x":14,"y":0,"brand":2,"stocks":3}},
                 {{"x":15,"y":0,"brand":3,"stocks":3}}]}}}}"#);
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
    let roads = vec![0i32; cfg.num_cells];
    let roles = [0i32];
    let starts = [0i32];
    let fuels = [40i32];
    let mut match_mask = BitMask256::default();
    match_mask.set(0);
    match_mask.set(1);
    let prob = SolverProblem::from_config(
        &cfg,
        &roads,
        None,
        &cfg.spot_stock,
        &match_mask,
        &roles,
        &starts,
        &fuels,
        1,
        1,
    );
    let wait_plan = crate::wire::make_emergency_wait_plan(1, 20);
    let deadline = Instant::now() + Duration::from_secs(1);

    let mut tr_a = crate::sim::SimTraceResult::default();
    tr_a.valid = true;
    tr_a.daily_chains = 1;
    tr_a.udons = 1;
    tr_a.daily_chain_mask.set(0);
    tr_a.end_cells[0] = 0;
    tr_a.end_fuels[0] = 40;
    tr_a.stays = vec![0i32; cfg.num_cells];
    let sc_a = crate::polish::canonical_plan_score(&prob, &tr_a);

    let mut tr_b_extra_chain = crate::sim::SimTraceResult::default();
    tr_b_extra_chain.valid = true;
    tr_b_extra_chain.daily_chains = 2;
    tr_b_extra_chain.udons = 2;
    tr_b_extra_chain.daily_chain_mask.set(0);
    tr_b_extra_chain.daily_chain_mask.set(1);
    tr_b_extra_chain.end_cells[0] = 13;
    tr_b_extra_chain.end_fuels[0] = 1;
    tr_b_extra_chain.stays = vec![0i32; cfg.num_cells];
    let sc_b_extra = sc_a - 145_000_000;

    let cands_extra = vec![
        (sc_a, wait_plan.clone(), tr_a.clone()),
        (sc_b_extra, wait_plan.clone(), tr_b_extra_chain.clone()),
    ];
    let picked_extra = select_crowd_fast_rollout(
        &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_extra, deadline, 1,
    );
    assert_eq!(
        picked_extra, None,
        "fuel-starved extra-daily-chain candidate B must never bypass best_score incumbent A, got {picked_extra:?}"
    );
    let mut best_sc_stage = sc_a;
    let mut best_pl_stage = wait_plan.clone();
    let mut best_tr_stage = tr_a.clone();
    apply_crowd_fast_rollout_stage(
        &cfg,
        &prob,
        None,
        &cfg.spot_stock,
        &match_mask,
        &roles,
        1,
        &cands_extra,
        deadline,
        deadline,
        1,
        false,
        &mut best_sc_stage,
        &mut best_pl_stage,
        &mut best_tr_stage,
    );
    assert_eq!(best_sc_stage, sc_a);
    assert_eq!(best_tr_stage.daily_chains, 1);

    let mut tr_a2 = tr_a.clone();
    tr_a2.end_cells[0] = 2;
    tr_a2.end_fuels[0] = 32;
    let sc_a2 = crate::polish::canonical_plan_score(&prob, &tr_a2);
    let cands_three = vec![
        (sc_a, wait_plan.clone(), tr_a.clone()),
        (sc_a2, wait_plan.clone(), tr_a2),
        (sc_b_extra, wait_plan.clone(), tr_b_extra_chain),
    ];
    let picked_three = select_crowd_fast_rollout(
        &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_three, deadline, 1,
    );
    assert!(
        matches!(picked_three, Some(0) | Some(1)),
        "rollout must choose strictly among healthy top_tier A/A2, got {picked_three:?}"
    );

    let mut tr_b_same = crate::sim::SimTraceResult::default();
    tr_b_same.valid = true;
    tr_b_same.daily_chains = 1;
    tr_b_same.udons = 1;
    tr_b_same.daily_chain_mask.set(0);
    tr_b_same.end_cells[0] = 13;
    tr_b_same.end_fuels[0] = 36;
    tr_b_same.stays = vec![0i32; cfg.num_cells];
    let sc_b_same = sc_a - 145_000_000;

    let cands_same = vec![
        (sc_a, wait_plan.clone(), tr_a.clone()),
        (sc_b_same, wait_plan.clone(), tr_b_same),
    ];
    let picked_same = select_crowd_fast_rollout(
        &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_same, deadline, 1,
    );
    assert!(
        picked_same != Some(1),
        "candidate degraded by >35M relative to best_sc must be rejected before rollout, got {picked_same:?}"
    );

    let mut tr_same_state = tr_a.clone();
    tr_same_state.udons = 2;
    tr_same_state.end_fuels[0] = 41;
    let sc_same_state = sc_a - 50_000;
    let cands_single_state = vec![
        (sc_a, wait_plan.clone(), tr_a),
        (sc_same_state, wait_plan, tr_same_state),
    ];
    let picked_single = select_crowd_fast_rollout(
        &cfg, &prob, None, &cfg.spot_stock, &roles, 1, &cands_single_state, deadline, 1,
    );
    assert_eq!(
        picked_single, None,
        "single distinct end-state in top_tier must return None without running rollout"
    );
}

#[test]
fn test_crowd_rollout_skips_small_grid_post_full_chain_coverage() {
    let cells = vec!["0"; 8 * 4].join(",");
    let raw = format!(r#"{{"problem":{{"width":8,"height":4,"players":2,
        "cells":[{cells}],"agentStarts":[0],"daySteps":[20,20,4],
        "fuelLimits":40,"busyThreshold":1,"jammedThreshold":2,
        "spots":[{{"x":1,"y":0,"brand":0,"stocks":3}},
                 {{"x":6,"y":0,"brand":1,"stocks":3}}]}}}}"#);
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
    assert_eq!(cfg.num_cells, 32);
    let roads = vec![0i32; cfg.num_cells];
    let roles = [0i32];
    let starts = [0i32];
    let fuels = [40i32];
    let wait_plan = crate::wire::make_emergency_wait_plan(1, 20);
    let deadline = Instant::now() + Duration::from_secs(1);

    let mut tr0 = crate::sim::SimTraceResult::default();
    tr0.valid = true;
    tr0.daily_chains = 1;
    tr0.udons = 1;
    tr0.daily_chain_mask.set(0);
    tr0.end_cells[0] = 1;
    tr0.end_fuels[0] = 40;
    tr0.stays = vec![0i32; cfg.num_cells];

    let mut tr1 = tr0.clone();
    tr1.end_cells[0] = 5;
    tr1.end_fuels[0] = 32;

    let mut mask_ch1 = BitMask256::default();
    mask_ch1.set(1);
    let prob_d2_full = SolverProblem::from_config(
        &cfg, &roads, None, &cfg.spot_stock, &mask_ch1, &roles, &starts, &fuels, 2, 1,
    );
    assert_eq!(prob_d2_full.grid.n, 32);
    assert_eq!(prob_d2_full.num_chains, 2);
    let sc0_d2_full = crate::polish::canonical_plan_score(&prob_d2_full, &tr0);
    let sc1_d2_full = crate::polish::canonical_plan_score(&prob_d2_full, &tr1);
    let cands_d2_full = vec![
        (sc0_d2_full, wait_plan.clone(), tr0.clone()),
        (sc1_d2_full, wait_plan.clone(), tr1.clone()),
    ];
    assert_eq!(
        select_crowd_fast_rollout(
            &cfg, &prob_d2_full, None, &cfg.spot_stock, &roles, 2, &cands_d2_full, deadline, 1,
        ),
        None,
        "small grid (<400) on day >= 2 with all match chains covered must skip greedy rollout"
    );

    let prob_d1_full = SolverProblem::from_config(
        &cfg, &roads, None, &cfg.spot_stock, &mask_ch1, &roles, &starts, &fuels, 1, 1,
    );
    let sc0_d1_full = crate::polish::canonical_plan_score(&prob_d1_full, &tr0);
    let sc1_d1_full = crate::polish::canonical_plan_score(&prob_d1_full, &tr1);
    let cands_d1_full = vec![
        (sc0_d1_full, wait_plan.clone(), tr0.clone()),
        (sc1_d1_full, wait_plan.clone(), tr1.clone()),
    ];
    assert!(
        select_crowd_fast_rollout(
            &cfg, &prob_d1_full, None, &cfg.spot_stock, &roles, 1, &cands_d1_full, deadline, 1,
        )
        .is_some(),
        "day 1 small grid rollout must still execute normally"
    );

    let empty_mask = BitMask256::default();
    let prob_d2_open = SolverProblem::from_config(
        &cfg, &roads, None, &cfg.spot_stock, &empty_mask, &roles, &starts, &fuels, 2, 1,
    );
    let sc0_d2_open = crate::polish::canonical_plan_score(&prob_d2_open, &tr0);
    let sc1_d2_open = crate::polish::canonical_plan_score(&prob_d2_open, &tr1);
    let cands_d2_open = vec![
        (sc0_d2_open, wait_plan.clone(), tr0),
        (sc1_d2_open, wait_plan, tr1),
    ];
    assert_eq!(
        select_crowd_fast_rollout(
            &cfg, &prob_d2_open, None, &cfg.spot_stock, &roles, 2, &cands_d2_open, deadline, 1,
        ),
        Some(1),
        "day 2 small grid rollout must still execute when uncollected chains remain"
    );
}

#[test]
fn test_robust_eod_udon_shortlist_prefers_repacked_over_naked_and_reserves_tail() {
    // Tail reserve: strictly zero when flag off or last day, bounded 80..600ms when enabled.
    assert_eq!(
        post_lookahead_udon_tail_reserve(Duration::from_secs(5), true, true, false, false),
        Duration::ZERO
    );
    assert_eq!(
        post_lookahead_udon_tail_reserve(Duration::from_secs(5), true, true, true, true),
        Duration::ZERO
    );
    assert_eq!(
        post_lookahead_udon_tail_reserve(Duration::from_secs(5), true, true, true, false),
        Duration::from_millis(300)
    );
    assert_eq!(
        post_lookahead_udon_tail_reserve(Duration::from_secs(30), true, true, true, false),
        Duration::from_millis(600)
    );

    // Shortlist: two candidates share the optimal day-2 EOD cells (0, 14):
    //   idx 0 = naked skeleton (fuel=60, low udons score=29_000)
    //   idx 1 = udon-repacked (fuel=30, plenty above req_f + fuel_slack + 4, score=70_000)
    //   idx 2 = fuel-starved (fuel=4, fails tomorrow despite score=90_000)
    let raw = r#"{
      "daySeconds": [30.0, 30.0],
      "daySteps": [40, 16],
      "fuelLimits": 60,
      "players": 8,
      "busyThreshold": 3.0,
      "jammedThreshold": 6.0,
      "agents": [0, 14],
      "spots": [
        {"pos": 0,  "brand": 0, "stocks": 2},
        {"pos": 3,  "brand": 1, "stocks": 2},
        {"pos": 6,  "brand": 2, "stocks": 2},
        {"pos": 14, "brand": 3, "stocks": 2},
        {"pos": 17, "brand": 4, "stocks": 2},
        {"pos": 20, "brand": 5, "stocks": 2}
      ],
      "map": {
        "width": 7,
        "height": 3,
        "cells": [
          [0, 1, 1, 0, 1, 1, 0],
          [3, 3, 3, 3, 3, 3, 3],
          [0, 1, 1, 0, 1, 1, 0]
        ]
      }
    }"#;
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(raw).unwrap()).unwrap();
    let roles = [0, 0];
    let busy = robust_eod::all_busy_roads(&cfg);
    let ora = robust_eod::CongestedNextDayOracle::build(&cfg, &busy);
    let mut match_chains = BitMask256::default();
    let mut all_mask = BitMask256::default();
    for ch in 0..6 {
        match_chains.set(ch);
        all_mask.set(ch);
    }
    let make_trace = |c0: i32, c1: i32, f0: i32, f1: i32| {
        let mut tr = crate::sim::SimTraceResult {
            valid: true,
            daily_chains: 6,
            daily_chain_mask: all_mask,
            ..Default::default()
        };
        tr.end_cells[0] = c0;
        tr.end_cells[1] = c1;
        tr.end_fuels[0] = f0;
        tr.end_fuels[1] = f1;
        tr
    };
    let incumbent = make_trace(3, 17, 60, 60);
    let naked = make_trace(0, 14, 60, 60);
    let repacked = make_trace(0, 14, 30, 30);
    let starved = make_trace(0, 14, 4, 4);
    let candidates = vec![
        (29_000, FlatPlan::default(), naked),
        (70_000, FlatPlan::default(), repacked),
        (90_000, FlatPlan::default(), starved),
    ];
    let dl = Instant::now() + Duration::from_secs(2);
    // Flag-off: naked wins solely on gratuitously larger fuel_slack (50 > 20).
    assert_eq!(
        two_day_shortlist_robust_with_opts(
            &cfg, &roles, &match_chains, &incumbent, &candidates,
            &ora, &ora, 16, 4, 4, 2, dl, false, &[],
        ),
        vec![None, Some(0)]
    );
    // Flag-on (no road-worsening parent link): repacked saturates fuel_slack >= 4 and beats naked on udons.
    assert_eq!(
        two_day_shortlist_robust_with_opts(
            &cfg, &roles, &match_chains, &incumbent, &candidates,
            &ora, &ora, 16, 4, 4, 2, dl, true, &[],
        ),
        vec![None, Some(1)]
    );
    // Flag-on with road-worsening repack parent link (1 -> 0): parent slots count against `limit`.
    // At limit=3, repacked 1 and original 0 fit together without pushing past limit (displacing idx 2).
    assert_eq!(
        two_day_shortlist_robust_with_opts(
            &cfg, &roles, &match_chains, &incumbent, &candidates,
            &ora, &ora, 16, 4, 4, 3, dl, true, &[(1, 0)],
        ),
        vec![None, Some(1), Some(0)]
    );
    // At limit=2, only 1 non-incumbent slot exists, so shortlist stays within limit=2 by picking clean original 0.
    assert_eq!(
        two_day_shortlist_robust_with_opts(
            &cfg, &roles, &match_chains, &incumbent, &candidates,
            &ora, &ora, 16, 4, 4, 2, dl, true, &[(1, 0)],
        ),
        vec![None, Some(0)]
    );
    // Same protection even when repacked matches original's exact `(end_cells, end_fuels)` via tanker sweep
    // but worsened road stays (`by_end` dedup must not discard original 0), still respecting `limit`.
    let mut naked_clean = make_trace(0, 14, 60, 60);
    naked_clean.stays = vec![0; cfg.num_cells];
    let mut repacked_jam = make_trace(0, 14, 60, 60);
    repacked_jam.stays = vec![0; cfg.num_cells];
    repacked_jam.stays[1] = 8;
    let same_end_cands = vec![
        (29_000, FlatPlan::default(), naked_clean.clone()),
        (70_000, FlatPlan::default(), repacked_jam.clone()),
    ];
    assert_eq!(
        two_day_shortlist_robust_with_opts(
            &cfg, &roles, &match_chains, &incumbent, &same_end_cands,
            &ora, &ora, 16, 4, 4, 3, dl, true, &[(1, 0)],
        ),
        vec![None, Some(1), Some(0)]
    );
    assert_eq!(
        two_day_shortlist_robust_with_opts(
            &cfg, &roles, &match_chains, &incumbent, &same_end_cands,
            &ora, &ora, 16, 4, 4, 2, dl, true, &[(1, 0)],
        ),
        vec![None, Some(0)]
    );
    // Direct preservation after eod-park injection counts parent slots against limit (never appends past limit).
    let mut sel_park = vec![None, Some(1), Some(2)];
    let mut src_park = vec!["incumbent", "eod-park", "shortlist"];
    preserve_repack_originals_in_shortlist(
        &candidates,
        &incumbent,
        2,
        &mut sel_park,
        Some(&mut src_park),
        &[(1, 0)],
        3,
    );
    assert_eq!(sel_park, vec![None, Some(1), Some(0)]);
    assert_eq!(src_park, vec!["incumbent", "eod-park", "repack-orig"]);
    let mut sel_tight = vec![None, Some(1)];
    let mut src_tight = vec!["incumbent", "eod-park"];
    preserve_repack_originals_in_shortlist(
        &candidates,
        &incumbent,
        2,
        &mut sel_tight,
        Some(&mut src_tight),
        &[(1, 0)],
        2,
    );
    assert_eq!(sel_tight, vec![None, Some(0)]);
    assert_eq!(src_tight, vec!["incumbent", "repack-orig"]);
    // Multi-parent preservation at limit=4: evicts unpaired shortlist slot first, then demotes
    // second unpaired repack to its clean original so total slots never exceed limit.
    let mut naked2 = make_trace(2, 16, 60, 60);
    naked2.stays = vec![0; cfg.num_cells];
    let mut repacked2 = make_trace(2, 16, 60, 60);
    repacked2.stays = vec![0; cfg.num_cells];
    repacked2.stays[2] = 6;
    let mut other_cand = make_trace(1, 15, 50, 50);
    other_cand.stays = vec![0; cfg.num_cells];
    let multi_cands = vec![
        (29_000, FlatPlan::default(), naked_clean.clone()),
        (70_000, FlatPlan::default(), repacked_jam.clone()),
        (28_000, FlatPlan::default(), naked2),
        (65_000, FlatPlan::default(), repacked2),
        (40_000, FlatPlan::default(), other_cand),
    ];
    let mut sel_multi = vec![None, Some(1), Some(3), Some(4)];
    let mut src_multi = vec!["incumbent", "shortlist", "shortlist", "shortlist"];
    preserve_repack_originals_in_shortlist(
        &multi_cands,
        &incumbent,
        2,
        &mut sel_multi,
        Some(&mut src_multi),
        &[(1, 0), (3, 2)],
        4,
    );
    assert_eq!(sel_multi, vec![None, Some(1), Some(2), Some(0)]);
    assert_eq!(src_multi, vec!["incumbent", "shortlist", "repack-orig", "repack-orig"]);

    // Pool admission must verify both assigned patrol cells and required fuel reserve.
    let zero_roads = vec![0i32; cfg.num_cells];
    let prob = SolverProblem::from_slices(
        cfg.width,
        cfg.height,
        40,
        cfg.fuel_limit,
        cfg.num_spots,
        cfg.num_chains,
        cfg.num_agents,
        1,
        2,
        &cfg.terrain,
        &zero_roads,
        &cfg.cell_spot,
        &cfg.spot_cell,
        &cfg.spot_chain,
        &cfg.spot_stock,
        match_chains,
        &roles,
        &cfg.agent_starts,
        &[60, 60],
        &[BitMask256::default(); 2],
        &[16],
        None,
        cfg.busy,
        cfg.jammed,
        cfg.players,
        0,
    );
    assert!(!repack_strictly_dominates_for_tomorrow(&prob, &naked_clean, &repacked_jam));
    assert!(repack_strictly_dominates_for_tomorrow(&prob, &naked_clean, &naked_clean));
    // Target spots 0 (cell 0) and 3 (cell 14), req_f=[20, 20], fuel_slack=4 => req_floor=24.
    let wrong_cell = make_trace(3, 14, 60, 60);
    assert!(
        repack_pool_floors_if_admissible(&prob, &wrong_cell, 6, &[0, 3], &[20, 20], 4, 2).is_none(),
        "pool admission must reject seeds where a patrol failed to reach its assigned cell"
    );
    let low_fuel = make_trace(0, 14, 23, 60);
    assert!(
        repack_pool_floors_if_admissible(&prob, &low_fuel, 6, &[0, 3], &[20, 20], 4, 2).is_none(),
        "pool admission must reject seeds below required fuel reserve"
    );
    let ok_seed = make_trace(0, 14, 25, 60);
    let floors = repack_pool_floors_if_admissible(&prob, &ok_seed, 6, &[0, 3], &[20, 20], 4, 2)
        .expect("seed meeting assigned cells and req_floor must be admitted");
    assert_eq!((floors[0], floors[1]), (25, 26));
    // Impossible fuel margin (58 + 4 > fuel_limit 60) must be rejected even at full tank (60).
    let full_tank = make_trace(0, 14, 60, 60);
    assert!(
        repack_pool_floors_if_admissible(&prob, &full_tank, 6, &[0, 3], &[58, 20], 4, 2)
            .is_none(),
        "impossible margin (req_f=58 + slack=4 > fuel_limit=60) must be rejected at admission"
    );
    let tight_ok =
        repack_pool_floors_if_admissible(&prob, &full_tank, 6, &[0, 3], &[56, 20], 4, 2)
            .expect("exact-capacity margin (56 + 4 == 60) must pass at full tank");
    assert_eq!((tight_ok[0], tight_ok[1]), (60, 26));
}
