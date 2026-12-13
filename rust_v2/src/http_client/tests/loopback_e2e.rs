use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use crate::sim::TrafficTracker;
use crate::wire::{decode_wire_plan, MatchConfig};

#[test]
fn regression_jp_distinguishes_invalid_acks_from_plan_rejection() {
    for (body, expected) in [
        (r#"{"revision":0}"#, "accepted"),
        (r#"{"revision":-1}"#, "rejected"),
        (r#"{"revision":-0.5}"#, "unknown"),
        ("{}", "unknown"),
        ("", "unknown"),
    ] {
        let server = LoopbackServer::spawn(move |req, stream| {
            assert_eq!(req.method, "POST");
            write_mock_resp(stream, 200, "OK", body, false);
        });
        let mut client = JpServerClient::new(&server.base_url(), "test-token", 5);
        let reply = client.submit_plan(0, &[vec![-2]]);
        let actual = match reply {
            Ok(_) => "accepted",
            Err(ApiError::PlanRejected(_)) => "rejected",
            Err(ApiError::Parse(_)) => "unknown",
            Err(err) => panic!("unexpected ACK error: {err}"),
        };
        assert_eq!(actual, expected, "response body: {body:?}");
    }
}

#[test]
fn test_vn_list_and_pick_games_loopback() {
    let srv = LoopbackServer::spawn(|req, stream| {
        // Manager API must get the raw JWT, not "Bearer ...".
        if req.header("authorization") != Some("jwt1") {
            write_mock_resp(stream, 401, "Unauthorized", "{}", false);
            return;
        }
        let body = match req.target.as_str() {
            "/manager/api/match" => r#"{"count":2,"data":[
                {"id":14,"name":"Mock","is_active":true,"is_practice":false},
                {"id":28,"name":"Practice","is_active":true,"is_practice":true}]}"#,
            "/manager/api/question?match%5Beq_id%5D=14" => {
                r#"{"data":[{"id":"q-mock-1","name":"Q1","question_data":"{\"game_id\":\"g-mock-1\"}"}]}"#
            }
            "/manager/api/question?match%5Beq_id%5D=28" => {
                r#"{"data":[{"id":"q-prac-1","name":"Q1","question_data":"{\"seed\":1}"}]}"#
            }
            _ => {
                write_mock_resp(stream, 404, "Not Found", "{}", false);
                return;
            }
        };
        write_mock_resp(stream, 200, "OK", body, false);
    });
    let games = vn_list_games(&srv.base_url(), "jwt1").expect("list games");
    assert_eq!(games.len(), 2);
    assert_eq!(games[0].game_id, "g-mock-1", "question_data.game_id wins");
    assert_eq!(games[1].game_id, "q-prac-1", "practice falls back to question id");
    assert_eq!(vn_pick_game(&games, "q1", true).unwrap().game_id, "q-prac-1");
    assert_eq!(vn_pick_game(&games, "Q1", false).unwrap().game_id, "g-mock-1");
    assert!(vn_pick_game(&games, "Q9", true).is_none());
    assert!(vn_list_games(&srv.base_url(), "bad").is_err());
}

#[test]
fn test_jp_live_two_phase_loopback_match() {
    let cfg_raw = make_loopback_12x12_config_json();
    let cfg = parse_match_config(&parse_json(&cfg_raw).unwrap()).unwrap();

    struct JpState {
        cfg_raw: String,
        cfg: MatchConfig,
        setting_calls: usize,
        day_get_calls: usize,
        kinds: Vec<i32>,
        current_day: i32,
        posts_in_cur_day: usize,
        revision: i32,
        agent_cells: Vec<i32>,
        agent_fuels: Vec<i32>,
        tracker: TrafficTracker,
    }

    let state = Arc::new(Mutex::new(JpState {
        cfg_raw: cfg_raw.clone(),
        cfg: cfg.clone(),
        setting_calls: 0,
        day_get_calls: 0,
        kinds: vec![0; cfg.num_agents],
        current_day: 0,
        posts_in_cur_day: 0,
        revision: 0,
        agent_cells: cfg.agent_starts.clone(),
        agent_fuels: vec![cfg.fuel_limit; cfg.num_agents],
        tracker: TrafficTracker::new(cfg.busy, cfg.jammed),
    }));

    let st_bg = Arc::clone(&state);
    let server = LoopbackServer::spawn(move |req, stream| {
        if req.header("Procon-Token") != Some("jp-secret-token") {
            write_mock_resp(stream, 401, "Unauthorized", r#"{"error":"bad token"}"#, false);
            return;
        }
        let mut st = st_bg.lock().unwrap();
        match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/setting") => {
                st.setting_calls += 1;
                if st.setting_calls == 1 {
                    write_mock_resp(stream, 409, "Conflict", r#"{"error":"not open"}"#, false);
                } else {
                    let body = st.cfg_raw.clone();
                    write_mock_resp(stream, 200, "OK", &body, true);
                }
            }
            ("POST", "/agent") => {
                let parsed = parse_json(&req.body).expect("valid kinds json");
                let arr = parsed.as_arr().expect("kinds array");
                st.kinds = arr.iter().map(|v| v.as_i32().unwrap()).collect();
                assert_eq!(st.kinds.len(), st.cfg.num_agents);
                write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false);
            }
            ("GET", "/") => {
                st.day_get_calls += 1;
                if st.day_get_calls == 1 {
                    write_mock_resp(stream, 403, "Forbidden", r#"{"error":"wait"}"#, false);
                    return;
                }
                let d = st.current_day;
                let rs = st.tracker.compute_road_state(
                    (d + 1) as usize,
                    st.cfg.num_cells,
                    &st.cfg.is_road,
                    st.cfg.players,
                );
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
                let body = build_day_json(d, &st.agent_cells, &st.agent_fuels, &st.kinds, &rs, Some(now + 0.95));
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/") => {
                let parsed = parse_json(&req.body).expect("valid wire plan");
                let wire = parse_wire_actions_json(&parsed);
                let d = st.current_day as usize;
                let rs = st.tracker.compute_road_state(
                    d + 1,
                    st.cfg.num_cells,
                    &st.cfg.is_road,
                    st.cfg.players,
                );
                let grid = Box::new(GridInfo::new(
                    st.cfg.width,
                    st.cfg.height,
                    &st.cfg.terrain,
                    &rs,
                ));
                let flat = decode_wire_plan(&grid, &st.agent_cells, &wire)
                    .expect("submitted wire plan must decode cleanly");
                let tr = simulate_day_trace(
                    &grid,
                    st.cfg.day_steps[d],
                    st.cfg.fuel_limit,
                    st.cfg.num_spots,
                    st.cfg.num_agents,
                    &st.cfg.cell_spot,
                    &st.cfg.spot_chain,
                    &st.cfg.spot_stock,
                    &st.kinds,
                    &st.agent_cells,
                    &st.agent_fuels,
                    None,
                    &flat,
                    true,
                );
                assert!(
                    tr.valid,
                    "JP server received invalid plan on day {}: err={}",
                    d, tr.error_code
                );

                st.revision += 1;
                st.posts_in_cur_day += 1;
                let rev = st.revision;

                if st.posts_in_cur_day >= 2 {
                    let d_1idx = d + 1;
                    let is_road = st.cfg.is_road.clone();
                    st.tracker.record_stays(d_1idx, &tr.stays, &is_road);
                    let na = st.cfg.num_agents;
                    st.agent_cells.copy_from_slice(&tr.end_cells[..na]);
                    st.agent_fuels.copy_from_slice(&tr.end_fuels[..na]);
                    st.current_day += 1;
                    st.posts_in_cur_day = 0;
                }

                write_mock_resp(
                    stream,
                    200,
                    "OK",
                    &format!(r#"{{"revision":{}}}"#, rev),
                    false,
                );
            }
            _ => {
                write_mock_resp(stream, 404, "Not Found", r#"{"error":"not found"}"#, false);
            }
        }
    });

    let mut jp_client = JpServerClient::new(&server.base_url(), "jp-secret-token", 5);
    // This debug fixture tests the acknowledged upgrade path, with enough
    // search time to reach it under the parallel test runner.
    let report = run_live_match(&mut jp_client, 0.2, 10, 0.75, 2, false)
        .expect("JP two-phase loopback match must succeed");

    assert_eq!(report.days_completed, 2);
    assert!(
        report.mismatches.is_empty(),
        "expected zero sim mismatches, got {:?}",
        report.mismatches
    );
    assert_eq!(
        report.submissions_per_day,
        vec![2, 2],
        "both Phase 1 safety net AND Phase 2 upgrade must be submitted on both days"
    );
    assert!(report.daily_chains_sum > 0);
    assert_eq!(report.unique_chains, 10);
    assert!(
        report.total_udons > 40,
        "Phase 2 upgrade should harvest >40 Udons across 2 days, got {}",
        report.total_udons
    );
}

#[test]
fn test_vn_signin_and_practice_loopback_match_and_400_no_retry() {
    let cfg_raw = make_loopback_12x12_config_json();
    let cfg = parse_match_config(&parse_json(&cfg_raw).unwrap()).unwrap();

    struct VnState {
        cfg_raw: String,
        cfg: MatchConfig,
        kinds: Vec<i32>,
        current_day: i32,
        agent_cells: Vec<i32>,
        agent_fuels: Vec<i32>,
        tracker: TrafficTracker,
        injected_503_once: bool,
        result_called: bool,
    }

    let state = Arc::new(Mutex::new(VnState {
        cfg_raw: cfg_raw.clone(),
        cfg: cfg.clone(),
        kinds: vec![0; cfg.num_agents],
        current_day: 0,
        agent_cells: cfg.agent_starts.clone(),
        agent_fuels: vec![cfg.fuel_limit; cfg.num_agents],
        tracker: TrafficTracker::new(cfg.busy, cfg.jammed),
        injected_503_once: false,
        result_called: false,
    }));
    let req_400_count = Arc::new(AtomicUsize::new(0));
    let req_vf_count = Arc::new(AtomicUsize::new(0));

    let st_bg = Arc::clone(&state);
    let c400_bg = Arc::clone(&req_400_count);
    let cvf_bg = Arc::clone(&req_vf_count);

    let server = LoopbackServer::spawn(move |req, stream| {
        if req.method == "POST" && req.target == "/manager/api/team/signin" {
            let body = parse_json(&req.body).expect("signin json");
            if body.get("account").and_then(|v| v.as_str()) == Some("vn_team")
                && body.get("password").and_then(|v| v.as_str()) == Some("vn_pass")
            {
                write_mock_resp(
                    stream,
                    200,
                    "OK",
                    r#"{"token":"mock-jwt-123"}"#,
                    false,
                );
            } else {
                write_mock_resp(
                    stream,
                    401,
                    "Unauthorized",
                    r#"{"error":"invalid credentials"}"#,
                    false,
                );
            }
            return;
        }

        if req.header("Authorization") != Some("Bearer mock-jwt-123") {
            write_mock_resp(
                stream,
                401,
                "Unauthorized",
                r#"{"error":"missing bearer jwt"}"#,
                false,
            );
            return;
        }

        let mut st = st_bg.lock().unwrap();
        match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/api/game/config?game_id=g1") => {
                let body = st.cfg_raw.clone();
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/api/game/agent-types") => {
                let body = parse_json(&req.body).expect("agent-types json");
                assert_eq!(body.get("game_id").and_then(|v| v.as_str()), Some("g1"));
                let arr = body.get("types").and_then(|v| v.as_arr()).unwrap();
                st.kinds = arr.iter().map(|x| x.as_i32().unwrap()).collect();
                write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false);
            }
            ("GET", "/api/game/day?game_id=g1") => {
                let d = st.current_day;
                let rs = st.tracker.compute_road_state(
                    (d + 1) as usize,
                    st.cfg.num_cells,
                    &st.cfg.is_road,
                    st.cfg.players,
                );
                let body = build_day_json(d, &st.agent_cells, &st.agent_fuels, &st.kinds, &rs, None);
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/api/game/practice/actions")
            | ("POST", "/api/game/competitive/actions")
            | ("POST", "/api/game/actions") => {
                let body = parse_json(&req.body).expect("vn actions json");
                let gid = body.get("game_id").and_then(|v| v.as_str()).unwrap_or("");
                if gid == "g_bad_400" {
                    c400_bg.fetch_add(1, Ordering::SeqCst);
                    write_mock_resp(
                        stream,
                        400,
                        "Bad Request",
                        r#"{"error":"illegal action"}"#,
                        false,
                    );
                    return;
                }
                if gid == "g_bad_vf" {
                    cvf_bg.fetch_add(1, Ordering::SeqCst);
                    write_mock_resp(
                        stream,
                        200,
                        "OK",
                        r#"{"valid":false,"reason":"step mismatch"}"#,
                        false,
                    );
                    return;
                }
                assert_eq!(req.target, "/api/game/practice/actions");
                assert_eq!(gid, "g1");
                if !st.injected_503_once {
                    st.injected_503_once = true;
                    write_mock_resp(
                        stream,
                        503,
                        "Service Unavailable",
                        r#"{"error":"temporary overload"}"#,
                        false,
                    );
                    return;
                }
                let day = body.get("day").and_then(|v| v.as_i32()).unwrap();
                assert_eq!(day, st.current_day);
                let wire = parse_wire_actions_json(body.get("actions").unwrap());
                let d = day as usize;
                let rs = st.tracker.compute_road_state(
                    d + 1,
                    st.cfg.num_cells,
                    &st.cfg.is_road,
                    st.cfg.players,
                );
                let grid = Box::new(GridInfo::new(
                    st.cfg.width,
                    st.cfg.height,
                    &st.cfg.terrain,
                    &rs,
                ));
                let flat = decode_wire_plan(&grid, &st.agent_cells, &wire).unwrap();
                let tr = simulate_day_trace(
                    &grid,
                    st.cfg.day_steps[d],
                    st.cfg.fuel_limit,
                    st.cfg.num_spots,
                    st.cfg.num_agents,
                    &st.cfg.cell_spot,
                    &st.cfg.spot_chain,
                    &st.cfg.spot_stock,
                    &st.kinds,
                    &st.agent_cells,
                    &st.agent_fuels,
                    None,
                    &flat,
                    true,
                );
                assert!(tr.valid, "VN practice plan must be valid");
                let is_road = st.cfg.is_road.clone();
                st.tracker.record_stays(d + 1, &tr.stays, &is_road);
                let na = st.cfg.num_agents;
                st.agent_cells.copy_from_slice(&tr.end_cells[..na]);
                st.agent_fuels.copy_from_slice(&tr.end_fuels[..na]);
                st.current_day += 1;
                write_mock_resp(
                    stream,
                    200,
                    "OK",
                    r#"{"valid":true,"accepted":true,"revision":1}"#,
                    false,
                );
            }
            ("GET", "/api/game/result?game_id=g1") => {
                st.result_called = true;
                write_mock_resp(
                    stream,
                    200,
                    "OK",
                    r#"{"game_id":"g1","status":"finished"}"#,
                    false,
                );
            }
            _ => {
                write_mock_resp(stream, 404, "Not Found", r#"{"error":"not found"}"#, false);
            }
        }
    });

    let base_url = server.base_url();
    let jwt = login_vn(&base_url, "vn_team", "vn_pass").expect("VN signin should succeed");
    assert_eq!(jwt, "mock-jwt-123");

    let mut vn_client = VnServerClient::new(&base_url, &jwt, "g1", MatchMode::Practice, 5);
    let report = run_live_match(&mut vn_client, 0.2, 10, 0.20, 2, false)
        .expect("VN practice loopback match should succeed");

    assert_eq!(report.days_completed, 2);
    assert!(report.mismatches.is_empty());
    assert_eq!(report.submissions_per_day, vec![1, 1]);
    assert!(report.daily_chains_sum > 0);
    assert!(state.lock().unwrap().result_called);

    // Verify 400 Bad Request raises ApiError::PlanRejected immediately with request_count == 1 (zero retries)
    let mut bad_400_client =
        VnServerClient::new(&base_url, &jwt, "g_bad_400", MatchMode::Competitive, 5);
    let err_400 = submit_with_retry(
        &mut bad_400_client,
        0,
        &[vec![-80], vec![-80], vec![-80]],
        Instant::now() + Duration::from_secs(3),
        false,
    )
    .expect_err("400 must fail");
    assert!(
        matches!(err_400, ApiError::PlanRejected(_)),
        "expected PlanRejected on 400, got {:?}",
        err_400
    );
    assert_eq!(
        req_400_count.load(Ordering::SeqCst),
        1,
        "400 Bad Request must NEVER be retried"
    );

    // Verify 200 OK {"valid": false} raises ApiError::PlanRejected immediately with request_count == 1
    let mut bad_vf_client =
        VnServerClient::new(&base_url, &jwt, "g_bad_vf", MatchMode::Live, 5);
    let err_vf = submit_with_retry(
        &mut bad_vf_client,
        0,
        &[vec![-80], vec![-80], vec![-80]],
        Instant::now() + Duration::from_secs(3),
        false,
    )
    .expect_err("valid:false must fail");
    assert!(
        matches!(err_vf, ApiError::PlanRejected(_)),
        "expected PlanRejected on valid:false, got {:?}",
        err_vf
    );
    assert_eq!(
        req_vf_count.load(Ordering::SeqCst),
        1,
        "valid:false must NEVER be retried"
    );

    // Verify curl stdout status-marker parser handles empty & JSON bodies + failure codes
    let (sc_ok, body_ok) =
        parse_curl_stdout(b"{\"token\":\"abc\"}\n__HTTP_STATUS__:200", b"", true).unwrap();
    assert_eq!(sc_ok, 200);
    assert_eq!(body_ok, b"{\"token\":\"abc\"}");
    let (sc_empty, body_empty) =
        parse_curl_stdout(b"\n__HTTP_STATUS__:204", b"", true).unwrap();
    assert_eq!(sc_empty, 204);
    assert!(body_empty.is_empty());
    assert!(parse_curl_stdout(b"\n__HTTP_STATUS__:000", b"timeout", false).is_err());
}

#[test]
fn test_run_live_match_with_cluster_2pc_loopback_e2e() {
    let cfg_raw = make_loopback_12x12_config_json();
    let cfg = parse_match_config(&parse_json(&cfg_raw).unwrap()).unwrap();

    struct ClusterLiveState {
        cfg_raw: String,
        cfg: MatchConfig,
        kinds: Vec<i32>,
        current_day: i32,
        agent_cells: Vec<i32>,
        agent_fuels: Vec<i32>,
        tracker: TrafficTracker,
    }
    let state = Arc::new(Mutex::new(ClusterLiveState {
        cfg_raw,
        cfg: cfg.clone(),
        kinds: vec![0; cfg.num_agents],
        current_day: 0,
        agent_cells: cfg.agent_starts.clone(),
        agent_fuels: vec![cfg.fuel_limit; cfg.num_agents],
        tracker: TrafficTracker::new(cfg.busy, cfg.jammed),
    }));

    let st_bg = Arc::clone(&state);
    let server = LoopbackServer::spawn(move |req, stream| {
        let mut st = st_bg.lock().unwrap();
        match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/api/game/config?game_id=g_2pc") => {
                let body = st.cfg_raw.clone();
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/api/game/agent-types") => {
                let body = parse_json(&req.body).unwrap();
                let arr = body.get("types").and_then(|v| v.as_arr()).unwrap();
                st.kinds = arr.iter().map(|x| x.as_i32().unwrap()).collect();
                write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false);
            }
            ("GET", "/api/game/day?game_id=g_2pc") => {
                let d = st.current_day;
                let rs = st.tracker.compute_road_state(
                    (d + 1) as usize,
                    st.cfg.num_cells,
                    &st.cfg.is_road,
                    st.cfg.players,
                );
                let mut body = build_day_json(d, &st.agent_cells, &st.agent_fuels, &st.kinds, &rs, None);
                // Inject live `others` array to exercise CrowdStateHistory::update
                if let Some(idx) = body.rfind('}') {
                    body.replace_range(
                        idx..=idx,
                        r#","others":[{"id":7,"agents":[{"pos":0,"fuel":40,"kind":"patrol"}]}]}"#,
                    );
                }
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/api/game/competitive/actions") => {
                let body = parse_json(&req.body).unwrap();
                let day = body.get("day").and_then(|v| v.as_i32()).unwrap();
                let wire = parse_wire_actions_json(body.get("actions").unwrap());
                let d = day as usize;
                let rs = st.tracker.compute_road_state(
                    d + 1,
                    st.cfg.num_cells,
                    &st.cfg.is_road,
                    st.cfg.players,
                );
                let grid = Box::new(GridInfo::new(
                    st.cfg.width,
                    st.cfg.height,
                    &st.cfg.terrain,
                    &rs,
                ));
                let flat = decode_wire_plan(&grid, &st.agent_cells, &wire).unwrap();
                let tr = simulate_day_trace(
                    &grid,
                    st.cfg.day_steps[d],
                    st.cfg.fuel_limit,
                    st.cfg.num_spots,
                    st.cfg.num_agents,
                    &st.cfg.cell_spot,
                    &st.cfg.spot_chain,
                    &st.cfg.spot_stock,
                    &st.kinds,
                    &st.agent_cells,
                    &st.agent_fuels,
                    None,
                    &flat,
                    true,
                );
                assert!(tr.valid, "2-PC competitive plan must be strictly valid");
                let is_road = st.cfg.is_road.clone();
                st.tracker.record_stays(d + 1, &tr.stays, &is_road);
                let na = st.cfg.num_agents;
                st.agent_cells.copy_from_slice(&tr.end_cells[..na]);
                st.agent_fuels.copy_from_slice(&tr.end_fuels[..na]);
                st.current_day += 1;
                write_mock_resp(
                    stream,
                    200,
                    "OK",
                    r#"{"valid":true,"accepted":true,"revision":1}"#,
                    false,
                );
            }
            ("GET", "/api/game/result?game_id=g_2pc") => {
                write_mock_resp(stream, 200, "OK", r#"{"status":"finished"}"#, false);
            }
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        }
    });

    let cmd = crate::cluster::ClusterCommander::bind("127.0.0.1:0").unwrap();
    let worker = crate::cluster::spawn_worker_background(cmd.local_addr(), 1);
    let tw = Instant::now();
    while cmd.connected_workers() == 0 && tw.elapsed() < Duration::from_millis(300) {
        thread::sleep(Duration::from_millis(5));
    }

    let mut client = VnServerClient::new(
        &server.base_url(),
        "tok",
        "g_2pc",
        MatchMode::Competitive,
        5,
    );
    let report = run_live_match_with_cluster(&mut client, 0.2, 10, 0.16, 1, false, Some(&cmd))
        .expect("2-PC cluster competitive match should succeed");

    worker.stop();
    cmd.shutdown();

    assert_eq!(report.days_completed, 2);
    assert!(report.mismatches.is_empty());
    assert_eq!(report.unique_chains, 10);
    assert!(report.daily_chains_sum > 0);
}

#[test]
fn test_online_role_selection_tight_starts_at_window_retries_transient_agent_error() {
    let mut base_cfg_val = parse_json(&make_loopback_12x12_config_json()).unwrap();
    if let JsonVal::Obj(ref mut pairs) = base_cfg_val {
        pairs.push((
            "daySeconds".into(),
            JsonVal::Arr(vec![JsonVal::Num(1.2)]),
        ));
        pairs.push(("daySteps".into(), JsonVal::Arr(vec![JsonVal::Num(60.0)])));
        pairs.push(("fuelLimits".into(), JsonVal::Num(40.0)));
    }
    let cfg = parse_match_config(&base_cfg_val).unwrap();

    struct TightRoleState {
        base_cfg_val: JsonVal,
        cfg: MatchConfig,
        agent_posts: usize,
        kinds: Vec<i32>,
        day_done: bool,
    }

    let state = Arc::new(Mutex::new(TightRoleState {
        base_cfg_val,
        cfg: cfg.clone(),
        agent_posts: 0,
        kinds: vec![0; cfg.num_agents],
        day_done: false,
    }));

    let st_bg = Arc::clone(&state);
    let server = LoopbackServer::spawn(move |req, stream| {
        let mut st = st_bg.lock().unwrap();
        match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/setting") => {
                let now_u = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs_f64();
                let mut v = st.base_cfg_val.clone();
                if let JsonVal::Obj(ref mut pairs) = v {
                    pairs.push(("startsAt".into(), JsonVal::Num(now_u + 1.8)));
                }
                write_mock_resp(stream, 200, "OK", &to_json_string(&v), false);
            }
            ("POST", "/agent") => {
                st.agent_posts += 1;
                if st.agent_posts == 1 {
                    write_mock_resp(
                        stream,
                        503,
                        "Service Unavailable",
                        r#"{"error":"transient"}"#,
                        false,
                    );
                } else {
                    let parsed = parse_json(&req.body).expect("valid kinds");
                    let arr = parsed.as_arr().unwrap();
                    st.kinds = arr.iter().map(|x| x.as_i32().unwrap()).collect();
                    write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false);
                }
            }
            ("GET", "/") => {
                let end = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs_f64()
                    + 0.45;
                let day_num = if st.day_done { 1 } else { 0 };
                let agents: Vec<JsonVal> = (0..st.cfg.num_agents)
                    .map(|a| {
                        JsonVal::Obj(vec![
                            ("pos".into(), JsonVal::Num(st.cfg.agent_starts[a] as f64)),
                            ("fuel".into(), JsonVal::Num(st.cfg.fuel_limit as f64)),
                            ("kind".into(), JsonVal::Num(st.kinds[a] as f64)),
                        ])
                    })
                    .collect();
                let root = JsonVal::Obj(vec![
                    ("day".into(), JsonVal::Num(day_num as f64)),
                    ("endsAt".into(), JsonVal::Num(end)),
                    ("agents".into(), JsonVal::Arr(agents)),
                    ("traffics".into(), JsonVal::Arr(Vec::new())),
                ]);
                write_mock_resp(stream, 200, "OK", &to_json_string(&root), false);
            }
            ("POST", "/") => {
                st.day_done = true;
                write_mock_resp(stream, 200, "OK", r#"{"revision":1}"#, false);
            }
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        }
    });

    let mut jp_client = JpServerClient::new(&server.base_url(), "tok", 10);
    let rep = run_live_match(&mut jp_client, 0.15, 10, 0.10, 1, false)
        .expect("JP live match under tight startsAt window must succeed");
    let st = state.lock().unwrap();
    assert_eq!(st.agent_posts, 2, "must retry once after transient 503 on /agent");
    assert!(rep.role_accepted);
    assert!(rep.role_alloc_ms >= 0.0);
    assert!(rep.role_select_ms.is_some());
    assert!(
        rep.role_select_ms.unwrap() < 1800.0,
        "role selection must complete within 1.8s startsAt window, got {:?}",
        rep.role_select_ms
    );
    assert_eq!(rep.roles.len(), cfg.num_agents);
    assert_eq!(rep.days_completed, 1);
}

#[test]
fn test_online_role_selection_low_remaining_time_falls_back_fast_and_preserves_post_budget() {
    let mut base_cfg_val = parse_json(&make_loopback_12x12_config_json()).unwrap();
    if let JsonVal::Obj(ref mut pairs) = base_cfg_val {
        pairs.push((
            "daySeconds".into(),
            JsonVal::Arr(vec![JsonVal::Num(1.2)]),
        ));
        pairs.push(("daySteps".into(), JsonVal::Arr(vec![JsonVal::Num(60.0)])));
        pairs.push(("fuelLimits".into(), JsonVal::Num(40.0)));
    }
    let cfg = parse_match_config(&base_cfg_val).unwrap();

    struct LowTimeState {
        base_cfg_val: JsonVal,
        cfg: MatchConfig,
        kinds: Vec<i32>,
        day_done: bool,
    }

    let state = Arc::new(Mutex::new(LowTimeState {
        base_cfg_val,
        cfg: cfg.clone(),
        kinds: vec![0; cfg.num_agents],
        day_done: false,
    }));

    let st_bg = Arc::clone(&state);
    let server = LoopbackServer::spawn(move |req, stream| {
        let mut st = st_bg.lock().unwrap();
        match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/setting") => {
                let now_u = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs_f64();
                let mut v = st.base_cfg_val.clone();
                if let JsonVal::Obj(ref mut pairs) = v {
                    pairs.push(("startsAt".into(), JsonVal::Num(now_u + 0.55)));
                }
                write_mock_resp(stream, 200, "OK", &to_json_string(&v), false);
            }
            ("POST", "/agent") => {
                let parsed = parse_json(&req.body).expect("valid kinds");
                let arr = parsed.as_arr().unwrap();
                st.kinds = arr.iter().map(|x| x.as_i32().unwrap()).collect();
                write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false);
            }
            ("GET", "/") => {
                let end = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs_f64()
                    + 0.45;
                let day_num = if st.day_done { 1 } else { 0 };
                let agents: Vec<JsonVal> = (0..st.cfg.num_agents)
                    .map(|a| {
                        JsonVal::Obj(vec![
                            ("pos".into(), JsonVal::Num(st.cfg.agent_starts[a] as f64)),
                            ("fuel".into(), JsonVal::Num(st.cfg.fuel_limit as f64)),
                            ("kind".into(), JsonVal::Num(st.kinds[a] as f64)),
                        ])
                    })
                    .collect();
                let root = JsonVal::Obj(vec![
                    ("day".into(), JsonVal::Num(day_num as f64)),
                    ("endsAt".into(), JsonVal::Num(end)),
                    ("agents".into(), JsonVal::Arr(agents)),
                    ("traffics".into(), JsonVal::Arr(Vec::new())),
                ]);
                write_mock_resp(stream, 200, "OK", &to_json_string(&root), false);
            }
            ("POST", "/") => {
                st.day_done = true;
                write_mock_resp(stream, 200, "OK", r#"{"revision":1}"#, false);
            }
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        }
    });

    let mut jp_client = JpServerClient::new(&server.base_url(), "tok", 10);
    let rep = run_live_match(&mut jp_client, 0.15, 10, 0.10, 1, false)
        .expect("JP live match under 0.55s low-time role window must succeed");
    assert!(rep.role_accepted);
    assert!(
        rep.role_alloc_ms < 35.0,
        "low-time heuristic fallback should stay under 35ms, got {:.2}ms",
        rep.role_alloc_ms
    );
    assert!(
        rep.role_select_ms.is_some_and(|ms| ms < 550.0),
        "role selection must complete within 0.55s window, got {:?}",
        rep.role_select_ms
    );
    assert_eq!(rep.roles.len(), cfg.num_agents);
    assert!(rep.roles.iter().all(|&r| r == 0 || r == 1));
    assert_eq!(rep.days_completed, 1);
}
