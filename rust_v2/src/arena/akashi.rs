#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{encode_wire_plan, parse_day_info, parse_match_config, parse_others};

    #[test]
    fn akashi_protocol_round_trip() {
        let original = parse_json(
            r#"{
                "startsAt": 0, "daySeconds": [60, 90], "daySteps": [4, 6],
                "map": {"width": 3, "height": 2, "cells": [[0, 1, 3], [0, 1, 2]]},
                "spots": [{"brand": 9, "pos": 3, "stocks": 2}], "agents": [0, 4],
                "fuelLimits": 10, "players": 3, "busyThreshold": 1, "jammedThreshold": 3
            }"#,
        )
        .unwrap();
        let cfg = parse_match_config(&original).unwrap();
        let round_trip = |value: &JsonVal| parse_json(&to_json_string(value)).unwrap();
        let select = round_trip(&select_request(&cfg, 250));
        for (key, val) in original.as_obj().unwrap() {
            assert_eq!(select.get("problem").unwrap().get(key), Some(val), "{key}");
        }
        assert_eq!(
            select.get("phase").and_then(JsonVal::as_str),
            Some("select")
        );
        assert_eq!(select.get("protocolVersion"), Some(&JsonVal::Num(1.0)));
        assert_eq!(select.get("requestId"), Some(&JsonVal::Num(0.0)));
        let roles = decode_roles(
            &response_answer(r#"{"requestId":0,"answer":[0,1]}"#, 0).unwrap(),
            cfg.num_agents,
        )
        .unwrap();
        assert_eq!(roles, [0, 1]);

        let mut our_team = TeamRuntimeState::new(&cfg);
        our_team.agent_cells = vec![1, 4];
        our_team.agent_fuels = vec![7, 10];
        our_team.match_chains.set(0);
        let other_team = TeamRuntimeState::new(&cfg);
        let roads = [0, 2, 0, 0, 0, 0];
        let state = observation(
            &cfg,
            1,
            123,
            &roads,
            [
                (&other_team, &[1, 0][..]),
                (&our_team, &roles),
                (&other_team, &roles),
            ],
        );
        let request = round_trip(&plan_request(1, cfg.day_steps[1], 250, state, true));
        assert_eq!(request.get("phase").and_then(JsonVal::as_str), Some("plan"));
        assert_eq!(request.get("requestId"), Some(&JsonVal::Num(2.0)));
        assert_eq!(request.get("steps"), Some(&JsonVal::Num(6.0)));
        assert_eq!(request.get("timeLimitMs"), Some(&JsonVal::Num(250.0)));
        assert_eq!(request.get("previousAccepted"), Some(&JsonVal::Bool(true)));
        let state = request.get("state").unwrap();
        assert_eq!(state.as_obj().unwrap().len(), 5);
        let day = parse_day_info(state).unwrap();
        assert_eq!((day.day, day.ends_at), (1, Some(123.0)));
        // Live play rebuilds the same observation from the parsed server snapshot.
        let mut sparse = day.clone();
        sparse.traffics.retain(|&(_, status)| status != 0);
        assert_eq!(&live_observation(&cfg, &sparse, &roles, 123, &roads), state);
        let mut unknown = parse_day_info(state).unwrap();
        unknown.agents[1].kind = None;
        unknown.agents[1].fuel = -1;
        let live = live_observation(&cfg, &unknown, &roles, 123, &roads);
        let tanker = &live.get("agents").and_then(JsonVal::as_arr).unwrap()[1];
        assert_eq!(tanker.get("kind"), Some(&JsonVal::Num(1.0)));
        assert_eq!(tanker.get("fuel"), Some(&JsonVal::Num(0.0)));
        assert_eq!(
            (day.agents[0].pos, day.agents[0].fuel, day.agents[0].kind),
            (1, 7, Some(0))
        );
        assert_eq!(
            (day.agents[1].pos, day.agents[1].fuel, day.agents[1].kind),
            (4, 10, Some(1))
        );
        assert_eq!(day.traffics, [(1, 2), (4, 0)]);
        let others = parse_others(&day.others, cfg.num_cells);
        assert_eq!(
            others.iter().map(|team| team.team_id).collect::<Vec<_>>(),
            [0, 2]
        );
        assert_eq!(others[0].agents[0].kind, Some(1));
        assert_eq!(others[1].agents[0].kind, Some(0));

        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &roads);
        let reply = r#"{"requestId":2,"answer":[[5,-2],[-6]]}"#;
        assert_eq!(stale_request_id(reply, 3), Some(2));
        assert_eq!(stale_request_id(reply, 2), None);
        let answer = response_answer(reply, 2).unwrap();
        let plan = decode_plan(&answer, &grid, &our_team.agent_cells, cfg.day_steps[1]).unwrap();
        assert_eq!(encode_wire_plan(2, &plan), [vec![5, -2], vec![-6]]);
        assert!(response_answer(reply, 1).is_err());
        for invalid in [
            "[[2,-2],[-6]]",
            "[[5.5,-2],[-6]]",
            "[[-2147483648],[-6]]",
            "[[-6]]",
        ] {
            let answer = parse_json(invalid).unwrap();
            assert!(
                decode_plan(&answer, &grid, &our_team.agent_cells, 6).is_err(),
                "{invalid}"
            );
        }
    }
}
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

use super::TeamRuntimeState;
use crate::grid::GridInfo;
use crate::json::{parse_json, to_json_string, JsonVal};
use crate::sim::FlatPlan;
use crate::wire::{decode_wire_plan, DayInfo, MatchConfig};

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("HEXUDON_ARENA_AKASHI").as_deref() == Some(OsStr::new("1"))
            || multi_thread()
    })
}

/// Akashi's C013 contest solver in single-machine parallel mode (16 threads).
fn multi_thread() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("HEXUDON_ARENA_AKASHI_MT").as_deref() == Some(OsStr::new("1"))
    })
}

pub(crate) struct Solver {
    child: Child,
    requests: mpsc::Sender<String>,
    replies: mpsc::Receiver<io::Result<String>>,
    budget_ms: u64,
    /// Replies that missed their deadline. The first one is forgiven; see `usable_after`.
    late_replies: AtomicU32,
}

impl Solver {
    pub(super) fn start(cfg: &MatchConfig, budget_ms: u64) -> Result<(Self, Vec<i32>), String> {
        // Diagnostic (not HEXUDON_* because hexudon-check strips those): give C013 its own per-day budget, e.g. to model HEXUDON on two machines.
        let budget_ms = std::env::var("PROCON_AKASHI_BUDGET_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(budget_ms);
        let solver = Self::spawn_with_peers(None, multi_thread().then_some(16), budget_ms, None)?;
        // PROCON_AKASHI_SELECT_MS caps the role search like the live role window.
        let select_ms = std::env::var("PROCON_AKASHI_SELECT_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(budget_ms);
        let deadline = Instant::now() + Duration::from_millis(select_ms.saturating_add(5_000));
        let roles = solver.select(cfg, select_ms, deadline)?;
        Ok((solver, roles))
    }

    /// Launch the engine without starting a match. `threads` selects C013's parallel mode;
    /// `budget_ms` is the per-day limit `plan_day` sends.
    pub(crate) fn spawn(exe: Option<PathBuf>, threads: Option<usize>, budget_ms: u64) -> Result<Self, String> {
        Self::spawn_with_peers(exe, threads, budget_ms, None)
    }

    /// `spawn`, but with `peers` (IP:PORT/THREADS/OFFSET[,...]) C013 runs as the coordinator of
    /// Akashi's cluster mode, so a second contest machine running `--mode worker --listen IP:PORT
    /// --worker-offset OFFSET` adds its threads. Both sides read PROCON37_DISTRIBUTED_TOKEN_FILE.
    pub(crate) fn spawn_with_peers(
        exe: Option<PathBuf>,
        threads: Option<usize>,
        budget_ms: u64,
        peers: Option<&str>,
    ) -> Result<Self, String> {
        let exe = match exe.or_else(|| std::env::var_os("HEXUDON_ARENA_AKASHI_EXE").map(PathBuf::from)) {
            Some(path) => path,
            None => std::env::current_exe()
                .map_err(|e| format!("resolve arena executable: {e}"))?
                .with_file_name(if threads.is_some() { "akashi-c013.exe" } else { "akashi-solver.exe" }),
        };
        let mut cmd = Command::new(&exe);
        if let Some(threads) = threads {
            // C013's pool accepts 2..=80 threads.
            let threads = threads.clamp(2, 80).to_string();
            match peers.map(str::trim).filter(|p| !p.is_empty()) {
                Some(peers) => {
                    cmd.args(["--mode", "coordinator", "--threads", &threads, "--seed", "0", "--peers", peers]);                }
                None => {
                    cmd.args(["--mode", "parallel", "--threads", &threads, "--seed", "0"]);
                }
            }
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn {}: {e}", exe.display()))?;
        let mut stdin = child.stdin.take().expect("piped solver stdin");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped solver stdout"));
        let (requests, outgoing) = mpsc::channel::<String>();
        let (incoming, replies) = mpsc::channel();
        let solver = Self {
            child,
            requests,
            replies,
            budget_ms,
            late_replies: AtomicU32::new(0),
        };

        // Keep both pipe operations off the arena thread so the timeout also covers a blocked write.
        std::thread::Builder::new()
            .name("akashi-io".into())
            .spawn(move || {
                for request in outgoing {
                    let reply = (|| {
                        writeln!(stdin, "{request}")?;
                        stdin.flush()?;
                        let mut line = String::new();
                        if stdout.read_line(&mut line)? == 0 {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "solver closed stdout",
                            ));
                        }
                        Ok(line)
                    })();
                    let failed = reply.is_err();
                    if incoming.send(reply).is_err() || failed {
                        break;
                    }
                }
            })
            .map_err(|e| format!("start solver pipe thread: {e}"))?;
        Ok(solver)
    }

    /// The select phase: the engine creates its worker pool and returns its vehicle kinds.
    pub(crate) fn select(&self, cfg: &MatchConfig, budget_ms: u64, deadline: Instant) -> Result<Vec<i32>, String> {
        let answer = self.exchange(0, select_request(cfg, budget_ms), deadline)?;
        let roles = decode_roles(&answer, cfg.num_agents)?;
        time_left(deadline)?;
        Ok(roles)
    }

    /// Stop computation before a fallback starts and reap the process off the deadline path.
    pub(crate) fn retire(mut self) {
        let _ = self.child.kill();
        let _ = std::thread::Builder::new().name("akashi-reap".into()).spawn(move || drop(self));
    }

    /// Plan one day with the per-day budget; `previous_accepted` as in `plan_day_within`.
    pub(super) fn plan_day(
        &self,
        day: usize,
        steps: i32,
        state: JsonVal,
        grid: &GridInfo,
        cells: &[i32],
        previous_accepted: bool,
    ) -> Result<FlatPlan, String> {
        let deadline = Instant::now() + Duration::from_millis(self.budget_ms.saturating_add(5_000));
        self.plan_day_within(day, steps, state, grid, cells, self.budget_ms, previous_accepted, deadline)
    }

    /// Plan one day with an explicit budget. `previous_accepted` tells the engine whether its
    /// last plan was executed; it rebuilds its collected brands by replaying that plan.
    /// After an error the pipe may hold a stale reply, so callers must drop the solver.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_day_within(
        &self,
        day: usize,
        steps: i32,
        state: JsonVal,
        grid: &GridInfo,
        cells: &[i32],
        budget_ms: u64,
        previous_accepted: bool,
        deadline: Instant,
    ) -> Result<FlatPlan, String> {
        let request = plan_request(day, steps, budget_ms, state, previous_accepted);
        let answer = self.exchange(day + 1, request, deadline)?;
        let plan = decode_plan(&answer, grid, cells, steps)?;
        time_left(deadline)?;
        Ok(plan)
    }

    fn exchange(&self, request_id: usize, request: JsonVal, deadline: Instant) -> Result<JsonVal, String> {
        let payload = to_json_string(&request);
        time_left(deadline)?;
        self.requests
            .send(payload)
            .map_err(|_| "solver pipe thread stopped".to_string())?;
        loop {
            let reply = self
                .replies
                .recv_timeout(time_left(deadline)?)
                .map_err(|e| match e {
                    mpsc::RecvTimeoutError::Timeout => {
                        self.late_replies.fetch_add(1, Ordering::Relaxed);
                        LATE_REPLY.to_string()
                    }
                    mpsc::RecvTimeoutError::Disconnected => "solver pipe thread stopped".to_string(),
                })?
                .map_err(|e| format!("solver pipe I/O: {e}"))?;
            // A forgiven late reply arrives during a later exchange: drop it.
            if let Some(old) = stale_request_id(&reply, request_id) {
                eprintln!("[akashi] dropped late reply to request {old}");
                continue;
            }
            return response_answer(&reply, request_id);
        }
    }

    /// Whether the engine may plan again after `err`. One late reply is tolerated, since C013
    /// sometimes overruns its limit; the stale reply is dropped by the next exchange. Any other
    /// error, or a second late reply, retires the engine.
    pub(crate) fn usable_after(&self, err: &str) -> bool {
        err == LATE_REPLY && self.late_replies.load(Ordering::Relaxed) <= 1
    }
}

fn time_left(deadline: Instant) -> Result<Duration, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(LATE_REPLY.into())
    } else {
        Ok(left)
    }
}

impl Drop for Solver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn object<const N: usize>(fields: [(&str, JsonVal); N]) -> JsonVal {
    JsonVal::Obj(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}

fn numbers(values: impl IntoIterator<Item = i32>) -> JsonVal {
    JsonVal::Arr(values.into_iter().map(|n| JsonVal::Num(n as f64)).collect())
}

pub(super) fn map_config_json(cfg: &MatchConfig) -> JsonVal {
    // The internal terrain order is plain, rough, pond, road.
    let cells = cfg
        .terrain
        .chunks_exact(cfg.width as usize)
        .map(|row| numbers(row.iter().map(|&terrain| [0, 2, 3, 1][terrain as usize])));
    let remap_brands = cfg.spots.iter().any(|s| !(0..64).contains(&s.brand));
    let max_stocks = cfg.num_agents.max(1) as i32;
    let spots = cfg.spots.iter().map(|spot| {
        object([
            (
                "brand",
                JsonVal::Num(if remap_brands { spot.dense_chain } else { spot.brand } as f64),
            ),
            ("pos", JsonVal::Num(spot.pos as f64)),
            ("stocks", JsonVal::Num(spot.stocks.clamp(1, max_stocks) as f64)),
        ])
    });
    let starts_at = if cfg.starts_at.is_finite() {
        cfg.starts_at.max(0.0).trunc()
    } else {
        0.0
    };
    let busy = if cfg.busy.is_finite() {
        cfg.busy.max(1.0).round()
    } else {
        1.0
    };
    let jammed = if cfg.jammed.is_finite() {
        cfg.jammed.round().max(busy + 1.0)
    } else {
        busy + 1.0
    };
    object([
        ("startsAt", JsonVal::Num(starts_at)),
        (
            "daySeconds",
            JsonVal::Arr(
                cfg.day_seconds
                    .iter()
                    .map(|&s| JsonVal::Num(if s.is_finite() { s.max(1.0).ceil() } else { 30.0 }))
                    .collect(),
            ),
        ),
        ("daySteps", numbers(cfg.day_steps.iter().copied())),
        (
            "map",
            object([
                ("width", JsonVal::Num(cfg.width as f64)),
                ("height", JsonVal::Num(cfg.height as f64)),
                ("cells", JsonVal::Arr(cells.collect())),
            ]),
        ),
        ("spots", JsonVal::Arr(spots.collect())),
        ("agents", numbers(cfg.agent_starts.iter().copied())),
        ("fuelLimits", JsonVal::Num(cfg.fuel_limit as f64)),
        ("players", JsonVal::Num(cfg.players as f64)),
        ("busyThreshold", JsonVal::Num(busy)),
        ("jammedThreshold", JsonVal::Num(jammed)),
    ])
}

fn select_request(cfg: &MatchConfig, budget_ms: u64) -> JsonVal {
    object([
        ("protocolVersion", JsonVal::Num(1.0)),
        ("requestId", JsonVal::Num(0.0)),
        ("phase", JsonVal::Str("select".into())),
        ("timeLimitMs", JsonVal::Num(budget_ms as f64)),
        ("problem", map_config_json(cfg)),
    ])
}

pub(super) fn observation<'a>(
    cfg: &MatchConfig,
    day: usize,
    ends_at: u64,
    roads: &[i32],
    teams: impl IntoIterator<Item = (&'a TeamRuntimeState, &'a [i32])>,
) -> JsonVal {
    let mut own_agents = JsonVal::Null;
    let mut others = Vec::new();
    for (id, (team, roles)) in teams.into_iter().enumerate() {
        let agents = JsonVal::Arr(
            team.agent_cells
                .iter()
                .zip(&team.agent_fuels)
                .zip(roles)
                .map(|((&cell, &fuel), &role)| {
                    object([
                        ("kind", JsonVal::Num(role as f64)),
                        ("pos", JsonVal::Num(cell as f64)),
                        ("fuel", JsonVal::Num(fuel as f64)),
                    ])
                })
                .collect(),
        );
        if id == 1 {
            own_agents = agents;
        } else {
            others.push(object([
                ("id", JsonVal::Num(id as f64)),
                ("agents", agents),
            ]));
        }
    }
    let traffics = road_observations(cfg, roads);
    // The tester's Observation has no stocks or brands. Stocks reset from Problem each day,
    // and the solver reconstructs its collected brands from its previous accepted plans.
    object([
        ("endsAt", JsonVal::Num(ends_at as f64)),
        ("day", JsonVal::Num(day as f64)),
        ("agents", own_agents),
        ("others", JsonVal::Arr(others)),
        ("traffics", JsonVal::Arr(traffics.collect())),
    ])
}

fn road_observations<'a>(cfg: &'a MatchConfig, roads: &'a [i32]) -> impl Iterator<Item = JsonVal> + 'a {
    roads.iter().enumerate().filter_map(|(pos, &status)| {
        (cfg.is_road[pos] != 0).then(|| {
            object([
                ("pos", JsonVal::Num(pos as f64)),
                ("status", JsonVal::Num(status as f64)),
            ])
        })
    })
}

/// The engine's observation for a live day: the server snapshot with the agents' kinds filled
/// in from `kinds` where the server omits them.
pub(crate) fn live_observation(
    cfg: &MatchConfig,
    info: &DayInfo,
    kinds: &[i32],
    ends_at: u64,
    roads: &[i32],
) -> JsonVal {
    let agents = info.agents.iter().zip(kinds).map(|(agent, &kind)| {
        object([
            ("kind", JsonVal::Num(agent.kind.unwrap_or(kind) as f64)),
            ("pos", JsonVal::Num(agent.pos as f64)),
            // C013 reads fuel as unsigned; the tanker's value is unused.
            ("fuel", JsonVal::Num(agent.fuel.max(0) as f64)),
        ])
    });
    let traffics = road_observations(cfg, roads);
    object([
        ("endsAt", JsonVal::Num(ends_at as f64)),
        ("day", JsonVal::Num(info.day as f64)),
        ("agents", JsonVal::Arr(agents.collect())),
        ("others", JsonVal::Arr(info.others.clone())),
        ("traffics", JsonVal::Arr(traffics.collect())),
    ])
}

fn plan_request(day: usize, steps: i32, budget_ms: u64, state: JsonVal, previous_accepted: bool) -> JsonVal {
    object([
        ("protocolVersion", JsonVal::Num(1.0)),
        ("requestId", JsonVal::Num((day + 1) as f64)),
        ("phase", JsonVal::Str("plan".into())),
        ("timeLimitMs", JsonVal::Num(budget_ms as f64)),
        ("state", state),
        ("steps", JsonVal::Num(steps as f64)),
        ("previousAccepted", JsonVal::Bool(previous_accepted)),
    ])
}

const LATE_REPLY: &str = "solver reply deadline elapsed";

/// The id of a reply to an earlier request than `request_id`, if `line` is one.
fn stale_request_id(line: &str, request_id: usize) -> Option<usize> {
    let id = parse_json(line).ok()?.get("requestId")?.as_f64()?;
    (id >= 0.0 && id < request_id as f64).then_some(id as usize)
}

fn response_answer(line: &str, request_id: usize) -> Result<JsonVal, String> {
    let reply = parse_json(line).map_err(|e| format!("invalid response JSON: {e}"))?;
    if reply.get("requestId").and_then(JsonVal::as_f64) != Some(request_id as f64) {
        return Err(format!("expected response requestId {request_id}"));
    }
    reply
        .get("answer")
        .cloned()
        .ok_or_else(|| "response missing answer".to_string())
}

fn decode_roles(answer: &JsonVal, num_agents: usize) -> Result<Vec<i32>, String> {
    let roles = answer
        .as_arr()
        .filter(|roles| roles.len() == num_agents)
        .ok_or_else(|| format!("expected {num_agents} selected kinds"))?;
    roles
        .iter()
        .map(|role| match role.as_f64() {
            Some(0.0) => Ok(0),
            Some(1.0) => Ok(1),
            _ => Err("selected kind must be 0 or 1".into()),
        })
        .collect()
}

fn decode_plan(
    answer: &JsonVal,
    grid: &GridInfo,
    cells: &[i32],
    steps: i32,
) -> Result<FlatPlan, String> {
    let steps = steps.max(0);
    let agents = answer
        .as_arr()
        .filter(|agents| agents.len() == cells.len())
        .ok_or_else(|| format!("expected a move array for each of {} agents", cells.len()))?;
    let moves = agents
        .iter()
        .enumerate()
        .map(|(agent, actions)| {
            let actions = actions
                .as_arr()
                .filter(|actions| actions.len() <= steps as usize)
                .ok_or_else(|| format!("agent {agent}: expected at most {steps} moves"))?;
            actions
                .iter()
                .map(|action| {
                    action
                        .as_f64()
                        .filter(|n| n.fract() == 0.0 && (-f64::from(steps)..=5.0).contains(n))
                        .map(|n| n as i32)
                        .ok_or_else(|| format!("agent {agent}: invalid direction or wait"))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()?;
    decode_wire_plan(grid, cells, &moves)
}
