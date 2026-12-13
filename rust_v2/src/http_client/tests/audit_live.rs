use super::*;
use std::collections::VecDeque;

#[test]
fn live_engine_follows_engine_exe() {
    std::env::remove_var("HEXUDON_LIVE_ENGINE_EXE");
    assert!(!live_engine_enabled());
    std::env::set_var("HEXUDON_LIVE_ENGINE_EXE", "engine.exe");
    assert!(live_engine_enabled());
    std::env::set_var("HEXUDON_LIVE_ENGINE_EXE", "");
    assert!(!live_engine_enabled());
    std::env::remove_var("HEXUDON_LIVE_ENGINE_EXE");
}

struct AuditLiveApi {
    agent_snapshots: VecDeque<&'static str>,
    seconds_until_end: f64,
    ends_at: Option<f64>,
    errors: VecDeque<ApiError>,
    attempts: Vec<Vec<Vec<i32>>>,
    deadline: Option<Instant>,
    first_budget: Option<Duration>,
}

impl AuditLiveApi {
    const AGENTS: &'static str = r#", "agents":[{"pos":0,"fuel":10,"kind":0}]"#;

    fn new(seconds_until_end: f64, agent_snapshots: Vec<&'static str>, errors: Vec<ApiError>) -> Self {
        Self {
            agent_snapshots: agent_snapshots.into(),
            seconds_until_end,
            ends_at: None,
            errors: errors.into(),
            attempts: Vec::new(),
            deadline: None,
            first_budget: None,
        }
    }
}

impl MatchServerApi for AuditLiveApi {
    fn mode(&self) -> MatchMode { MatchMode::Live }

    fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> {
        Ok(Some(parse_json(r#"{
            "map":{"width":3,"height":1,"cells":[[0,0,0]]},
            "spots":[{"id":0,"pos":1,"brand":0,"stocks":2}],
            "agents":[0],"daySteps":[2],"daySeconds":[2],"fuelLimits":10,
            "busyThreshold":2,"jammedThreshold":4,"players":2
        }"#).unwrap()))
    }

    fn submit_kinds(&mut self, _: &[i32]) -> Result<(), ApiError> { Ok(()) }

    fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
        let agents = if self.agent_snapshots.len() > 1 {
            self.agent_snapshots.pop_front().unwrap()
        } else {
            *self.agent_snapshots.front().unwrap()
        };
        // The day clock starts at the first day snapshot, so the role race (which uses its
        // whole allocation budget) does not eat into the day window under test.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
        let ends_at = *self.ends_at.get_or_insert(now + self.seconds_until_end);
        let raw = format!(r#"{{"day":0,"endsAt":{},"traffics":[]{} }}"#, ends_at, agents);
        Ok(Some(parse_json(&raw).unwrap()))
    }

    fn submit_plan(&mut self, _: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
        if self.first_budget.is_none() {
            self.first_budget = self.deadline.map(|end| end.saturating_duration_since(Instant::now()));
        }
        self.attempts.push(actions.to_vec());
        self.errors.pop_front().map_or(Ok(JsonVal::Num(1.0)), Err)
    }

    fn set_plan_deadline(&mut self, deadline: Option<Instant>) { self.deadline = deadline; }
    fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> { Ok(None) }
}

#[test]
fn audit_fix_live_recovers_incomplete_snapshot_on_the_same_day() {
    for incomplete in ["", r#", "agents":[]"#] {
        let mut api = AuditLiveApi::new(0.9, vec![incomplete, AuditLiveApi::AGENTS], vec![]);
        let report = run_live_match(&mut api, 0.0, 5, 0.1, 1, false).unwrap();
        assert!(report.score_verified);
        assert_eq!(report.days_completed, 1);
        assert_eq!(report.total_udons, 1);
        assert_ne!(api.attempts[0], [vec![-2]]);
    }
}

#[test]
fn audit_fix_live_preserves_only_ambiguous_submission_errors() {
    for (first, accepted) in [
        (ApiError::BeforeSend("connection refused".into()), true),
        (ApiError::Transport("lost acknowledgement".into()), false),
    ] {
        let mut api = AuditLiveApi::new(0.9, vec![AuditLiveApi::AGENTS],
            vec![first, ApiError::PlanRejected("illegal path".into())]);
        let report = run_live_match(&mut api, 0.9, 5, 0.1, 1, false).unwrap();
        assert_eq!(report.day_timings[0].uncertain_submission, !accepted);
        assert_eq!(report.score_verified, accepted);
        assert_eq!(api.attempts.len(), if accepted { 3 } else { 1 });
        if accepted {
            assert_eq!(api.attempts[2], [vec![-2]]);
        }
    }
}

#[test]
fn audit_fix_invalid_clock_keeps_live_submission_bounded() {
    let mut api = AuditLiveApi::new(7200.0, vec![AuditLiveApi::AGENTS], vec![]);
    let report = run_live_match(&mut api, 0.0, 5, 0.1, 1, false).unwrap();
    assert!(api.first_budget.unwrap() <= Duration::from_secs(2));
    assert_eq!(report.day_timings[0].optimize_ms, 0.0);
}

#[test]
fn audit_fix_live_falls_back_to_wait_when_snapshot_stays_incomplete() {
    let mut api = AuditLiveApi::new(0.35, vec![""], vec![]);
    let report = run_live_match(&mut api, 0.0, 5, 0.1, 1, false).unwrap();
    assert_eq!(api.attempts, [vec![vec![-2]]]);
    assert_eq!(report.submissions_per_day, [1]);
    assert!(!report.score_verified);
}

#[test]
fn audit_fix_live_does_not_score_an_unconfirmed_day() {
    let mut api = AuditLiveApi::new(-0.1, vec![AuditLiveApi::AGENTS], vec![]);
    let report = run_live_match(&mut api, 0.0, 5, 0.1, 1, false).unwrap();
    assert!(api.attempts.is_empty());
    assert_eq!(report.total_udons, 0);
    assert!(!report.score_verified);
}

#[test]
fn stale_day_poll_does_not_sleep_past_the_next_day_open() {
    let now = Instant::now();
    let normal = Duration::from_millis(200);
    let open = now + Duration::from_millis(37);
    assert_eq!(day_poll_delay(normal, now, Some(open)), Duration::from_millis(42));
    assert_eq!(day_poll_delay(normal, open, Some(open)), Duration::from_millis(5));
    let poll_at = open + Duration::from_millis(5);
    assert_eq!(day_poll_delay(normal, poll_at, Some(open)), Duration::from_millis(15));
    assert_eq!(day_poll_delay(normal, open + Duration::from_secs(1), Some(open)), normal);
    assert_eq!(day_poll_delay(normal, now, None), normal);
}

#[test]
fn live_optimization_uses_time_waiting_for_the_first_ack() {
    struct DelayedAck { requests: usize, drop_ack: bool, mode: MatchMode }
    impl MatchServerApi for DelayedAck {
        fn mode(&self) -> MatchMode { self.mode }
        fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> {
            let raw = make_loopback_12x12_config_json()
                .replace("[30.0, 30.0]", "[1.0]").replace("[80, 80]", "[80]");
            Ok(Some(parse_json(&raw).unwrap()))
        }
        fn submit_kinds(&mut self, _: &[i32]) -> Result<(), ApiError> { Ok(()) }
        fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
            let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 0.32;
            let raw = format!(r#"{{"day":0,"endsAt":{},"agents":[{{"pos":0,"fuel":500}},{{"pos":5,"fuel":500}},{{"pos":11,"fuel":500}}],"traffics":[]}}"#, end);
            Ok(Some(parse_json(&raw).unwrap()))
        }
        fn submit_plan(&mut self, _: i32, _: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
            self.requests += 1;
            if self.requests == 1 {
                thread::sleep(Duration::from_millis(160));
                if self.drop_ack {
                    return Err(ApiError::Transport("lost first acknowledgement".to_string()));
                }
            } else if self.drop_ack {
                return Err(ApiError::PlanRejected("retry rejected after lost acknowledgement".into()));
            }
            Ok(JsonVal::Num(self.requests as f64))
        }
        fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> { Ok(None) }
    }
    let report = run_live_match(&mut DelayedAck { requests: 0, drop_ack: false, mode: MatchMode::Live }, 0.21, 1, 0.11, 1, false).unwrap();
    assert_eq!(report.days_completed, 1);
    assert!(report.submissions_per_day[0] >= 1);
    assert!(report.day_timings[0].optimize_ms >= 5.0);
    let mut lost_ack = DelayedAck { requests: 0, drop_ack: true, mode: MatchMode::Live };
    let report = run_live_match(&mut lost_ack, 0.30, 1, 0.02, 1, false).unwrap();
    assert_eq!(lost_ack.requests, 1, "an unconfirmed seed must not be replaced by WAIT");
    assert!(report.day_timings[0].uncertain_submission);

    let mut practice = DelayedAck { requests: 0, drop_ack: true, mode: MatchMode::Practice };
    let result = run_live_match(&mut practice, 0.30, 1, 0.02, 1, false);
    assert!(matches!(result, Err(ApiError::Transport(s)) if s.contains("no self-paced submission was confirmed")));
    assert_eq!(practice.requests, 1, "must not blind-retry Practice submission after ambiguous lost ACK");
}

#[test]
fn regression_live_uses_server_roles_after_rejected_registration() {
    struct MatchWithLockedRoles { complete: bool }
    impl MatchServerApi for MatchWithLockedRoles {
        fn mode(&self) -> MatchMode { MatchMode::Practice }

        fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> {
            Ok(Some(parse_json(r#"{
                "map":{"width":5,"height":1,"cells":[[0,0,0,0,0]]},
                "agents":[0,2,4],"daySteps":[2],"daySeconds":[4],
                "fuelLimits":8,"players":1,
                "busyThreshold":2,"jammedThreshold":4,
                "spots":[{"brand":0,"pos":1,"stocks":2}]
            }"#).unwrap()))
        }

        fn submit_kinds(&mut self, kinds: &[i32]) -> Result<(), ApiError> {
            assert_eq!(kinds, &[0, 0, 0]);
            if self.complete {
                Err(ApiError::PlanRejected("roles already locked".into()))
            } else {
                Ok(())
            }
        }

        fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
            let raw = if self.complete {
                r#"{"day":0,"agents":[{"pos":0,"fuel":8,"kind":1},
                    {"pos":2,"fuel":8,"kind":0},{"pos":4,"fuel":8,"kind":0}],
                    "others":[],"traffics":[]}"#
            } else {
                r#"{"day":0,"agents":[{"pos":0,"fuel":8,"kind":0}],
                    "others":[],"traffics":[]}"#
            };
            Ok(Some(parse_json(raw).unwrap()))
        }

        fn submit_plan(&mut self, _: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
            if !self.complete {
                assert_eq!(actions, &[vec![-2], vec![-2], vec![-2]]);
            }
            Ok(JsonVal::Num(1.0))
        }

        fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> { Ok(None) }
    }

    let report = run_live_match(
        &mut MatchWithLockedRoles { complete: true }, 0.1, 1, 0.01, 1, false,
    ).unwrap();
    assert!(!report.role_accepted);
    assert_eq!(report.roles, [1, 0, 0]);
    assert_eq!(report.total_udons, 1);
    assert!(report.score_verified);

    let partial = run_live_match(
        &mut MatchWithLockedRoles { complete: false }, 0.1, 1, 0.01, 1, false,
    ).unwrap();
    assert_eq!(partial.submissions_per_day, [1]);
    assert!(!partial.score_verified);
}

#[test]
fn plan_transport_stops_waiting_for_an_ack_at_the_request_deadline() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let (done, stop) = std::sync::mpsc::channel();
    let pending = thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        let _ = stop.recv_timeout(Duration::from_secs(1));
    });
    let start = Instant::now();
    let reply = send_http_request_with_deadline("POST", &url, None, Some(b"[]"),
        Some(start + Duration::from_millis(60)), Some(0));
    let ran = start.elapsed();
    let _ = done.send(());
    pending.join().unwrap();
    assert!(matches!(reply, Err(ApiError::Transport(_))));
    assert!(ran < Duration::from_millis(400), "ACK wait lasted {:?}", ran);
}
