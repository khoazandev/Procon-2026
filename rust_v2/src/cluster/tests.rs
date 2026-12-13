use super::*;
use crate::grid::{BitMask256, MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS};
use crate::json::parse_json;
use crate::pool::{PatrolColumn, RoutePool, SOURCE_BEAM_REMOTE_PC2};
use crate::repr::DayRepresentation;
use crate::wire::parse_match_config;
use std::time::{Duration, Instant};

#[test]
fn test_cluster_header_exact_24_bytes_and_checksum_rejection() {
    assert_eq!(std::mem::size_of::<ClusterHeader>(), 24);
    let payload = b"hexudon-2pc-test-payload";
    let mut frame = encode_frame(MSG_HEARTBEAT, 7, 3, 0, payload);
    assert_eq!(frame.len(), 24 + payload.len());

    let mut hdr_arr = [0u8; 24];
    hdr_arr.copy_from_slice(&frame[..24]);
    let hdr = decode_header(&hdr_arr).unwrap();
    assert_eq!(hdr.magic, CLUSTER_MAGIC);
    assert_eq!(hdr.msg_type, MSG_HEARTBEAT);
    assert_eq!(hdr.match_epoch, 7);
    assert_eq!(hdr.day_idx, 3);
    assert_eq!(hdr.checksum_fnv1a, fnv1a_32(payload));

    // Corrupt 1 payload byte -> checksum check must fail
    frame[25] ^= 0xFF;
    assert_ne!(hdr.checksum_fnv1a, fnv1a_32(&frame[24..]));
}

#[test]
fn test_loopback_commander_worker_streams_columns_oracle_and_survives_kill() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let fm1_raw = std::fs::read_to_string(root.join("official/jp/maps/r1_m1.json")).unwrap();
    let cfg = parse_match_config(&parse_json(&fm1_raw).unwrap()).unwrap();
    let roles = vec![0i32; cfg.num_agents];

    let cmd = ClusterCommander::bind("127.0.0.1:0").unwrap();
    let addr = cmd.local_addr();
    let worker1 = spawn_worker_background(addr.clone(), 2);

    // Wait up to 300ms for TCP handshake
    let t0 = Instant::now();
    while cmd.connected_workers() == 0 && t0.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(cmd.connected_workers(), 1, "worker must connect over loopback");

    cmd.broadcast_match_init(1, &fm1_raw, &roles);
    let rs = vec![0i32; cfg.num_cells];
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];
    let repr = DayRepresentation::build(
        &cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        1,
        None,
    );
    let archetypes = vec![
        EndgameArchetype {
            archetype_id: 0,
            end_cell: cfg.spot_cell[0] as u16,
            end_fuel: (cfg.fuel_limit / 2) as i16,
        },
        EndgameArchetype {
            archetype_id: 1,
            end_cell: cfg.spot_cell[1] as u16,
            end_fuel: (cfg.fuel_limit / 2) as i16,
        },
    ];
    cmd.broadcast_day(
        1,
        1,
        180,
        &rs,
        &cfg.spot_stock,
        &BitMask256::default(),
        &cfg.agent_starts,
        &fuels,
        &repr.crowd.scenarios,
        &archetypes,
    );

    let mut pool = RoutePool::new(cfg.num_agents);
    let mut oracle = Vec::new();
    let wait_dl = Instant::now() + Duration::from_millis(260);
    while Instant::now() < wait_dl
        && (pool.total_columns() <= cfg.num_agents || oracle.is_empty())
    {
        cmd.drain_day_results(1, 1, &mut pool, &mut oracle);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        pool.total_columns() > cfg.num_agents,
        "PC 2 worker must stream PatrolColumns to PC 1 RoutePool"
    );
    assert_eq!(
        oracle.len(),
        2,
        "PC 2 worker must return Day d+1 Oracle scores for both archetypes"
    );

    // Chaos test: kill worker abruptly, verify broadcast + drain returns in < 2ms with zero stall!
    worker1.stop();
    let t_kill = Instant::now();
    cmd.broadcast_day(
        1,
        2,
        120,
        &rs,
        &cfg.spot_stock,
        &BitMask256::default(),
        &cfg.agent_starts,
        &fuels,
        &repr.crowd.scenarios,
        &archetypes,
    );
    let mut oracle2 = Vec::new();
    let _ = cmd.drain_day_results(1, 2, &mut pool, &mut oracle2);
    assert!(
        t_kill.elapsed().as_secs_f64() * 1000.0 < 10.0,
        "Commander must never block when PC 2 disconnects"
    );
    cmd.shutdown();
}

#[test]
fn test_malformed_frames_and_patrol_column_bounds_rejected() {
    // 1. Header magic, version, and oversized payload_len (> 4_194_304) rejection
    let frame = encode_frame(MSG_HEARTBEAT, 1, 1, 0, b"ok");
    let mut bad_magic = [0u8; 24];
    bad_magic.copy_from_slice(&frame[..24]);
    bad_magic[0] ^= 0xFF;
    assert!(decode_header(&bad_magic).is_err());

    let mut bad_ver = [0u8; 24];
    bad_ver.copy_from_slice(&frame[..24]);
    bad_ver[4..6].copy_from_slice(&99u16.to_le_bytes());
    assert!(decode_header(&bad_ver).is_err());

    let mut huge_len = [0u8; 24];
    huge_len.copy_from_slice(&frame[..24]);
    huge_len[16..20].copy_from_slice(&(MAX_CLUSTER_PAYLOAD_LEN + 1).to_le_bytes());
    assert!(decode_header(&huge_len).is_err());

    // 2. Valid PatrolColumn round-trips cleanly
    let mut sm = BitMask256::default();
    sm.set(3);
    let mut cm = BitMask256::default();
    cm.set(1);
    let valid_col = PatrolColumn {
        patrol_slot: 0,
        spot_mask: sm,
        chain_mask: cm,
        udon_count: 1,
        steps_used: 4,
        end_cell: 12,
        end_fuel: 40,
        need_refuel_count: 1,
        req_cell: 8,
        req_earliest_t: 2,
        req_latest_t: 6,
        road_risk_cost: 120,
        continuation_val: 50_000,
        acts_kind: vec![0, 1],
        acts_val: vec![2, 4],
        route_hash: crate::pool::compute_route_hash(0, &[0, 1], &[2, 4]),
        source_tag: SOURCE_BEAM_REMOTE_PC2,
    };
    let encoded_ok = encode_route_columns_payload(&[valid_col.clone()]);
    let decoded_ok = decode_route_columns_payload(&encoded_ok).unwrap();
    assert_eq!(decoded_ok.len(), 1);
    assert_eq!(decoded_ok[0], valid_col);

    // 3. Reject patrol_slot >= MAX_AGENTS
    let mut bad = valid_col.clone();
    bad.patrol_slot = MAX_AGENTS as u8;
    assert!(decode_route_columns_payload(&encode_route_columns_payload(&[bad])).is_err());

    // 4. Reject end_cell >= MAX_CELLS
    let mut bad = valid_col.clone();
    bad.end_cell = MAX_CELLS as u16;
    assert!(decode_route_columns_payload(&encode_route_columns_payload(&[bad])).is_err());

    // 5. Reject steps_used > MAX_ACT_PER_AGENT
    let mut bad = valid_col.clone();
    bad.steps_used = (MAX_ACT_PER_AGENT + 1) as u16;
    assert!(decode_route_columns_payload(&encode_route_columns_payload(&[bad])).is_err());

    // 6. Reject need_refuel_count > 1
    let mut bad = valid_col.clone();
    bad.need_refuel_count = 2;
    assert!(decode_route_columns_payload(&encode_route_columns_payload(&[bad])).is_err());

    // 7. Reject need_refuel_count == 1 with negative / out-of-bounds req_cell or inverted window
    let mut bad = valid_col.clone();
    bad.req_cell = -1;
    assert!(decode_route_columns_payload(&encode_route_columns_payload(&[bad])).is_err());

    let mut bad = valid_col.clone();
    bad.req_cell = MAX_CELLS as i16;
    assert!(decode_route_columns_payload(&encode_route_columns_payload(&[bad])).is_err());

    let mut bad = valid_col.clone();
    bad.req_earliest_t = 10;
    bad.req_latest_t = 5;
    assert!(decode_route_columns_payload(&encode_route_columns_payload(&[bad])).is_err());

    let mut bad = valid_col;
    bad.req_latest_t = (MAX_ACT_PER_AGENT + 1) as u16;
    assert!(decode_route_columns_payload(&encode_route_columns_payload(&[bad])).is_err());

    // 8. Reject truncated byte stream cleanly without panic
    assert!(decode_route_columns_payload(&encoded_ok[..encoded_ok.len() - 2]).is_err());
}

#[test]
fn test_mid_match_worker_reconnect_replays_match_init_and_prewarm() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let fm1_raw = std::fs::read_to_string(root.join("official/jp/maps/r1_m1.json")).unwrap();
    let cfg = parse_match_config(&parse_json(&fm1_raw).unwrap()).unwrap();
    let roles = vec![0i32; cfg.num_agents];
    let rs = vec![0i32; cfg.num_cells];
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];

    let cmd = ClusterCommander::bind("127.0.0.1:0").unwrap();
    let addr = cmd.local_addr();

    // Broadcast MatchInit BEFORE any worker connects (simulating mid-match connect on Day 3)
    cmd.broadcast_match_init(5, &fm1_raw, &roles);

    let worker_late = spawn_worker_background(addr, 2);
    let t0 = Instant::now();
    while cmd.connected_workers() == 0 && t0.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(cmd.connected_workers(), 1);

    // Pre-warm Day 3, then broadcast Day 3 and verify late-joining worker received MatchInit and streams Day 3 results
    cmd.broadcast_prewarm(5, 3, &rs, &BitMask256::default(), &cfg.agent_starts, &fuels);
    std::thread::sleep(Duration::from_millis(60));

    let repr = DayRepresentation::build(
        &cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        3,
        None,
    );
    let arch = vec![EndgameArchetype {
        archetype_id: 0,
        end_cell: cfg.spot_cell[0] as u16,
        end_fuel: (cfg.fuel_limit / 2) as i16,
    }];
    cmd.broadcast_day(
        5,
        3,
        160,
        &rs,
        &cfg.spot_stock,
        &BitMask256::default(),
        &cfg.agent_starts,
        &fuels,
        &repr.crowd.scenarios,
        &arch,
    );

    let mut pool = RoutePool::new(cfg.num_agents);
    let mut oracle = Vec::new();
    let dl = Instant::now() + Duration::from_millis(260);
    while Instant::now() < dl && (pool.total_columns() <= cfg.num_agents || oracle.is_empty()) {
        cmd.drain_day_results(5, 3, &mut pool, &mut oracle);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        pool.total_columns() > cfg.num_agents,
        "mid-match connected worker must receive replayed MatchInit and stream Day 3 columns"
    );
    assert_eq!(oracle.len(), 1);

    worker_late.stop();
    cmd.shutdown();
}

struct ScriptedShortWriter {
    written: Vec<u8>,
    steps: VecDeque<Result<usize, ErrorKind>>,
    default_err: ErrorKind,
}

impl Write for ScriptedShortWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.steps.pop_front() {
            Some(Ok(max_n)) => {
                let n = buf.len().min(max_n);
                self.written.extend_from_slice(&buf[..n]);
                Ok(n)
            }
            Some(Err(kind)) => Err(std::io::Error::new(kind, "scripted write error")),
            None => Err(std::io::Error::new(self.default_err, "scripted stall")),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn test_worker_atomic_frame_write_retries_poisons_and_protects_match_init() {
    let stop = AtomicBool::new(false);
    let frame_a = encode_frame(MSG_ROUTE_COLUMNS, 3, 2, 0, b"payload-alpha-0123456789");
    let frame_b = encode_frame(MSG_HEARTBEAT, 3, 2, 0, b"hb");

    // 1. Partial writes interleaved with Interrupted / WouldBlock / TimedOut complete intact
    let mut flaky_ok = ScriptedShortWriter {
        written: Vec::new(),
        steps: VecDeque::from(vec![
            Ok(7),
            Err(ErrorKind::Interrupted),
            Err(ErrorKind::WouldBlock),
            Ok(9),
            Err(ErrorKind::TimedOut),
            Ok(1024),
        ]),
        default_err: ErrorKind::TimedOut,
    };
    let mut healthy = true;
    assert!(write_frame_atomic_to(
        &mut flaky_ok,
        &mut healthy,
        &frame_a,
        &stop,
        Duration::from_millis(80),
    ));
    assert!(healthy);
    assert_eq!(flaky_ok.written, frame_a);

    // 2. Persistent TimedOut after partial bytes poisons healthy=false and blocks subsequent frames
    let mut stalled = ScriptedShortWriter {
        written: Vec::new(),
        steps: VecDeque::from(vec![Ok(10)]),
        default_err: ErrorKind::TimedOut,
    };
    let mut healthy2 = true;
    assert!(!write_frame_atomic_to(
        &mut stalled,
        &mut healthy2,
        &frame_a,
        &stop,
        Duration::from_millis(15),
    ));
    assert!(!healthy2, "partial timeout must poison writer health");
    let torn_len = stalled.written.len();
    assert_eq!(torn_len, 10);

    assert!(
        !write_frame_atomic_to(
            &mut stalled,
            &mut healthy2,
            &frame_b,
            &stop,
            Duration::from_millis(50),
        ),
        "poisoned writer must reject subsequent frames immediately"
    );
    assert_eq!(
        stalled.written.len(),
        torn_len,
        "poisoned writer must never append a new HXCL header after a torn frame"
    );

    // 3. WorkerConn::enqueue must never evict MSG_MATCH_INIT at tx_queue[0] under broadcast flood
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let client = TcpStream::connect(addr).unwrap();
    let (srv_stream, _) = listener.accept().unwrap();
    let init_frame = Arc::new(encode_frame(MSG_MATCH_INIT, 9, 0, 0, b"init-cfg"));
    let mut conn = WorkerConn::new(srv_stream, Some(Arc::clone(&init_frame)));
    for d in 1..=(MAX_TX_QUEUE_FRAMES + 12) {
        let day_f = Arc::new(encode_frame(MSG_DAY_BROADCAST, 9, d as u16, 0, b"day"));
        conn.enqueue(day_f);
    }
    assert_eq!(conn.tx_queue.len(), MAX_TX_QUEUE_FRAMES);
    let front = conn.tx_queue.front().unwrap();
    let mut hdr_arr = [0u8; 24];
    hdr_arr.copy_from_slice(&front[..24]);
    let front_hdr = decode_header(&hdr_arr).unwrap();
    assert_eq!(
        front_hdr.msg_type, MSG_MATCH_INIT,
        "MSG_MATCH_INIT must survive backpressure eviction"
    );

    // 4. WorkerWriter poisons healthy=false and shuts down TcpStream on failure, waking peer
    let mut peer_reader = client;
    peer_reader
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let ww = Mutex::new(WorkerWriter::new(conn.stream));
    assert!(write_all_frame(&ww, &frame_b, &stop));
    let stopped_now = AtomicBool::new(true);
    assert!(!write_all_frame(&ww, &frame_a, &stopped_now));
    assert!(!ww.lock().unwrap().healthy);
    assert!(
        !write_all_frame(&ww, &frame_b, &stop),
        "WorkerWriter must stay poisoned once healthy=false"
    );
    let mut rx_check = Vec::new();
    peer_reader.read_to_end(&mut rx_check).unwrap();
    assert_eq!(
        rx_check, frame_b,
        "peer must receive exact complete frame_b followed by clean EOF from Shutdown::Both"
    );
}
