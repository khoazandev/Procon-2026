use super::*;

pub(super) fn url_encode_component(input: &str) -> String {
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

pub(super) fn parse_http_url(full_url: &str) -> Result<(String, u16, String, String), ApiError> {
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

pub(super) fn read_some(stream: &mut TcpStream, buf: &mut [u8]) -> Result<usize, ApiError> {
    loop {
        match stream.read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(ApiError::Transport(format!("socket read error: {}", e))),
        }
    }
}

pub(super) fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((pos, pos + 4));
    }
    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        return Some((pos, pos + 2));
    }
    None
}

pub(super) fn find_crlf(buf: &[u8], start: usize) -> Option<(usize, usize)> {
    let slice = &buf[start..];
    if let Some(rel) = slice.windows(2).position(|w| w == b"\r\n") {
        return Some((start + rel, start + rel + 2));
    }
    if let Some(rel) = slice.iter().position(|&b| b == b'\n') {
        return Some((start + rel, start + rel + 1));
    }
    None
}

pub(super) fn read_chunked_body(stream: &mut TcpStream, initial: &[u8], deadline: Option<Instant>) -> Result<Vec<u8>, ApiError> {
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

pub(super) fn send_http_tcp(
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

pub(super) fn parse_curl_stdout(stdout: &[u8], stderr: &[u8], exit_ok: bool) -> Result<(u16, Vec<u8>), ApiError> {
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

pub(super) fn interpret_curl_result(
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

pub(super) fn send_http_curl(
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

pub(super) fn request_timeout_before_send(deadline: Option<Instant>, cap: Duration) -> Result<Duration, ApiError> {
    let timeout = deadline.map_or(cap, |end| cap.min(end.saturating_duration_since(Instant::now())));
    if timeout.is_zero() {
        Err(ApiError::SubmissionWindowClosed)
    } else {
        Ok(timeout)
    }
}

pub(super) fn request_timeout(deadline: Option<Instant>, cap: Duration) -> Result<Duration, ApiError> {
    let timeout = deadline.map_or(cap, |end| cap.min(end.saturating_duration_since(Instant::now())));
    if timeout.is_zero() {
        Err(ApiError::Transport("request deadline elapsed".to_string()))
    } else {
        Ok(timeout)
    }
}

pub(super) fn send_http_request_with_deadline(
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

pub(super) struct HttpCore {
    pub(super) base_url: String,
    pub(super) auth_header: Option<(String, String)>,
    pub(super) min_interval: Duration,
    pub(super) last_req: Option<Instant>,
    pub(super) plan_deadline: Option<Instant>,
    pub(super) intended_day: Option<i32>,
}

impl HttpCore {
    pub(super) fn new(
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

    pub(super) fn throttle(&mut self) {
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

    pub(super) fn next_request_at(&self) -> Instant {
        self.last_req.and_then(|last| last.checked_add(self.min_interval)).unwrap_or_else(Instant::now)
    }

    pub(super) fn request_raw(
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

    pub(super) fn request_json(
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

    pub(super) fn get_optional_json(&mut self, path: &str) -> Result<Option<JsonVal>, ApiError> {
        match self.request_json("GET", path, None) {
            Ok(opt) => Ok(opt),
            Err(ApiError::NotOpenYet) => Ok(None),
            Err(e) => Err(e),
        }
    }
}
