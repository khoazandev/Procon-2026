#[test]
fn solve_state_accepts_a_fixed_seed_count() {
    let command = super::parse_cli_args([
        "hexudon", "solve-state", "day.json", "--budget", "2.0", "--threads", "16",
        "--seeds", "3",
    ]);
    assert_eq!(command, Ok(super::CliCommand::SolveState {
        path: "day.json".into(), budget_sec: 2.0, threads: 16, seeds: 3,
    }));
    assert!(super::parse_cli_args(["hexudon", "solve-state", "day.json", "--seeds", "0"]).is_err());
}
use super::*;

#[test]
fn selfplay_accepts_paired_clients_and_protocol() {
    assert!(parse_cli_args([
        "hexudon", "selfplay", "--clients", "2", "--server", "jp",
        "--baseline-exe", "old.exe", "--candidate-exe", "new.exe", "--swap-slots",
    ]).is_ok());
    assert!(parse_cli_args(["hexudon", "selfplay", "--baseline-exe", "old.exe"]).is_err());
    assert!(parse_cli_args(["hexudon", "selfplay", "--candidate-exe", "new.exe"]).is_err());
}

#[test]
fn test_cli_arg_parsing_all_subcommands() {
    let cmd_all = parse_cli_args([
        "hexudon",
        "bench-all",
        "--budget",
        "2.0",
        "--verbose-days",
    ])
    .expect("parse bench-all");
    assert_eq!(
        cmd_all,
        CliCommand::BenchAll(BenchSuiteArgs {
            budget_sec: 2.0,
            teams: None,
            threads: 0,
            maps: None,
            out: PathBuf::from(".bench/rust_full_results.json"),
            verbose_days: true,
            coverage_retries: 0,
        })
    );

    let cmd_play = parse_cli_args([
        "hexudon",
        "play",
        "--server",
        "vn",
        "--url",
        "https://hexudon.hairbui76.id.vn",
        "--token",
        "t",
        "--game-id",
        "g1",
        "--mode",
        "competitive",
    ])
    .expect("parse play vn");
    assert_eq!(
        cmd_play,
        CliCommand::Play(PlayArgs {
            server: ServerKind::Vn,
            auth: AuthArgs {
                url: Some("https://hexudon.hairbui76.id.vn".to_string()),
                token: Some("t".to_string()),
                ..AuthArgs::default()
            },
            game_id: Some("g1".to_string()),
            question: None,
            mode: Some(MatchMode::Competitive),
            margin_sec: 3.0,
            budget_sec: 2.0,
            threads: 0,
            cluster_bind: None,
            engine: None,
            engine_select_ms: None,
            poll_min_ms: None,
            verbose: false,
        })
    );

    let cmd_play_jp = parse_cli_args([
        "hexudon",
        "play",
        "--server=jp",
        "--url=http://127.0.0.1:8080",
        "--token=tok123",
        "--margin=2.5",
        "--budget=1.2",
        "--threads=4",
        "--cluster-bind=0.0.0.0:9737",
        "--verbose",
    ])
    .expect("parse play jp");
    assert_eq!(
        cmd_play_jp,
        CliCommand::Play(PlayArgs {
            server: ServerKind::Jp,
            auth: AuthArgs {
                url: Some("http://127.0.0.1:8080".to_string()),
                token: Some("tok123".to_string()),
                ..AuthArgs::default()
            },
            game_id: None,
            question: None,
            mode: None,
            margin_sec: 2.5,
            budget_sec: 1.2,
            threads: 4,
            cluster_bind: Some("0.0.0.0:9737".to_string()),
            engine: None,
            engine_select_ms: None,
            poll_min_ms: None,
            verbose: true,
        })
    );

    match parse_cli_args([
        "hexudon",
        "play",
        "--engine",
        "c.exe",
        "--engine-select-ms",
        "9000",
        "--poll-min-ms",
        "220",
    ])
    .expect("parse play engine knobs")
    {
        CliCommand::Play(a) => {
            assert_eq!(a.engine.as_deref(), Some(std::path::Path::new("c.exe")));
            assert_eq!(a.engine_select_ms, Some(9000.0));
            assert_eq!(a.poll_min_ms, Some(220));
        }
        other => panic!("unexpected {other:?}"),
    }

    let cmd_worker_default = parse_cli_args([
        "hexudon",
        "worker",
        "--connect",
        "10.0.0.1:9737",
    ])
    .expect("parse worker default");
    assert_eq!(
        cmd_worker_default,
        CliCommand::Worker(WorkerArgs {
            connect: "10.0.0.1:9737".to_string(),
            threads: 0,
        })
    );

    let cmd_worker_threads = parse_cli_args([
        "hexudon",
        "worker",
        "--connect=127.0.0.1:9737",
        "--threads=8",
    ])
    .expect("parse worker threads");
    assert_eq!(
        cmd_worker_threads,
        CliCommand::Worker(WorkerArgs {
            connect: "127.0.0.1:9737".to_string(),
            threads: 8,
        })
    );
    assert!(parse_cli_args(["hexudon", "worker"]).is_err());

    let cmd_mock = parse_cli_args([
        "hexudon",
        "bench-mock",
        "--budget",
        "0.5",
        "--threads",
        "8",
        "--maps",
        "Q01",
        "--out",
        ".bench/custom_mock.json",
    ])
    .expect("parse bench-mock");
    assert_eq!(
        cmd_mock,
        CliCommand::BenchMock(BenchSuiteArgs {
            budget_sec: 0.5,
            teams: None,
            threads: 8,
            maps: Some("Q01".to_string()),
            out: PathBuf::from(".bench/custom_mock.json"),
            verbose_days: false,
            coverage_retries: 0,
        })
    );

    let cmd_vn = parse_cli_args([
        "hexudon", "bench-vn", "--maps", "Q2", "--coverage-retries", "50",
    ]).expect("parse bench-vn");
    assert_eq!(
        cmd_vn,
        CliCommand::BenchVn(BenchSuiteArgs {
            budget_sec: 2.0,
            teams: None,
            threads: 0,
            maps: Some("Q2".to_string()),
            out: PathBuf::from(".bench/vn_rust.json"),
            verbose_days: false,
            coverage_retries: 50,
        })
    );

    let cmd_jp = parse_cli_args([
        "hexudon",
        "bench-jp",
        "--teams",
        "6",
        "--budget",
        "1.5",
    ])
    .expect("parse bench-jp");
    assert_eq!(
        cmd_jp,
        CliCommand::BenchJp(BenchSuiteArgs {
            budget_sec: 1.5,
            teams: Some(6),
            threads: 0,
            maps: None,
            out: PathBuf::from(".bench/jp_rust.json"),
            verbose_days: false,
            coverage_retries: 0,
        })
    );

    assert_eq!(
        parse_cli_args(["hexudon", "--help"]).expect("parse --help"),
        CliCommand::Help
    );
    assert!(parse_cli_args(["hexudon", "play", "--server", "jp"]).is_err());
    assert!(parse_cli_args(["hexudon", "unknown-cmd"]).is_err());

    // VN play defaults: server=vn, question resolved later, account file override.
    match parse_cli_args(["hexudon", "play", "-q", "Q2", "--account", "x.txt"]).unwrap() {
        CliCommand::Play(p) => {
            assert_eq!(p.server, ServerKind::Vn);
            assert_eq!(p.question.as_deref(), Some("Q2"));
            assert_eq!(p.auth.account, Some(PathBuf::from("x.txt")));
            assert_eq!(p.mode, None);
        }
        other => panic!("unexpected {:?}", other),
    }
    assert!(matches!(parse_cli_args(["hexudon", "games"]).unwrap(), CliCommand::Games(_)));
    match parse_cli_args(["hexudon", "practice-all", "--maps", "Q3", "--no-reset", "--budget=1"]).unwrap() {
        CliCommand::PracticeAll(a) => {
            assert_eq!(a.maps.as_deref(), Some("Q3"));
            assert!(!a.reset);
            assert_eq!(a.budget_sec, 1.0);
        }
        other => panic!("unexpected {:?}", other),
    }
    match parse_cli_args(["hexudon", "selfplay", "--map", "Q01", "--clients=20", "--day-seconds=6"]).unwrap() {
        CliCommand::SelfPlay(s) => {
            assert_eq!(s.map, "Q01");
            assert_eq!(s.clients, 20);
            assert_eq!(s.budget_sec, 0.5);
            assert_eq!(s.threads, 1);
            assert_eq!(s.day_seconds, 6.0);
            assert_eq!(s.out, PathBuf::from(".bench/selfplay.json"));
        }
        other => panic!("unexpected {:?}", other),
    }
    assert_eq!(
        parse_live_finish_line("x\nVN match finished: days=10 chains=20 daily_sum=198 udons=640 mismatches=0\n"),
        Some((10, 20, 198, 640, 0, false))
    );
    assert_eq!(
        parse_live_finish_line("VN match finished: days=10 chains=20 daily_sum=198 udons=640 mismatches=0 score_verified=true"),
        Some((10, 20, 198, 640, 0, true))
    );
    match parse_cli_args(["hexudon", "diagnose", "--map", "semi_m4", "--teams=8"]).unwrap() {
        CliCommand::Diagnose(d) => {
            assert_eq!(d.map, "semi_m4");
            assert_eq!(d.teams, 8);
            assert_eq!(d.budget_sec, 2.0);
        }
        other => panic!("unexpected {:?}", other),
    }
}

#[test]
fn parse_diagnose_accepts_from_day_and_state_in() {
    let cmd = parse_cli_args([
        "hexudon",
        "diagnose",
        "--map",
        "Q1",
        "--teams",
        "1",
        "--budget",
        "0.05",
        "--from-day",
        "6",
        "--to-day",
        "8",
        "--state-in",
        ".bench/diagnose_Q1.json",
    ])
    .expect("diagnose flags should parse");
    match cmd {
        CliCommand::Diagnose(d) => {
            assert_eq!(d.from_day, 6);
            assert_eq!(d.to_day, Some(8));
            assert_eq!(
                d.state_in.as_deref(),
                Some(std::path::Path::new(".bench/diagnose_Q1.json"))
            );
        }
        _ => panic!("expected Diagnose command"),
    }
}

#[test]
fn test_parse_kv_account_file() {
    let kv = parse_kv("# c\nurl=https://x\nusername= u1 \npassword=\n\ngame_id=g=1\n");
    assert_eq!(kv.get("url").map(String::as_str), Some("https://x"));
    assert_eq!(kv.get("username").map(String::as_str), Some("u1"));
    assert!(!kv.contains_key("password"));
    assert_eq!(kv.get("game_id").map(String::as_str), Some("g=1"));
}

#[test]
fn compare_selfplay_pair_resolves_complete_tie_and_rejects_missing_timing() {
    let base_ok = parse_json(
        r#"{"distinct_types":25,"cumulative_daily_types":149,"total_servings":159,"cumulative_response_time":12.9864948}"#,
    )
    .unwrap();
    let cand_ok = parse_json(
        r#"{"distinct_types":25,"cumulative_daily_types":149,"total_servings":159,"cumulative_response_time":12.967943}"#,
    )
    .unwrap();
    let base_null = parse_json(
        r#"{"distinct_types":25,"cumulative_daily_types":149,"total_servings":159,"cumulative_response_time":null}"#,
    )
    .unwrap();
    let cand_null = parse_json(
        r#"{"distinct_types":25,"cumulative_daily_types":149,"total_servings":159,"cumulative_response_time":null}"#,
    )
    .unwrap();

    assert_eq!(
        compare_selfplay_pair(&base_ok, &cand_ok),
        Some(("win", "cumulative_response_time"))
    );
    assert_eq!(
        compare_selfplay_pair(&cand_ok, &base_ok),
        Some(("loss", "cumulative_response_time"))
    );
    assert_eq!(
        compare_selfplay_pair(&cand_ok, &cand_ok),
        Some(("tie", "cumulative_response_time"))
    );
    assert_eq!(compare_selfplay_pair(&base_null, &cand_ok), None);
    assert_eq!(compare_selfplay_pair(&base_ok, &cand_null), None);
    assert_eq!(compare_selfplay_pair(&base_null, &cand_null), None);
}
