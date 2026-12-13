use super::*;

// ======================= NON-BLOCKING COMMANDER (PC 1) =======================

pub(super) enum CmdOut {
    MatchInit {
        match_epoch: u32,
        frame: Arc<Vec<u8>>,
    },
    Broadcast {
        frame: Arc<Vec<u8>>,
    },
    Shutdown,
}

pub(super) enum InboundMsg {
    RouteColumns {
        match_epoch: u32,
        day_idx: u16,
        cols: Vec<PatrolColumn>,
    },
    OracleScores {
        match_epoch: u32,
        day_idx: u16,
        scores: Vec<(u16, i64)>,
    },
}

pub(super) struct WorkerConn {
    pub(super) stream: TcpStream,
    pub(super) rx_buf: Vec<u8>,
    pub(super) rx_pos: usize,
    pub(super) tx_queue: VecDeque<Arc<Vec<u8>>>,
    pub(super) tx_offset: usize,
}

#[inline]
pub(super) fn is_match_init_frame(frame: &[u8]) -> bool {
    frame.len() >= 8 && u16::from_le_bytes([frame[6], frame[7]]) == MSG_MATCH_INIT
}

impl WorkerConn {
    pub(super) fn new(stream: TcpStream, replay_init: Option<Arc<Vec<u8>>>) -> Self {
        let mut tx_queue = VecDeque::with_capacity(8);
        if let Some(init_frame) = replay_init {
            tx_queue.push_back(init_frame);
        }
        Self {
            stream,
            rx_buf: Vec::with_capacity(8192),
            rx_pos: 0,
            tx_queue,
            tx_offset: 0,
        }
    }

    pub(super) fn enqueue(&mut self, frame: Arc<Vec<u8>>) {
        if self.tx_queue.len() >= MAX_TX_QUEUE_FRAMES {
            // Never evict a partially-written front frame or an active MSG_MATCH_INIT frame
            // (unless superseded by a newer incoming MSG_MATCH_INIT).
            let incoming_is_init = is_match_init_frame(&frame);
            let start_idx = usize::from(self.tx_offset > 0);
            let evict_idx = (start_idx..self.tx_queue.len())
                .find(|&i| !is_match_init_frame(&self.tx_queue[i]) || incoming_is_init)
                .or_else(|| (start_idx < self.tx_queue.len()).then_some(start_idx));
            if let Some(idx) = evict_idx {
                self.tx_queue.remove(idx);
            }
        }
        self.tx_queue.push_back(frame);
    }

    /// Returns `(alive, did_io)` after pumping non-blocking writes and reads.
    pub(super) fn pump_io(&mut self, scratch: &mut [u8], inbound_out: &mut Vec<InboundMsg>) -> (bool, bool) {
        let mut did_io = false;

        // 1. Flush outbound frames without blocking
        while let Some(front) = self.tx_queue.front() {
            match self.stream.write(&front[self.tx_offset..]) {
                Ok(0) => return (false, did_io),
                Ok(n) => {
                    did_io = true;
                    self.tx_offset += n;
                    if self.tx_offset >= front.len() {
                        self.tx_queue.pop_front();
                        self.tx_offset = 0;
                    }
                }
                Err(e)
                    if e.kind() == ErrorKind::WouldBlock
                        || e.kind() == ErrorKind::TimedOut
                        || e.kind() == ErrorKind::Interrupted =>
                {
                    break;
                }
                Err(_) => return (false, did_io),
            }
        }

        // 2. Read inbound bytes without blocking
        loop {
            match self.stream.read(scratch) {
                Ok(0) => return (false, did_io),
                Ok(n) => {
                    did_io = true;
                    let max_buf = MAX_CLUSTER_PAYLOAD_LEN as usize + 65_536;
                    if (self.rx_buf.len() - self.rx_pos) + n > max_buf {
                        return (false, did_io);
                    }
                    self.rx_buf.extend_from_slice(&scratch[..n]);
                }
                Err(e)
                    if e.kind() == ErrorKind::WouldBlock
                        || e.kind() == ErrorKind::TimedOut
                        || e.kind() == ErrorKind::Interrupted =>
                {
                    break;
                }
                Err(_) => return (false, did_io),
            }
        }

        // 3. Extract complete frames
        while self.rx_buf.len() - self.rx_pos >= 24 {
            let mut hdr_arr = [0u8; 24];
            hdr_arr.copy_from_slice(&self.rx_buf[self.rx_pos..self.rx_pos + 24]);
            let hdr = match decode_header(&hdr_arr) {
                Ok(h) => h,
                Err(_) => return (false, did_io),
            };
            let total_len = 24 + hdr.payload_len as usize;
            if self.rx_buf.len() - self.rx_pos < total_len {
                break;
            }
            let payload = &self.rx_buf[self.rx_pos + 24..self.rx_pos + total_len];
            self.rx_pos += total_len;

            if fnv1a_32(payload) != hdr.checksum_fnv1a {
                continue;
            }
            match hdr.msg_type {
                MSG_ROUTE_COLUMNS => {
                    if let Ok(cols) = decode_route_columns_payload(payload) {
                        if !cols.is_empty() {
                            inbound_out.push(InboundMsg::RouteColumns {
                                match_epoch: hdr.match_epoch,
                                day_idx: hdr.day_idx,
                                cols,
                            });
                        }
                    }
                }
                MSG_ORACLE_SCORES => {
                    if let Ok(scores) = decode_oracle_scores_payload(payload) {
                        if !scores.is_empty() {
                            inbound_out.push(InboundMsg::OracleScores {
                                match_epoch: hdr.match_epoch,
                                day_idx: hdr.day_idx,
                                scores,
                            });
                        }
                    }
                }
                MSG_HEARTBEAT => {}
                _ => {}
            }
        }

        if self.rx_pos > 0 {
            if self.rx_pos == self.rx_buf.len() {
                self.rx_buf.clear();
                self.rx_pos = 0;
            } else if self.rx_pos >= 4096 {
                self.rx_buf.drain(..self.rx_pos);
                self.rx_pos = 0;
            }
        }

        (true, did_io)
    }
}

pub struct ClusterCommander {
    pub(super) local_addr_str: String,
    pub(super) connected: Arc<AtomicUsize>,
    pub(super) stop_flag: Arc<AtomicBool>,
    pub(super) cmd_tx: mpsc::Sender<CmdOut>,
    pub(super) inbound_q: Arc<Mutex<VecDeque<InboundMsg>>>,
    pub(super) io_join: Mutex<Option<JoinHandle<()>>>,
}

impl ClusterCommander {
    pub fn bind(addr: &str) -> Result<Self, String> {
        let bind_target = normalize_addr_str(addr);
        let listener = TcpListener::bind(&bind_target)
            .map_err(|e| format!("ClusterCommander::bind('{}') failed: {}", bind_target, e))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("set_nonblocking failed: {}", e))?;
        let local_addr_str = listener
            .local_addr()
            .map_err(|e| format!("local_addr failed: {}", e))?
            .to_string();

        let connected = Arc::new(AtomicUsize::new(0));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let inbound_q = Arc::new(Mutex::new(VecDeque::with_capacity(128)));
        let (cmd_tx, cmd_rx) = mpsc::channel::<CmdOut>();

        let connected_bg = Arc::clone(&connected);
        let stop_bg = Arc::clone(&stop_flag);
        let inbound_bg = Arc::clone(&inbound_q);

        let handle = thread::Builder::new()
            .name("hxcl-commander-io".to_string())
            .spawn(move || {
                commander_io_loop(listener, cmd_rx, connected_bg, stop_bg, inbound_bg);
            })
            .map_err(|e| format!("failed to spawn commander IO thread: {}", e))?;

        Ok(Self {
            local_addr_str,
            connected,
            stop_flag,
            cmd_tx,
            inbound_q,
            io_join: Mutex::new(Some(handle)),
        })
    }

    pub fn local_addr(&self) -> String {
        self.local_addr_str.clone()
    }

    pub fn connected_workers(&self) -> usize {
        self.connected.load(Ordering::Acquire)
    }

    pub fn broadcast_match_init(&self, match_epoch: u32, raw_cfg_json: &str, roles: &[i32]) {
        let payload = encode_match_init_payload(raw_cfg_json, roles);
        if payload.len() > MAX_CLUSTER_PAYLOAD_LEN as usize {
            return;
        }
        let frame = Arc::new(encode_frame(MSG_MATCH_INIT, match_epoch, 0, 0, &payload));
        let _ = self.cmd_tx.send(CmdOut::MatchInit { match_epoch, frame });
    }

    pub fn broadcast_day(
        &self,
        match_epoch: u32,
        day_1idx: i32,
        budget_ms: u32,
        road_state: &[i32],
        spot_stocks: &[i32],
        match_chains: &BitMask256,
        agent_cells: &[i32],
        agent_fuels: &[i32],
        scenarios: &[RoadScenario; 3],
        archetypes: &[EndgameArchetype],
    ) {
        let day_u16 = day_1idx.clamp(0, u16::MAX as i32) as u16;
        let payload = encode_day_broadcast_payload(
            day_1idx,
            budget_ms,
            road_state,
            spot_stocks,
            match_chains,
            agent_cells,
            agent_fuels,
            scenarios,
            archetypes,
        );
        if payload.len() > MAX_CLUSTER_PAYLOAD_LEN as usize {
            return;
        }
        let frame = Arc::new(encode_frame(
            MSG_DAY_BROADCAST,
            match_epoch,
            day_u16,
            0,
            &payload,
        ));
        let _ = self.cmd_tx.send(CmdOut::Broadcast { frame });
    }

    pub fn broadcast_prewarm(
        &self,
        match_epoch: u32,
        next_day_1idx: i32,
        road_state: &[i32],
        match_chains: &BitMask256,
        agent_cells: &[i32],
        agent_fuels: &[i32],
    ) {
        let day_u16 = next_day_1idx.clamp(0, u16::MAX as i32) as u16;
        let payload = encode_prewarm_payload(
            next_day_1idx,
            road_state,
            match_chains,
            agent_cells,
            agent_fuels,
        );
        if payload.len() > MAX_CLUSTER_PAYLOAD_LEN as usize {
            return;
        }
        let frame = Arc::new(encode_frame(
            MSG_PREWARM_NEXT_DAY,
            match_epoch,
            day_u16,
            0,
            &payload,
        ));
        let _ = self.cmd_tx.send(CmdOut::Broadcast { frame });
    }

    pub fn drain_day_results(
        &self,
        match_epoch: u32,
        day_1idx: i32,
        out_pool: &mut RoutePool,
        out_oracle: &mut Vec<(u16, i64)>,
    ) -> usize {
        let target_day = day_1idx.clamp(0, u16::MAX as i32) as u16;
        let mut batch = Vec::new();
        if let Ok(mut q) = self.inbound_q.lock() {
            while let Some(msg) = q.pop_front() {
                batch.push(msg);
            }
        }

        let mut applied = 0usize;
        for msg in batch {
            match msg {
                InboundMsg::RouteColumns {
                    match_epoch: ep,
                    day_idx: dy,
                    cols,
                } => {
                    if ep != match_epoch || dy != target_day {
                        continue;
                    }
                    for col in cols {
                        if out_pool.insert(col) {
                            applied += 1;
                        }
                    }
                }
                InboundMsg::OracleScores {
                    match_epoch: ep,
                    day_idx: dy,
                    scores,
                } => {
                    if ep != match_epoch || dy != target_day {
                        continue;
                    }
                    applied += scores.len();
                    out_oracle.extend_from_slice(&scores);
                }
            }
        }
        applied
    }

    pub fn shutdown(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let _ = self.cmd_tx.send(CmdOut::Shutdown);
        if let Ok(mut guard) = self.io_join.lock() {
            if let Some(jh) = guard.take() {
                let _ = jh.join();
            }
        }
        self.connected.store(0, Ordering::Release);
    }
}

impl Drop for ClusterCommander {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(super) fn commander_io_loop(
    listener: TcpListener,
    cmd_rx: mpsc::Receiver<CmdOut>,
    connected: Arc<AtomicUsize>,
    stop_flag: Arc<AtomicBool>,
    inbound_q: Arc<Mutex<VecDeque<InboundMsg>>>,
) {
    let mut conns: Vec<WorkerConn> = Vec::new();
    let mut cached_match_init: Option<(u32, Arc<Vec<u8>>)> = None;
    let mut scratch = vec![0u8; 16_384];
    let mut local_inbound: Vec<InboundMsg> = Vec::with_capacity(16);

    while !stop_flag.load(Ordering::Relaxed) {
        let mut active_tick = false;

        // 1. Accept any pending worker TCP connections
        loop {
            match listener.accept() {
                Ok((stream, _peer)) => {
                    active_tick = true;
                    let _ = stream.set_nodelay(true);
                    let _ = stream.set_nonblocking(true);
                    let replay = cached_match_init.as_ref().map(|(_, f)| Arc::clone(f));
                    conns.push(WorkerConn::new(stream, replay));
                    connected.store(conns.len(), Ordering::Release);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }

        // 2. Drain outbound commands queued by Commander caller thread
        loop {
            match cmd_rx.try_recv() {
                Ok(CmdOut::MatchInit { match_epoch, frame }) => {
                    active_tick = true;
                    cached_match_init = Some((match_epoch, Arc::clone(&frame)));
                    for conn in &mut conns {
                        conn.enqueue(Arc::clone(&frame));
                    }
                }
                Ok(CmdOut::Broadcast { frame }) => {
                    active_tick = true;
                    for conn in &mut conns {
                        conn.enqueue(Arc::clone(&frame));
                    }
                }
                Ok(CmdOut::Shutdown) => {
                    stop_flag.store(true, Ordering::SeqCst);
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    stop_flag.store(true, Ordering::SeqCst);
                    break;
                }
            }
        }
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        // 3. Pump all active worker sockets
        let mut idx = 0usize;
        while idx < conns.len() {
            let (alive, did_io) = conns[idx].pump_io(&mut scratch, &mut local_inbound);
            if did_io {
                active_tick = true;
            }
            if alive {
                idx += 1;
            } else {
                let dead = conns.swap_remove(idx);
                let _ = dead.stream.shutdown(Shutdown::Both);
                connected.store(conns.len(), Ordering::Release);
            }
        }

        if !local_inbound.is_empty() {
            if let Ok(mut q) = inbound_q.lock() {
                for msg in local_inbound.drain(..) {
                    if q.len() >= 1024 {
                        q.pop_front();
                    }
                    q.push_back(msg);
                }
            } else {
                local_inbound.clear();
            }
        }

        // 4. Wait up to 1ms on command channel if idle (wakes in microseconds on broadcast!)
        if !active_tick {
            match cmd_rx.recv_timeout(Duration::from_millis(1)) {
                Ok(CmdOut::MatchInit { match_epoch, frame }) => {
                    cached_match_init = Some((match_epoch, Arc::clone(&frame)));
                    for conn in &mut conns {
                        conn.enqueue(Arc::clone(&frame));
                    }
                }
                Ok(CmdOut::Broadcast { frame }) => {
                    for conn in &mut conns {
                        conn.enqueue(Arc::clone(&frame));
                    }
                }
                Ok(CmdOut::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    for conn in conns {
        let _ = conn.stream.shutdown(Shutdown::Both);
    }
    connected.store(0, Ordering::Release);
}
