use super::*;

// ======================= CORE i5 WORKER & ORACLE (PC 2) =======================

pub(super) struct MatchSession {
    pub(super) match_epoch: u32,
    pub(super) cfg: MatchConfig,
    pub(super) roles: Vec<i32>,
}

pub(super) struct PreWarmCache {
    pub(super) match_epoch: u32,
    pub(super) day_1idx: i32,
    pub(super) road_state: Vec<i32>,
    pub(super) match_chains: BitMask256,
    pub(super) agent_cells: Vec<i32>,
    pub(super) agent_fuels: Vec<i32>,
    pub(super) prob: Option<Box<SolverProblem>>,
    pub(super) repr: Option<Box<DayRepresentation>>,
    pub(super) cols: Vec<PatrolColumn>,
}

pub(super) struct ActiveWorkerJob {
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) handle: JoinHandle<()>,
}

impl ActiveWorkerJob {
    pub(super) fn cancel_and_join(self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.handle.join();
    }
}

pub struct ClusterWorkerHandle {
    pub(super) stop_flag: Arc<AtomicBool>,
    pub(super) active_stream: Arc<Mutex<Option<TcpStream>>>,
    pub(super) join_handle: Option<JoinHandle<()>>,
}

impl ClusterWorkerHandle {
    pub fn stop(mut self) {
        self.stop_inner();
    }

    pub(super) fn stop_inner(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.active_stream.lock() {
            if let Some(s) = g.take() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for ClusterWorkerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

pub fn spawn_worker_background(
    connect_addr: String,
    worker_threads: usize,
) -> ClusterWorkerHandle {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let active_stream = Arc::new(Mutex::new(Option::<TcpStream>::None));
    let stop_bg = Arc::clone(&stop_flag);
    let stream_bg = Arc::clone(&active_stream);
    let eff_threads = resolve_worker_threads(worker_threads);

    let join_handle = thread::Builder::new()
        .name("hxcl-worker-main".to_string())
        .spawn(move || {
            let _ = worker_reconnect_loop(&connect_addr, eff_threads, stop_bg, stream_bg);
        })
        .ok();

    ClusterWorkerHandle {
        stop_flag,
        active_stream,
        join_handle,
    }
}

pub fn run_worker_blocking(connect_addr: &str, worker_threads: usize) -> Result<(), String> {
    let trimmed = connect_addr.trim();
    if trimmed.is_empty() {
        return Err("connect_addr must not be empty".to_string());
    }
    let normalized = normalize_addr_str(trimmed);
    let _ = resolve_ordered_socket_addrs(&normalized)?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let active_stream = Arc::new(Mutex::new(Option::<TcpStream>::None));
    let eff_threads = resolve_worker_threads(worker_threads);
    worker_reconnect_loop(&normalized, eff_threads, stop_flag, active_stream)
}

pub(super) fn resolve_worker_threads(worker_threads: usize) -> usize {
    if worker_threads > 0 {
        worker_threads
    } else {
        thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .max(1)
    }
}

pub(super) fn normalize_addr_str(addr: &str) -> String {
    let trimmed = addr.trim();
    if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{}:{}", trimmed, DEFAULT_CLUSTER_PORT)
    }
}

pub(super) fn resolve_ordered_socket_addrs(addr: &str) -> Result<Vec<SocketAddr>, String> {
    let iter = addr
        .to_socket_addrs()
        .map_err(|e| format!("invalid cluster address '{}': {}", addr, e))?;
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for sa in iter {
        if sa.is_ipv4() {
            v4.push(sa);
        } else {
            v6.push(sa);
        }
    }
    v4.extend(v6);
    if v4.is_empty() {
        return Err(format!("resolved zero socket addresses for '{}'", addr));
    }
    Ok(v4)
}

pub(super) fn sleep_interruptible(total: Duration, stop_flag: &AtomicBool) {
    let dl = Instant::now() + total;
    while !stop_flag.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= dl {
            break;
        }
        let chunk = (dl - now).min(Duration::from_millis(10));
        thread::sleep(chunk);
    }
}

pub(super) fn connect_worker_once(addr: &str) -> Option<TcpStream> {
    let normalized = normalize_addr_str(addr);
    let addrs = resolve_ordered_socket_addrs(&normalized).ok()?;
    for sa in addrs {
        if let Ok(stream) = TcpStream::connect_timeout(&sa, Duration::from_millis(250)) {
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(10)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(50)));
            return Some(stream);
        }
    }
    None
}

pub(super) fn worker_reconnect_loop(
    connect_addr: &str,
    worker_threads: usize,
    stop_flag: Arc<AtomicBool>,
    active_stream: Arc<Mutex<Option<TcpStream>>>,
) -> Result<(), String> {
    let mut match_session: Option<Arc<MatchSession>> = None;
    let prewarm_cache: Arc<Mutex<Option<PreWarmCache>>> = Arc::new(Mutex::new(None));

    while !stop_flag.load(Ordering::Relaxed) {
        let Some(stream) = connect_worker_once(connect_addr) else {
            sleep_interruptible(Duration::from_millis(100), &stop_flag);
            continue;
        };

        if let Ok(cloned) = stream.try_clone() {
            if let Ok(mut g) = active_stream.lock() {
                *g = Some(cloned);
            }
        }
        if stop_flag.load(Ordering::Relaxed) {
            let _ = stream.shutdown(Shutdown::Both);
            break;
        }

        run_worker_connected_session(
            stream,
            worker_threads,
            &stop_flag,
            &mut match_session,
            &prewarm_cache,
        );

        if let Ok(mut g) = active_stream.lock() {
            if let Some(s) = g.take() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }

        if !stop_flag.load(Ordering::Relaxed) {
            sleep_interruptible(Duration::from_millis(100), &stop_flag);
        }
    }
    Ok(())
}

pub(super) struct WorkerWriter {
    pub(super) stream: TcpStream,
    pub(super) healthy: bool,
}

impl WorkerWriter {
    pub(super) fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            healthy: true,
        }
    }
}

pub(super) fn write_frame_atomic_to<W: Write>(
    sink: &mut W,
    healthy: &mut bool,
    frame: &[u8],
    stop_flag: &AtomicBool,
    retry_budget: Duration,
) -> bool {
    if !*healthy {
        return false;
    }
    if frame.is_empty() {
        return true;
    }

    let mut offset = 0usize;
    let mut stall_deadline: Option<Instant> = None;

    while offset < frame.len() {
        if stop_flag.load(Ordering::Relaxed) {
            *healthy = false;
            return false;
        }
        match sink.write(&frame[offset..]) {
            Ok(0) => {
                *healthy = false;
                return false;
            }
            Ok(n) => {
                offset += n;
                stall_deadline = None;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                let dl = *stall_deadline.get_or_insert_with(|| Instant::now() + retry_budget);
                let now = Instant::now();
                if stop_flag.load(Ordering::Relaxed) || now >= dl {
                    *healthy = false;
                    return false;
                }
                thread::sleep((dl - now).min(Duration::from_millis(1)));
            }
            Err(_) => {
                *healthy = false;
                return false;
            }
        }
    }
    true
}

pub(super) fn write_all_frame(
    writer: &Mutex<WorkerWriter>,
    frame: &[u8],
    stop_flag: &AtomicBool,
) -> bool {
    let Ok(mut w) = writer.lock() else {
        return false;
    };
    if !w.healthy {
        return false;
    }
    let WorkerWriter {
        ref mut stream,
        ref mut healthy,
    } = *w;
    let ok = write_frame_atomic_to(
        stream,
        healthy,
        frame,
        stop_flag,
        Duration::from_millis(200),
    );
    if !ok {
        *healthy = false;
        let _ = stream.shutdown(Shutdown::Both);
    }
    ok
}

pub(super) fn send_columns_in_batches(
    writer: &Mutex<WorkerWriter>,
    match_epoch: u32,
    day_u16: u16,
    cols: &[PatrolColumn],
    cancel: &AtomicBool,
    stop_flag: &AtomicBool,
) -> bool {
    for chunk in cols.chunks(64) {
        if is_cancelled(cancel, stop_flag) {
            return false;
        }
        let payload = encode_route_columns_payload(chunk);
        let frame = encode_frame(MSG_ROUTE_COLUMNS, match_epoch, day_u16, 0, &payload);
        if !write_all_frame(writer, &frame, stop_flag) {
            return false;
        }
    }
    true
}

pub(super) fn run_worker_connected_session(
    mut reader_stream: TcpStream,
    worker_threads: usize,
    stop_flag: &Arc<AtomicBool>,
    match_session: &mut Option<Arc<MatchSession>>,
    prewarm_cache: &Arc<Mutex<Option<PreWarmCache>>>,
) {
    let Ok(writer_clone) = reader_stream.try_clone() else {
        return;
    };
    let writer = Arc::new(Mutex::new(WorkerWriter::new(writer_clone)));

    let mut rx_buf: Vec<u8> = Vec::with_capacity(16_384);
    let mut rx_pos: usize = 0;
    let mut scratch = vec![0u8; 16_384];
    let mut active_job: Option<ActiveWorkerJob> = None;
    let mut last_hb = Instant::now();

    while !stop_flag.load(Ordering::Relaxed) {
        match reader_stream.read(&mut scratch) {
            Ok(0) => break,
            Ok(n) => {
                let max_buf = MAX_CLUSTER_PAYLOAD_LEN as usize + 65_536;
                if (rx_buf.len() - rx_pos) + n > max_buf {
                    break;
                }
                rx_buf.extend_from_slice(&scratch[..n]);
            }
            Err(e)
                if e.kind() == ErrorKind::WouldBlock
                    || e.kind() == ErrorKind::TimedOut
                    || e.kind() == ErrorKind::Interrupted =>
            {
                if last_hb.elapsed() >= Duration::from_secs(2) {
                    last_hb = Instant::now();
                    let hb = encode_frame(MSG_HEARTBEAT, 0, 0, 0, &[]);
                    if !write_all_frame(&writer, &hb, stop_flag) {
                        break;
                    }
                }
                continue;
            }
            Err(_) => break,
        }

        let mut fatal_err = false;
        while rx_buf.len() - rx_pos >= 24 && !stop_flag.load(Ordering::Relaxed) {
            let mut hdr_arr = [0u8; 24];
            hdr_arr.copy_from_slice(&rx_buf[rx_pos..rx_pos + 24]);
            let Ok(hdr) = decode_header(&hdr_arr) else {
                fatal_err = true;
                break;
            };
            let total_len = 24 + hdr.payload_len as usize;
            if rx_buf.len() - rx_pos < total_len {
                break;
            }
            let payload = &rx_buf[rx_pos + 24..rx_pos + total_len];
            rx_pos += total_len;

            if fnv1a_32(payload) != hdr.checksum_fnv1a {
                continue;
            }

            match hdr.msg_type {
                MSG_MATCH_INIT => {
                    if let Ok((raw_json, mut roles)) = decode_match_init_payload(payload) {
                        if let Ok(jv) = parse_json(&raw_json) {
                            if let Ok(cfg) = parse_match_config(&jv) {
                                if let Some(job) = active_job.take() {
                                    job.cancel_and_join();
                                }
                                if roles.len() < cfg.num_agents {
                                    roles.resize(cfg.num_agents, 0);
                                } else if roles.len() > cfg.num_agents {
                                    roles.truncate(cfg.num_agents);
                                }
                                *match_session = Some(Arc::new(MatchSession {
                                    match_epoch: hdr.match_epoch,
                                    cfg,
                                    roles,
                                }));
                                if let Ok(mut pw) = prewarm_cache.lock() {
                                    *pw = None;
                                }
                            }
                        }
                    }
                }
                MSG_DAY_BROADCAST => {
                    let Some(ref sess) = *match_session else {
                        continue;
                    };
                    if sess.match_epoch != hdr.match_epoch {
                        continue;
                    }
                    let Ok(day_msg) = decode_day_broadcast_payload(payload) else {
                        continue;
                    };
                    if let Some(job) = active_job.take() {
                        job.cancel_and_join();
                    }

                    // Drop prewarm_cache MutexGuard immediately before performing any socket I/O!
                    let mut deferred_prewarm: Vec<PatrolColumn> = Vec::new();
                    let mut reused_prob: Option<Box<SolverProblem>> = None;
                    let mut reused_repr: Option<Box<DayRepresentation>> = None;
                    let mut already_sent_hashes: Vec<u64> = Vec::new();
                    let taken_pw = prewarm_cache.lock().ok().and_then(|mut g| g.take());
                    if let Some(pw) = taken_pw {
                        if pw.match_epoch == hdr.match_epoch && pw.day_1idx == day_msg.day_1idx {
                            let exact_match = pw.road_state == day_msg.road_state
                                && pw.match_chains.w == day_msg.match_chains.w
                                && pw.agent_cells == day_msg.agent_cells
                                && pw.agent_fuels == day_msg.agent_fuels
                                && sess.cfg.spot_stock == day_msg.spot_stocks;
                            if exact_match {
                                reused_prob = pw.prob;
                                reused_repr = pw.repr;
                                if !pw.cols.is_empty() {
                                    already_sent_hashes =
                                        pw.cols.iter().map(|c| c.route_hash).collect();
                                    let _ = send_columns_in_batches(
                                        &writer,
                                        hdr.match_epoch,
                                        hdr.day_idx,
                                        &pw.cols,
                                        stop_flag,
                                        stop_flag,
                                    );
                                }
                            } else {
                                deferred_prewarm = pw.cols;
                            }
                        }
                    }

                    let cancel = Arc::new(AtomicBool::new(false));
                    let cancel_bg = Arc::clone(&cancel);
                    let stop_bg = Arc::clone(stop_flag);
                    let sess_bg = Arc::clone(sess);
                    let writer_bg = Arc::clone(&writer);
                    let day_u16 = hdr.day_idx;

                    if let Ok(handle) = thread::Builder::new()
                        .name("hxcl-worker-day".to_string())
                        .spawn(move || {
                            execute_worker_day_job(
                                &sess_bg,
                                day_u16,
                                day_msg,
                                reused_prob,
                                reused_repr,
                                already_sent_hashes,
                                deferred_prewarm,
                                worker_threads,
                                &writer_bg,
                                &cancel_bg,
                                &stop_bg,
                            );
                        })
                    {
                        active_job = Some(ActiveWorkerJob { cancel, handle });
                    }
                }
                MSG_PREWARM_NEXT_DAY => {
                    let Some(ref sess) = *match_session else {
                        continue;
                    };
                    if sess.match_epoch != hdr.match_epoch {
                        continue;
                    }
                    let Ok(pw_msg) = decode_prewarm_payload(payload) else {
                        continue;
                    };
                    if let Some(job) = active_job.take() {
                        job.cancel_and_join();
                    }
                    if let Ok(mut pw_guard) = prewarm_cache.lock() {
                        *pw_guard = None;
                    }

                    let cancel = Arc::new(AtomicBool::new(false));
                    let cancel_bg = Arc::clone(&cancel);
                    let stop_bg = Arc::clone(stop_flag);
                    let sess_bg = Arc::clone(sess);
                    let cache_bg = Arc::clone(prewarm_cache);

                    if let Ok(handle) = thread::Builder::new()
                        .name("hxcl-worker-prewarm".to_string())
                        .spawn(move || {
                            execute_worker_prewarm_job(
                                &sess_bg,
                                pw_msg,
                                worker_threads,
                                &cache_bg,
                                &cancel_bg,
                                &stop_bg,
                            );
                        })
                    {
                        active_job = Some(ActiveWorkerJob { cancel, handle });
                    }
                }
                MSG_HEARTBEAT => {}
                _ => {}
            }
        }

        if fatal_err {
            break;
        }

        if rx_pos > 0 {
            if rx_pos == rx_buf.len() {
                rx_buf.clear();
                rx_pos = 0;
            } else if rx_pos >= 4096 {
                rx_buf.drain(..rx_pos);
                rx_pos = 0;
            }
        }
    }

    if let Some(job) = active_job.take() {
        job.cancel_and_join();
    }
    let _ = reader_stream.shutdown(Shutdown::Both);
}

#[inline]
pub(super) fn is_cancelled(cancel: &AtomicBool, stop_flag: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed) || stop_flag.load(Ordering::Relaxed)
}

pub(super) fn scenario_to_road_state(cfg: &MatchConfig, scen: &RoadScenario) -> Vec<i32> {
    let nc = cfg.num_cells.min(MAX_CELLS);
    let mut rs = vec![0i32; cfg.num_cells];
    for c in 0..nc {
        if cfg.is_road[c] != 0 {
            rs[c] = match scen.step_cost_x4[c] {
                0 | 1 => 0,
                2 | 3 => 1,
                _ => 2,
            };
        }
    }
    rs
}

pub(super) fn eval_oracle_scenario(
    cfg: &MatchConfig,
    rs: &[i32],
    grid: &GridInfo,
    match_chains: &BitMask256,
    roles: &[i32],
    eval_cells: &[i32],
    eval_fuels: &[i32],
    next_day_1idx: i32,
    next_ds: i32,
    run_balanced: bool,
) -> i64 {
    let s_blitz = seed_day_fast(
        cfg,
        rs,
        &cfg.spot_stock,
        match_chains,
        roles,
        eval_cells,
        eval_fuels,
        next_day_1idx,
        TacticalStyle::Blitz,
    );
    let tr_blitz = simulate_day_trace(
        grid,
        next_ds,
        cfg.fuel_limit,
        cfg.num_spots,
        cfg.num_agents,
        &cfg.cell_spot,
        &cfg.spot_chain,
        &cfg.spot_stock,
        roles,
        eval_cells,
        eval_fuels,
        None,
        &s_blitz.plan,
        true,
    );
    let mut best = score_config_plan(cfg, None, match_chains, roles, next_day_1idx, &tr_blitz);

    if run_balanced {
        let s_bal = seed_day_fast(
            cfg,
            rs,
            &cfg.spot_stock,
            match_chains,
            roles,
            eval_cells,
            eval_fuels,
            next_day_1idx,
            TacticalStyle::Balanced,
        );
        let tr_bal = simulate_day_trace(
            grid,
            next_ds,
            cfg.fuel_limit,
            cfg.num_spots,
            cfg.num_agents,
            &cfg.cell_spot,
            &cfg.spot_chain,
            &cfg.spot_stock,
            roles,
            eval_cells,
            eval_fuels,
            None,
            &s_bal.plan,
            true,
        );
        let sc_bal = score_config_plan(cfg, None, match_chains, roles, next_day_1idx, &tr_bal);
        if sc_bal > best {
            best = sc_bal;
        }
    }
    best
}

pub(super) fn run_oracle_evaluations(
    sess: &MatchSession,
    day_u16: u16,
    day_msg: &DecodedDayBroadcast,
    oracle_threads: usize,
    job_start: Instant,
    writer: &Mutex<WorkerWriter>,
    cancel: &AtomicBool,
    stop_flag: &AtomicBool,
) {
    if day_msg.archetypes.is_empty() || is_cancelled(cancel, stop_flag) {
        return;
    }

    let cfg = &sess.cfg;
    let total_days = cfg.day_steps.len().max(1) as i32;
    if day_msg.day_1idx >= total_days {
        let zero_scores: Vec<(u16, i64)> = day_msg
            .archetypes
            .iter()
            .filter(|a| (a.end_cell as usize) < MAX_CELLS)
            .map(|a| (a.end_cell, 0i64))
            .collect();
        if !zero_scores.is_empty() && !is_cancelled(cancel, stop_flag) {
            let payload = encode_oracle_scores_payload(&zero_scores);
            let frame = encode_frame(MSG_ORACLE_SCORES, sess.match_epoch, day_u16, 0, &payload);
            let _ = write_all_frame(writer, &frame, stop_flag);
        }
        return;
    }

    let next_day_1idx = day_msg.day_1idx + 1;
    let next_ds = cfg
        .day_steps
        .get((next_day_1idx - 1) as usize)
        .copied()
        .unwrap_or(60);

    let rs_p50 = scenario_to_road_state(cfg, &day_msg.scenarios[0]);
    let rs_p90 = scenario_to_road_state(cfg, &day_msg.scenarios[2]);
    let same_scen = rs_p50 == rs_p90;
    let grid_p50 = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs_p50);
    let grid_p90 = if same_scen {
        grid_p50.clone()
    } else {
        GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs_p90)
    };

    let first_patrol = sess.roles.iter().position(|&r| r == 0);
    let balanced_cutoff =
        job_start + Duration::from_millis(((day_msg.budget_ms as u64) * 65 / 100).max(30));

    let n_arch = day_msg.archetypes.len();
    let results: Mutex<Vec<Option<(u16, i64)>>> = Mutex::new(vec![None; n_arch]);
    let next_idx = AtomicUsize::new(0);
    let eff_t = oracle_threads.min(n_arch).max(1);

    let worker_fn = || {
        let mut base_cells = vec![0i32; cfg.num_agents];
        let mut base_fuels = vec![cfg.fuel_limit; cfg.num_agents];
        for a in 0..cfg.num_agents {
            base_cells[a] = day_msg
                .agent_cells
                .get(a)
                .copied()
                .unwrap_or_else(|| cfg.agent_starts.get(a).copied().unwrap_or(0));
            let f_in = day_msg.agent_fuels.get(a).copied().unwrap_or(cfg.fuel_limit);
            base_fuels[a] = if sess.roles[a] == 1 {
                cfg.fuel_limit
            } else {
                f_in.clamp(1, cfg.fuel_limit)
            };
        }

        loop {
            if is_cancelled(cancel, stop_flag) {
                break;
            }
            let idx = next_idx.fetch_add(1, Ordering::Relaxed);
            if idx >= n_arch {
                break;
            }
            let arch = &day_msg.archetypes[idx];
            let cu = arch.end_cell as usize;
            if cu >= cfg.num_cells || grid_p50.is_pond[cu] != 0 {
                if let Ok(mut res) = results.lock() {
                    res[idx] = Some((arch.end_cell, i64::MIN / 4));
                }
                continue;
            }

            let mut eval_cells = base_cells.clone();
            let mut eval_fuels = base_fuels.clone();
            if let Some(p0) = first_patrol {
                eval_cells[p0] = arch.end_cell as i32;
                eval_fuels[p0] = (arch.end_fuel as i32).clamp(0, cfg.fuel_limit);
            }
            // Mark EOD stocked spot's chain as already collected so Day d+1 does not double-count +10B
            let mut eval_chains = day_msg.match_chains;
            let sp = cfg.cell_spot[cu];
            if sp >= 0
                && (sp as usize) < cfg.num_spots
                && day_msg.spot_stocks.get(sp as usize).copied().unwrap_or(0) > 0
            {
                let ch = cfg.spot_chain[sp as usize];
                if ch >= 0 {
                    eval_chains.set(ch);
                }
            }

            let run_bal = Instant::now() < balanced_cutoff;
            let score_p50 = eval_oracle_scenario(
                cfg,
                &rs_p50,
                &grid_p50,
                &eval_chains,
                &sess.roles,
                &eval_cells,
                &eval_fuels,
                next_day_1idx,
                next_ds,
                run_bal,
            );
            let score_p90 = if same_scen || is_cancelled(cancel, stop_flag) {
                score_p50
            } else {
                eval_oracle_scenario(
                    cfg,
                    &rs_p90,
                    &grid_p90,
                    &eval_chains,
                    &sess.roles,
                    &eval_cells,
                    &eval_fuels,
                    next_day_1idx,
                    next_ds,
                    Instant::now() < balanced_cutoff,
                )
            };

            let blended =
                ((0.65 * (score_p50 as f64)) + (0.35 * (score_p90 as f64))).round() as i64;
            if let Ok(mut res) = results.lock() {
                res[idx] = Some((arch.end_cell, blended));
            }
        }
    };

    if eff_t <= 1 {
        worker_fn();
    } else {
        thread::scope(|s| {
            for _ in 0..eff_t {
                s.spawn(worker_fn);
            }
        });
    }

    if is_cancelled(cancel, stop_flag) {
        return;
    }

    let final_scores: Vec<(u16, i64)> = match results.into_inner() {
        Ok(v) => v.into_iter().flatten().collect(),
        Err(_) => return,
    };
    if !final_scores.is_empty() && !is_cancelled(cancel, stop_flag) {
        let payload = encode_oracle_scores_payload(&final_scores);
        let frame = encode_frame(MSG_ORACLE_SCORES, sess.match_epoch, day_u16, 0, &payload);
        let _ = write_all_frame(writer, &frame, stop_flag);
    }
}

pub(super) fn run_beam_waves(
    sess: &MatchSession,
    day_u16: u16,
    day_msg: &DecodedDayBroadcast,
    reused_prob: Option<Box<SolverProblem>>,
    reused_repr: Option<Box<DayRepresentation>>,
    mut sent_hashes: Vec<u64>,
    deferred_prewarm: Vec<PatrolColumn>,
    beam_threads: usize,
    job_start: Instant,
    writer: &Mutex<WorkerWriter>,
    cancel: &AtomicBool,
    stop_flag: &AtomicBool,
) {
    if is_cancelled(cancel, stop_flag) {
        return;
    }
    let cfg = &sess.cfg;
    let na = cfg.num_agents;
    if na == 0 || sess.roles.iter().all(|&r| r != 0) {
        return;
    }

    let need_inputs = reused_prob.is_none() || reused_repr.is_none();
    let mut rs = Vec::new();
    let mut stocks = Vec::new();
    let mut cells = Vec::new();
    let mut fuels = Vec::new();
    if need_inputs {
        rs = vec![0i32; cfg.num_cells];
        let copy_nc = cfg.num_cells.min(day_msg.road_state.len());
        rs[..copy_nc].copy_from_slice(&day_msg.road_state[..copy_nc]);

        stocks = cfg.spot_stock.clone();
        let copy_ns = cfg.num_spots.min(day_msg.spot_stocks.len());
        stocks[..copy_ns].copy_from_slice(&day_msg.spot_stocks[..copy_ns]);

        cells = cfg.agent_starts.clone();
        let copy_na = na.min(day_msg.agent_cells.len());
        cells[..copy_na].copy_from_slice(&day_msg.agent_cells[..copy_na]);

        fuels = vec![cfg.fuel_limit; na];
        let copy_nf = na.min(day_msg.agent_fuels.len());
        fuels[..copy_nf].copy_from_slice(&day_msg.agent_fuels[..copy_nf]);
    }

    let has_tanker = sess.roles.iter().any(|&r| r == 1);
    let apsp_t = if has_tanker { beam_threads.max(1) } else { 0 };
    let prob = match reused_prob {
        Some(p) => p,
        None => SolverProblem::from_config(
            cfg,
            &rs,
            None,
            &stocks,
            &day_msg.match_chains,
            &sess.roles,
            &cells,
            &fuels,
            day_msg.day_1idx,
            apsp_t,
        ),
    };
    if is_cancelled(cancel, stop_flag) {
        return;
    }

    if sent_hashes.capacity() < 256 {
        sent_hashes.reserve(256 - sent_hashes.capacity());
    }

    // Sub-3ms fast tactical scout wave so PC 1 receives initial remote columns immediately
    // while DayRepresentation + deep ChokudaiBeamEngine waves spin up.
    if sent_hashes.is_empty() && need_inputs && prob.num_patrols > 0 {
        let mut scout_pool = RoutePool::new(prob.num_patrols);
        for style in [TacticalStyle::Blitz, TacticalStyle::Eco] {
            if is_cancelled(cancel, stop_flag) {
                return;
            }
            let seeded = seed_day_fast(
                cfg,
                &rs,
                &stocks,
                &day_msg.match_chains,
                &sess.roles,
                &cells,
                &fuels,
                day_msg.day_1idx,
                style,
            );
            scout_pool.insert_from_flat_plan(&prob, None, &seeded.plan, SOURCE_BEAM_REMOTE_PC2);
        }
        let mut scout_cols = Vec::with_capacity(prob.num_patrols * 2);
        for p_slot in 0..prob.num_patrols {
            for col in scout_pool.columns_for(p_slot).iter().skip(1) {
                if (col.end_cell as usize) < MAX_CELLS && !sent_hashes.contains(&col.route_hash) {
                    sent_hashes.push(col.route_hash);
                    scout_cols.push(col.clone());
                }
            }
        }
        if !scout_cols.is_empty()
            && !send_columns_in_batches(
                writer,
                sess.match_epoch,
                day_u16,
                &scout_cols,
                cancel,
                stop_flag,
            )
        {
            return;
        }
    }
    if is_cancelled(cancel, stop_flag) {
        return;
    }

    let mut repr = match reused_repr {
        Some(r) => r,
        None => DayRepresentation::build(
            cfg,
            &rs,
            None,
            &stocks,
            &day_msg.match_chains,
            &sess.roles,
            &cells,
            day_msg.day_1idx,
            None,
        ),
    };
    repr.crowd.scenarios = day_msg.scenarios;

    // Re-validate and flush any deferred PreWarmPool columns against actual day state
    if !deferred_prewarm.is_empty() && !is_cancelled(cancel, stop_flag) {
        let mut valid_pw = Vec::new();
        for old_col in deferred_prewarm {
            let ref_src = if old_col.need_refuel_count > 0 {
                RefuelSource::PlannedCell(old_col.req_cell as i32)
            } else {
                RefuelSource::None
            };
            if let Some(rebuilt) = build_column_from_actions(
                &prob,
                Some(&repr),
                old_col.patrol_slot as usize,
                old_col.acts_kind,
                old_col.acts_val,
                ref_src,
                SOURCE_BEAM_REMOTE_PC2,
            ) {
                if (rebuilt.end_cell as usize) < MAX_CELLS
                    && !sent_hashes.contains(&rebuilt.route_hash)
                {
                    sent_hashes.push(rebuilt.route_hash);
                    valid_pw.push(rebuilt);
                }
            }
        }
        if !valid_pw.is_empty()
            && !send_columns_in_batches(
                writer,
                sess.match_epoch,
                day_u16,
                &valid_pw,
                cancel,
                stop_flag,
            )
        {
            return;
        }
    }

    let base_seed =
        0xC0FE_BABE_2026u64 ^ ((day_msg.day_1idx.max(0) as u64).wrapping_mul(1_315_423_911));
    let safe_budget_ms = (day_msg.budget_ms as u64).saturating_sub(15).max(20);
    let deadline = job_start + Duration::from_millis(safe_budget_ms);

    let mut wave = 0usize;
    while !is_cancelled(cancel, stop_flag) {
        let now = Instant::now();
        if wave > 0 && now >= deadline {
            break;
        }
        let rem_ms = deadline.saturating_duration_since(now).as_secs_f64() * 1000.0;
        if wave > 0 && rem_ms < 14.0 {
            break;
        }

        let (slice_ms, width, depth) = if wave == 0 {
            ((rem_ms * 0.30).clamp(8.0, 22.0), 32usize, 16usize)
        } else if wave == 1 {
            (rem_ms.min(35.0), 72usize, 20usize)
        } else {
            (rem_ms.min(35.0), 108usize, 22usize)
        };

        let par_b = if wave == 0 { 1 } else { beam_threads.clamp(1, 4) };
        let raw_cols: Vec<PatrolColumn> = if par_b <= 1 {
            let b_cfg = BeamConfig {
                max_width: width,
                max_depth: depth,
                time_budget_ms: slice_ms,
                seed: base_seed ^ (wave as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                source_tag: SOURCE_BEAM_REMOTE_PC2,
                missed_chains_hint: BitMask256::default(),
            };
            ChokudaiBeamEngine::search_patrol_columns(&prob, &repr, &b_cfg)
        } else {
            let merged = Mutex::new(Vec::new());
            thread::scope(|s| {
                for tid in 0..par_b {
                    let prob_r = &prob;
                    let repr_r = &repr;
                    let merged_r = &merged;
                    let seed_t = base_seed
                        ^ ((wave * 8 + tid) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    s.spawn(move || {
                        let b_cfg = BeamConfig {
                            max_width: width,
                            max_depth: depth,
                            time_budget_ms: slice_ms,
                            seed: seed_t,
                            source_tag: SOURCE_BEAM_REMOTE_PC2,
                            missed_chains_hint: BitMask256::default(),
                        };
                        let cols =
                            ChokudaiBeamEngine::search_patrol_columns(prob_r, repr_r, &b_cfg);
                        if let Ok(mut g) = merged_r.lock() {
                            g.extend(cols);
                        }
                    });
                }
            });
            merged.into_inner().unwrap_or_default()
        };

        if is_cancelled(cancel, stop_flag) {
            break;
        }

        let mut fresh = Vec::with_capacity(raw_cols.len());
        for mut col in raw_cols {
            col.source_tag = SOURCE_BEAM_REMOTE_PC2;
            if (col.end_cell as usize) < MAX_CELLS && !sent_hashes.contains(&col.route_hash) {
                sent_hashes.push(col.route_hash);
                fresh.push(col);
            }
        }
        if !fresh.is_empty()
            && !send_columns_in_batches(
                writer,
                sess.match_epoch,
                day_u16,
                &fresh,
                cancel,
                stop_flag,
            )
        {
            break;
        }

        wave += 1;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_worker_day_job(
    sess: &MatchSession,
    day_u16: u16,
    day_msg: DecodedDayBroadcast,
    reused_prob: Option<Box<SolverProblem>>,
    reused_repr: Option<Box<DayRepresentation>>,
    already_sent_hashes: Vec<u64>,
    deferred_prewarm: Vec<PatrolColumn>,
    worker_threads: usize,
    writer: &Mutex<WorkerWriter>,
    cancel: &AtomicBool,
    stop_flag: &AtomicBool,
) {
    let job_start = Instant::now();
    if worker_threads <= 1 {
        run_oracle_evaluations(
            sess, day_u16, &day_msg, 1, job_start, writer, cancel, stop_flag,
        );
        run_beam_waves(
            sess,
            day_u16,
            &day_msg,
            reused_prob,
            reused_repr,
            already_sent_hashes,
            deferred_prewarm,
            1,
            job_start,
            writer,
            cancel,
            stop_flag,
        );
        return;
    }

    let oracle_threads = if day_msg.archetypes.is_empty() {
        0
    } else if worker_threads == 2 {
        1
    } else {
        ((worker_threads * 7) / 10).clamp(1, worker_threads - 1)
    };
    let beam_threads = (worker_threads - oracle_threads).max(1);

    thread::scope(|s| {
        if oracle_threads > 0 {
            let day_ref = &day_msg;
            s.spawn(move || {
                run_oracle_evaluations(
                    sess,
                    day_u16,
                    day_ref,
                    oracle_threads,
                    job_start,
                    writer,
                    cancel,
                    stop_flag,
                );
            });
        }
        let day_ref2 = &day_msg;
        s.spawn(move || {
            run_beam_waves(
                sess,
                day_u16,
                day_ref2,
                reused_prob,
                reused_repr,
                already_sent_hashes,
                deferred_prewarm,
                beam_threads,
                job_start,
                writer,
                cancel,
                stop_flag,
            );
        });
    });
}

pub(super) fn execute_worker_prewarm_job(
    sess: &MatchSession,
    pw_msg: DecodedPrewarm,
    worker_threads: usize,
    prewarm_cache: &Mutex<Option<PreWarmCache>>,
    cancel: &AtomicBool,
    stop_flag: &AtomicBool,
) {
    let cfg = &sess.cfg;
    let total_days = cfg.day_steps.len() as i32;
    if pw_msg.next_day_1idx < 1
        || pw_msg.next_day_1idx > total_days
        || cfg.num_agents == 0
        || sess.roles.iter().all(|&r| r != 0)
        || is_cancelled(cancel, stop_flag)
    {
        return;
    }

    let mut rs = vec![0i32; cfg.num_cells];
    let copy_nc = cfg.num_cells.min(pw_msg.road_state.len());
    rs[..copy_nc].copy_from_slice(&pw_msg.road_state[..copy_nc]);

    let mut cells = cfg.agent_starts.clone();
    let copy_na = cfg.num_agents.min(pw_msg.agent_cells.len());
    cells[..copy_na].copy_from_slice(&pw_msg.agent_cells[..copy_na]);

    let mut fuels = vec![cfg.fuel_limit; cfg.num_agents];
    let copy_nf = cfg.num_agents.min(pw_msg.agent_fuels.len());
    fuels[..copy_nf].copy_from_slice(&pw_msg.agent_fuels[..copy_nf]);

    let apsp_t = if sess.roles.iter().any(|&r| r == 1) {
        worker_threads.clamp(1, 4)
    } else {
        0
    };
    let prob = SolverProblem::from_config(
        cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &pw_msg.match_chains,
        &sess.roles,
        &cells,
        &fuels,
        pw_msg.next_day_1idx,
        apsp_t,
    );
    let mut cached_cols: Vec<PatrolColumn> = Vec::with_capacity(96);
    let mut seen_hashes: Vec<u64> = Vec::with_capacity(96);
    if prob.num_patrols > 0 && !is_cancelled(cancel, stop_flag) {
        let mut scout_pool = RoutePool::new(prob.num_patrols);
        let seeded = seed_day_fast(
            cfg,
            &rs,
            &cfg.spot_stock,
            &pw_msg.match_chains,
            &sess.roles,
            &cells,
            &fuels,
            pw_msg.next_day_1idx,
            TacticalStyle::Blitz,
        );
        scout_pool.insert_from_flat_plan(&prob, None, &seeded.plan, SOURCE_BEAM_REMOTE_PC2);
        for p_slot in 0..prob.num_patrols {
            for col in scout_pool.columns_for(p_slot).iter().skip(1) {
                if (col.end_cell as usize) < MAX_CELLS && !seen_hashes.contains(&col.route_hash) {
                    seen_hashes.push(col.route_hash);
                    cached_cols.push(col.clone());
                }
            }
        }
    }
    if is_cancelled(cancel, stop_flag) {
        if !stop_flag.load(Ordering::Relaxed) {
            if let Ok(mut pw_guard) = prewarm_cache.lock() {
                *pw_guard = Some(PreWarmCache {
                    match_epoch: sess.match_epoch,
                    day_1idx: pw_msg.next_day_1idx,
                    road_state: pw_msg.road_state,
                    match_chains: pw_msg.match_chains,
                    agent_cells: pw_msg.agent_cells,
                    agent_fuels: pw_msg.agent_fuels,
                    prob: Some(prob),
                    repr: None,
                    cols: cached_cols,
                });
            }
        }
        return;
    }
    let repr = DayRepresentation::build(
        cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &pw_msg.match_chains,
        &sess.roles,
        &cells,
        pw_msg.next_day_1idx,
        None,
    );

    let prewarm_start = Instant::now();
    let prewarm_dl = prewarm_start + Duration::from_millis(120);
    let base_seed = 0xC0FE_BABE_2026u64
        ^ ((pw_msg.next_day_1idx as u64).wrapping_mul(1_315_423_911))
        ^ 0x55AA_55AA_2026_9737;

    let mut wave = 0usize;

    while !is_cancelled(cancel, stop_flag) {
        let now = Instant::now();
        if wave > 0 && now >= prewarm_dl {
            break;
        }
        let rem_ms = prewarm_dl.saturating_duration_since(now).as_secs_f64() * 1000.0;
        if wave > 0 && rem_ms < 12.0 {
            break;
        }
        let b_cfg = BeamConfig {
            max_width: if wave == 0 { 32 } else { 72 },
            max_depth: if wave == 0 { 16 } else { 20 },
            time_budget_ms: if wave == 0 {
                rem_ms.min(20.0).max(8.0)
            } else {
                rem_ms.min(35.0).max(10.0)
            },
            seed: base_seed ^ (wave as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
            source_tag: SOURCE_BEAM_REMOTE_PC2,
            missed_chains_hint: BitMask256::default(),
        };
        let cols = ChokudaiBeamEngine::search_patrol_columns(&prob, &repr, &b_cfg);
        for mut col in cols {
            col.source_tag = SOURCE_BEAM_REMOTE_PC2;
            if (col.end_cell as usize) < MAX_CELLS && !seen_hashes.contains(&col.route_hash) {
                seen_hashes.push(col.route_hash);
                cached_cols.push(col);
            }
        }
        wave += 1;
    }

    // Preserve pre-warmed SolverProblem, DayRepresentation, and columns even when cancelled
    // by the arriving MSG_DAY_BROADCAST so DayBroadcast reuses them in < 1 ms!
    if !stop_flag.load(Ordering::Relaxed) {
        if let Ok(mut pw_guard) = prewarm_cache.lock() {
            *pw_guard = Some(PreWarmCache {
                match_epoch: sess.match_epoch,
                day_1idx: pw_msg.next_day_1idx,
                road_state: pw_msg.road_state,
                match_chains: pw_msg.match_chains,
                agent_cells: pw_msg.agent_cells,
                agent_fuels: pw_msg.agent_fuels,
                prob: Some(prob),
                repr: Some(repr),
                cols: cached_cols,
            });
        }
    }
}
