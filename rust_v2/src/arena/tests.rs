use super::*;

#[test]
fn forced_roles_from_env_parses_role_letters() {
    std::env::set_var("HEXUDON_ROLES_PPTP", "1");
    let got = forced_roles_from_env(4);
    std::env::remove_var("HEXUDON_ROLES_PPTP");
    assert_eq!(got, Some(vec![0, 0, 1, 0]));
}

#[test]
fn role_search_candidates_cover_single_tanker_positions_and_base() {
    let c = role_search_candidates(4, &[0, 1, 0, 1]);
    assert_eq!(c[0], vec![0, 1, 0, 1]);
    assert_eq!(c.len(), 5);
    let c = role_search_candidates(3, &[0, 0, 1]);
    assert_eq!(c.len(), 3);
    assert!(c.contains(&vec![1, 0, 0]));
}

#[test]
fn coverage_search_rewinds_to_change_the_previous_day() {
    let result = search_full_coverage(vec![0, 1], 2, 5, |day, _, before| match (day, before) {
        (1, 0) => Some(2),
        (2, 2) => Some(3),
        _ => None,
    });
    assert_eq!(result, Some(vec![0, 2, 3]));
}

#[test]
fn test_20_team_arena_shared_traffic_and_ranking() {
    let raw = std::fs::read_to_string(
        crate::wire::test_repo_root().join("official/vn/maps/mock_contest_maps.json"),
    )
    .expect("read mock_contest_maps.json");
    let doc = parse_json(&raw).expect("parse mock_contest_maps.json");
    let maps = doc.get("maps").and_then(|v| v.as_arr()).expect("maps array");
    let q11_entry = maps
        .iter()
        .find(|m| m.get("name").and_then(|n| n.as_str()) == Some("Q11"))
        .expect("Q11 present");

    let mut cfg = parse_match_config(q11_entry.get("config").unwrap()).expect("Q11 config");
    assert_eq!((cfg.width, cfg.height), (25, 25));
    assert_eq!(cfg.players, 19);
    assert_eq!(&cfg.day_steps[..2], &[126, 110]);
    cfg.day_steps = vec![126, 110];

    let row = run_multi_team_arena_map(
        "mock",
        "Q11_2d",
        &cfg,
        19,
        0.12,
        4,
        None,
        false,
    );
    assert_eq!(row.suite, "mock");
    assert_eq!(row.map_name, "Q11_2d");
    assert_eq!(row.teams, 19);
    assert_eq!(row.invalid_days, 0);
    assert_eq!(row.rank, 1);
    assert!(row.daily_sum > 0, "expected daily_sum > 0, got {}", row.daily_sum);
    assert_eq!(row.ceiling, (cfg.num_chains as i32) * 2);

    // Verify 20-team shared TrafficTracker: with busy=1.0, jammed=2.0 (official JP/Q18 thresholds),
    // a single team crossing a road (1..3 stays / 20 < 0.2) could never congest a road alone,
    // whereas 20 teams traversing shared roads on Day 1 push flow >= 1.0 -> congested/jammed on Day 2.
    let mut shared_cfg = cfg.clone();
    shared_cfg.busy = 1.0;
    shared_cfg.jammed = 2.0;
    let (shared_row, detail) = run_multi_team_arena_with_detail(
        "mock",
        "Q11_20t_traffic",
        &shared_cfg,
        20,
        0.0,
        4,
        None,
        false,
    );
    assert_eq!(shared_row.invalid_days, 0);
    assert_eq!(detail.day_road_states.len(), 2);
    assert!(detail.day_road_states[0].iter().all(|&s| s == 0));
    assert!(
        detail.total_road_stays_per_day[0] >= 20,
        "expected >= 20 shared road stays on Day 1 across 20 teams, got {}",
        detail.total_road_stays_per_day[0]
    );
    let d2_congested_or_jammed = detail.day_road_states[1].iter().filter(|&&s| s >= 1).count();
    assert!(
        d2_congested_or_jammed > 0,
        "expected >= 1 congested/jammed road cell on Day 2 from 20-team shared traffic"
    );
}

#[test]
fn test_filter_and_write_bench_results_roundtrip() {
    assert!(matches_map_filter("Q01", None));
    assert!(matches_map_filter("Q01", Some("")));
    assert!(matches_map_filter("Q01", Some("q01")));
    assert!(matches_map_filter("semi_m2", Some("r1_m1, SEMI_M2")));
    assert!(!matches_map_filter("Q01", Some("Q2")));

    let tmp = std::env::temp_dir().join(format!(
        "hexudon_arena_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let out_file = tmp.join(".bench/test_out.json");
    let rows = vec![MapBenchRow {
        suite: "vn".to_string(),
        map_name: "Q2".to_string(),
        teams: 1,
        unique_chains: 32,
        num_chains: 32,
        daily_sum: 320,
        ceiling: 320,
        pct_ceiling: 100.0,
        udons: 520,
        rank: 1,
        ref_rank: Some(1),
        ref_teams: Some(3),
        ref_top1_daily: Some(320),
        ref_top1_udons: Some(509),
        invalid_days: 0,
        elapsed_sec: 1.25,
        roles: vec![0, 0, 0, 0, 1],
    }];

    write_bench_results_with_budget(&tmp, &out_file, &rows, Some(0.25))
        .expect("write_bench_results");
    let parsed_out =
        parse_json(&fs::read_to_string(&out_file).expect("read out_file")).expect("valid json");
    assert_eq!(
        parsed_out.get("solver").and_then(|v| v.as_str()),
        Some("rust_v2_standalone")
    );
    assert_eq!(parsed_out.get("invalid_days").and_then(|v| v.as_i32()), Some(0));
    let row0 = &parsed_out.get("rows").unwrap().as_arr().unwrap()[0];
    assert_eq!(row0.get("arena_rank").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(row0.get("ref_rank").and_then(|v| v.as_i32()), Some(1));
    assert_eq!(row0.get("real_rank").and_then(|v| v.as_str()), Some("real #1/3"));

    let sb_raw =
        fs::read_to_string(tmp.join(".collab/scoreboard.jsonl")).expect("read scoreboard");
    let lines: Vec<&str> = sb_raw.lines().collect();
    assert_eq!(lines.len(), 1);
    let sb_json = parse_json(lines[0]).expect("valid jsonl line");
    assert_eq!(
        sb_json.get("solver").and_then(|v| v.as_str()),
        Some("rust_v2_standalone")
    );
    assert_eq!(sb_json.get("vn_daily").and_then(|v| v.as_i32()), Some(320));
    assert_eq!(sb_json.get("invalid_days").and_then(|v| v.as_i32()), Some(0));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn test_truthful_ref_rank_and_deficit() {
    let make = |chains: i32, daily: i32, udons: i32| MapBenchRow {
        suite: "jp".to_string(),
        map_name: "final_m1".to_string(),
        teams: 10,
        unique_chains: chains,
        num_chains: 25,
        daily_sum: daily,
        ceiling: 175,
        pct_ceiling: 82.8,
        udons,
        rank: 1,
        ref_rank: None,
        ref_teams: None,
        ref_top1_daily: None,
        ref_top1_udons: None,
        invalid_days: 0,
        elapsed_sec: 1.0,
        roles: vec![0, 0, 0, 0, 1],
    };

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let tops = parse_json(
        &fs::read_to_string(root.join("official/jp/results/top_scores.json")).unwrap(),
    )
    .unwrap();
    let lb = parse_jp_leaderboard(Some(&tops), "final_m1");
    assert_eq!(lb.len(), 5);

    // Worse than #4 Ichinoseki (25,147,174) -> #5/5, beating #5 New Mongol (25,145,155)
    let mut r_145 = make(25, 145, 157);
    apply_ref_leaderboard(&mut r_145, &lb);
    assert_eq!(r_145.ref_rank, Some(5));
    assert_eq!(r_145.ref_teams, Some(5));
    assert_eq!(r_145.ref_top1_daily, Some(159));
    assert_eq!(format_real_rank(&r_145).as_deref(), Some("real #5/5"));

    // Exact tie with #1 Tokyo (25,159,171) -> 0 strictly better -> #1/5
    let mut r_tie = make(25, 159, 171);
    apply_ref_leaderboard(&mut r_tie, &lb);
    assert_eq!(r_tie.ref_rank, Some(1));

    // Beat #1 -> #1/5
    let mut r_beat = make(25, 160, 175);
    apply_ref_leaderboard(&mut r_beat, &lb);
    assert_eq!(r_beat.ref_rank, Some(1));

    // Worse than all 5 -> #6/5
    let mut r_worse = make(25, 140, 120);
    apply_ref_leaderboard(&mut r_worse, &lb);
    assert_eq!(r_worse.ref_rank, Some(6));

    // Deficit = max(0, 159-145) + max(0, 159-160) = 14 + 0 = 14
    let deficit = suite_deficit_to_top1(&[&r_145, &r_beat]);
    assert_eq!(deficit, 14);
}

#[test]
fn test_diagnose_chain_loss_classifier_all_three_classes() {
    let cfg_raw = r#"{
      "daySeconds": [30], "daySteps": [6], "fuelLimits": 20,
      "players": 1, "busyThreshold": 2, "jammedThreshold": 4,
      "agents": [0, 0],
      "spots": [
        {"pos": 1, "brand": 10, "stocks": 2},
        {"pos": 2, "brand": 20, "stocks": 2},
        {"pos": 3, "brand": 30, "stocks": 2},
        {"pos": 10, "brand": 40, "stocks": 2}
      ],
      "map": {
        "width": 12, "height": 1,
        "cells": [[0,0,0,0,0,0,0,0,0,0,0,0]]
      }
    }"#;
    let cfg = parse_match_config(&parse_json(cfg_raw).unwrap()).unwrap();
    let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &vec![0; cfg.num_cells]);
    let mut collected = BitMask256::default();
    collected.set(0); // brand 10 collected

    // Case A: no tanker; patrol 0 has 2 fuel (reaches pos 2 in 4s/2f, cannot afford pos 3 in 6s/3f)
    let d_no_tank = classify_day_missed_chains(
        &cfg,
        &grid,
        6,
        &[0, 0],
        &[0, 0],
        &[2, 0],
        &collected,
    );
    assert_eq!(d_no_tank.len(), 3);
    assert_eq!(d_no_tank[0].brand, 20);
    assert_eq!(d_no_tank[0].class, LossClass::ReachableMissed);
    assert_eq!(d_no_tank[0].min_steps, Some(4));

    assert_eq!(d_no_tank[1].brand, 30);
    assert_eq!(d_no_tank[1].class, LossClass::UnreachableFuel);
    assert_eq!(d_no_tank[1].min_steps, Some(6));
    assert_eq!(d_no_tank[1].min_fuel_deficit, Some(1));
    assert!(!d_no_tank[1].tanker_rescuable);

    assert_eq!(d_no_tank[2].brand, 40);
    assert_eq!(d_no_tank[2].class, LossClass::UnreachableSteps);
    assert_eq!(d_no_tank[2].min_steps, None);

    // Case B: agent 1 is a tanker at pos 1; patrol 0 (1 fuel) meets it at t=2 and reaches pos 3 at t=6
    let d_tank = classify_day_missed_chains(
        &cfg,
        &grid,
        6,
        &[0, 1],
        &[0, 1],
        &[1, 20],
        &collected,
    );
    assert_eq!(d_tank[1].brand, 30);
    assert_eq!(d_tank[1].class, LossClass::UnreachableFuel);
    assert!(d_tank[1].tanker_rescuable);
}

#[test]
fn test_replay_checkpoint_matches_recorded_actions() {
    // 1x66 strip: cell 1 is ROAD (wire=1 -> internal=3), cells 0 and 2..66 are PLAIN (wire=0).
    // 64 spots at cells 2..66 with brands 0..64 (dense_chain 0..64, so chain 63 sets bit 63!).
    // busyThreshold = 2, jammedThreshold = 4, players = 1:
    // Day 1 stays[1] = 1 (< 2, smooth on Day 2); Day 2 stays[1] = 1 (< 2 alone, but Day 1+2 sum = 2 >= busy -> BUSY on Day 3!).
    let mut cells_row = vec![0i32; 66];
    cells_row[1] = 1; // wire=1 is ROAD
    let spots_json: Vec<String> = (0..64)
        .map(|b| format!(r#"{{"pos":{},"brand":{},"stocks":3}}"#, b + 2, b))
        .collect();
    let cells_str: Vec<String> = cells_row.iter().map(|c| c.to_string()).collect();
    let raw = format!(
        r#"{{
          "daySeconds": [30, 30, 30, 30],
          "daySteps": [36, 10, 10, 10],
          "fuelLimits": 100,
          "players": 1,
          "busyThreshold": 2,
          "jammedThreshold": 4,
          "agents": [0, 18, 34, 50],
          "spots": [{}],
          "map": {{ "width": 66, "height": 1, "cells": [[{}]] }}
        }}"#,
        spots_json.join(","),
        cells_str.join(",")
    );
    let cfg = parse_match_config(&parse_json(&raw).unwrap()).unwrap();
    assert_eq!(cfg.num_chains, 64);
    let g0 = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &vec![0; cfg.num_cells]);
    let east = crate::grid::direction_between_cells(&g0, 0, 1).unwrap();
    let west = crate::grid::direction_between_cells(&g0, 1, 0).unwrap();

    // Day 1 (36 steps):
    // A0 at 0 -> 1 (plain 2s) -> 2 (smooth road 1s, stays[1]=1!) -> .. -> 17 (15 plain moves = 30s, total 33s + wait 3s = 36s)
    // A1 at 18 -> .. -> 33 (15 plain moves = 30s + wait 6s = 36s)
    // A2 at 34 -> .. -> 49 (15 plain moves = 30s + wait 6s = 36s)
    // A3 at 50 -> .. -> 65 (15 plain moves = 30s + wait 6s = 36s; collects spot at 65 = brand 63 -> sets bit 63!)
    // Total Day 1 chains = 64/64 (>= 62 -> populates prev_spot_tours!).
    let mut d1_a0 = vec![east; 17];
    d1_a0.push(-3);
    let mut d1_other = vec![east; 15];
    d1_other.push(-6);
    let day1_wire = vec![d1_a0, d1_other.clone(), d1_other.clone(), d1_other];

    // At end of Day 1: A0=17, A1=33, A2=49, A3=65.
    // Wait: let's have A0 walk back to 0 on Day 1? 17 moves = 33s leaves 3s. Instead, put a 5th patrol at 0? We have 4 agents;
    // or let A1 start at 2 on Day 2: on Day 2 (10s), if A0 is at 2 on Day 1 end, A0 can step 2 -> 1 -> 2!
    // Let's make A0 start at 17 and walk WEST 17..->1->2: 17->16->..->2 is 15 plain moves (30s), 2->1 is plain (2s, t=32), 1->2 is smooth road (1s, stays[1]=1, t=33), wait 3s (t=36)!
    // Let's check: A0 starts at 17, walks 15 west to 2 (collects 17..2 = 16 spots!), steps 2->1 (2s), steps 1->2 (1s, stays[1]=1!), waits -3!
    let raw_w = format!(
        r#"{{
          "daySeconds": [30, 30, 30, 30],
          "daySteps": [36, 10, 10, 10],
          "fuelLimits": 100,
          "players": 1,
          "busyThreshold": 2,
          "jammedThreshold": 4,
          "agents": [17, 18, 34, 50],
          "spots": [{}],
          "map": {{ "width": 66, "height": 1, "cells": [[{}]] }}
        }}"#,
        spots_json.join(","),
        cells_str.join(",")
    );
    let cfg = parse_match_config(&parse_json(&raw_w).unwrap()).unwrap();
    let mut d1_a0_w = vec![west; 16]; // 17->16->..->2 (15 moves = 30s) then 2->1 (1 move = 2s, total 32s)
    d1_a0_w.push(east); // 1->2 on smooth road (1s, stays[1]=1, total 33s)
    d1_a0_w.push(-3); // wait 3s -> 36s, ends at cell 2!
    let mut d1_p = vec![east; 15];
    d1_p.push(-6);
    let d1_actions = vec![d1_a0_w, d1_p.clone(), d1_p.clone(), d1_p];

    // Day 2 (10 steps): road_state[1] is STILL 0 (Day 1 stays[1]=1 < 2).
    // A0 at 2 steps 2->1 (2s), 1->2 on smooth road (1s, stays[1]=1!), 2->3 (2s), wait -5 -> ends at 3!
    let d2_actions = vec![
        vec![west, east, east, -5],
        vec![west, -8],
        vec![west, -8],
        vec![west, -8],
    ];

    // Day 3 (10 steps): Day 1 stays[1]=1 + Day 2 stays[1]=1 = 2 >= busy(2) -> road_state[1] == 1 (BUSY, step_cost=2)!
    // A0 is at 3: steps 3->2 (2s), 2->1 (2s), 1->2 on BUSY road (now costs 2s! total 6s, stays[1]=2!), wait -4 -> 10s!
    // Note: if road_state[1] had NOT been restored as BUSY (step_cost=2), [west, west, east, -4] would only take 2+2+1+4 = 9 != 10 and FAIL strict trace!
    let d3_actions = vec![
        vec![west, west, east, -4],
        vec![west, -8],
        vec![west, -8],
        vec![west, -8],
    ];

    // Day 4 (10 steps): Day 2 stays[1]=1 + Day 3 stays[1]=2 = 3 (BUSY, step_cost=2; < jammed=4).
    let d4_actions = vec![
        vec![east, -8],
        vec![east, -8],
        vec![east, -8],
        vec![east, -8],
    ];

    let roles = vec![0, 0, 0, 0];
    let all_actions = [d1_actions, d2_actions, d3_actions, d4_actions];
    let (full_doc_str, full_snaps) =
        record_solo_actions_to_checkpoint_json(&cfg, &roles, &all_actions)
            .expect("full 4-day recording must succeed");
    let full_doc = parse_json(&full_doc_str).expect("valid JSON");
    let _ = &day1_wire;

    // Verify bit 63 is set in match_chains after Day 1 and preserved through JSON hex strings
    assert_ne!(full_snaps[0].end_match_mask.w[0] & (1u64 << 63), 0);
    assert!(full_snaps[0].next_spot_tours.is_some());
    // Verify Day 2 road_state[1] == 0 (single day < busy), Day 3 road_state[1] == 1 (two-day sum >= busy)
    assert_eq!(full_snaps[1].road_state[1], 0);
    assert_eq!(full_snaps[2].road_state[1], 1);

    // Resume from middle checkpoint (Day 3..=4) and replay recorded actions
    let replayed = replay_recorded_window_from_checkpoint(&cfg, &full_doc, 3, 4)
        .expect("window replay 3..=4 must succeed");
    assert_eq!(replayed.len(), 2);
    for (offset, rep) in replayed.iter().enumerate() {
        let orig = &full_snaps[2 + offset];
        assert_eq!(rep.road_state, orig.road_state);
        assert_eq!(rep.end_cells, orig.end_cells);
        assert_eq!(rep.end_fuels, orig.end_fuels);
        assert_eq!(rep.daily_mask, orig.daily_mask);
        assert_eq!(rep.end_match_mask, orig.end_match_mask);
        assert_eq!(rep.accum_daily_chains, orig.accum_daily_chains);
        assert_eq!(rep.accum_udons, orig.accum_udons);
        assert_eq!(rep.next_spot_tours, orig.next_spot_tours);
    }

    // Error cases: mismatched map, missing checkpoint, out-of-range bounds
    let mut wrong_cfg = cfg.clone();
    wrong_cfg.busy = 3.0;
    assert!(replay_recorded_window_from_checkpoint(&wrong_cfg, &full_doc, 3, 4).is_err());
    assert!(replay_recorded_window_from_checkpoint(&cfg, &full_doc, 0, 4).is_err());
    assert!(replay_recorded_window_from_checkpoint(&cfg, &full_doc, 3, 2).is_err());
    assert!(replay_recorded_window_from_checkpoint(&cfg, &full_doc, 3, 5).is_err());
    let empty_cp_doc = parse_json(r#"{"checkpoints":[],"days":[]}"#).unwrap();
    assert!(replay_recorded_window_from_checkpoint(&cfg, &empty_cp_doc, 3, 4).is_err());
}

#[test]
fn test_bench_live_es_defaults_off_and_sets_enable_early_stop() {
    if std::env::var_os("HEXUDON_BENCH_LIVE_ES").is_none() {
        assert!(
            !bench_live_es_enabled(),
            "HEXUDON_BENCH_LIVE_ES must default off"
        );
    }
    let opts_off = bench_matheuristic_options(false, 0, None, None);
    assert!(!opts_off.enable_early_stop);
    assert!(!opts_off.coverage_columns);

    let opts_on = bench_matheuristic_options(true, 2, None, None);
    assert!(opts_on.enable_early_stop);
    assert!(opts_on.coverage_columns);

    // End-to-end verification: bench options with live_es=true trigger Live-equivalent
    // early stopping well before a 5 s day budget on a provably saturated 1-spot map.
    let raw = r#"{
      "daySeconds": [5.0],
      "daySteps": [10],
      "fuelLimits": 20,
      "players": 2,
      "busyThreshold": 2,
      "jammedThreshold": 4,
      "agents": [0],
      "spots": [{"pos": 1, "brand": 0, "stocks": 1}],
      "map": {"width": 2, "height": 1, "cells": [[0, 0]]}
    }"#;
    let cfg = parse_match_config(&parse_json(raw).unwrap()).unwrap();
    let roads = vec![0i32; cfg.num_cells];
    let roles = [0i32];
    let fuels = [20i32];
    let empty = BitMask256::default();
    let t0 = Instant::now();
    let summary = solve_day_matheuristic(
        &cfg,
        &roads,
        None,
        &cfg.spot_stock,
        &empty,
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        5_000.0,
        2026,
        2,
        bench_matheuristic_options(true, 0, None, None),
    );
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    assert_eq!((summary.daily_chains, summary.udons), (1, 1));
    assert!(
        elapsed_ms < 3_500.0,
        "bench_matheuristic_options(live_es=true) must reproduce Live early stop (took {:.1}ms / 5000ms)",
        elapsed_ms
    );
}
