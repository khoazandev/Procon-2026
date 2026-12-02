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
use crate::solver::{solve_day_matheuristic, MatheuristicOptions};
use crate::wire::{
    encode_wire_plan, make_emergency_wait_plan, parse_day_info, parse_match_config, parse_others,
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

fn url_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                let _ = fmt::Write::write_fmt(&mut out, format_args!("%{:02X}", b));
            }
        }
    }
    out
}

fn parse_http_url(full_url: &str) -> Result<(String, u16, String, String), ApiError> {
    let rest = &full_url[7..];
    let (authority, target) = match rest.find(|c| c == '/' || c == '?') {
        Some(idx) if rest.as_bytes()[idx] == b'/' => (&rest[..idx], rest[idx..].to_string()),
        Some(idx) => (&rest[..idx], format!("/{}", &rest[idx..])),
        None => (rest, "/".to_string()),
    };
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, hp)| hp);
    let (host, port, host_header) = if let Some(after_open) = host_port.strip_prefix('[') {
        let close_idx = after_open
            .find(']')
            .ok_or_else(|| ApiError::BeforeSend(format!("malformed IPv6 host in '{}'", full_url)))?;
        let h = &after_open[..close_idx];
        let rem = &after_open[close_idx + 1..];
        let p = if let Some(p_str) = rem.strip_prefix(':') {
            p_str
                .parse::<u16>()
                .map_err(|_| ApiError::BeforeSend(format!("invalid port in '{}'", full_url)))?
        } else if rem.is_empty() {
            80u16
        } else {
            return Err(ApiError::BeforeSend(format!(
                "invalid authority in '{}'",
                full_url
            )));
        };
        let hdr = if p == 80 {
            format!("[{}]", h)
        } else {
            format!("[{}]:{}", h, p)
        };
        (h.to_string(), p, hdr)
    } else if let Some((h, p_str)) = host_port.rsplit_once(':') {
        let p = p_str
            .parse::<u16>()
            .map_err(|_| ApiError::BeforeSend(format!("invalid port in '{}'", full_url)))?;
        let hdr = if p == 80 {
            h.to_string()
        } else {
            format!("{}:{}", h, p)
        };
        (h.to_string(), p, hdr)
    } else {
        (host_port.to_string(), 80u16, host_port.to_string())
    };
    if host.is_empty() {
        return Err(ApiError::BeforeSend(format!("empty host in '{}'", full_url)));
    }
    Ok((host, port, host_header, target))
}

fn read_some(stream: &mut TcpStream, buf: &mut [u8]) -> Result<usize, ApiError> {
    loop {
        match stream.read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(ApiError::Transport(format!("socket read error: {}", e))),
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((pos, pos + 4));
    }
    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        return Some((pos, pos + 2));
    }
    None
}

fn find_crlf(buf: &[u8], start: usize) -> Option<(usize, usize)> {
    let slice = &buf[start..];
    if let Some(rel) = slice.windows(2).position(|w| w == b"\r\n") {
        return Some((start + rel, start + rel + 2));
    }
    if let Some(rel) = slice.iter().position(|&b| b == b'\n') {
        return Some((start + rel, start + rel + 1));
    }
    None
}

fn read_chunked_body(stream: &mut TcpStream, initial: &[u8], deadline: Option<Instant>) -> Result<Vec<u8>, ApiError> {
    let mut raw = Vec::with_capacity(initial.len() + 1024);
    raw.extend_from_slice(initial);
    let mut cursor = 0usize;
    let mut decoded = Vec::new();
    let mut tmp = [0u8; 4096];

    loop {
        let (line_end, after_line) = loop {
            if let Some(bounds) = find_crlf(&raw, cursor) {
                break bounds;
            }
            let _ = stream.set_read_timeout(Some(request_timeout(deadline, Duration::from_secs(5))?));
            let n = read_some(stream, &mut tmp)?;
            if n == 0 {
                return Err(ApiError::Transport(
                    "unexpected EOF reading chunk size line".to_string(),
                ));
            }
            raw.extend_from_slice(&tmp[..n]);
        };

        let size_line = std::str::from_utf8(&raw[cursor..line_end])
            .map_err(|_| ApiError::Transport("non-UTF8 chunk size line".to_string()))?;
        let hex_part = size_line
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_size = usize::from_str_radix(hex_part, 16).map_err(|_| {
            ApiError::Transport(format!("invalid chunk size '{}'", hex_part))
        })?;
        cursor = after_line;

        if chunk_size == 0 {
            break;
        }

        while raw.len() - cursor < chunk_size + 2 {
            let _ = stream.set_read_timeout(Some(request_timeout(deadline, Duration::from_secs(5))?));
            let n = read_some(stream, &mut tmp)?;
            if n == 0 {
                return Err(ApiError::Transport(
                    "unexpected EOF inside chunked payload".to_string(),
                ));
            }
            raw.extend_from_slice(&tmp[..n]);
        }

        decoded.extend_from_slice(&raw[cursor..cursor + chunk_size]);
        cursor += chunk_size;
        if cursor + 2 <= raw.len() && &raw[cursor..cursor + 2] == b"\r\n" {
            cursor += 2;
        } else if cursor < raw.len() && raw[cursor] == b'\n' {
            cursor += 1;
        } else {
            return Err(ApiError::Transport(
                "missing CRLF after chunk payload".to_string(),
            ));
        }
    }

    Ok(decoded)
}

fn send_http_tcp(
    method: &str,
    full_url: &str,
    auth_header: Option<(&str, &str)>,
    body: Option<&[u8]>,
    deadline: Option<Instant>,
    intended_day: Option<i32>,
) -> Result<(u16, Vec<u8>), ApiError> {
    let (host, port, host_header, target) = parse_http_url(full_url)?;
    if target.contains('\r')
        || target.contains('\n')
        || host_header.contains('\r')
        || host_header.contains('\n')
    {
        return Err(ApiError::BeforeSend(
            "invalid CRLF in HTTP target or host".to_string(),
        ));
    }

    let timeout_pre = || request_timeout_before_send(deadline, Duration::from_secs(5));
    let timeout = || request_timeout(deadline, Duration::from_secs(5));
    let mut stream = if let Ok(ip) = host.parse::<IpAddr>() {
        let sa = SocketAddr::new(ip, port);
        TcpStream::connect_timeout(&sa, timeout_pre()?)
            .map_err(|e| ApiError::BeforeSend(format!("connect {}: {}", sa, e)))?
    } else {
        let addrs: Vec<SocketAddr> = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| ApiError::BeforeSend(format!("resolve {}:{}: {}", host, port, e)))?
            .collect();
        if addrs.is_empty() {
            return Err(ApiError::BeforeSend(format!(
                "no addresses resolved for {}:{}",
                host, port
            )));
        }
        let mut connected = None;
        let mut last_err = None;
        for sa in addrs {
            match TcpStream::connect_timeout(&sa, timeout_pre()?) {
                Ok(s) => {
                    connected = Some(s);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        match connected {
            Some(s) => s,
            None => {
                return Err(ApiError::BeforeSend(format!(
                    "connect {}:{}: {}",
                    host,
                    port,
                    last_err
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "unreachable".to_string())
                )));
            }
        }
    };

    let _ = stream.set_nodelay(true);

    let paced_read = |stream: &mut TcpStream, bytes: &mut [u8]| {
        let _ = stream.set_read_timeout(Some(timeout()?));
        read_some(stream, bytes)
    };

    let mut req_head = String::with_capacity(256);
    req_head.push_str(method);
    req_head.push(' ');
    req_head.push_str(&target);
    req_head.push_str(" HTTP/1.1\r\nHost: ");
    req_head.push_str(&host_header);
    req_head.push_str("\r\nAccept: application/json\r\nConnection: close\r\n");
    if let Some(day) = intended_day.filter(|_| {
        host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }) {
        req_head.push_str(&format!("X-Hexudon-Intended-Day: {day}\r\n"));
    }

    if let Some((hk, hv)) = auth_header {
        if hk.contains('\r') || hk.contains('\n') || hv.contains('\r') || hv.contains('\n') {
            return Err(ApiError::BeforeSend(
                "invalid CRLF in auth header".to_string(),
            ));
        }
        req_head.push_str(hk);
        req_head.push_str(": ");
        req_head.push_str(hv);
        req_head.push_str("\r\n");
    }
    if let Some(b) = body {
        req_head.push_str("Content-Type: application/json\r\nContent-Length: ");
        req_head.push_str(&b.len().to_string());
        req_head.push_str("\r\n");
    }
    req_head.push_str("\r\n");

    let _ = stream.set_write_timeout(Some(timeout_pre()?));
    stream
        .write_all(req_head.as_bytes())
        .map_err(|e| ApiError::Transport(format!("write request headers: {}", e)))?;
    if let Some(b) = body {
        if !b.is_empty() {
            let _ = stream.set_write_timeout(Some(timeout()?));
            stream
                .write_all(b)
                .map_err(|e| ApiError::Transport(format!("write request body: {}", e)))?;
        }
    }
    stream
        .flush()
        .map_err(|e| ApiError::Transport(format!("flush request: {}", e)))?;

    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let (hdr_end, body_start) = loop {
        if let Some(bounds) = find_header_end(&buf) {
            break bounds;
        }
        if buf.len() > 65_536 {
            return Err(ApiError::Transport(
                "HTTP response headers exceeded 64 KiB".to_string(),
            ));
        }
        let n = paced_read(&mut stream, &mut tmp)?;
        if n == 0 {
            return Err(ApiError::Transport(
                "connection closed before HTTP response headers completed".to_string(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let hdr_str = std::str::from_utf8(&buf[..hdr_end])
        .map_err(|_| ApiError::Transport("non-UTF8 HTTP response headers".to_string()))?;
    let mut lines = hdr_str.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| ApiError::Transport("empty HTTP status line".to_string()))?;
    let status_tok = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| ApiError::Transport(format!("malformed status line '{}'", status_line)))?;
    let status_code = status_tok
        .parse::<u16>()
        .map_err(|_| ApiError::Transport(format!("invalid status code '{}'", status_tok)))?;

    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kt = k.trim();
            let vt = v.trim();
            if kt.eq_ignore_ascii_case("content-length") {
                let parsed_len = vt.parse::<usize>().map_err(|_| {
                    ApiError::Transport(format!("invalid Content-Length '{}'", vt))
                })?;
                content_length = Some(parsed_len);
            } else if kt.eq_ignore_ascii_case("transfer-encoding")
                && vt
                    .split(',')
                    .any(|tok| tok.trim().eq_ignore_ascii_case("chunked"))
            {
                is_chunked = true;
            }
        }
    }

    if method == "HEAD" || (100..200).contains(&status_code) || status_code == 204 || status_code == 304 {
        return Ok((status_code, Vec::new()));
    }

    let initial_body = &buf[body_start..];
    let out_body = if is_chunked {
        read_chunked_body(&mut stream, initial_body, deadline)?
    } else if let Some(cl) = content_length {
        let mut out = Vec::with_capacity(cl);
        let take_init = initial_body.len().min(cl);
        out.extend_from_slice(&initial_body[..take_init]);
        while out.len() < cl {
            let want = (cl - out.len()).min(tmp.len());
            let n = paced_read(&mut stream, &mut tmp[..want])?;
            if n == 0 {
                return Err(ApiError::Transport(format!(
                    "premature EOF reading Content-Length body ({}/{})",
                    out.len(),
                    cl
                )));
            }
            out.extend_from_slice(&tmp[..n]);
        }
        out
    } else {
        let mut out = initial_body.to_vec();
        loop {
            let n = paced_read(&mut stream, &mut tmp)?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&tmp[..n]);
        }
        out
    };

    Ok((status_code, out_body))
}

fn parse_curl_stdout(stdout: &[u8], stderr: &[u8], exit_ok: bool) -> Result<(u16, Vec<u8>), ApiError> {
    const MARKER: &[u8] = b"\n__HTTP_STATUS__:";
    let marker_pos = stdout
        .windows(MARKER.len())
        .rposition(|w| w == MARKER)
        .ok_or_else(|| {
            ApiError::Transport(format!(
                "curl output missing HTTP status marker: {}",
                String::from_utf8_lossy(stderr).trim()
            ))
        })?;

    let status_bytes = &stdout[marker_pos + MARKER.len()..];
    let status_str = std::str::from_utf8(status_bytes)
        .unwrap_or("")
        .trim();
    let status_code = status_str.parse::<u16>().unwrap_or(0);
    if status_code == 0 || (!exit_ok && status_code < 100) {
        return Err(ApiError::Transport(format!(
            "curl transport error (code='{}'): {}",
            status_str,
            String::from_utf8_lossy(stderr).trim()
        )));
    }
    Ok((status_code, stdout[..marker_pos].to_vec()))
}

fn interpret_curl_result(
    exit_ok: bool,
    exit_code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<(u16, Vec<u8>), ApiError> {
    // libcurl exit 6 (COULDNT_RESOLVE_HOST) and 7 (COULDNT_CONNECT) guarantee 0 HTTP bytes sent.
    // Exit 28 (OPERATION_TIMEDOUT) covers both connect and ACK-read phases so stays conservative Transport.
    if !exit_ok && matches!(exit_code, Some(6) | Some(7)) {
        return Err(ApiError::BeforeSend(format!(
            "curl pre-send connect/resolve failure (exit {:?}): {}",
            exit_code,
            String::from_utf8_lossy(stderr).trim()
        )));
    }
    parse_curl_stdout(stdout, stderr, exit_ok)
}

fn send_http_curl(
    method: &str,
    full_url: &str,
    auth_header: Option<(&str, &str)>,
    body: Option<&[u8]>,
    deadline: Option<Instant>,
) -> Result<(u16, Vec<u8>), ApiError> {
    let timeout = request_timeout_before_send(deadline, Duration::from_secs(8))?;
    let mut cmd = Command::new("curl.exe");
    cmd.arg("-sS")
        .arg("--max-time")
        .arg(format!("{:.6}", timeout.as_secs_f64().max(0.000001)))
        .arg("-X")
        .arg(method)
        .arg("-H")
        .arg("Accept: application/json");

    if let Some((hk, hv)) = auth_header {
        if hk.contains('\r') || hk.contains('\n') || hv.contains('\r') || hv.contains('\n') {
            return Err(ApiError::BeforeSend(
                "invalid CRLF in auth header".to_string(),
            ));
        }
        cmd.arg("-H").arg(format!("{}: {}", hk, hv));
    }

    if body.is_some() {
        cmd.arg("-H")
            .arg("Content-Type: application/json")
            .arg("--data-binary")
            .arg("@-");
    }

    cmd.arg("-w")
        .arg("\n__HTTP_STATUS__:%{http_code}")
        .arg(full_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| ApiError::BeforeSend(format!("failed to spawn curl.exe: {}", e)))?;

    if let Some(mut stdin_pipe) = child.stdin.take() {
        if let Some(b) = body {
            if !b.is_empty() {
                stdin_pipe
                    .write_all(b)
                    .map_err(|e| ApiError::Transport(format!("curl stdin write failed: {}", e)))?;
            }
        }
    }

    let out = child
        .wait_with_output()
        .map_err(|e| ApiError::Transport(format!("curl wait failed: {}", e)))?;

    interpret_curl_result(out.status.success(), out.status.code(), &out.stdout, &out.stderr)
}

pub fn send_http_request(
    method: &str,
    full_url: &str,
    auth_header: Option<(&str, &str)>,
    body: Option<&[u8]>,
) -> Result<(u16, Vec<u8>), ApiError> {
    send_http_request_with_deadline(method, full_url, auth_header, body, None, None)
}

fn request_timeout_before_send(deadline: Option<Instant>, cap: Duration) -> Result<Duration, ApiError> {
    let timeout = deadline.map_or(cap, |end| cap.min(end.saturating_duration_since(Instant::now())));
    if timeout.is_zero() {
        Err(ApiError::SubmissionWindowClosed)
    } else {
        Ok(timeout)
    }
}

fn request_timeout(deadline: Option<Instant>, cap: Duration) -> Result<Duration, ApiError> {
    let timeout = deadline.map_or(cap, |end| cap.min(end.saturating_duration_since(Instant::now())));
    if timeout.is_zero() {
        Err(ApiError::Transport("request deadline elapsed".to_string()))
    } else {
        Ok(timeout)
    }
}

fn send_http_request_with_deadline(
    method: &str,
    full_url: &str,
    auth_header: Option<(&str, &str)>,
    body: Option<&[u8]>,
    deadline: Option<Instant>,
    intended_day: Option<i32>,
) -> Result<(u16, Vec<u8>), ApiError> {
    if full_url.len() >= 7 && full_url[..7].eq_ignore_ascii_case("http://") {
        send_http_tcp(method, full_url, auth_header, body, deadline, intended_day)
    } else if full_url.len() >= 8 && full_url[..8].eq_ignore_ascii_case("https://") {
        send_http_curl(method, full_url, auth_header, body, deadline)
    } else {
        Err(ApiError::BeforeSend(format!(
            "unsupported URL scheme in '{}'",
            full_url
        )))
    }
}

struct HttpCore {
    base_url: String,
    auth_header: Option<(String, String)>,
    min_interval: Duration,
    last_req: Option<Instant>,
    plan_deadline: Option<Instant>,
    intended_day: Option<i32>,
}

impl HttpCore {
    fn new(
        base_url: &str,
        auth_header: Option<(String, String)>,
        min_interval_ms: u64,
    ) -> Self {
        Self {
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            auth_header,
            min_interval: Duration::from_millis(min_interval_ms),
            last_req: None,
            plan_deadline: None,
            intended_day: None,
        }
    }

    fn throttle(&mut self) {
        if self.min_interval > Duration::ZERO {
            if let Some(prev) = self.last_req {
                let elapsed = prev.elapsed();
                if elapsed < self.min_interval {
                    thread::sleep(self.min_interval - elapsed);
                }
            }
        }
        self.last_req = Some(Instant::now());
    }

    fn next_request_at(&self) -> Instant {
        self.last_req.and_then(|last| last.checked_add(self.min_interval)).unwrap_or_else(Instant::now)
    }

    fn request_raw(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), ApiError> {
        if self.plan_deadline.is_some_and(|end| self.next_request_at() >= end) {
            return Err(ApiError::SubmissionWindowClosed);
        }
        self.throttle();
        let full_url = if path.starts_with('/') {
            format!("{}{}", self.base_url, path)
        } else {
            format!("{}/{}", self.base_url, path)
        };
        let auth_ref = self
            .auth_header
            .as_ref()
            .map(|(k, v)| (k.as_str(), v.as_str()));
        send_http_request_with_deadline(method, &full_url, auth_ref, body, self.plan_deadline, self.intended_day)
    }

    fn request_json(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&JsonVal>,
    ) -> Result<Option<JsonVal>, ApiError> {
        let serialized = body.map(to_json_string);
        let (status, resp_bytes) =
            self.request_raw(method, path, serialized.as_ref().map(|s| s.as_bytes()))?;
        let text = String::from_utf8_lossy(&resp_bytes);
        let trimmed = text.trim();

        if method == "GET" && (status == 403 || status == 409) {
            return Err(ApiError::NotOpenYet);
        }
        if (400..=499).contains(&status) && status != 408 && status != 429 {
            return Err(ApiError::PlanRejected(format!("HTTP {}: {}", status, trimmed)));
        }
        if !(200..=299).contains(&status) {
            return Err(ApiError::HttpStatus(status, trimmed.to_string()));
        }
        if trimmed.is_empty() {
            return Ok(None);
        }
        let val = parse_json(trimmed).map_err(ApiError::Parse)?;
        Ok(Some(val))
    }

    fn get_optional_json(&mut self, path: &str) -> Result<Option<JsonVal>, ApiError> {
        match self.request_json("GET", path, None) {
            Ok(opt) => Ok(opt),
            Err(ApiError::NotOpenYet) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn wire_actions_to_json(actions: &[Vec<i32>]) -> JsonVal {
    JsonVal::Arr(
        actions
            .iter()
            .map(|seq| JsonVal::Arr(seq.iter().map(|&v| JsonVal::Num(v as f64)).collect()))
            .collect(),
    )
}

fn kinds_to_json(kinds: &[i32]) -> JsonVal {
    JsonVal::Arr(kinds.iter().map(|&k| JsonVal::Num(k as f64)).collect())
}

pub struct JpServerClient {
    http: HttpCore,
}

impl JpServerClient {
    pub fn new(base_url: &str, token: &str, min_interval_ms: u64) -> Self {
        Self {
            http: HttpCore::new(
                base_url,
                Some(("Procon-Token".to_string(), token.to_string())),
                min_interval_ms,
            ),
        }
    }
}

impl MatchServerApi for JpServerClient {
    fn mode(&self) -> MatchMode {
        MatchMode::Live
    }

    fn next_plan_request_at(&self) -> Instant {
        self.http.next_request_at()
    }

    fn set_plan_deadline(&mut self, deadline: Option<Instant>) {
        self.http.plan_deadline = deadline;
    }

    fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> {
        self.http.get_optional_json("/setting")
    }

    fn submit_kinds(&mut self, kinds: &[i32]) -> Result<(), ApiError> {
        let body = kinds_to_json(kinds);
        let serialized = to_json_string(&body);
        let (status, resp_bytes) =
            self.http
                .request_raw("POST", "/agent", Some(serialized.as_bytes()))?;
        let text = String::from_utf8_lossy(&resp_bytes);
        let trimmed = text.trim();
        if (400..=499).contains(&status) && status != 408 && status != 429 {
            return Err(ApiError::PlanRejected(format!("HTTP {}: {}", status, trimmed)));
        }
        if !(200..=299).contains(&status) {
            return Err(ApiError::HttpStatus(status, trimmed.to_string()));
        }
        Ok(())
    }

    fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
        self.http.get_optional_json("/")
    }

    fn submit_plan(&mut self, day: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
        let body = wire_actions_to_json(actions);
        self.http.intended_day = Some(day);
        let reply = self.http.request_json("POST", "/", Some(&body));
        self.http.intended_day = None;
        let val = reply?.ok_or_else(|| ApiError::Parse("empty JP plan acknowledgment".into()))?;
        let revision = val.get("revision").and_then(JsonVal::as_f64)
            .filter(|n| n.fract() == 0.0 && *n >= i32::MIN as f64 && *n <= i32::MAX as f64)
            .ok_or_else(|| ApiError::Parse(format!("invalid JP plan acknowledgment: {}", to_json_string(&val))))?;
        if revision < 0.0 {
            return Err(ApiError::PlanRejected(to_json_string(&val)));
        }
        Ok(val)
    }

    fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> {
        Ok(None)
    }
}

pub struct VnServerClient {
    http: HttpCore,
    game_id: String,
    encoded_game_id: String,
    mode: MatchMode,
}

impl VnServerClient {
    pub fn new(
        base_url: &str,
        token: &str,
        game_id: &str,
        mode: MatchMode,
        min_interval_ms: u64,
    ) -> Self {
        Self {
            http: HttpCore::new(
                base_url,
                Some(("Authorization".to_string(), format!("Bearer {}", token))),
                min_interval_ms,
            ),
            game_id: game_id.to_string(),
            encoded_game_id: url_encode_component(game_id),
            mode,
        }
    }

    pub fn login_vn(base_url: &str, username: &str, password: &str) -> Result<String, ApiError> {
        login_vn(base_url, username, password)
    }

    fn action_path(&self) -> &'static str {
        match self.mode {
            MatchMode::Live => "/api/game/actions",
            MatchMode::Practice => "/api/game/practice/actions",
            MatchMode::Competitive => "/api/game/competitive/actions",
        }
    }
}

pub fn login_vn(base_url: &str, username: &str, password: &str) -> Result<String, ApiError> {
    let mut http = HttpCore::new(base_url, None, 0);
    let body = JsonVal::Obj(vec![
        ("account".to_string(), JsonVal::Str(username.to_string())),
        ("password".to_string(), JsonVal::Str(password.to_string())),
    ]);
    let resp = http.request_json("POST", "/manager/api/team/signin", Some(&body))?;
    let val = resp.ok_or_else(|| {
        ApiError::Parse("VN login response did not include a JSON body".to_string())
    })?;
    let token = val
        .get("token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            val.get("access_token")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| ApiError::Parse("VN login response did not include a token".to_string()))?;
    Ok(token.to_string())
}

/// One playable VN game discovered through the web manager API.
#[derive(Clone, Debug, PartialEq)]
pub struct VnGame {
    pub match_id: i64,
    pub match_name: String,
    pub is_practice: bool,
    pub active: bool,
    pub name: String,
    pub game_id: String,
}

fn json_data_list(v: &JsonVal) -> &[JsonVal] {
    v.get("data").and_then(|d| d.as_arr()).or_else(|| v.as_arr()).unwrap_or(&[])
}

/// Lists every match/question visible to the team. The manager API takes the raw JWT
/// (no "Bearer " prefix). Practice questions have no `question_data.game_id`: the
/// question id itself is the game id.
pub fn vn_list_games(base_url: &str, token: &str) -> Result<Vec<VnGame>, ApiError> {
    let mut mgr = HttpCore::new(base_url, Some(("Authorization".to_string(), token.to_string())), 0);
    let matches = mgr.request_json("GET", "/manager/api/match", None)?.unwrap_or(JsonVal::Null);
    let mut out = Vec::new();
    for m in json_data_list(&matches) {
        let Some(match_id) = m.get("id").and_then(|v| v.as_i64()) else { continue };
        let match_name = m.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let is_practice = m.get("is_practice").and_then(|v| v.as_bool()).unwrap_or(false);
        let active = m.get("is_active").and_then(|v| v.as_bool()).unwrap_or(false);
        let path = format!("/manager/api/question?match%5Beq_id%5D={}", match_id);
        let qs = mgr.request_json("GET", &path, None)?.unwrap_or(JsonVal::Null);
        for q in json_data_list(&qs) {
            let Some(qid) = q.get("id").and_then(|v| v.as_str()) else { continue };
            let qdata = match q.get("question_data") {
                Some(JsonVal::Str(s)) => parse_json(s).ok(),
                Some(v) => Some(v.clone()),
                None => None,
            };
            let game_id = qdata
                .as_ref()
                .and_then(|d| d.get("game_id"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(qid);
            out.push(VnGame {
                match_id,
                match_name: match_name.clone(),
                is_practice,
                active,
                name: q.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                game_id: game_id.to_string(),
            });
        }
    }
    Ok(out)
}

/// Picks the game named `name` (case-insensitive). On ambiguity prefers active matches,
/// then practice matches when `prefer_practice`.
pub fn vn_pick_game<'a>(games: &'a [VnGame], name: &str, prefer_practice: bool) -> Option<&'a VnGame> {
    games
        .iter()
        .filter(|g| g.name.eq_ignore_ascii_case(name) || g.game_id == name)
        .max_by_key(|g| (g.active, g.is_practice == prefer_practice))
}

/// HTTP status of `GET /api/game/config` (200 = open, 404 = deleted, ...); 0 on transport error.
pub fn vn_game_status(base_url: &str, token: &str, game_id: &str) -> u16 {
    let mut http = HttpCore::new(base_url, Some(("Authorization".to_string(), format!("Bearer {}", token))), 0);
    let path = format!("/api/game/config?game_id={}", url_encode_component(game_id));
    http.request_raw("GET", &path, None).map(|(s, _)| s).unwrap_or(0)
}

/// `POST /api/game/practice/reset` so a finished practice game can be replayed.
pub fn vn_practice_reset(base_url: &str, token: &str, game_id: &str) -> Result<(), ApiError> {
    let mut http = HttpCore::new(base_url, Some(("Authorization".to_string(), format!("Bearer {}", token))), 0);
    let body = JsonVal::Obj(vec![("game_id".to_string(), JsonVal::Str(game_id.to_string()))]);
    http.request_json("POST", "/api/game/practice/reset", Some(&body)).map(|_| ())
}

impl MatchServerApi for VnServerClient {
    fn next_plan_request_at(&self) -> Instant {
        self.http.next_request_at()
    }
    fn set_plan_deadline(&mut self, deadline: Option<Instant>) {
        self.http.plan_deadline = deadline;
    }
    fn mode(&self) -> MatchMode {
        self.mode
    }

    fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> {
        let path = format!("/api/game/config?game_id={}", self.encoded_game_id);
        self.http.get_optional_json(&path)
    }

    fn submit_kinds(&mut self, kinds: &[i32]) -> Result<(), ApiError> {
        let body = JsonVal::Obj(vec![
            ("game_id".to_string(), JsonVal::Str(self.game_id.clone())),
            ("types".to_string(), kinds_to_json(kinds)),
        ]);
        let serialized = to_json_string(&body);
        let (status, resp_bytes) = self.http.request_raw(
            "POST",
            "/api/game/agent-types",
            Some(serialized.as_bytes()),
        )?;
        let text = String::from_utf8_lossy(&resp_bytes);
        let trimmed = text.trim();
        if (400..=499).contains(&status) && status != 408 && status != 429 {
            return Err(ApiError::PlanRejected(format!("HTTP {}: {}", status, trimmed)));
        }
        if !(200..=299).contains(&status) {
            return Err(ApiError::HttpStatus(status, trimmed.to_string()));
        }
        Ok(())
    }

    fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
        let path = format!("/api/game/day?game_id={}", self.encoded_game_id);
        self.http.get_optional_json(&path)
    }

    fn submit_plan(&mut self, day: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
        let path = self.action_path();
        let body = JsonVal::Obj(vec![
            ("game_id".to_string(), JsonVal::Str(self.game_id.clone())),
            ("day".to_string(), JsonVal::Num(day as f64)),
            ("actions".to_string(), wire_actions_to_json(actions)),
        ]);
        match self.http.request_json("POST", path, Some(&body))? {
            Some(val) => {
                if val.as_obj().is_some() {
                    let rejected = val.get("valid").and_then(|v| v.as_bool()) == Some(false)
                        || val.get("accepted").and_then(|v| v.as_bool()) == Some(false)
                        || val.get("ok").and_then(|v| v.as_bool()) == Some(false)
                        || val.get("revision").and_then(|v| v.as_i64()).unwrap_or(0) < 0;
                    if rejected {
                        return Err(ApiError::PlanRejected(to_json_string(&val)));
                    }
                }
                Ok(val)
            }
            None => Ok(JsonVal::Null),
        }
    }

    fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> {
        let path = format!("/api/game/result?game_id={}", self.encoded_game_id);
        self.http.get_optional_json(&path)
    }
}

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
    let fast_roles = std::env::var_os("HEXUDON_ONLINE_FAST_ROLES")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        || alloc_budget_ms < 40.0;
    let alloc_deadline = if fast_roles && rem_window_ms >= 100.0 {
        (Instant::now() + Duration::from_millis(25)).min(role_window_deadline)
    } else {
        Instant::now() + Duration::from_secs_f64(alloc_budget_ms / 1000.0)
    };
    let alloc_t0 = Instant::now();
    let mut kinds = crate::roles::allocate_fleet_roles_online(
        &cfg,
        alloc_deadline,
        threads.max(1),
        fast_roles,
    );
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
                thread::sleep(bound_poll_delay(day_poll_delay(poll_dur, Instant::now(), next_day_open)));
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
            thread::sleep(bound_poll_delay(day_poll_delay(poll_dur, Instant::now(), next_day_open)));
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
                    let fb_trace = simulate_day_trace(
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
                        &fb_trace,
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

        // Run the search while the live client waits for its first submission to be acknowledged.
        // The API stays on the caller thread and retains its existing request pacing.
        let optimize = || {
            let start = Instant::now();
            let rem_ms = soft_deadline.saturating_duration_since(start).as_secs_f64() * 1_000.0;
            if !model_ready || rem_ms < 40.0 {
                return (None, 0.0);
            }
            let day_seed = 2026u64.wrapping_add((day as u64).wrapping_mul(97));
            let summary = solve_day_matheuristic(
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
                    deadline: Some(soft_deadline),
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
                Some((p2_score, summary.plan))
            } else {
                None
            };
            (validated, start.elapsed().as_secs_f64() * 1_000.0)
        };
        let (scored_upgrade, optimize_ms) = if mode == MatchMode::Live {
            thread::scope(|scope| {
                let search = scope.spawn(optimize);
                submit_initial(api);
                search.join().expect("day solver worker panicked")
            })
        } else {
            optimize()
        };
        let p2_better = scored_upgrade.and_then(|(score, plan)| {
            (!uncertain_submission
                && (score > base_score || (mode == MatchMode::Live && accepted_plan.is_none())))
                .then_some(plan)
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
            let mut candidates: Vec<FlatPlan> = Vec::with_capacity(3);
            if let Some(better_plan) = p2_better {
                candidates.push(better_plan);
            }
            candidates.push(p1_plan);
            candidates.push(emergency_plan.clone());
            let has_upgrade = candidates.len() == 3;
            for (i, cand) in candidates.into_iter().enumerate() {
                if Instant::now() >= hard_deadline {
                    break;
                }
                let wire_cand = encode_wire_plan(na, &cand);
                match submit_with_retry(api, day, &wire_cand, hard_deadline, verbose) {
                    Ok(val) => {
                        submissions_per_day[day_usize] += 1;
                        last_ack = Some(Instant::now());
                        last_accepted_revision = extract_server_revision(&val);
                        accepted_upgrade = has_upgrade && i == 0;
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
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct AuditLiveApi {
        agent_snapshots: VecDeque<&'static str>,
        ends_at: f64,
        errors: VecDeque<ApiError>,
        attempts: Vec<Vec<Vec<i32>>>,
        deadline: Option<Instant>,
        first_budget: Option<Duration>,
    }

    impl AuditLiveApi {
        const AGENTS: &'static str = r#", "agents":[{"pos":0,"fuel":10,"kind":0}]"#;

        fn new(seconds_until_end: f64, agent_snapshots: Vec<&'static str>, errors: Vec<ApiError>) -> Self {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
            Self {
                agent_snapshots: agent_snapshots.into(),
                ends_at: now + seconds_until_end,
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
            let raw = format!(r#"{{"day":0,"endsAt":{},"traffics":[]{} }}"#, self.ends_at, agents);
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
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use crate::sim::TrafficTracker;
    use crate::wire::{decode_wire_plan, MatchConfig};

    fn make_loopback_12x12_config_json() -> String {
        // 12x12 hex grid (wire codes: 0=PLAIN, 1=ROAD, 2=MOUNTAIN, 3=POND).
        // 3 agents, fuelLimits=500 (>= 2 * 160 so all 3 are patrols), 10 spots (stocks=3 each = 30 Udons/day).
        // Phase 1 Blitz seeder caps extra packing at ns=10 (<= 20 Udons/day), while Phase 2 solve_day_full
        // sweeps ~26..30 Udons/day, strictly upgrading Phase 1 on both Day 0 and Day 1.
        r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [80, 80],
          "fuelLimits": 500,
          "players": 2,
          "busyThreshold": 2,
          "jammedThreshold": 4,
          "agents": [0, 5, 11],
          "spots": [
            {"pos": 14, "brand": 0, "stocks": 3},
            {"pos": 18, "brand": 1, "stocks": 3},
            {"pos": 22, "brand": 2, "stocks": 3},
            {"pos": 38, "brand": 3, "stocks": 3},
            {"pos": 44, "brand": 4, "stocks": 3},
            {"pos": 62, "brand": 5, "stocks": 3},
            {"pos": 77, "brand": 6, "stocks": 3},
            {"pos": 98, "brand": 7, "stocks": 3},
            {"pos": 112, "brand": 8, "stocks": 3},
            {"pos": 128, "brand": 9, "stocks": 3}
          ],
          "map": {
            "width": 12,
            "height": 12,
            "cells": [
              [0, 1, 1, 0, 0, 0, 1, 1, 0, 0, 0, 0],
              [0, 0, 0, 0, 1, 1, 0, 0, 0, 1, 0, 0],
              [0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2],
              [0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0],
              [1, 1, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0],
              [0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0],
              [0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0],
              [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0],
              [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0],
              [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3]
            ]
          }
        }"#
        .to_string()
    }

    struct MockHttpReq {
        method: String,
        target: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl MockHttpReq {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }
    }

    fn read_mock_req(stream: &mut TcpStream) -> Option<MockHttpReq> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let mut buf = Vec::with_capacity(2048);
        let mut tmp = [0u8; 1024];
        let hdr_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return None,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        };
        let hdr_str = String::from_utf8_lossy(&buf[..hdr_end]);
        let mut lines = hdr_str.split("\r\n");
        let req_line = lines.next()?;
        let mut parts = req_line.split_whitespace();
        let method = parts.next()?.to_string();
        let target = parts.next()?.to_string();
        let mut headers = Vec::new();
        let mut content_len = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let kt = k.trim().to_string();
                let vt = v.trim().to_string();
                if kt.eq_ignore_ascii_case("content-length") {
                    content_len = vt.parse::<usize>().unwrap_or(0);
                }
                headers.push((kt, vt));
            }
        }
        let body_start = hdr_end + 4;
        while buf.len() < body_start + content_len {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        let end = (body_start + content_len).min(buf.len());
        let body = String::from_utf8_lossy(&buf[body_start..end]).to_string();
        Some(MockHttpReq {
            method,
            target,
            headers,
            body,
        })
    }

    fn write_mock_resp(
        stream: &mut TcpStream,
        status: u16,
        reason: &str,
        body: &str,
        chunked: bool,
    ) {
        let bytes = body.as_bytes();
        if chunked {
            let mid = bytes.len() / 2;
            let c1 = &bytes[..mid];
            let c2 = &bytes[mid..];
            let hdr = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                status, reason
            );
            let _ = stream.write_all(hdr.as_bytes());
            if !c1.is_empty() {
                let _ = write!(stream, "{:X};ext=1\r\n", c1.len());
                let _ = stream.write_all(c1);
                let _ = stream.write_all(b"\r\n");
            }
            if !c2.is_empty() {
                let _ = write!(stream, "{:X}\r\n", c2.len());
                let _ = stream.write_all(c2);
                let _ = stream.write_all(b"\r\n");
            }
            let _ = stream.write_all(b"0\r\n\r\n");
        } else {
            let hdr = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                status,
                reason,
                bytes.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.write_all(bytes);
        }
        let _ = stream.flush();
    }

    struct LoopbackServer {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl LoopbackServer {
        fn spawn<F>(handler: F) -> Self
        where
            F: Fn(MockHttpReq, &mut TcpStream) + Send + Sync + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let addr = listener.local_addr().expect("local_addr");
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let handler = Arc::new(handler);
            let handle = thread::spawn(move || {
                for incoming in listener.incoming() {
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(mut stream) = incoming {
                        if stop_bg.load(Ordering::SeqCst) {
                            break;
                        }
                        if let Some(req) = read_mock_req(&mut stream) {
                            handler(req, &mut stream);
                        }
                    }
                }
            });
            Self {
                addr,
                stop,
                handle: Some(handle),
            }
        }

        fn base_url(&self) -> String {
            format!("http://{}", self.addr)
        }
    }

    impl Drop for LoopbackServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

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

    fn build_day_json(
        day: i32,
        cells: &[i32],
        fuels: &[i32],
        kinds: &[i32],
        road_state: &[i32],
        ends_at: Option<f64>,
    ) -> String {
        let agents: Vec<JsonVal> = (0..cells.len())
            .map(|a| {
                JsonVal::Obj(vec![
                    ("pos".to_string(), JsonVal::Num(cells[a] as f64)),
                    ("fuel".to_string(), JsonVal::Num(fuels[a] as f64)),
                    ("kind".to_string(), JsonVal::Num(kinds[a] as f64)),
                ])
            })
            .collect();
        let traffics: Vec<JsonVal> = road_state
            .iter()
            .enumerate()
            .filter(|&(_, &st)| st > 0)
            .map(|(pos, &st)| {
                JsonVal::Obj(vec![
                    ("pos".to_string(), JsonVal::Num(pos as f64)),
                    ("status".to_string(), JsonVal::Num(st as f64)),
                ])
            })
            .collect();
        let mut fields = vec![
            ("day".to_string(), JsonVal::Num(day as f64)),
            ("agents".to_string(), JsonVal::Arr(agents)),
            ("traffics".to_string(), JsonVal::Arr(traffics)),
            ("others".to_string(), JsonVal::Arr(Vec::new())),
        ];
        if let Some(end) = ends_at {
            fields.push(("endsAt".into(), JsonVal::Num(end)));
        }
        to_json_string(&JsonVal::Obj(fields))
    }

    fn parse_wire_actions_json(val: &JsonVal) -> Vec<Vec<i32>> {
        val.as_arr()
            .expect("actions outer array")
            .iter()
            .map(|row| {
                row.as_arr()
                    .expect("agent action array")
                    .iter()
                    .map(|x| x.as_i32().expect("int action"))
                    .collect()
            })
            .collect()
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

    fn single_day_12x12_cfg_str() -> String {
        let mut cfg_val = parse_json(&make_loopback_12x12_config_json()).unwrap();
        if let JsonVal::Obj(ref mut pairs) = cfg_val {
            for (k, v) in pairs.iter_mut() {
                if k == "daySeconds" {
                    *v = JsonVal::Arr(vec![JsonVal::Num(30.0)]);
                } else if k == "daySteps" {
                    *v = JsonVal::Arr(vec![JsonVal::Num(80.0)]);
                }
            }
        }
        to_json_string(&cfg_val)
    }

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
}
