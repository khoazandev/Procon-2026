use super::*;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

mod audit_live;
mod loopback_e2e;
mod ack_parity;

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
