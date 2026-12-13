use std::cmp::Ordering;
use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrd};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::grid::{BitMask256, GridInfo, MAX_CELLS};
use crate::json::{parse_json, to_json_string, JsonVal};
use crate::polish::score_config_plan;
use crate::repr::CrowdStateHistory;
use crate::seeder::{seed_day_fast, TacticalStyle};
use crate::sim::{simulate_day_trace, FlatPlan};
use crate::solver::{
    lookahead_pick_admissible, solve_day_matheuristic, DaySolveSummary, MatheuristicOptions,
};
use crate::wire::{
    encode_wire_plan, make_emergency_wait_plan, parse_day_info, parse_match_config, parse_others, MatchConfig,
};

#[derive(Debug)]
pub enum ApiError {
    PlanRejected(String),
    SubmissionWindowClosed,
    BeforeSend(String),
    NotOpenYet,
    HttpStatus(u16, String),
    Transport(String),
    Parse(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::PlanRejected(msg) => write!(f, "PlanRejected: {}", msg),
            ApiError::SubmissionWindowClosed => write!(f, "submission deadline elapsed before sending"),
            ApiError::BeforeSend(msg) => write!(f, "request failed before sending: {}", msg),
            ApiError::NotOpenYet => write!(f, "NotOpenYet"),
            ApiError::HttpStatus(code, msg) => write!(f, "HTTP {}: {}", code, msg),
            ApiError::Transport(msg) => write!(f, "Transport: {}", msg),
            ApiError::Parse(msg) => write!(f, "Parse: {}", msg),
        }
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    /// True only for failures guaranteed to happen before any bytes reached the server endpoint
    /// (or explicit retryable throttling/gateway statuses `429`/`502`/`503`/`504`),
    /// where retrying the identical payload is safe.
    pub fn is_safe_to_retry_same_payload(&self) -> bool {
        matches!(
            self,
            ApiError::BeforeSend(_) | ApiError::HttpStatus(429 | 502 | 503 | 504, _)
        )
    }

    /// True when the server definitely did NOT apply this submission (so prior server state stands).
    pub fn is_definitely_unapplied(&self) -> bool {
        matches!(
            self,
            ApiError::PlanRejected(_)
                | ApiError::SubmissionWindowClosed
                | ApiError::BeforeSend(_)
                | ApiError::HttpStatus(408 | 429 | 500..=599, _)
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MatchMode {
    Live,
    Practice,
    Competitive,
}

pub trait MatchServerApi {
    fn mode(&self) -> MatchMode;
    fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError>;
    fn submit_kinds(&mut self, kinds: &[i32]) -> Result<(), ApiError>;
    fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError>;
    fn submit_plan(&mut self, day: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError>;
    fn next_plan_request_at(&self) -> Instant {
        Instant::now()
    }
    fn set_plan_deadline(&mut self, _deadline: Option<Instant>) {}
    fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError>;
}

#[derive(Clone, Debug)]
pub struct LiveMatchReport {
    pub days_completed: usize,
    pub submissions_per_day: Vec<usize>,
    pub mismatches: Vec<(usize, Vec<(i32, i32)>, Vec<(i32, i32)>)>,
    pub unique_chains: i32,
    pub daily_chains_sum: i32,
    pub total_udons: i32,
    pub day_timings: Vec<LiveDayTiming>,
    pub role_alloc_ms: f64,
    pub role_select_ms: Option<f64>,
    pub role_accepted: bool,
    pub score_verified: bool,
    pub roles: Vec<i32>,
}

#[derive(Clone, Debug)]
pub struct LiveDayTiming {
    pub day: usize,
    pub optimize_ms: f64,
    pub ack_cutoff_slack_ms: Option<f64>,
    pub kept_initial_plan: bool,
    pub uncertain_submission: bool,
    pub last_accepted_revision: Option<i64>,
}

mod transport;
pub use transport::send_http_request;
use transport::*;

mod clients;
pub use clients::{
    login_vn, vn_game_status, vn_list_games, vn_pick_game, vn_practice_reset, JpServerClient,
    VnGame, VnServerClient,
};
#[cfg(test)]
use clients::*;

fn extract_server_revision(val: &JsonVal) -> Option<i64> {
    val.get("revision")
        .and_then(JsonVal::as_f64)
        .filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n <= i64::MAX as f64)
        .map(|n| n as i64)
}

pub(crate) fn submit_with_retry(
    api: &mut dyn MatchServerApi,
    day: i32,
    actions: &[Vec<i32>],
    hard_deadline: Instant,
    verbose: bool,
) -> Result<JsonVal, ApiError> {
    let mut delay_ms = 200u64;
    let mut previous_error = None;
    loop {
        if Instant::now().max(api.next_plan_request_at()) >= hard_deadline {
            return Err(previous_error.unwrap_or(ApiError::SubmissionWindowClosed));
        }
        api.set_plan_deadline(Some(hard_deadline));
        let reply = api.submit_plan(day, actions);
        api.set_plan_deadline(None);
        match reply {
            Ok(val) => return Ok(val),
            Err(ApiError::PlanRejected(msg)) => {
                if verbose {
                    eprintln!("[live] day {}: plan rejected (no retry): {}", day, msg);
                }
                return Err(ApiError::PlanRejected(msg));
            }
            Err(ApiError::SubmissionWindowClosed) => {
                return Err(previous_error.unwrap_or(ApiError::SubmissionWindowClosed));
            }
            Err(err) if err.is_safe_to_retry_same_payload() => {
                if verbose {
                    eprintln!("[live] day {}: pre-send/retryable submit failed: {}", day, err);
                }
                let wait_dur = Duration::from_millis(delay_ms);
                if Instant::now() + wait_dur >= hard_deadline {
                    return Err(err);
                }
                previous_error = Some(err);
                thread::sleep(wait_dur);
                delay_ms = (delay_ms * 2).min(2000);
            }
            Err(err) => {
                if verbose {
                    eprintln!(
                        "[live] day {}: post-send/ambiguous submit failure (no blind retry): {}",
                        day, err
                    );
                }
                return Err(err);
            }
        }
    }
}

fn submit_kinds_with_retry(
    api: &mut dyn MatchServerApi,
    kinds: &[i32],
    hard_deadline: Instant,
    verbose: bool,
) -> Result<(), ApiError> {
    let mut delay_ms = 150u64;
    let mut previous_error = None;
    loop {
        if Instant::now().max(api.next_plan_request_at()) >= hard_deadline {
            return Err(previous_error.unwrap_or(ApiError::SubmissionWindowClosed));
        }
        let attempt_dl = hard_deadline.min(Instant::now() + Duration::from_millis(1500));
        api.set_plan_deadline(Some(attempt_dl));
        let res = api.submit_kinds(kinds);
        api.set_plan_deadline(None);
        match res {
            Ok(()) => return Ok(()),
            Err(ApiError::PlanRejected(msg)) => {
                if verbose {
                    eprintln!("[live] submit_kinds rejected (no retry): {}", msg);
                }
                return Err(ApiError::PlanRejected(msg));
            }
            Err(err) => {
                if verbose {
                    eprintln!("[live] submit_kinds transient error: {}", err);
                }
                let wait_dur = Duration::from_millis(delay_ms);
                if Instant::now() + wait_dur >= hard_deadline {
                    return Err(err);
                }
                previous_error = Some(err);
                thread::sleep(wait_dur);
                delay_ms = (delay_ms * 2).min(2000);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn engine_cutoff_preserves_the_fallback_slice() {
    let start = Instant::now();
    let soft = start + Duration::from_secs(40);
    assert_eq!(engine_cutoff(start, soft), start + Duration::from_secs(34));
    assert_eq!(engine_cutoff(soft, start), soft);
}

fn live_engine_enabled() -> bool {
    std::env::var_os("HEXUDON_LIVE_ENGINE_EXE").is_some_and(|v| !v.is_empty())
}

/// Start Akashi's C013 engine (`HEXUDON_LIVE_ENGINE_EXE`, else `akashi-c013.exe` next to this
/// binary) and run its select phase. Returns None, so HEXUDON plans alone, unless it picks
/// exactly one tanker in time.
fn start_live_engine(
    cfg: &MatchConfig,
    threads: usize,
    max_select_ms: u64,
    cutoff: Instant,
    verbose: bool,
) -> Option<(crate::arena::akashi::Solver, Vec<i32>)> {
    // C013's route masks are u32, and parallel mode does not validate Problem on select.
    if cfg.num_spots > u32::BITS as usize {
        if verbose {
            eprintln!("[live-engine] unsupported spot count {}", cfg.num_spots);
        }
        return None;
    }
    let exe = std::env::var_os("HEXUDON_LIVE_ENGINE_EXE").map(std::path::PathBuf::from);
    let peers = std::env::var("PROCON_AKASHI_ENGINE_PEERS").ok();
    let engine = match crate::arena::akashi::Solver::spawn_with_peers(exe, Some(threads), max_select_ms, peers.as_deref()) {
        Ok(engine) => engine,
        Err(err) => {
            if verbose {
                eprintln!("[live-engine] spawn failed: {err}");
            }
            return None;
        }
    };
    let select_ms = max_select_ms;
    if select_ms < 50 {
        engine.retire();
        return None;
    }
    match engine.select(cfg, select_ms, cutoff) {
        Ok(roles) if roles.iter().filter(|&&kind| kind == 1).count() == 1 => {
            if verbose {
                eprintln!("[live-engine] roles {:?} (select {} ms)", roles, select_ms);
            }
            Some((engine, roles))
        }
        Ok(roles) => {
            engine.retire();
            if verbose {
                eprintln!("[live-engine] ignoring roles {:?}: need exactly one tanker", roles);
            }
            None
        }
        Err(err) => {
            engine.retire();
            if verbose {
                eprintln!("[live-engine] select failed: {err}");
            }
            None
        }
    }
}

fn engine_cutoff(start: Instant, soft_deadline: Instant) -> Instant {
    let remaining = soft_deadline.saturating_duration_since(start);
    start + remaining.mul_f64(crate::arena::ENGINE_GUARD_SHARE)
}

pub fn run_live_match(
    api: &mut dyn MatchServerApi,
    margin_sec: f64,
    poll_ms: u64,
    practice_budget_sec: f64,
    threads: usize,
    verbose: bool,
) -> Result<LiveMatchReport, ApiError> {
    run_live_match_with_cluster(
        api,
        margin_sec,
        poll_ms,
        practice_budget_sec,
        threads,
        verbose,
        None,
    )
}

fn day_poll_delay(normal: Duration, now: Instant, expected_open: Option<Instant>) -> Duration {
    let Some(open) = expected_open else { return normal };
    // Poll just past the announced boundary. A GET that arrives slightly early can
    // consume the next request slot and delay the fresh state by the whole interval.
    let poll_at = open + Duration::from_millis(5);
    if now < poll_at {
        normal.min(poll_at.duration_since(now))
    } else if now.duration_since(open) < Duration::from_millis(250) {
        normal.min(Duration::from_millis(15))
    } else {
        normal
    }
}

/// HEXUDON_DAY_POLL_MIN_MS (default 220) floors the day-poll interval. The VKU server allows about
/// 5 reads/s per team; the 5-15 ms polls at a day boundary drew HTTP 429 every day (2026-12-09).
fn day_poll_floor(delay: Duration) -> Duration {
    let floor = std::env::var("HEXUDON_DAY_POLL_MIN_MS").ok().and_then(|v| v.trim().parse::<u64>().ok())
        .or(Some(220));
    floor.map_or(delay, |ms| delay.max(Duration::from_millis(ms)))
}

pub fn run_live_match_with_cluster(
    api: &mut dyn MatchServerApi,
    margin_sec: f64,
    poll_ms: u64,
    practice_budget_sec: f64,
    threads: usize,
    verbose: bool,
    commander: Option<&crate::cluster::ClusterCommander>,
) -> Result<LiveMatchReport, ApiError> {
    static NEXT_MATCH_EPOCH: AtomicU32 = AtomicU32::new(1);
    let mut match_epoch = NEXT_MATCH_EPOCH.fetch_add(1, AtomicOrd::Relaxed).max(1);
    let poll_dur = Duration::from_millis(poll_ms.max(1));

    // 1. Poll match configuration
    let mut cfg_backoff_ms = 200u64;
    let mut cfg_err_streak = 0usize;
    let (cfg_json, cfg_received_at, cfg_received_unix) = loop {
        match api.get_config() {
            Ok(Some(v)) => {
                let recv_at = Instant::now();
                let recv_unix = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                break (v, recv_at, recv_unix);
            }
            Ok(None) => {
                cfg_err_streak = 0;
                cfg_backoff_ms = 200;
                thread::sleep(poll_dur);
            }
            Err(ApiError::PlanRejected(msg)) => return Err(ApiError::PlanRejected(msg)),
            Err(e) => {
                cfg_err_streak += 1;
                if verbose {
                    eprintln!("[live] config poll error ({}): {}", cfg_err_streak, e);
                }
                if cfg_err_streak >= 10 {
                    return Err(e);
                }
                thread::sleep(Duration::from_millis(cfg_backoff_ms));
                cfg_backoff_ms = (cfg_backoff_ms * 2).min(2000);
            }
        }
    };

    let cfg = parse_match_config(&cfg_json).map_err(ApiError::Parse)?;
    let mut crowd_hist = CrowdStateHistory::new();
    let role_window_sec = if api.mode() != MatchMode::Live {
        5.0
    } else if cfg.starts_at.is_finite()
        && cfg.starts_at > cfg_received_unix
        && cfg.starts_at - cfg_received_unix <= 3600.0
    {
        cfg.starts_at - cfg_received_unix
    } else if cfg.starts_at.is_finite()
        && cfg.starts_at > 0.0
        && cfg_received_unix >= cfg.starts_at
        && cfg_received_unix - cfg.starts_at < 5.0
    {
        (5.0 - (cfg_received_unix - cfg.starts_at)).max(0.0)
    } else {
        cfg.day_seconds.first().copied().unwrap_or(5.0).clamp(0.5, 5.0)
    };
    let role_window_deadline = cfg_received_at + Duration::from_secs_f64(role_window_sec);
    let pacing_ms = api
        .next_plan_request_at()
        .saturating_duration_since(Instant::now())
        .as_secs_f64()
        * 1000.0;
    let post_reserve_ms = (pacing_ms + 1_350.0).max(role_window_sec * 1000.0 * 0.32);
    let rem_window_ms = role_window_deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64()
        * 1000.0;
    let max_online_alloc_ms = if role_window_sec >= 4.0 {
        1_650.0
    } else {
        850.0
    };
    let alloc_budget_ms = (rem_window_ms - post_reserve_ms)
        .max(0.0)
        .min(max_online_alloc_ms);
    let fast_roles = alloc_budget_ms < 40.0;
    let alloc_deadline = if fast_roles && rem_window_ms >= 100.0 {
        (Instant::now() + Duration::from_millis(25)).min(role_window_deadline)
    } else {
        Instant::now() + Duration::from_secs_f64(alloc_budget_ms / 1000.0)
    };
    let alloc_t0 = Instant::now();
    // Engine on iff HEXUDON_LIVE_ENGINE_EXE is set: Akashi's C013 planner (Kyopronitac/procon37-public, run as an
    // external engine) picks the roles and plans every single-tanker day.
    let want_engine = live_engine_enabled() && !crate::arena::skip_engine(&cfg);
    let default_select_ms = if role_window_sec >= 20.0 { 15_000.0 } else { 4_500.0 };
    // HEXUDON_ENGINE_SELECT_MS (default 9000) can only lower C013's role-selection budget. On the
    // VKU easy map (2026-12-09) C013 asked for 15 s had not answered after 18 s, and was retired.
    let max_engine_select_ms = std::env::var("HEXUDON_ENGINE_SELECT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .or(Some(9000.0))
        .filter(|ms| *ms >= 50.0)
        .map_or(default_select_ms, |ms| ms.min(default_select_ms));
    let engine_select_ms = (rem_window_ms - post_reserve_ms).clamp(50.0, max_engine_select_ms) as u64;
    let wait_ms = if api.mode() == MatchMode::Live {
        let max_wait = (rem_window_ms - pacing_ms - 500.0).max((engine_select_ms + 500) as f64) as u64;
        engine_select_ms.saturating_add(3_000).min(max_wait)
    } else {
        engine_select_ms.saturating_add(3_000)
    };
    let select_cutoff = alloc_t0 + Duration::from_millis(wait_ms);
    let started_engine = want_engine
        .then(|| start_live_engine(&cfg, threads, engine_select_ms, select_cutoff, verbose))
        .flatten();
    let (mut live_engine, mut kinds) = match started_engine {
        Some((engine, roles)) => (Some(engine), roles),
        None => {
            let fallback_fast = fast_roles || (want_engine
                && alloc_deadline.saturating_duration_since(Instant::now()) < Duration::from_millis(40));
            (None, crate::roles::allocate_fleet_roles_for_live(&cfg, alloc_deadline, threads.max(1), fallback_fast))
        }
    };
    let mut engine_plan_accepted = true;
    let role_alloc_ms = alloc_t0.elapsed().as_secs_f64() * 1000.0;
    let submit_dl = role_window_deadline.max(Instant::now() + Duration::from_millis(250));
    let (role_accepted, role_select_ms) =
        match submit_kinds_with_retry(api, &kinds, submit_dl, verbose) {
            Ok(()) => {
                let sel_ms = cfg_received_at.elapsed().as_secs_f64() * 1000.0;
                if verbose {
                    eprintln!(
                        "[live] roles {:?} accepted (alloc={:.1}ms, select={:.1}ms)",
                        kinds, role_alloc_ms, sel_ms
                    );
                }
                (true, Some(sel_ms))
            }
            Err(e) => {
                if verbose {
                    eprintln!("[live] submit_kinds skipped/failed: {}", e);
                }
                (false, None)
            }
        };

    let n_days = cfg.day_steps.len();
    let na = cfg.num_agents;
    let raw_cluster_config = commander.map(|_| to_json_string(&cfg_json));
    let mut worker_roles = None;
    if let (Some(cmd), Some(raw)) = (commander.filter(|_| role_accepted), &raw_cluster_config) {
        cmd.broadcast_match_init(match_epoch, raw, &kinds);
        worker_roles = Some(kinds.clone());
    }
    let mut confirmed_roles = vec![role_accepted; na];
    let mut score_verified = true;
    let mut submissions_per_day = vec![0usize; n_days];
    let mut day_timings = Vec::with_capacity(n_days);
    let mut mismatches: Vec<(usize, Vec<(i32, i32)>, Vec<(i32, i32)>)> = Vec::new();
    let mut match_collected_chains = BitMask256::default();
    let mut prev_road_stays: Box<[i32; MAX_CELLS]> = vec![0i32; MAX_CELLS]
        .into_boxed_slice()
        .try_into()
        .unwrap();
    let mut has_prev_stays = false;
    let mut prev_spot_tours: Option<Vec<Vec<i32>>> = None;
    let mut expected_pos_fuel: Option<Vec<(i32, i32)>> = None;
    let mut done_day: i32 = -1;
    let mut days_completed: usize = 0;
    let mut daily_chains_sum: i32 = 0;
    let mut total_udons: i32 = 0;
    let mut day_err_streak = 0usize;
    let mut day_backoff_ms = 200u64;
    let mut next_day_open = None;
    let mode = api.mode();
    let mut first_live_snapshot = None;
    let mut pending_snapshot: Option<(JsonVal, Instant)> = None;

    while done_day < (n_days as i32) - 1 {
        let retry_until = pending_snapshot.as_ref().map(|(_, cutoff)| *cutoff);
        let next_request = Instant::now().max(api.next_plan_request_at());
        let use_pending_snapshot = retry_until.is_some_and(|cutoff| next_request >= cutoff);
        let day_reply = if use_pending_snapshot {
            Ok(Some(pending_snapshot.take().unwrap().0))
        } else {
            if retry_until.is_some() {
                api.set_plan_deadline(retry_until);
            }
            let reply = api.get_day();
            if retry_until.is_some() {
                api.set_plan_deadline(None);
            }
            reply
        };
        let bound_poll_delay = |delay: Duration| {
            retry_until.map_or(delay, |cutoff| delay.min(cutoff.saturating_duration_since(Instant::now())))
        };
        let day_val = match day_reply {
            Ok(Some(v)) => {
                day_err_streak = 0;
                day_backoff_ms = 200;
                v
            }
            Ok(None) => {
                day_err_streak = 0;
                day_backoff_ms = 200;
                thread::sleep(bound_poll_delay(day_poll_floor(day_poll_delay(poll_dur, Instant::now(), next_day_open))));
                continue;
            }
            Err(ApiError::PlanRejected(msg)) => return Err(ApiError::PlanRejected(msg)),
            Err(e) => {
                day_err_streak += 1;
                if verbose {
                    eprintln!("[live] day poll error ({}): {}", day_err_streak, e);
                }
                if day_err_streak >= 10 {
                    return Err(e);
                }
                thread::sleep(bound_poll_delay(Duration::from_millis(day_backoff_ms)));
                day_backoff_ms = (day_backoff_ms * 2).min(2000);
                continue;
            }
        };

        let day = day_val.get("day").and_then(JsonVal::as_i32)
            .ok_or_else(|| ApiError::Parse("missing or invalid day in day info".into()))?;
        if day <= done_day || day >= n_days as i32 {
            thread::sleep(bound_poll_delay(day_poll_floor(day_poll_delay(poll_dur, Instant::now(), next_day_open))));
            continue;
        }

        let info = match parse_day_info(&day_val) {
            Ok(info) => info,
            Err(e) if mode == MatchMode::Live => {
                if verbose {
                    eprintln!("[live] day {}: incomplete snapshot: {}", day + 1, e);
                }
                crate::wire::DayInfo {
                    day,
                    ends_at: day_val.get("endsAt").and_then(JsonVal::as_f64),
                    agents: Vec::new(),
                    traffics: Vec::new(),
                    others: Vec::new(),
                }
            }
            Err(e) => return Err(ApiError::Parse(e)),
        };
        let day_usize = day as usize;
        let current_day_1idx = day + 1;
        let now_inst = Instant::now();
        let day_sec = cfg.day_seconds.get(day_usize).copied().unwrap_or(60.0);
        let (soft_deadline, hard_deadline) = if mode == MatchMode::Live {
            let first_seen = match first_live_snapshot {
                Some((seen_day, observed_at)) if seen_day == day => observed_at,
                _ => {
                    first_live_snapshot = Some((day, now_inst));
                    now_inst
                }
            };
            let now_unix = SystemTime::now().duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64()).unwrap_or(0.0);
            let remaining = info.ends_at.map(|end| end - now_unix)
                .filter(|rem| rem.abs() <= 3600.0);
            let local_end = first_seen + Duration::from_secs_f64(day_sec.max(0.0));
            // Without a usable server clock, only allow a quick first submission.
            let open = remaining.map(|rem| now_inst + Duration::from_secs_f64(rem.max(0.0)))
                .unwrap_or(first_seen + Duration::from_secs_f64(day_sec.clamp(0.0, 0.5)))
                .min(local_end);
            next_day_open = Some(open);
            let rem = open.saturating_duration_since(now_inst).as_secs_f64();
            let hard_guard = (margin_sec * 0.5).clamp(0.05, 1.0);
            let hard_rem = (rem - hard_guard).max(0.0);
            let soft_rem = remaining.map_or(0.0, |_| (rem - margin_sec).min(hard_rem - 0.05).max(0.0));
            (
                now_inst + Duration::from_secs_f64(soft_rem),
                now_inst + Duration::from_secs_f64(hard_rem),
            )
        } else {
            let p_budget = if practice_budget_sec > 0.0 {
                practice_budget_sec
            } else {
                (day_sec * 0.20).clamp(0.2, 8.0)
            };
            let hard_sec = day_sec.max(30.0).max(p_budget + 5.0);
            (
                now_inst + Duration::from_secs_f64(p_budget),
                now_inst + Duration::from_secs_f64(hard_sec),
            )
        };

        let road_state = info.build_road_state(cfg.num_cells);
        let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &road_state));
        let state_known = info.agents.len() == na && info.agents.iter().enumerate().all(|(a, obs)| {
            let cell = obs.pos as usize;
            cell < grid.n && grid.is_pond[cell] == 0
                && (obs.kind.unwrap_or(kinds[a]) == 1 || (0..=cfg.fuel_limit).contains(&obs.fuel))
        });
        let traffic_known = (day == 0 || !cfg.is_road.contains(&1)
            || day_val.get("traffics").and_then(JsonVal::as_arr).is_some())
            && info.traffics.iter().all(|&(cell, status)| {
                cfg.is_road.get(cell as usize) == Some(&1) && (0..=2).contains(&status)
            });
        let roles_known = confirmed_roles.iter().enumerate().all(|(a, confirmed)| {
            *confirmed || info.agents.get(a).is_some_and(|obs| obs.kind.is_some())
        });
        let model_ready = roles_known && state_known && traffic_known;
        if mode == MatchMode::Live && !model_ready && !use_pending_snapshot {
            let reserve = poll_dur.clamp(Duration::from_millis(150), Duration::from_millis(500));
            let retry_until = hard_deadline.checked_sub(reserve).unwrap_or(now_inst);
            let next_poll = Instant::now().max(api.next_plan_request_at());
            if let Some(delay) = retry_until.checked_duration_since(next_poll).filter(|d| !d.is_zero()) {
                pending_snapshot = Some((day_val, retry_until));
                thread::sleep(poll_dur.min(delay));
                continue;
            }
        }
        pending_snapshot = None;

        if day != done_day + 1 {
            if let Some(engine) = live_engine.take() {
                engine.retire();
            }
            score_verified = false;
            expected_pos_fuel = None;
            has_prev_stays = false;
            prev_spot_tours = None;
        }
        let mut changed_roles = false;
        if model_ready || mode != MatchMode::Live {
            for (a, obs) in info.agents.iter().take(na).enumerate() {
                if let Some(kind) = obs.kind {
                    changed_roles |= kinds[a] != kind;
                    kinds[a] = kind;
                    confirmed_roles[a] = true;
                }
            }
        }
        if changed_roles {
            if let Some(engine) = live_engine.take() {
                engine.retire();
            }
            score_verified &= done_day < 0;
            if verbose {
                eprintln!("[live] day {}: using server roles {:?}", current_day_1idx, kinds);
            }
        }
        if model_ready && worker_roles.as_ref() != Some(&kinds) {
            if let (Some(cmd), Some(raw)) = (commander, &raw_cluster_config) {
                if worker_roles.is_some() {
                    match_epoch = NEXT_MATCH_EPOCH.fetch_add(1, AtomicOrd::Relaxed).max(1);
                }
                cmd.broadcast_match_init(match_epoch, raw, &kinds);
                worker_roles = Some(kinds.clone());
            }
        }

        // Compare only snapshots with a complete set of observed positions and fuel levels.
        let mut agent_cells = cfg.agent_starts.clone();
        let mut agent_fuels = vec![cfg.fuel_limit; na];
        if state_known {
            for (a, obs) in info.agents.iter().enumerate() {
                agent_cells[a] = obs.pos;
                agent_fuels[a] = obs.fuel;
            }
            if let Some(ref exp) = expected_pos_fuel {
                let actual: Vec<_> = info.agents.iter().map(|obs| (obs.pos, obs.fuel)).collect();
                if exp != &actual {
                    if verbose {
                        eprintln!(
                            "[live] SIM MISMATCH at start of day {}: expected {:?}, server {:?}",
                            day, exp, actual
                        );
                    }
                    let execution_mismatch = exp.iter().zip(&actual).zip(&kinds).any(
                        |((&(expected_pos, expected_fuel), &(pos, fuel)), &kind)| {
                            expected_pos != pos || (kind == 0 && expected_fuel != fuel)
                        },
                    );
                    if execution_mismatch {
                        if let Some(engine) = live_engine.take() {
                            engine.retire();
                        }
                    }
                    mismatches.push((day_usize, exp.clone(), actual));
                }
            }
        }

        let prev_stays_opt = if has_prev_stays {
            Some(&prev_road_stays[..cfg.num_cells])
        } else {
            None
        };
        let parsed_others = parse_others(&info.others, cfg.num_cells);
        if model_ready {
            crowd_hist.update(&cfg, day, &road_state, &parsed_others, prev_stays_opt);
        }

        let ds = cfg.day_steps[day_usize];
        let emergency_plan = make_emergency_wait_plan(na, ds);

        // Phase 1 (< 5ms): Blitz seed + strict validation
        let mut p1_plan = if model_ready {
            seed_day_fast(
                &cfg,
                &road_state,
                &cfg.spot_stock,
                &match_collected_chains,
                &kinds,
                &agent_cells,
                &agent_fuels,
                current_day_1idx,
                TacticalStyle::Blitz,
            ).plan
        } else {
            if verbose {
                eprintln!("[live] day {}: using WAIT with incomplete server state", current_day_1idx);
            }
            emergency_plan.clone()
        };
        let mut p1_trace = if model_ready {
            simulate_day_trace(
                &grid,
                ds,
                cfg.fuel_limit,
                cfg.num_spots,
                na,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                &kinds,
                &agent_cells,
                &agent_fuels,
                None,
                &p1_plan,
                true,
            )
        } else {
            crate::sim::SimTraceResult::default()
        };
        if model_ready && !p1_trace.valid {
            p1_plan = emergency_plan.clone();
            p1_trace = simulate_day_trace(
                &grid,
                ds,
                cfg.fuel_limit,
                cfg.num_spots,
                na,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                &kinds,
                &agent_cells,
                &agent_fuels,
                None,
                &p1_plan,
                true,
            );
        }

        let mut base_score = score_config_plan(
            &cfg,
            prev_stays_opt,
            &match_collected_chains,
            &kinds,
            current_day_1idx,
            &p1_trace,
        );

        let mut accepted_plan: Option<FlatPlan> = None;
        let mut last_ack = None;
        let mut accepted_upgrade = false;
        let mut uncertain_submission = false;
        let mut last_accepted_revision: Option<i64> = None;
        let mut submit_initial = |api: &mut dyn MatchServerApi| {
            let wire_p1 = encode_wire_plan(na, &p1_plan);
            let initial = submit_with_retry(api, day, &wire_p1, hard_deadline, verbose);
            if let Ok(ref val) = initial {
                submissions_per_day[day_usize] += 1;
                last_ack = Some(Instant::now());
                last_accepted_revision = extract_server_revision(val);
                accepted_plan = Some(p1_plan.clone());
            } else if matches!(initial, Err(ApiError::PlanRejected(_))) && Instant::now() < hard_deadline {
                let wire_fb = encode_wire_plan(na, &emergency_plan);
                let fallback = submit_with_retry(api, day, &wire_fb, hard_deadline, verbose);
                if let Ok(ref val) = fallback {
                    submissions_per_day[day_usize] += 1;
                    last_ack = Some(Instant::now());
                    last_accepted_revision = extract_server_revision(val);
                    accepted_plan = Some(emergency_plan.clone());
                    p1_plan = emergency_plan.clone();
                    p1_trace = simulate_day_trace(
                        &grid,
                        ds,
                        cfg.fuel_limit,
                        cfg.num_spots,
                        na,
                        &cfg.cell_spot,
                        &cfg.spot_chain,
                        &cfg.spot_stock,
                        &kinds,
                        &agent_cells,
                        &agent_fuels,
                        None,
                        &p1_plan,
                        true,
                    );
                    base_score = score_config_plan(
                        &cfg,
                        prev_stays_opt,
                        &match_collected_chains,
                        &kinds,
                        current_day_1idx,
                        &p1_trace,
                    );
                } else if let Err(ref err) = fallback {
                    if !err.is_definitely_unapplied() {
                        uncertain_submission = true;
                    }
                }
            } else if let Err(ref err) = initial {
                if !err.is_definitely_unapplied() {
                    uncertain_submission = true;
                }
            }
        };

        let engine_state = live_engine.as_ref()
            .filter(|_| model_ready && kinds.iter().filter(|&&kind| kind == 1).count() == 1)
            .map(|_| {
                let ends_at = info.ends_at.filter(|end| end.is_finite() && *end > 0.0).unwrap_or_else(|| {
                    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()) + day_sec
                });
                crate::arena::akashi::live_observation(&cfg, &info, &kinds, ends_at as u64, &road_state)
            });

        // Run the search while the live client waits for its first submission to be acknowledged.
        // The API stays on the caller thread and retains its existing request pacing.
        let optimize = |live_engine: &mut Option<crate::arena::akashi::Solver>| {
            let start = Instant::now();
            let rem_ms = soft_deadline.saturating_duration_since(start).as_secs_f64() * 1_000.0;
            if !model_ready || rem_ms < 40.0 {
                return (None, 0.0, None, false);
            }
            let mut engine_best: Option<(i64, DaySolveSummary)> = None;
            let mut engine_wire = None;
            let mut engine_usable = false;
            if let (Some(engine), Some(state)) = (live_engine.as_ref(), engine_state) {
                let cutoff = engine_cutoff(start, soft_deadline);
                let engine_ms = crate::arena::engine_budget_ms(cutoff.saturating_duration_since(Instant::now()));
                // C013 can overrun its limit: a late reply may take up to 40% of HEXUDON's slice.
                let reply_deadline = cutoff + soft_deadline.saturating_duration_since(cutoff).mul_f64(0.4);
                let asked_at = Instant::now();
                let reply = engine.plan_day_within(
                    day_usize, ds, state, &grid, &agent_cells, engine_ms,
                    engine_plan_accepted, reply_deadline,
                );
                if verbose {
                    eprintln!(
                        "[live-engine] day {} asked={engine_ms}ms took={:.0}ms ok={}",
                        current_day_1idx, asked_at.elapsed().as_secs_f64() * 1000.0, reply.is_ok(),
                    );
                }
                match reply {
                    Ok(plan) => {
                        let trace = simulate_day_trace(
                            &grid, ds, cfg.fuel_limit, cfg.num_spots, na, &cfg.cell_spot,
                            &cfg.spot_chain, &cfg.spot_stock, &kinds, &agent_cells,
                            &agent_fuels, None, &plan, true,
                        );
                        if trace.valid {
                            let score = score_config_plan(
                                &cfg, prev_stays_opt, &match_collected_chains, &kinds,
                                current_day_1idx, &trace,
                            );
                            let summary = DaySolveSummary {
                                plan,
                                new_match_chains: trace.daily_chain_mask.popcount_andnot(&match_collected_chains),
                                daily_chains: trace.daily_chains,
                                udons: trace.udons,
                                iterations: 0,
                                canonical_score: score,
                                next_day_switched: false,
                            };
                            engine_wire = Some(encode_wire_plan(na, &summary.plan));
                            engine_best = Some((score, summary));
                        } else if verbose {
                            eprintln!("[live-engine] day {}: plan failed strict replay", current_day_1idx);
                        }
                    }
                    Err(err) => {
                        if verbose {
                            eprintln!("[live-engine] day {}: {}", current_day_1idx, err);
                        }
                        // One late reply is forgiven: the engine drops it at the next exchange.
                        engine_usable = engine.usable_after(&err);
                    }
                }
                if engine_best.is_none() && !engine_usable {
                    // An error may leave a stale response queued. Do not reuse this process.
                    if let Some(engine) = live_engine.take() {
                        engine.retire();
                    }
                }
            }
            let rem_ms = soft_deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1_000.0;
            if rem_ms < 40.0 {
                let engine_pick = engine_best.is_some();
                return (engine_best, start.elapsed().as_secs_f64() * 1_000.0, engine_wire, engine_pick);
            }
            let day_seed = 2026u64.wrapping_add((day as u64).wrapping_mul(97));
            let mut summary = solve_day_matheuristic(
                &cfg,
                &road_state,
                prev_stays_opt,
                &cfg.spot_stock,
                &match_collected_chains,
                &kinds,
                &agent_cells,
                &agent_fuels,
                current_day_1idx,
                rem_ms,
                day_seed,
                threads,
                MatheuristicOptions {
                    crowd_hist: Some(&crowd_hist),
                    parsed_others: &parsed_others,
                    commander,
                    match_epoch,
                    enable_gpu_mc: true,
                    enable_early_stop: matches!(mode, MatchMode::Live | MatchMode::Competitive),
                    coverage_columns: false,
                    previous_spot_tours: prev_spot_tours.as_deref(),
                    extra_candidate: engine_best.as_ref().map(|(_, best)| &best.plan),
                    deadline: Some(soft_deadline),
                    ..MatheuristicOptions::default()
                },
            );
            let tr2 = simulate_day_trace(
                &grid,
                ds,
                cfg.fuel_limit,
                cfg.num_spots,
                na,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                &kinds,
                &agent_cells,
                &agent_fuels,
                None,
                &summary.plan,
                true,
            );
            let validated = if tr2.valid {
                let p2_score = score_config_plan(
                    &cfg,
                    prev_stays_opt,
                    &match_collected_chains,
                    &kinds,
                    current_day_1idx,
                    &tr2,
                );
                if cfg.players < 6 {
                    debug_assert_eq!(p2_score, summary.canonical_score);
                }
                summary.new_match_chains = tr2.daily_chain_mask.popcount_andnot(&match_collected_chains);
                summary.daily_chains = tr2.daily_chains;
                summary.udons = tr2.udons;
                Some((p2_score, summary))
            } else {
                None
            };
            if let Some(best) = engine_best {
                let brands = |s: &DaySolveSummary| (s.new_match_chains, s.daily_chains);
                let hex_brands = validated.as_ref().map(|(_, s)| brands(s));
                if verbose {
                    eprintln!("[engine-guard] day {} engine={:?} hex={:?}", current_day_1idx, brands(&best.1), hex_brands);
                }
                if hex_brands.is_none_or(|hex| hex <= brands(&best.1)) {
                    return (Some(best), start.elapsed().as_secs_f64() * 1_000.0, engine_wire, true);
                }
            }
            (validated, start.elapsed().as_secs_f64() * 1_000.0, engine_wire, false)
        };
        let (scored_upgrade, optimize_ms, engine_wire, engine_pick) = if mode == MatchMode::Live {
            thread::scope(|scope| {
                let search = scope.spawn(|| optimize(&mut live_engine));
                submit_initial(api);
                search.join().expect("day solver worker panicked")
            })
        } else {
            optimize(&mut live_engine)
        };
        let mut self_paced_fallback = None;
        let p2_better = scored_upgrade.and_then(|(score, summary)| {
            let keeps_rollout_pick = summary.next_day_switched
                && lookahead_pick_admissible(
                    current_day_1idx,
                    cfg.day_steps.len() as i32,
                    (
                        p1_trace.daily_chain_mask.popcount_andnot(&match_collected_chains),
                        p1_trace.daily_chains,
                    ),
                    (summary.new_match_chains, summary.daily_chains),
                );
            let engine_usable = engine_pick
                && (summary.daily_chains > 0
                    || summary.udons > 0
                    || (p1_trace.daily_chains == 0 && p1_trace.udons == 0));
            let guard_brand_order = (engine_wire.is_some() && p1_trace.valid
                && (mode != MatchMode::Live || accepted_plan.is_some())).then(|| {
                    (summary.new_match_chains, summary.daily_chains).cmp(
                        &(p1_trace.daily_chain_mask.popcount_andnot(&match_collected_chains), p1_trace.daily_chains),
                    )
                });
            if guard_brand_order == Some(Ordering::Less) {
                if mode != MatchMode::Live {
                    // Submit the stronger P1 first, but keep a validated backup if it is rejected.
                    self_paced_fallback = Some(summary.plan);
                }
                return None;
            }
            (!uncertain_submission
                && (score > base_score || keeps_rollout_pick || engine_usable
                    || guard_brand_order == Some(Ordering::Greater)
                    || (mode == MatchMode::Live && accepted_plan.is_none())))
                .then_some(summary.plan)
        });

        if mode == MatchMode::Live {
            if let Some(better_plan) = p2_better {
                if !uncertain_submission && Instant::now() < hard_deadline {
                    let wire_p2 = encode_wire_plan(na, &better_plan);
                    match submit_with_retry(api, day, &wire_p2, hard_deadline, verbose) {
                        Ok(val) => {
                            submissions_per_day[day_usize] += 1;
                            last_ack = Some(Instant::now());
                            last_accepted_revision = extract_server_revision(&val);
                            accepted_upgrade = true;
                            accepted_plan = Some(better_plan);
                            uncertain_submission = false;
                        }
                        Err(ref err) if err.is_definitely_unapplied() => {}
                        Err(_) => uncertain_submission = true,
                    }
                }
            }
        } else {
            let mut candidates = Vec::with_capacity(3);
            if let Some(better_plan) = p2_better {
                candidates.push((better_plan, true));
            }
            candidates.push((p1_plan, false));
            if let Some(backup) = self_paced_fallback {
                candidates.push((backup, true));
            }
            candidates.push((emergency_plan.clone(), false));
            for (cand, is_upgrade) in candidates {
                if Instant::now() >= hard_deadline {
                    break;
                }
                let wire_cand = encode_wire_plan(na, &cand);
                match submit_with_retry(api, day, &wire_cand, hard_deadline, verbose) {
                    Ok(val) => {
                        submissions_per_day[day_usize] += 1;
                        last_ack = Some(Instant::now());
                        last_accepted_revision = extract_server_revision(&val);
                        accepted_upgrade = is_upgrade;
                        accepted_plan = Some(cand);
                        break;
                    }
                    Err(ApiError::PlanRejected(_)) => {}
                    Err(ref err) if err.is_definitely_unapplied() => break,
                    Err(_) => {
                        uncertain_submission = true;
                        break;
                    }
                }
            }
        }

        engine_plan_accepted = !uncertain_submission && engine_wire.as_ref()
            .zip(accepted_plan.as_ref())
            .is_some_and(|(engine, accepted)| *engine == encode_wire_plan(na, accepted));
        if engine_wire.is_none() || uncertain_submission || last_ack.is_none() {
            if let Some(engine) = live_engine.take() {
                engine.retire();
            }
        }

        if mode != MatchMode::Live && accepted_plan.is_none() {
            return Err(ApiError::Transport(format!(
                "day {}: no self-paced submission was confirmed; the server may still be on this day",
                current_day_1idx
            )));
        }

        day_timings.push(LiveDayTiming {
            day: current_day_1idx as usize,
            optimize_ms,
            ack_cutoff_slack_ms: last_ack.map(|ack| {
                if ack <= hard_deadline {
                    hard_deadline.duration_since(ack).as_secs_f64() * 1_000.0
                } else {
                    -ack.duration_since(hard_deadline).as_secs_f64() * 1_000.0
                }
            }),
            kept_initial_plan: !accepted_upgrade,
            uncertain_submission,
            last_accepted_revision,
        });

        score_verified &= last_ack.is_some();
        if uncertain_submission || !model_ready || last_ack.is_none() {
            // Position and fuel alone cannot recover the score from this day.
            score_verified = false;
            expected_pos_fuel = None;
            has_prev_stays = false;
            prev_spot_tours = None;
            done_day = day;
            days_completed += 1;
            if verbose {
                eprintln!("[live] day {}: skipping unverified score and traffic history", current_day_1idx);
            }
            continue;
        }

        let executed = accepted_plan.unwrap_or(emergency_plan);
        let mut exec_trace = simulate_day_trace(
            &grid,
            ds,
            cfg.fuel_limit,
            cfg.num_spots,
            na,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            &kinds,
            &agent_cells,
            &agent_fuels,
            None,
            &executed,
            true,
        );
        if !exec_trace.valid {
            score_verified = false;
            exec_trace = simulate_day_trace(
                &grid,
                ds,
                cfg.fuel_limit,
                cfg.num_spots,
                na,
                &cfg.cell_spot,
                &cfg.spot_chain,
                &cfg.spot_stock,
                &kinds,
                &agent_cells,
                &agent_fuels,
                None,
                &executed,
                false,
            );
        }

        prev_road_stays.fill(0);
        for c in 0..cfg.num_cells.min(exec_trace.stays.len()) {
            if cfg.is_road[c] != 0 {
                prev_road_stays[c] = exec_trace.stays[c];
            }
        }
        has_prev_stays = true;
        prev_spot_tours = if cfg.players == 1
            && exec_trace.valid
            && exec_trace.daily_chains >= cfg.num_chains as i32 - 2
        {
            let mut tours = vec![Vec::new(); na];
            let mut seen = [BitMask256::default(); crate::grid::MAX_AGENTS];
            for cells in exec_trace.trace_cells.iter().skip(1) {
                for a in 0..na {
                    let spot = cfg.cell_spot[cells[a] as usize];
                    if exec_trace.agent_collected_spots[a].get(spot) && !seen[a].get(spot) {
                        seen[a].set(spot);
                        tours[a].push(spot);
                    }
                }
            }
            Some(tours)
        } else {
            None
        };
        match_collected_chains.bitor_assign(&exec_trace.daily_chain_mask);
        daily_chains_sum += exec_trace.daily_chains;
        total_udons += exec_trace.udons;
        expected_pos_fuel = Some(
            (0..na)
                .map(|a| (exec_trace.end_cells[a], exec_trace.end_fuels[a]))
                .collect(),
        );
        done_day = day;
        days_completed += 1;

        if verbose {
            eprintln!(
                "[live] day {}/{} done: submissions={} chains={} udons={}",
                day + 1,
                n_days,
                submissions_per_day[day_usize],
                exec_trace.daily_chains,
                exec_trace.udons
            );
        }
    }

    let _ = api.get_result();

    Ok(LiveMatchReport {
        days_completed,
        submissions_per_day,
        score_verified: score_verified && mismatches.is_empty(),
        mismatches,
        unique_chains: match_collected_chains.popcount(),
        daily_chains_sum,
        total_udons,
        day_timings,
        role_alloc_ms,
        role_select_ms,
        role_accepted,
        roles: kinds,
    })
}

#[cfg(test)]
mod tests;
