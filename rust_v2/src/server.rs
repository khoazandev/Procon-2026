//! Local HEXUDON match server (std only, zero crates).
//!
//! Speaks both client dialects so `hexudon play` / `games` / `practice-all` run fully offline:
//! - VN: `/manager/api/team/signin`, `/manager/api/{match,question}`, `/api/game/{config,board,
//!   agent-types,day,actions,practice/actions,competitive/actions,result,practice/reset}`
//! - JP: `GET /setting`, `POST /agent`, `GET /`, `POST /`
//!
//! One shared match: `teams` human slots (claimed by the first distinct tokens) + `bots`
//! in-process rivals (Blitz/Balanced/Eco seeder). Days are resolved with the same strict
//! `simulate_day_trace` + 2-day `TrafficTracker` the engine uses, so client-side predictions
//! must match exactly (mismatches=0).
//! - `self_paced`: a day resolves as soon as every human slot has submitted (VN practice style).
//!   Not for the JP client: its 2-phase POST has no day field.
//! - otherwise: a day resolves at `endsAt` (daySeconds, or `day_seconds` override); the last valid
//!   submission wins, missing humans WAIT the whole day.
//!
//! ponytail: one thread per connection + one global Mutex; fine for <=100 teams on loopback/LAN.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::arena::TeamRuntimeState;
use crate::grid::GridInfo;
use crate::json::{parse_json, to_json_string, JsonVal};
use crate::roles::allocate_fleet_roles;
use crate::seeder::{seed_day_fast, TacticalStyle};
use crate::sim::{simulate_day_trace, FlatPlan, SimTraceResult, TrafficTracker};
use crate::wire::{decode_wire_plan, make_emergency_wait_plan, parse_match_config, MatchConfig};

#[derive(Clone, Debug)]
pub struct ServeOptions {
    pub map_name: String,
    pub cfg_json: JsonVal,
    pub teams: usize,
    pub bots: usize,
    pub self_paced: bool,
    pub day_seconds: Option<f64>,
    pub verbose: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayRoadStat {
    pub day: i32,
    pub busy: usize,
    pub jams: usize,
    pub road_stays: i64,
}

struct Team {
    id: i64,
    name: String,
    token: Option<String>,
    bot: bool,
    kinds: Vec<i32>,
    kinds_selected: bool,
    st: TeamRuntimeState,
    pending: Option<FlatPlan>,
    days_submitted: i32,
    submissions: i32,
}

pub struct LocalMatch {
    opts: ServeOptions,
    cfg: MatchConfig,
    served_cfg: String,
    teams: Vec<Team>,
    bot_roles: Vec<i32>,
    tracker: TrafficTracker,
    day: usize,
    day_started: Option<f64>,
    created_at: f64,
    kind_wait_sec: f64,
    day_stats: Vec<DayRoadStat>,
    revision: i32,
}

fn now_unix() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn obj(pairs: Vec<(&str, JsonVal)>) -> JsonVal {
    JsonVal::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn num(v: impl Into<f64>) -> JsonVal {
    JsonVal::Num(v.into())
}

fn detail(msg: impl Into<String>) -> String {
    to_json_string(&obj(vec![("detail", JsonVal::Str(msg.into()))]))
}

fn parse_actions(v: Option<&JsonVal>) -> Result<Vec<Vec<i32>>, String> {
    let rows = v.and_then(|x| x.as_arr()).ok_or("actions must be an array of arrays")?;
    rows.iter()
        .map(|r| {
            r.as_arr()
                .ok_or("each agent's actions must be an array")?
                .iter()
                .map(|x| x.as_i32().ok_or("actions must be integers"))
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(str::to_string)
}

impl LocalMatch {
    pub fn new(opts: ServeOptions) -> Result<Self, String> {
        let players = (opts.teams.max(1) + opts.bots) as i32;
        // Last key wins in JsonVal::get, so appending overrides the captured values.
        let mut served = opts.cfg_json.clone();
        if let JsonVal::Obj(pairs) = &mut served {
            let prob_slot = pairs
                .iter_mut()
                .rev()
                .find(|(k, _)| k == "problem")
                .and_then(|(_, v)| match v {
                    JsonVal::Obj(inner) => Some(inner),
                    _ => None,
                });
            if let Some(prob) = prob_slot {
                prob.push(("players".to_string(), num(players)));
                prob.push(("startsAt".to_string(), num(now_unix())));
                if let Some(s) = opts.day_seconds {
                    let n = prob
                        .iter()
                        .rev()
                        .find(|(k, _)| k == "daySteps")
                        .and_then(|(_, d)| d.as_arr())
                        .map_or(0, |a| a.len());
                    prob.push(("daySeconds".to_string(), JsonVal::Arr(vec![num(s); n])));
                }
                pairs.retain(|(k, _)| k != "teams");
            } else {
                pairs.push(("players".to_string(), num(players)));
                pairs.push(("startsAt".to_string(), num(now_unix())));
                if let Some(s) = opts.day_seconds {
                    let n = opts.cfg_json.get("daySteps").and_then(|d| d.as_arr()).map_or(0, |a| a.len());
                    pairs.push(("daySeconds".to_string(), JsonVal::Arr(vec![num(s); n])));
                }
            }
        }
        let cfg = parse_match_config(&served)?;
        let bot_roles = if opts.bots > 0 { allocate_fleet_roles(&cfg, 0.0) } else { Vec::new() };
        let mut m = Self {
            served_cfg: to_json_string(&served),
            tracker: TrafficTracker::new(cfg.busy, cfg.jammed),
            cfg,
            bot_roles,
            teams: Vec::new(),
            day: 0,
            day_started: None,
            created_at: now_unix(),
            kind_wait_sec: 0.0,
            day_stats: Vec::new(),
            revision: 0,
            opts,
        };
        m.reset();
        Ok(m)
    }

    pub fn set_kind_wait_sec(&mut self, sec: f64) {
        self.kind_wait_sec = sec.max(0.0);
    }

    pub fn n_days(&self) -> usize {
        self.cfg.day_steps.len()
    }

    /// Resolves any remaining days (used after all self-play child processes have exited).
    pub fn finish_remaining_days(&mut self) {
        while !self.finished() {
            self.resolve_day();
        }
    }

    /// Back to day 0; human slots keep their tokens.
    pub fn reset(&mut self) {
        let na = self.cfg.num_agents;
        let old_tokens: Vec<Option<String>> = self.teams.iter().map(|t| t.token.clone()).collect();
        self.teams.clear();
        for i in 0..self.opts.teams.max(1) + self.opts.bots {
            let bot = i >= self.opts.teams.max(1);
            self.teams.push(Team {
                id: if bot { 1001 + i as i64 } else { 1 + i as i64 },
                name: if bot { format!("bot-{}", i + 1 - self.opts.teams.max(1)) } else { format!("team-{}", i + 1) },
                token: old_tokens.get(i).cloned().flatten(),
                bot,
                kinds: if bot { self.bot_roles.clone() } else { vec![0; na] },
                kinds_selected: bot,
                st: TeamRuntimeState::new(&self.cfg),
                pending: None,
                days_submitted: 0,
                submissions: 0,
            });
        }
        self.tracker = TrafficTracker::new(self.cfg.busy, self.cfg.jammed);
        self.day = 0;
        self.day_started = None;
        self.created_at = now_unix();
        self.day_stats.clear();
    }

    fn players(&self) -> i32 {
        self.teams.len() as i32
    }

    fn finished(&self) -> bool {
        self.day >= self.cfg.day_steps.len()
    }

    fn ends_at(&self) -> Option<f64> {
        if self.opts.self_paced || self.finished() {
            return None;
        }
        Some(self.day_started? + self.cfg.day_seconds.get(self.day).copied().unwrap_or(30.0))
    }

    /// The match clock starts on the first day request / submission, not at process start.
    fn ensure_started(&mut self) {
        if self.day_started.is_none() {
            self.day_started = Some(now_unix());
        }
    }

    /// Deadline mode: resolve every day whose `endsAt` has passed.
    pub fn tick(&mut self) {
        while let Some(ea) = self.ends_at() {
            if now_unix() < ea {
                break;
            }
            self.resolve_day();
            if let Some(s) = self.day_started.as_mut() {
                *s = ea; // keep the schedule even if the ticker was late
            }
        }
    }

    fn team_by_token(&mut self, token: &str) -> Result<usize, (u16, String)> {
        if token.is_empty() {
            return Err((401, detail("missing token")));
        }
        if let Some(i) = self.teams.iter().position(|t| t.token.as_deref() == Some(token)) {
            return Ok(i);
        }
        let free = self.teams.iter().position(|t| !t.bot && t.token.is_none());
        let i = free.ok_or_else(|| (403, detail("all human team slots are taken (--teams)")))?;
        self.teams[i].token = Some(token.to_string());
        if self.opts.verbose {
            eprintln!("[serve] token claimed slot {} ({})", self.teams[i].id, self.teams[i].name);
        }
        Ok(i)
    }

    fn grid(&self) -> (Vec<i32>, Box<GridInfo>) {
        let rs = self.tracker.compute_road_state(self.day + 1, self.cfg.num_cells, &self.cfg.is_road, self.players());
        let g = Box::new(GridInfo::new(self.cfg.width, self.cfg.height, &self.cfg.terrain, &rs));
        (rs, g)
    }

    fn sim(&self, grid: &GridInfo, t: &Team, plan: &FlatPlan, strict: bool) -> SimTraceResult {
        let c = &self.cfg;
        simulate_day_trace(
            grid,
            c.day_steps[self.day],
            c.fuel_limit,
            c.num_spots,
            c.num_agents,
            &c.cell_spot,
            &c.spot_chain,
            &c.spot_stock,
            &t.kinds,
            &t.st.agent_cells,
            &t.st.agent_fuels,
            None,
            plan,
            strict,
        )
    }

    fn set_kinds(&mut self, ti: usize, kinds: Vec<i32>) -> Result<(), String> {
        if kinds.len() != self.cfg.num_agents || kinds.iter().any(|k| !(0..=1).contains(k)) {
            return Err(format!("types must be {} values of 0 (patrol) / 1 (refuel)", self.cfg.num_agents));
        }
        if self.day > 0 || self.teams[ti].submissions > 0 {
            return Err("agent types are locked once the match has started".to_string());
        }
        self.teams[ti].kinds = kinds;
        self.teams[ti].kinds_selected = true;
        Ok(())
    }

    fn submit(&mut self, ti: usize, day: Option<i32>, wire: &[Vec<i32>]) -> Result<i32, String> {
        self.ensure_started();
        self.tick();
        if self.finished() {
            return Err("match finished".to_string());
        }
        if let Some(d) = day {
            if d != self.day as i32 {
                return Err(format!("day {} is not open (current day {})", d, self.day));
            }
        }
        let (_, grid) = self.grid();
        let plan = decode_wire_plan(&grid, &self.teams[ti].st.agent_cells, wire)?;
        let tr = self.sim(&grid, &self.teams[ti], &plan, true);
        if !tr.valid {
            return Err(format!("invalid plan (sim error_code {})", tr.error_code));
        }
        let t = &mut self.teams[ti];
        if t.pending.is_none() {
            t.days_submitted += 1;
        }
        t.pending = Some(plan);
        t.submissions += 1;
        self.revision += 1;
        let rev = self.revision;
        if self.opts.self_paced && self.teams.iter().all(|t| t.bot || t.pending.is_some()) {
            self.resolve_day();
            self.day_started = Some(now_unix());
        }
        Ok(rev)
    }

    fn resolve_day(&mut self) {
        let (rs, grid) = self.grid();
        let busy = rs.iter().filter(|&&s| s == 1).count();
        let jams = rs.iter().filter(|&&s| s == 2).count();
        let d1 = self.day + 1;
        let ds = self.cfg.day_steps[self.day];
        let na = self.cfg.num_agents;
        let traces: Vec<SimTraceResult> = self
            .teams
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let plan = if t.bot {
                    let style = [TacticalStyle::Eco, TacticalStyle::Blitz, TacticalStyle::Balanced][i % 3];
                    let c = &self.cfg;
                    seed_day_fast(c, &rs, &c.spot_stock, &t.st.match_chains, &t.kinds, &t.st.agent_cells, &t.st.agent_fuels, d1 as i32, style).plan
                } else {
                    t.pending.clone().unwrap_or_else(|| make_emergency_wait_plan(na, ds))
                };
                let tr = self.sim(&grid, t, &plan, true);
                if tr.valid {
                    tr
                } else {
                    self.sim(&grid, t, &make_emergency_wait_plan(na, ds), false)
                }
            })
            .collect();
        let mut road_stays = 0i64;
        for tr in &traces {
            for c in 0..self.cfg.num_cells.min(tr.stays.len()) {
                if self.cfg.is_road[c] != 0 {
                    road_stays += tr.stays[c] as i64;
                }
            }
            self.tracker.record_stays(d1, &tr.stays, &self.cfg.is_road);
        }
        self.day_stats.push(DayRoadStat {
            day: d1 as i32,
            busy,
            jams,
            road_stays,
        });
        for (t, tr) in self.teams.iter_mut().zip(&traces) {
            t.st.apply_trace(na, tr);
            t.pending = None;
        }
        let summary: Vec<String> = self
            .teams
            .iter()
            .zip(&traces)
            .filter(|(t, _)| !t.bot || self.opts.verbose)
            .map(|(t, tr)| format!("{}:+{}c/{}u", t.name, tr.daily_chains, tr.udons))
            .collect();
        println!(
            "[serve] {} day {}/{} resolved (busy={} jam={}): {}",
            self.opts.map_name,
            d1,
            self.cfg.day_steps.len(),
            busy,
            jams,
            summary.join(" ")
        );
        self.day += 1;
    }

    fn day_json(&self, ti: usize) -> String {
        let (rs, _) = self.grid();
        let agents = |t: &Team| {
            JsonVal::Arr(
                (0..self.cfg.num_agents)
                    .map(|a| obj(vec![("pos", num(t.st.agent_cells[a])), ("fuel", num(t.st.agent_fuels[a])), ("kind", num(t.kinds[a]))]))
                    .collect(),
            )
        };
        let traffics = rs
            .iter()
            .enumerate()
            .filter(|(_, &s)| s > 0)
            .map(|(p, &s)| obj(vec![("pos", num(p as f64)), ("status", num(s))]))
            .collect();
        let others = self
            .teams
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != ti)
            .map(|(_, t)| obj(vec![("id", num(t.id as f64)), ("agents", agents(t))]))
            .collect();
        let mut v = vec![
            ("day", num(self.day as f64)),
            ("agents", agents(&self.teams[ti])),
            ("traffics", JsonVal::Arr(traffics)),
            ("others", JsonVal::Arr(others)),
        ];
        if let Some(ea) = self.ends_at() {
            v.push(("endsAt", num(ea)));
        }
        to_json_string(&obj(v))
    }

    fn score(t: &Team) -> (i32, i32, i32) {
        (t.st.match_chains.popcount(), t.st.daily_sum, t.st.udons)
    }

    pub fn result_json(&self) -> String {
        let mut order: Vec<&Team> = self.teams.iter().collect();
        order.sort_by_key(|t| std::cmp::Reverse(Self::score(t)));
        let ranking = order.iter().map(|t| JsonVal::Str(t.id.to_string())).collect();
        let det = order
            .iter()
            .map(|t| {
                let (c, d, u) = Self::score(t);
                (
                    t.id.to_string(),
                    obj(vec![
                        ("name", JsonVal::Str(t.name.clone())),
                        ("distinct_types", num(c)),
                        ("cumulative_daily_types", num(d)),
                        ("total_servings", num(u)),
                        ("cumulative_response_time", num(0.0)),
                        ("missed_selection", JsonVal::Bool(!t.bot && !t.kinds_selected)),
                        ("days_submitted", num(t.days_submitted)),
                        ("revisions_submitted", num(t.submissions)),
                    ]),
                )
            })
            .collect();
        let days = self
            .day_stats
            .iter()
            .map(|d| {
                obj(vec![
                    ("day", num(d.day)),
                    ("busy", num(d.busy as f64)),
                    ("jams", num(d.jams as f64)),
                    ("road_stays", num(d.road_stays as f64)),
                ])
            })
            .collect();
        to_json_string(&obj(vec![
            ("finished", JsonVal::Bool(self.finished())),
            ("day", num(self.day as f64)),
            ("ranking", JsonVal::Arr(ranking)),
            ("detail", JsonVal::Obj(det)),
            ("days", JsonVal::Arr(days)),
        ]))
    }

    /// Routes one request; returns (status, JSON body).
    pub fn route(&mut self, method: &str, target: &str, token: &str, body: &str) -> (u16, String) {
        let path = target.split('?').next().unwrap_or("");
        let body_json = || parse_json(body).map_err(|e| (400u16, detail(format!("bad JSON: {}", e))));
        let game_id = format!("local-{}", self.opts.map_name);
        match (method, path) {
            ("POST", "/manager/api/team/signin") => {
                let b = match body_json() {
                    Ok(b) => b,
                    Err(e) => return e,
                };
                let acc = b.get("account").and_then(|v| v.as_str()).unwrap_or("");
                let tok = format!("local-{}", acc);
                match self.team_by_token(&tok) {
                    Ok(i) => {
                        if !acc.is_empty() {
                            self.teams[i].name = acc.to_string();
                        }
                        (200, to_json_string(&obj(vec![("id", num(self.teams[i].id as f64)), ("token", JsonVal::Str(tok)), ("is_admin", JsonVal::Bool(false))])))
                    }
                    Err(e) => e,
                }
            }
            ("GET", "/manager/api/match") => (
                200,
                to_json_string(&obj(vec![
                    ("count", num(1)),
                    ("data", JsonVal::Arr(vec![obj(vec![
                        ("id", num(1)),
                        ("name", JsonVal::Str("Local".to_string())),
                        ("is_active", JsonVal::Bool(true)),
                        ("is_practice", JsonVal::Bool(self.opts.self_paced)),
                    ])])),
                ])),
            ),
            ("GET", "/manager/api/question") => (
                200,
                to_json_string(&obj(vec![(
                    "data",
                    JsonVal::Arr(vec![obj(vec![
                        ("id", JsonVal::Str(game_id)),
                        ("name", JsonVal::Str(self.opts.map_name.clone())),
                    ])]),
                )])),
            ),
            _ => {
                let ti = match self.team_by_token(token) {
                    Ok(i) => i,
                    Err(e) => return e,
                };
                self.route_team(ti, method, path, body)
            }
        }
    }

    fn route_team(&mut self, ti: usize, method: &str, path: &str, body: &str) -> (u16, String) {
        let bad = |e: String| (400u16, detail(e));
        match (method, path) {
            ("GET", "/api/game/config") | ("GET", "/api/game/board") | ("GET", "/setting") => (200, self.served_cfg.clone()),
            ("POST", "/api/game/agent-types") | ("POST", "/agent") => {
                let parsed = parse_json(body).map_err(|e| format!("bad JSON: {}", e)).and_then(|b| {
                    let arr = if path == "/agent" { b.as_arr().map(<[JsonVal]>::to_vec) } else { b.get("types").and_then(|t| t.as_arr()).map(<[JsonVal]>::to_vec) };
                    arr.ok_or("missing types array".to_string())?
                        .iter()
                        .map(|x| x.as_i32().ok_or("types must be integers".to_string()))
                        .collect::<Result<Vec<_>, _>>()
                });
                match parsed.and_then(|k| self.set_kinds(ti, k)) {
                    Ok(()) => (200, r#"{"ok":true}"#.to_string()),
                    Err(e) => bad(e),
                }
            }
            ("GET", "/api/game/day") | ("GET", "/") => {
                if self.day == 0
                    && self.day_started.is_none()
                    && self.kind_wait_sec > 0.0
                    && self.teams.iter().any(|t| !t.bot && !t.kinds_selected)
                    && now_unix() < self.created_at + self.kind_wait_sec
                {
                    return (409, detail("waiting for agent-types selection"));
                }
                self.ensure_started();
                self.tick();
                if self.finished() {
                    (409, detail("match finished"))
                } else {
                    (200, self.day_json(ti))
                }
            }
            ("POST", "/api/game/actions") | ("POST", "/api/game/practice/actions") | ("POST", "/api/game/competitive/actions") | ("POST", "/") => {
                let parsed = parse_json(body).map_err(|e| format!("bad JSON: {}", e)).and_then(|b| {
                    if path == "/" {
                        Ok((None, parse_actions(Some(&b))?))
                    } else {
                        let day = b.get("day").and_then(|d| d.as_i32()).ok_or("missing day")?;
                        Ok((Some(day), parse_actions(b.get("actions"))?))
                    }
                });
                match parsed.and_then(|(day, wire)| self.submit(ti, day, &wire)) {
                    Ok(rev) if path == "/" => (200, format!(r#"{{"revision":{}}}"#, rev)),
                    Ok(rev) => (200, format!(r#"{{"valid":true,"accepted":true,"revision":{}}}"#, rev)),
                    Err(e) => bad(e),
                }
            }
            ("GET", "/api/game/result") | ("GET", "/api/game/practice/score") => (200, self.result_json()),
            ("POST", "/api/game/practice/reset") => {
                self.reset();
                (200, r#"{"ok":true}"#.to_string())
            }
            _ => (404, detail("not found")),
        }
    }
}

struct Req {
    method: String,
    target: String,
    token: String,
    body: String,
}

fn read_req(stream: &mut TcpStream) -> Option<Req> {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 || buf.len() > 1 << 20 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split_whitespace();
    let (method, target) = (first.next()?.to_string(), first.next()?.to_string());
    let (mut len, mut token) = (0usize, String::new());
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k.eq_ignore_ascii_case("content-length") {
            len = v.parse().ok()?;
        } else if k.eq_ignore_ascii_case("authorization") {
            token = v.strip_prefix("Bearer ").unwrap_or(v).to_string();
        } else if k.eq_ignore_ascii_case("procon-token") {
            token = v.to_string();
        }
    }
    if len > 8 << 20 {
        return None;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    Some(Req { method, target, token, body: String::from_utf8_lossy(&body).to_string() })
}

fn handle(mut stream: TcpStream, m: &Mutex<LocalMatch>) {
    let Some(req) = read_req(&mut stream) else { return };
    let (status, body) = {
        let mut g = m.lock().unwrap_or_else(|p| p.into_inner());
        let out = g.route(&req.method, &req.target, &req.token, &req.body);
        if g.opts.verbose {
            eprintln!("[serve] {} {} -> {}", req.method, req.target, out.0);
        }
        out
    };
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        reason,
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

pub struct ServerHandle {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept_h: Option<JoinHandle<()>>,
    tick_h: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn stop(&mut self) {
        if !self.stop.swap(true, Ordering::SeqCst) {
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        }
        if let Some(h) = self.accept_h.take() {
            let _ = h.join();
        }
        if let Some(h) = self.tick_h.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn spawn_server(listener: TcpListener, m: Arc<Mutex<LocalMatch>>) -> Result<ServerHandle, String> {
    let addr = listener.local_addr().map_err(|e| format!("local_addr: {}", e))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_tick = Arc::clone(&stop);
    let m_tick = Arc::clone(&m);
    let tick_h = thread::spawn(move || {
        while !stop_tick.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(50));
            if stop_tick.load(Ordering::SeqCst) {
                break;
            }
            m_tick.lock().unwrap_or_else(|p| p.into_inner()).tick();
        }
    });
    let stop_acc = Arc::clone(&stop);
    let accept_h = thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if stop_acc.load(Ordering::SeqCst) {
                break;
            }
            let m = Arc::clone(&m);
            thread::spawn(move || handle(stream, &m));
        }
    });
    Ok(ServerHandle {
        addr,
        stop,
        accept_h: Some(accept_h),
        tick_h: Some(tick_h),
    })
}

/// Serves forever on `listener` (a ticker thread resolves deadline days).
pub fn serve_on(listener: TcpListener, m: LocalMatch) {
    let m = Arc::new(Mutex::new(m));
    let tick = Arc::clone(&m);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_millis(50));
        tick.lock().unwrap_or_else(|p| p.into_inner()).tick();
    });
    for stream in listener.incoming().flatten() {
        let m = Arc::clone(&m);
        thread::spawn(move || handle(stream, &m));
    }
}

/// Finds a map config by name in `.bench/vn/*_maps.json` or `official/jp/maps/*.json`.
pub fn find_bench_map(repo_root: &std::path::Path, name: &str) -> Result<JsonVal, String> {
    let mut known = Vec::new();
    for f in [".bench/vn/practice_maps.json", ".bench/vn/mock_contest_maps.json"] {
        let Ok(text) = std::fs::read_to_string(repo_root.join(f)) else { continue };
        let doc = parse_json(&text).map_err(|e| format!("{}: {}", f, e))?;
        for m in doc.get("maps").and_then(|v| v.as_arr()).unwrap_or(&[]) {
            let n = m.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if n.eq_ignore_ascii_case(name) {
                return m.get("config").cloned().ok_or_else(|| format!("{} in {} has no config", n, f));
            }
            known.push(n.to_string());
        }
    }
    if let Ok(rd) = std::fs::read_dir(repo_root.join("official/jp/maps")) {
        for entry in rd.flatten() {
            let p = entry.path();
            let Some(fname) = p.file_name().and_then(|s| s.to_str()) else { continue };
            if !fname.to_ascii_lowercase().ends_with(".json") || fname.eq_ignore_ascii_case("example_config.json") {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
            if stem.eq_ignore_ascii_case(name) {
                let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {}", p.display(), e))?;
                return parse_json(&text).map_err(|e| format!("{}: {}", p.display(), e));
            }
            known.push(stem.to_string());
        }
    }
    Err(format!("map '{}' not found (known: {})", name, known.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_client::{run_live_match, vn_list_games, MatchMode, MatchServerApi, VnServerClient};

    const CFG: &str = r#"{
      "daySeconds": [30, 30, 30], "daySteps": [60, 60, 60], "fuelLimits": 500,
      "players": 1, "busyThreshold": 2, "jammedThreshold": 4, "agents": [0, 5, 11],
      "spots": [{"pos":14,"brand":0,"stocks":3},{"pos":18,"brand":1,"stocks":3},
                {"pos":38,"brand":2,"stocks":3},{"pos":62,"brand":3,"stocks":3},
                {"pos":98,"brand":4,"stocks":3},{"pos":128,"brand":5,"stocks":3}],
      "map": {"width": 12, "height": 12, "cells": [
        [0,1,1,0,0,0,1,1,0,0,0,0],[0,0,0,0,1,1,0,0,0,1,0,0],[0,1,0,0,0,0,0,1,0,0,0,2],
        [0,0,0,0,0,1,0,0,0,0,0,0],[1,1,0,0,0,0,0,0,1,1,0,0],[0,0,0,0,2,0,0,0,0,0,0,0],
        [0,0,1,0,0,0,0,1,0,0,0,0],[0,0,0,0,0,0,0,0,0,0,1,0],[0,0,0,1,0,0,0,0,0,0,0,0],
        [0,0,0,0,0,0,1,0,0,2,0,0],[0,1,0,0,0,0,0,0,0,0,0,0],[0,0,0,0,0,0,0,0,0,0,0,3]]}
    }"#;

    #[test]
    fn test_local_server_vn_practice_e2e_with_bot() {
        let opts = ServeOptions {
            map_name: "T1".to_string(),
            cfg_json: parse_json(CFG).unwrap(),
            teams: 1,
            bots: 2,
            self_paced: true,
            day_seconds: None,
            verbose: false,
        };
        let m = LocalMatch::new(opts).expect("match");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || serve_on(listener, m));

        let token = VnServerClient::login_vn(&url, "me", "pw").expect("signin");
        let games = vn_list_games(&url, &token).expect("games");
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].name, "T1");
        assert!(games[0].is_practice);

        let mut client = VnServerClient::new(&url, &token, &games[0].game_id, MatchMode::Practice, 0);
        let rep = run_live_match(&mut client, 0.2, 10, 0.15, 2, false).expect("local match");
        assert_eq!(rep.days_completed, 3);
        assert!(rep.mismatches.is_empty(), "client/server sim must agree: {:?}", rep.mismatches);

        let res = client.get_result().unwrap().unwrap();
        assert_eq!(res.get("finished").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(res.get("ranking").and_then(|v| v.as_arr()).map(|a| a.len()), Some(3));
        let me = res.get("detail").and_then(|d| d.get("1")).expect("our team detail");
        assert_eq!(me.get("distinct_types").and_then(|v| v.as_i64()), Some(rep.unique_chains as i64));
        assert_eq!(me.get("cumulative_daily_types").and_then(|v| v.as_i64()), Some(rep.daily_chains_sum as i64));
        assert_eq!(me.get("total_servings").and_then(|v| v.as_i64()), Some(rep.total_udons as i64));
        assert_eq!(me.get("days_submitted").and_then(|v| v.as_i64()), Some(3));
        assert_eq!(res.get("days").and_then(|v| v.as_arr()).map(|a| a.len()), Some(3));

        // Second human token is rejected (only 1 slot); bad plans are 400 without state change.
        let mut lm = LocalMatch::new(ServeOptions {
            map_name: "T2".to_string(),
            cfg_json: parse_json(CFG).unwrap(),
            teams: 1,
            bots: 0,
            self_paced: true,
            day_seconds: None,
            verbose: false,
        })
        .unwrap();
        assert_eq!(lm.route("GET", "/api/game/day", "a", "").0, 200);
        assert_eq!(lm.route("GET", "/api/game/day", "b", "").0, 403);
        let (code, _) = lm.route("POST", "/api/game/practice/actions", "a", r#"{"day":0,"actions":[[9],[],[]]}"#);
        assert_eq!(code, 400);
        let (code, _) = lm.route("POST", "/api/game/practice/actions", "a", r#"{"day":1,"actions":[[],[],[]]}"#);
        assert_eq!(code, 400, "wrong day must be rejected");
        assert_eq!(lm.day, 0);
        assert_eq!(lm.route("POST", "/api/game/practice/actions", "a", r#"{"day":0,"actions":[[-60],[-60],[-60]]}"#).0, 200);
        assert_eq!(lm.day, 1, "self-paced day resolves once every human submitted");
    }

    #[test]
    fn test_local_server_deadline_mode_waits_for_missing_team() {
        let mut lm = LocalMatch::new(ServeOptions {
            map_name: "T3".to_string(),
            cfg_json: parse_json(CFG).unwrap(),
            teams: 2,
            bots: 0,
            self_paced: false,
            day_seconds: Some(0.2),
            verbose: false,
        })
        .unwrap();
        let (code, body) = lm.route("GET", "/", "jp-a", "");
        assert_eq!(code, 200);
        assert!(body.contains("endsAt"));
        let (code, body) = lm.route("POST", "/", "jp-a", "[[-60],[-60],[-60]]");
        assert_eq!(code, 200, "{}", body);
        let (code2, body2) = lm.route("POST", "/", "jp-a", "[[-60],[-60],[-60]]");
        assert_eq!(code2, 200, "{}", body2);
        assert_eq!(lm.day, 0, "deadline mode never resolves early");
        thread::sleep(Duration::from_millis(250));
        lm.tick();
        assert_eq!(lm.day, 1);
        // team 1 submitted 2 revisions on day 0 -> days_submitted == 1, revisions_submitted == 2
        assert_eq!(lm.teams[0].days_submitted, 1);
        assert_eq!(lm.teams[0].submissions, 2);
        assert_eq!(lm.teams[1].days_submitted, 0);
        // team 2 never played: it waited in place with full fuel
        assert_eq!(lm.teams[1].st.agent_cells, lm.cfg.agent_starts);
    }
}
