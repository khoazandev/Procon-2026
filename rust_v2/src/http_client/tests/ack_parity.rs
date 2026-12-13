use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use crate::sim::TrafficTracker;
use crate::wire::{decode_wire_plan, MatchConfig};

#[test]
fn test_ack_parity_jp_live_all_four_outcomes_loopback() {
    let cfg_str = single_day_12x12_cfg_str();

    // (a) Normal ACK: P1 rev=1 -> P2 rev=2
    {
        let c = cfg_str.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let p_bg = Arc::clone(&posts);
        let srv = LoopbackServer::spawn(move |req, stream| match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/setting") => write_mock_resp(stream, 200, "OK", &c, false),
            ("POST", "/agent") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
            ("GET", "/") => {
                let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 1.40;
                let body = format!(
                    r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500,"kind":0}},{{"pos":5,"fuel":500,"kind":0}},{{"pos":11,"fuel":500,"kind":0}}],"traffics":[]}}"#,
                    end
                );
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/") => {
                let r = p_bg.fetch_add(1, Ordering::SeqCst) + 1;
                write_mock_resp(stream, 200, "OK", &format!(r#"{{"revision":{}}}"#, r), false);
            }
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        });
        let mut client = JpServerClient::new(&srv.base_url(), "tok-jp-a", 5);
        let rep = run_live_match(&mut client, 0.45, 1, 0.25, 2, false).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2);
        assert_eq!(rep.submissions_per_day, vec![2]);
        assert_eq!(rep.day_timings[0].last_accepted_revision, Some(2));
        assert!(!rep.day_timings[0].uncertain_submission);
        assert!(!rep.day_timings[0].kept_initial_plan);
        assert!(rep.score_verified);
    }

    // (b) Clear reject on P2 (revision=-1): 0 retries, retains P1 and rev=1
    {
        let c = cfg_str.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let p_bg = Arc::clone(&posts);
        let srv = LoopbackServer::spawn(move |req, stream| match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/setting") => write_mock_resp(stream, 200, "OK", &c, false),
            ("POST", "/agent") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
            ("GET", "/") => {
                let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 1.40;
                let body = format!(
                    r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500,"kind":0}},{{"pos":5,"fuel":500,"kind":0}},{{"pos":11,"fuel":500,"kind":0}}],"traffics":[]}}"#,
                    end
                );
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/") => {
                let n = p_bg.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    write_mock_resp(stream, 200, "OK", r#"{"revision":1}"#, false);
                } else {
                    write_mock_resp(stream, 200, "OK", r#"{"revision":-1}"#, false);
                }
            }
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        });
        let mut client = JpServerClient::new(&srv.base_url(), "tok-jp-b", 5);
        let rep = run_live_match(&mut client, 0.45, 1, 0.25, 2, false).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2, "must not retry clear reject revision=-1");
        assert_eq!(rep.submissions_per_day, vec![1]);
        assert_eq!(rep.day_timings[0].last_accepted_revision, Some(1));
        assert!(!rep.day_timings[0].uncertain_submission);
        assert!(rep.day_timings[0].kept_initial_plan);
        assert!(rep.score_verified);
    }

    // (c1) Server committed P1 (rev=1) but dropped ACK (no HTTP response) -> 0 retries, blocks P2 mutation
    {
        let c = cfg_str.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let srv_revs = Arc::new(Mutex::new(Vec::<i32>::new()));
        let p_bg = Arc::clone(&posts);
        let r_bg = Arc::clone(&srv_revs);
        let srv = LoopbackServer::spawn(move |req, stream| match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/setting") => write_mock_resp(stream, 200, "OK", &c, false),
            ("POST", "/agent") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
            ("GET", "/") => {
                let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 1.40;
                let body = format!(
                    r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500,"kind":0}},{{"pos":5,"fuel":500,"kind":0}},{{"pos":11,"fuel":500,"kind":0}}],"traffics":[]}}"#,
                    end
                );
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/") => {
                let n = p_bg.fetch_add(1, Ordering::SeqCst) + 1;
                r_bg.lock().unwrap().push(n as i32);
                // Committed on server without sending ACK headers -> EOF Transport
                let _ = stream;
            }
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        });
        let mut client = JpServerClient::new(&srv.base_url(), "tok-jp-c1", 5);
        let rep = run_live_match(&mut client, 0.60, 1, 0.25, 2, false).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 1, "must neither blind-retry P1 nor send P2 while P1 ACK is uncertain");
        assert_eq!(*srv_revs.lock().unwrap(), vec![1]);
        assert_eq!(rep.submissions_per_day, vec![0]);
        assert_eq!(rep.day_timings[0].last_accepted_revision, None);
        assert!(rep.day_timings[0].uncertain_submission);
        assert!(rep.day_timings[0].kept_initial_plan);
        assert!(!rep.score_verified);
    }

    // (c2) P1 ACK confirmed (rev=1), P2 committed by server but ACK dropped -> 0 P2 retries, keeps rev=1, marks uncertain
    {
        let c = cfg_str.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let p_bg = Arc::clone(&posts);
        let srv = LoopbackServer::spawn(move |req, stream| match (req.method.as_str(), req.target.as_str()) {
            ("GET", "/setting") => write_mock_resp(stream, 200, "OK", &c, false),
            ("POST", "/agent") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
            ("GET", "/") => {
                let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 1.40;
                let body = format!(
                    r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500,"kind":0}},{{"pos":5,"fuel":500,"kind":0}},{{"pos":11,"fuel":500,"kind":0}}],"traffics":[]}}"#,
                    end
                );
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/") => {
                let n = p_bg.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    write_mock_resp(stream, 200, "OK", r#"{"revision":1}"#, false);
                }
                // n == 2: committed P2 silently, closes stream without ACK
            }
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        });
        let mut client = JpServerClient::new(&srv.base_url(), "tok-jp-c2", 5);
        let rep = run_live_match(&mut client, 0.45, 1, 0.25, 2, false).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2, "must not blind-retry P2 after lost ACK");
        assert_eq!(rep.submissions_per_day, vec![1]);
        assert_eq!(rep.day_timings[0].last_accepted_revision, Some(1));
        assert!(rep.day_timings[0].uncertain_submission);
        assert!(rep.day_timings[0].kept_initial_plan);
        assert!(!rep.score_verified);
    }

    // (d) Pre-send connect_refused on P2 (0 bytes sent): does NOT corrupt P1 confirmed rev=1 or score_verified;
    // plus same-payload BeforeSend retry recovery and unmasked PlanRejected!
    {
        let dead_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_url = format!("http://{}", dead_listener.local_addr().unwrap());
        drop(dead_listener);

        struct PreSendP2Api {
            cfg_raw: String,
            dead_url: String,
            p2_calls: usize,
            p1_sent: bool,
        }
        impl MatchServerApi for PreSendP2Api {
            fn mode(&self) -> MatchMode { MatchMode::Live }
            fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> { Ok(Some(parse_json(&self.cfg_raw).unwrap())) }
            fn submit_kinds(&mut self, _: &[i32]) -> Result<(), ApiError> { Ok(()) }
            fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
                let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 1.15;
                let body = format!(
                    r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500,"kind":0}},{{"pos":5,"fuel":500,"kind":0}},{{"pos":11,"fuel":500,"kind":0}}],"traffics":[]}}"#,
                    end
                );
                Ok(Some(parse_json(&body).unwrap()))
            }
            fn submit_plan(&mut self, day: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
                if !self.p1_sent {
                    self.p1_sent = true;
                    Ok(parse_json(r#"{"revision":1}"#).unwrap())
                } else {
                    self.p2_calls += 1;
                    let b = to_json_string(&wire_actions_to_json(actions));
                    send_http_tcp("POST", &self.dead_url, None, Some(b.as_bytes()), None, Some(day))
                        .map(|_| JsonVal::Null)
                }
            }
            fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> { Ok(None) }
        }
        let mut api = PreSendP2Api { cfg_raw: cfg_str.clone(), dead_url, p2_calls: 0, p1_sent: false };
        let rep = run_live_match(&mut api, 0.55, 1, 0.25, 2, false).unwrap();
        assert!(api.p2_calls >= 1);
        assert!(!rep.day_timings[0].uncertain_submission, "pre-send P2 failure must leave confirmed P1 certainty intact");
        assert!(rep.score_verified);
        assert_eq!(rep.day_timings[0].last_accepted_revision, Some(1));
        assert!(rep.day_timings[0].kept_initial_plan);

        // Retry same payload succeeds after BeforeSend; PlanRejected on retry #2 is NOT masked.
        struct RecoverOrRejectApi { calls: usize, mode_reject_second: bool }
        impl MatchServerApi for RecoverOrRejectApi {
            fn mode(&self) -> MatchMode { MatchMode::Live }
            fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> { Ok(None) }
            fn submit_kinds(&mut self, _: &[i32]) -> Result<(), ApiError> { Ok(()) }
            fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> { Ok(None) }
            fn submit_plan(&mut self, _: i32, _: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
                self.calls += 1;
                if self.calls == 1 {
                    Err(ApiError::BeforeSend("connect refused before send".into()))
                } else if self.mode_reject_second {
                    Err(ApiError::PlanRejected("invalid day".into()))
                } else {
                    Ok(parse_json(r#"{"revision":4}"#).unwrap())
                }
            }
            fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> { Ok(None) }
        }
        let mut rec = RecoverOrRejectApi { calls: 0, mode_reject_second: false };
        let ok_val = submit_with_retry(&mut rec, 0, &[vec![-1]], Instant::now() + Duration::from_secs(2), false).unwrap();
        assert_eq!(rec.calls, 2);
        assert_eq!(extract_server_revision(&ok_val), Some(4));

        let mut rej = RecoverOrRejectApi { calls: 0, mode_reject_second: true };
        let err_rej = submit_with_retry(&mut rej, 0, &[vec![-1]], Instant::now() + Duration::from_secs(2), false).unwrap_err();
        assert_eq!(rej.calls, 2);
        assert!(matches!(err_rej, ApiError::PlanRejected(_)), "BeforeSend must never mask clear PlanRejected: {:?}", err_rej);
    }
}

#[test]
fn test_ack_parity_vn_live_and_practice_all_four_outcomes_loopback() {
    let cfg_raw = single_day_12x12_cfg_str();
    let cfg = parse_match_config(&parse_json(&cfg_raw).unwrap()).unwrap();

    // (a1) & (a2) VN Live normal ACK WITH revision vs WITHOUT revision (never client-inferred!)
    for server_omits_revision in [false, true] {
        let c = cfg_raw.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let p_bg = Arc::clone(&posts);
        let srv = LoopbackServer::spawn(move |req, stream| match (req.method.as_str(), req.target.as_str()) {
            ("GET", t) if t.starts_with("/api/game/config") => write_mock_resp(stream, 200, "OK", &c, false),
            ("POST", "/api/game/agent-types") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
            ("GET", t) if t.starts_with("/api/game/day") => {
                let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 1.40;
                let body = format!(
                    r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500,"kind":0}},{{"pos":5,"fuel":500,"kind":0}},{{"pos":11,"fuel":500,"kind":0}}],"traffics":[]}}"#,
                    end
                );
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/api/game/actions") => {
                let n = p_bg.fetch_add(1, Ordering::SeqCst) + 1;
                if server_omits_revision {
                    if n == 1 {
                        write_mock_resp(stream, 200, "OK", r#"{"valid":true,"accepted":true}"#, false);
                    } else {
                        write_mock_resp(stream, 200, "OK", "", false);
                    }
                } else {
                    write_mock_resp(stream, 200, "OK", &format!(r#"{{"valid":true,"accepted":true,"revision":{}}}"#, n), false);
                }
            }
            ("GET", t) if t.starts_with("/api/game/result") => write_mock_resp(stream, 200, "OK", r#"{"status":"finished"}"#, false),
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        });
        let mut vn = VnServerClient::new(&srv.base_url(), "jwt-vn-a", "g-vn-a", MatchMode::Live, 5);
        let rep = run_live_match(&mut vn, 0.45, 1, 0.25, 2, false).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2);
        assert_eq!(rep.submissions_per_day, vec![2]);
        assert!(!rep.day_timings[0].uncertain_submission);
        assert!(rep.score_verified);
        if server_omits_revision {
            assert_eq!(rep.day_timings[0].last_accepted_revision, None, "must NEVER client-infer revision when VN omits it");
        } else {
            assert_eq!(rep.day_timings[0].last_accepted_revision, Some(2));
        }
    }

    // (b) VN Live clear HTTP 400 reject on P2 -> 0 retries, retains P1 rev=1
    {
        let c = cfg_raw.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let p_bg = Arc::clone(&posts);
        let srv = LoopbackServer::spawn(move |req, stream| match (req.method.as_str(), req.target.as_str()) {
            ("GET", t) if t.starts_with("/api/game/config") => write_mock_resp(stream, 200, "OK", &c, false),
            ("POST", "/api/game/agent-types") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
            ("GET", t) if t.starts_with("/api/game/day") => {
                let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 1.40;
                let body = format!(
                    r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500,"kind":0}},{{"pos":5,"fuel":500,"kind":0}},{{"pos":11,"fuel":500,"kind":0}}],"traffics":[]}}"#,
                    end
                );
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/api/game/actions") => {
                let n = p_bg.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    write_mock_resp(stream, 200, "OK", r#"{"valid":true,"accepted":true,"revision":1}"#, false);
                } else {
                    write_mock_resp(stream, 400, "Bad Request", r#"{"detail":"rejected alt"}"#, false);
                }
            }
            ("GET", t) if t.starts_with("/api/game/result") => write_mock_resp(stream, 200, "OK", r#"{"status":"finished"}"#, false),
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        });
        let mut vn = VnServerClient::new(&srv.base_url(), "jwt-vn-b", "g-vn-b", MatchMode::Live, 5);
        let rep = run_live_match(&mut vn, 0.45, 1, 0.25, 2, false).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2, "must not retry HTTP 400");
        assert_eq!(rep.day_timings[0].last_accepted_revision, Some(1));
        assert!(!rep.day_timings[0].uncertain_submission);
        assert!(rep.score_verified);
        assert!(rep.day_timings[0].kept_initial_plan);
    }

    // (c) VN Live P1 lost ACK -> 0 retries, blocks P2 mutation, marks uncertain_submission=true
    {
        let c = cfg_raw.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let p_bg = Arc::clone(&posts);
        let srv = LoopbackServer::spawn(move |req, stream| match (req.method.as_str(), req.target.as_str()) {
            ("GET", t) if t.starts_with("/api/game/config") => write_mock_resp(stream, 200, "OK", &c, false),
            ("POST", "/api/game/agent-types") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
            ("GET", t) if t.starts_with("/api/game/day") => {
                let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 1.40;
                let body = format!(
                    r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500,"kind":0}},{{"pos":5,"fuel":500,"kind":0}},{{"pos":11,"fuel":500,"kind":0}}],"traffics":[]}}"#,
                    end
                );
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/api/game/actions") => {
                p_bg.fetch_add(1, Ordering::SeqCst);
            }
            ("GET", t) if t.starts_with("/api/game/result") => write_mock_resp(stream, 200, "OK", r#"{"status":"finished"}"#, false),
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        });
        let mut vn = VnServerClient::new(&srv.base_url(), "jwt-vn-c", "g-vn-c", MatchMode::Live, 5);
        let rep = run_live_match(&mut vn, 0.60, 1, 0.25, 2, false).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 1, "VN Live must neither retry nor overwrite after lost P1 ACK");
        assert!(rep.day_timings[0].uncertain_submission);
        assert_eq!(rep.day_timings[0].last_accepted_revision, None);
        assert!(!rep.score_verified);
    }

    // (d) VN Practice (self_paced) Day 0 committed then ACK dropped -> 0 spurious retries against Day 1, invalid_plans == 0!
    {
        struct VnPracState {
            cfg_raw: String,
            cfg: MatchConfig,
            current_day: i32,
            posts: usize,
            day0_commits: usize,
            invalid_plans: usize,
        }
        let st = Arc::new(Mutex::new(VnPracState {
            cfg_raw: cfg_raw.clone(),
            cfg: cfg.clone(),
            current_day: 0,
            posts: 0,
            day0_commits: 0,
            invalid_plans: 0,
        }));
        let st_bg = Arc::clone(&st);
        let srv = LoopbackServer::spawn(move |req, stream| {
            let mut s = st_bg.lock().unwrap();
            match (req.method.as_str(), req.target.as_str()) {
                ("GET", t) if t.starts_with("/api/game/config") => write_mock_resp(stream, 200, "OK", &s.cfg_raw, false),
                ("POST", "/api/game/agent-types") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
                ("GET", t) if t.starts_with("/api/game/day") => {
                    let body = build_day_json(
                        s.current_day,
                        &s.cfg.agent_starts,
                        &vec![s.cfg.fuel_limit; s.cfg.num_agents],
                        &[0; 3],
                        &vec![0; s.cfg.num_cells],
                        None,
                    );
                    write_mock_resp(stream, 200, "OK", &body, false);
                }
                ("POST", "/api/game/practice/actions") => {
                    s.posts += 1;
                    let body = parse_json(&req.body).unwrap();
                    let day = body.get("day").and_then(|v| v.as_i32()).unwrap();
                    if day != s.current_day {
                        s.invalid_plans += 1;
                        write_mock_resp(stream, 400, "Bad Request", r#"{"error":"wrong day"}"#, false);
                    } else {
                        s.day0_commits += 1;
                        s.current_day += 1;
                        // Committed without returning ACK
                    }
                }
                _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
            }
        });
        let mut vn = VnServerClient::new(&srv.base_url(), "jwt-vn-d", "g-vn-d", MatchMode::Practice, 5);
        let res = run_live_match(&mut vn, 0.1, 1, 0.20, 2, false);
        assert!(matches!(res, Err(ApiError::Transport(ref s)) if s.contains("no self-paced submission was confirmed")));
        let fin = st.lock().unwrap();
        assert_eq!(fin.posts, 1, "VN Practice must not send spurious Day 0 retry after EOF ACK drop");
        assert_eq!(fin.day0_commits, 1);
        assert_eq!(fin.invalid_plans, 0);
    }

    // (e) VN Practice transient 503 retries cleanly and succeeds with revision=1
    {
        let c = cfg_raw.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let p_bg = Arc::clone(&posts);
        let srv = LoopbackServer::spawn(move |req, stream| match (req.method.as_str(), req.target.as_str()) {
            ("GET", t) if t.starts_with("/api/game/config") => write_mock_resp(stream, 200, "OK", &c, false),
            ("POST", "/api/game/agent-types") => write_mock_resp(stream, 200, "OK", r#"{"ok":true}"#, false),
            ("GET", t) if t.starts_with("/api/game/day") => {
                let body = build_day_json(
                    0,
                    &cfg.agent_starts,
                    &vec![cfg.fuel_limit; cfg.num_agents],
                    &[0; 3],
                    &vec![0; cfg.num_cells],
                    None,
                );
                write_mock_resp(stream, 200, "OK", &body, false);
            }
            ("POST", "/api/game/practice/actions") => {
                let n = p_bg.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    write_mock_resp(stream, 503, "Service Unavailable", r#"{"error":"busy"}"#, false);
                } else {
                    write_mock_resp(stream, 200, "OK", r#"{"valid":true,"accepted":true,"revision":1}"#, false);
                }
            }
            ("GET", t) if t.starts_with("/api/game/result") => write_mock_resp(stream, 200, "OK", r#"{"status":"finished"}"#, false),
            _ => write_mock_resp(stream, 404, "Not Found", r#"{}"#, false),
        });
        let mut vn = VnServerClient::new(&srv.base_url(), "jwt-vn-e", "g-vn-e", MatchMode::Practice, 5);
        let rep = run_live_match(&mut vn, 0.1, 1, 0.20, 2, false).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2);
        assert_eq!(rep.submissions_per_day, vec![1]);
        assert_eq!(rep.day_timings[0].last_accepted_revision, Some(1));
        assert!(rep.score_verified);
    }
}

#[test]
fn test_ack_parity_curl_and_tcp_error_classification() {
    // 1. Pre-send TCP connect refused -> BeforeSend (safe retry, definitely unapplied)
    let dead_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_url = format!("http://{}/", dead_listener.local_addr().unwrap());
    drop(dead_listener);
    let err_refused = send_http_request_with_deadline(
        "POST",
        &dead_url,
        None,
        Some(b"[]"),
        Some(Instant::now() + Duration::from_secs(1)),
        Some(0),
    )
    .unwrap_err();
    assert!(matches!(err_refused, ApiError::BeforeSend(_)), "got {:?}", err_refused);
    assert!(err_refused.is_safe_to_retry_same_payload());
    assert!(err_refused.is_definitely_unapplied());

    // 2. Expired deadline before send -> SubmissionWindowClosed (definitely unapplied, 0 retries)
    let expired = Instant::now().checked_sub(Duration::from_millis(1)).unwrap_or_else(Instant::now);
    let err_expired = send_http_request_with_deadline("POST", &dead_url, None, Some(b"[]"), Some(expired), Some(0)).unwrap_err();
    assert!(matches!(err_expired, ApiError::SubmissionWindowClosed));
    assert!(err_expired.is_definitely_unapplied());
    assert!(!err_expired.is_safe_to_retry_same_payload());

    // 3. curl exit 6 / 7 -> BeforeSend; exit 28 (operation timed out) -> conservative Transport
    let err_c6 = interpret_curl_result(false, Some(6), b"", b"Could not resolve host").unwrap_err();
    let err_c7 = interpret_curl_result(false, Some(7), b"", b"Failed to connect").unwrap_err();
    let err_c28 = interpret_curl_result(false, Some(28), b"\n__HTTP_STATUS__:000", b"Operation timed out").unwrap_err();
    assert!(matches!(err_c6, ApiError::BeforeSend(_)));
    assert!(matches!(err_c7, ApiError::BeforeSend(_)));
    assert!(matches!(err_c28, ApiError::Transport(_)));
    assert!(!err_c28.is_safe_to_retry_same_payload(), "curl exit 28 mixes connect & read timeouts so stays conservative");
    assert!(!err_c28.is_definitely_unapplied());

    // 4. Server revision extraction never invents numbers
    assert_eq!(extract_server_revision(&parse_json(r#"{"revision":0}"#).unwrap()), Some(0));
    assert_eq!(extract_server_revision(&parse_json(r#"{"valid":true,"revision":9}"#).unwrap()), Some(9));
    assert_eq!(extract_server_revision(&parse_json(r#"{"valid":true}"#).unwrap()), None);
    assert_eq!(extract_server_revision(&parse_json(r#"{"revision":-1}"#).unwrap()), None);
    assert_eq!(extract_server_revision(&JsonVal::Null), None);
}

#[test]
fn test_shared_min_ef_cap_http_routes_phase1_phase2_timeout_and_rollback() {
    // Part A: verify DaySolveSummary::canonical_score == score_config_plan across
    // WAIT/timeout (0ms), seed fallback (2ms), and full Phase 2 search (250ms) for
    // small-room (players=2 < 6) and crowd-room (players=19 >= 6) with fuelLimits=208 > 85.
    for players in [2i32, 19i32] {
        let cfg_raw = make_loopback_12x12_config_json()
            .replace("\"fuelLimits\": 500", "\"fuelLimits\": 208")
            .replace("\"players\": 2", &format!("\"players\": {players}"));
        let cfg = parse_match_config(&parse_json(&cfg_raw).unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let kinds = vec![0i32; cfg.num_agents];
        let fuels = vec![cfg.fuel_limit; cfg.num_agents];
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);
        let match_mask = BitMask256::default();

        for budget_ms in [0.0f64, 2.0f64, 250.0f64] {
            let summary = solve_day_matheuristic(
                &cfg,
                &rs,
                None,
                &cfg.spot_stock,
                &match_mask,
                &kinds,
                &cfg.agent_starts,
                &fuels,
                1,
                budget_ms,
                2026,
                1,
                MatheuristicOptions::default(),
            );
            let tr = simulate_day_trace(
                &grid,
                cfg.day_steps[0],
                cfg.fuel_limit,
                cfg.num_spots,
                cfg.num_agents,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                &kinds,
                &cfg.agent_starts,
                &fuels,
                None,
                &summary.plan,
                true,
            );
            assert!(
                tr.valid,
                "plan for players={players} budget={budget_ms} must be strict valid (err={})",
                tr.error_code
            );
            let sc_cfg = score_config_plan(&cfg, None, &match_mask, &kinds, 1, &tr);
            assert_eq!(
                sc_cfg, summary.canonical_score,
                "score_config_plan must match DaySolveSummary::canonical_score (players={players}, budget={budget_ms})"
            );
        }
    }

    // Part B: 3-day MatchMode::Live MatchServerApi mock with fuelLimits=208 exercising
    // Phase 1 + Phase 2 upgrade (Day 0), Phase 2 cutoff rollback preserving Phase 1 (Day 1),
    // and initial Phase 1 rejection -> WAIT emergency fallback -> Phase 2 upgrade (Day 2).
    let cfg_raw = make_loopback_12x12_config_json()
        .replace("\"fuelLimits\": 500", "\"fuelLimits\": 208")
        .replace("[30.0, 30.0]", "[30.0, 30.0, 30.0]")
        .replace("[80, 80]", "[80, 80, 80]");
    let cfg = parse_match_config(&parse_json(&cfg_raw).unwrap()).unwrap();

    struct RouteMockApi {
        cfg_raw: String,
        cfg: MatchConfig,
        kinds: Vec<i32>,
        current_day: i32,
        agent_cells: Vec<i32>,
        agent_fuels: Vec<i32>,
        tracker: TrafficTracker,
        pending_commit: Option<(usize, crate::sim::SimTraceResult)>,
        posts_per_day: [usize; 3],
        rejected_d2_p1: bool,
    }
    impl MatchServerApi for RouteMockApi {
        fn mode(&self) -> MatchMode {
            MatchMode::Live
        }
        fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> {
            Ok(Some(parse_json(&self.cfg_raw).unwrap()))
        }
        fn submit_kinds(&mut self, kinds: &[i32]) -> Result<(), ApiError> {
            self.kinds = kinds.to_vec();
            Ok(())
        }
        fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
            if let Some((prev_d, prev_tr)) = self.pending_commit.take() {
                let is_road = self.cfg.is_road.clone();
                self.tracker.record_stays(prev_d + 1, &prev_tr.stays, &is_road);
                let na = self.cfg.num_agents;
                self.agent_cells.copy_from_slice(&prev_tr.end_cells[..na]);
                self.agent_fuels.copy_from_slice(&prev_tr.end_fuels[..na]);
                self.current_day = (prev_d as i32) + 1;
            }
            let d = self.current_day;
            let rs = self.tracker.compute_road_state(
                (d + 1) as usize,
                self.cfg.num_cells,
                &self.cfg.is_road,
                self.cfg.players,
            );
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs_f64();
            let body = build_day_json(
                d,
                &self.agent_cells,
                &self.agent_fuels,
                &self.kinds,
                &rs,
                Some(now + 0.95),
            );
            Ok(Some(parse_json(&body).unwrap()))
        }
        fn submit_plan(&mut self, day: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
            let d = day as usize;
            self.posts_per_day[d] += 1;
            let attempt = self.posts_per_day[d];
            if day == 2 && !self.rejected_d2_p1 {
                self.rejected_d2_p1 = true;
                return Err(ApiError::PlanRejected("forced p1 reject".into()));
            }
            let rs = self.tracker.compute_road_state(
                d + 1,
                self.cfg.num_cells,
                &self.cfg.is_road,
                self.cfg.players,
            );
            let grid = GridInfo::new(self.cfg.width, self.cfg.height, &self.cfg.terrain, &rs);
            let flat = decode_wire_plan(&grid, &self.agent_cells, actions)
                .expect("submitted wire plan must decode cleanly");
            let tr = simulate_day_trace(
                &grid,
                self.cfg.day_steps[d],
                self.cfg.fuel_limit,
                self.cfg.num_spots,
                self.cfg.num_agents,
                &self.cfg.cell_spot,
                &self.cfg.spot_chain,
                &self.cfg.spot_stock,
                &self.kinds,
                &self.agent_cells,
                &self.agent_fuels,
                None,
                &flat,
                true,
            );
            assert!(
                tr.valid,
                "mock server received invalid plan on day {} attempt {}: err={}",
                day, attempt, tr.error_code
            );
            if day == 1 && attempt >= 2 {
                // Simulate Day 1 Phase 2 cutoff/rejection rollback: server preserves accepted Phase 1 trace.
                return Err(ApiError::PlanRejected("day 1 p2 rollback".into()));
            }
            self.pending_commit = Some((d, tr));
            Ok(JsonVal::Obj(vec![("revision".into(), JsonVal::Num(attempt as f64))]))
        }
        fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> {
            Ok(Some(parse_json(r#"{"status":"finished"}"#).unwrap()))
        }
    }

    let mut mock = RouteMockApi {
        cfg_raw,
        kinds: vec![0; cfg.num_agents],
        current_day: 0,
        agent_cells: cfg.agent_starts.clone(),
        agent_fuels: vec![cfg.fuel_limit; cfg.num_agents],
        tracker: TrafficTracker::new(cfg.busy, cfg.jammed),
        pending_commit: None,
        posts_per_day: [0; 3],
        rejected_d2_p1: false,
        cfg,
    };
    let report = run_live_match(&mut mock, 0.2, 10, 0.75, 1, false)
        .expect("3-day route verification match must succeed");
    assert_eq!(report.days_completed, 3);
    assert!(
        report.mismatches.is_empty(),
        "client and server traces must agree on every day incl. Phase 1 rollback, got {:?}",
        report.mismatches
    );
    assert!(report.score_verified);
    assert_eq!(report.submissions_per_day, vec![2, 1, 2]);
    assert!(mock.rejected_d2_p1);
    assert_eq!(mock.posts_per_day, [2, 2, 3]);
}
