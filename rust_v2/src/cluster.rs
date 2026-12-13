use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::beam::{BeamConfig, ChokudaiBeamEngine};
use crate::grid::{BitMask256, GridInfo, MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS, MAX_SPOTS};
use crate::json::parse_json;
use crate::polish::score_config_plan;
use crate::pool::{
    build_column_from_actions, compute_route_hash, PatrolColumn, RefuelSource, RoutePool,
    SOURCE_BEAM_REMOTE_PC2,
};
use crate::repr::{DayRepresentation, RoadScenario};
use crate::seeder::{seed_day_fast, TacticalStyle};
use crate::sim::simulate_day_trace;
use crate::solver::SolverProblem;
use crate::wire::{parse_match_config, MatchConfig};

pub const CLUSTER_MAGIC: u32 = 0x4858_434C;
pub const CLUSTER_VERSION: u16 = 1;
pub const DEFAULT_CLUSTER_PORT: u16 = 9737;
pub const MAX_CLUSTER_PAYLOAD_LEN: u32 = 4_194_304;

pub const MSG_MATCH_INIT: u16 = 1;
pub const MSG_DAY_BROADCAST: u16 = 2;
pub const MSG_PREWARM_NEXT_DAY: u16 = 3;
pub const MSG_HEARTBEAT: u16 = 4;
pub const MSG_ROUTE_COLUMNS: u16 = 5;
pub const MSG_ORACLE_SCORES: u16 = 6;

const MAX_STEPS: usize = MAX_ACT_PER_AGENT;
const MAX_COLUMNS_PER_FRAME: usize = 512;
const MAX_ARCHETYPES_PER_FRAME: usize = 256;
const MAX_TX_QUEUE_FRAMES: usize = 48;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClusterHeader {
    pub magic: u32,
    pub version: u16,
    pub msg_type: u16,
    pub match_epoch: u32,
    pub day_idx: u16,
    pub flags: u16,
    pub payload_len: u32,
    pub checksum_fnv1a: u32,
}

const _: [(); 24] = [(); std::mem::size_of::<ClusterHeader>()];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndgameArchetype {
    pub archetype_id: u16,
    pub end_cell: u16,
    pub end_fuel: i16,
}

#[inline]
pub fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub fn encode_frame(
    msg_type: u16,
    match_epoch: u32,
    day_idx: u16,
    flags: u16,
    payload: &[u8],
) -> Vec<u8> {
    let payload_len = payload.len() as u32;
    let checksum = fnv1a_32(payload);
    let mut out = Vec::with_capacity(24 + payload.len());
    out.extend_from_slice(&CLUSTER_MAGIC.to_le_bytes());
    out.extend_from_slice(&CLUSTER_VERSION.to_le_bytes());
    out.extend_from_slice(&msg_type.to_le_bytes());
    out.extend_from_slice(&match_epoch.to_le_bytes());
    out.extend_from_slice(&day_idx.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn decode_header(hdr_bytes: &[u8; 24]) -> Result<ClusterHeader, String> {
    let magic = u32::from_le_bytes([hdr_bytes[0], hdr_bytes[1], hdr_bytes[2], hdr_bytes[3]]);
    if magic != CLUSTER_MAGIC {
        return Err(format!("invalid cluster magic 0x{:08x}", magic));
    }
    let version = u16::from_le_bytes([hdr_bytes[4], hdr_bytes[5]]);
    if version != CLUSTER_VERSION {
        return Err(format!("unsupported cluster version {}", version));
    }
    let msg_type = u16::from_le_bytes([hdr_bytes[6], hdr_bytes[7]]);
    if !(MSG_MATCH_INIT..=MSG_ORACLE_SCORES).contains(&msg_type) {
        return Err(format!("unknown cluster msg_type {}", msg_type));
    }
    let match_epoch =
        u32::from_le_bytes([hdr_bytes[8], hdr_bytes[9], hdr_bytes[10], hdr_bytes[11]]);
    let day_idx = u16::from_le_bytes([hdr_bytes[12], hdr_bytes[13]]);
    let flags = u16::from_le_bytes([hdr_bytes[14], hdr_bytes[15]]);
    let payload_len =
        u32::from_le_bytes([hdr_bytes[16], hdr_bytes[17], hdr_bytes[18], hdr_bytes[19]]);
    if payload_len > MAX_CLUSTER_PAYLOAD_LEN {
        return Err(format!(
            "cluster payload_len {} exceeds max {}",
            payload_len, MAX_CLUSTER_PAYLOAD_LEN
        ));
    }
    let checksum_fnv1a =
        u32::from_le_bytes([hdr_bytes[20], hdr_bytes[21], hdr_bytes[22], hdr_bytes[23]]);
    Ok(ClusterHeader {
        magic,
        version,
        msg_type,
        match_epoch,
        day_idx,
        flags,
        payload_len,
        checksum_fnv1a,
    })
}

// ======================= SAFE LITTLE-ENDIAN CODEC =======================

struct BufWriterVec {
    buf: Vec<u8>,
}

impl BufWriterVec {
    #[inline]
    fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    #[inline]
    fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    #[inline]
    fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn write_i16(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn write_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn write_slice(&mut self, s: &[u8]) {
        self.buf.extend_from_slice(s);
    }

    fn write_bitmask256_compact(&mut self, m: &BitMask256) {
        let cnt = m.popcount() as usize;
        if cnt < 28 {
            self.write_u8(cnt as u8);
            for w_idx in 0..4 {
                let mut word = m.w[w_idx];
                while word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    self.write_u8((w_idx * 64 + bit) as u8);
                    word &= word - 1;
                }
            }
        } else {
            self.write_u8(0xFF);
            for w_idx in 0..4 {
                self.write_u64(m.w[w_idx]);
            }
        }
    }

    fn write_i32_vec(&mut self, vals: &[i32]) {
        self.write_u16(vals.len() as u16);
        for &v in vals {
            self.write_i32(v);
        }
    }
}

struct ByteCursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    #[inline]
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    #[inline]
    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], String> {
        if len > self.remaining() {
            return Err(format!(
                "truncated cluster payload: need {} bytes, have {}",
                len,
                self.remaining()
            ));
        }
        let s = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        Ok(s)
    }

    #[inline]
    fn read_u8(&mut self) -> Result<u8, String> {
        let s = self.read_slice(1)?;
        Ok(s[0])
    }

    #[inline]
    fn read_u16(&mut self) -> Result<u16, String> {
        let s = self.read_slice(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }

    #[inline]
    fn read_i16(&mut self) -> Result<i16, String> {
        let s = self.read_slice(2)?;
        Ok(i16::from_le_bytes([s[0], s[1]]))
    }

    #[inline]
    fn read_u32(&mut self) -> Result<u32, String> {
        let s = self.read_slice(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    fn read_i32(&mut self) -> Result<i32, String> {
        let s = self.read_slice(4)?;
        Ok(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    fn read_u64(&mut self) -> Result<u64, String> {
        let s = self.read_slice(8)?;
        Ok(u64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    #[inline]
    fn read_i64(&mut self) -> Result<i64, String> {
        let s = self.read_slice(8)?;
        Ok(i64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    fn read_bitmask256_compact(&mut self) -> Result<BitMask256, String> {
        let tag = self.read_u8()?;
        let mut m = BitMask256::default();
        if tag == 0xFF {
            for w_idx in 0..4 {
                m.w[w_idx] = self.read_u64()?;
            }
        } else {
            if tag as usize > 28 {
                return Err(format!("invalid compact BitMask256 tag {}", tag));
            }
            for _ in 0..tag {
                let idx = self.read_u8()? as i32;
                m.set(idx);
            }
        }
        Ok(m)
    }

    fn read_i32_vec(&mut self, max_len: usize, label: &str) -> Result<Vec<i32>, String> {
        let len = self.read_u16()? as usize;
        if len > max_len {
            return Err(format!("{} length {} exceeds max {}", label, len, max_len));
        }
        if len.saturating_mul(4) > self.remaining() {
            return Err(format!("truncated {} slice", label));
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.read_i32()?);
        }
        Ok(out)
    }
}

// ======================= PAYLOAD ENCODERS / DECODERS =======================

fn encode_match_init_payload(raw_cfg_json: &str, roles: &[i32]) -> Vec<u8> {
    let raw_bytes = raw_cfg_json.as_bytes();
    let mut w = BufWriterVec::with_capacity(8 + raw_bytes.len() + roles.len() * 4);
    w.write_u32(raw_bytes.len() as u32);
    w.write_slice(raw_bytes);
    let r_len = roles.len().min(MAX_AGENTS);
    w.write_i32_vec(&roles[..r_len]);
    w.into_vec()
}

fn decode_match_init_payload(bytes: &[u8]) -> Result<(String, Vec<i32>), String> {
    let mut c = ByteCursor::new(bytes);
    let cfg_len = c.read_u32()? as usize;
    if cfg_len == 0 || cfg_len > MAX_CLUSTER_PAYLOAD_LEN as usize {
        return Err(format!("invalid MatchInit raw_cfg_json len {}", cfg_len));
    }
    let raw_slice = c.read_slice(cfg_len)?;
    let raw_str = std::str::from_utf8(raw_slice)
        .map_err(|_| "MatchInit raw_cfg_json is not valid UTF-8".to_string())?
        .to_string();
    let roles = c.read_i32_vec(MAX_AGENTS, "roles")?;
    for &r in &roles {
        if r != 0 && r != 1 {
            return Err(format!("invalid role value {} in MatchInit", r));
        }
    }
    Ok((raw_str, roles))
}

struct DecodedDayBroadcast {
    day_1idx: i32,
    budget_ms: u32,
    road_state: Vec<i32>,
    spot_stocks: Vec<i32>,
    match_chains: BitMask256,
    agent_cells: Vec<i32>,
    agent_fuels: Vec<i32>,
    scenarios: [RoadScenario; 3],
    archetypes: Vec<EndgameArchetype>,
}

fn encode_day_broadcast_payload(
    day_1idx: i32,
    budget_ms: u32,
    road_state: &[i32],
    spot_stocks: &[i32],
    match_chains: &BitMask256,
    agent_cells: &[i32],
    agent_fuels: &[i32],
    scenarios: &[RoadScenario; 3],
    archetypes: &[EndgameArchetype],
) -> Vec<u8> {
    let nc = road_state.len().min(MAX_CELLS);
    let ns = spot_stocks.len().min(MAX_SPOTS);
    let na = agent_cells.len().min(agent_fuels.len()).min(MAX_AGENTS);
    let n_arch = archetypes.len().min(MAX_ARCHETYPES_PER_FRAME);

    let mut w = BufWriterVec::with_capacity(64 + nc * 10 + ns * 4 + na * 8 + n_arch * 6);
    w.write_i32(day_1idx);
    w.write_u32(budget_ms);
    w.write_i32_vec(&road_state[..nc]);
    w.write_i32_vec(&spot_stocks[..ns]);
    for word in &match_chains.w {
        w.write_u64(*word);
    }
    w.write_i32_vec(&agent_cells[..na]);
    w.write_i32_vec(&agent_fuels[..na]);

    w.write_u16(nc as u16);
    for scen in scenarios {
        w.write_slice(&scen.step_cost_x4[..nc]);
        w.write_slice(&scen.p_jam_pct[..nc]);
    }

    w.write_u16(n_arch as u16);
    for arch in &archetypes[..n_arch] {
        w.write_u16(arch.archetype_id);
        w.write_u16(arch.end_cell);
        w.write_i16(arch.end_fuel);
    }
    w.into_vec()
}

fn decode_day_broadcast_payload(bytes: &[u8]) -> Result<DecodedDayBroadcast, String> {
    let mut c = ByteCursor::new(bytes);
    let day_1idx = c.read_i32()?;
    if day_1idx <= 0 || day_1idx > 1024 {
        return Err(format!("invalid day_1idx {} in DayBroadcast", day_1idx));
    }
    let budget_ms = c.read_u32()?;
    let road_state = c.read_i32_vec(MAX_CELLS, "road_state")?;
    let spot_stocks = c.read_i32_vec(MAX_SPOTS, "spot_stocks")?;
    let mut match_chains = BitMask256::default();
    for word in &mut match_chains.w {
        *word = c.read_u64()?;
    }
    let agent_cells = c.read_i32_vec(MAX_AGENTS, "agent_cells")?;
    let agent_fuels = c.read_i32_vec(MAX_AGENTS, "agent_fuels")?;
    if agent_cells.len() != agent_fuels.len() {
        return Err("agent_cells / agent_fuels length mismatch".to_string());
    }

    let scen_nc = c.read_u16()? as usize;
    if scen_nc > MAX_CELLS {
        return Err(format!("scenarios num_cells {} > MAX_CELLS", scen_nc));
    }
    let mut scenarios = [RoadScenario::default(); 3];
    for scen in &mut scenarios {
        let sc_slice = c.read_slice(scen_nc)?;
        scen.step_cost_x4[..scen_nc].copy_from_slice(sc_slice);
        let pj_slice = c.read_slice(scen_nc)?;
        scen.p_jam_pct[..scen_nc].copy_from_slice(pj_slice);
    }

    let n_arch = c.read_u16()? as usize;
    if n_arch > MAX_ARCHETYPES_PER_FRAME {
        return Err(format!("archetypes count {} exceeds max", n_arch));
    }
    if n_arch.saturating_mul(6) > c.remaining() {
        return Err("truncated archetypes array".to_string());
    }
    let mut archetypes = Vec::with_capacity(n_arch);
    for _ in 0..n_arch {
        let archetype_id = c.read_u16()?;
        let end_cell = c.read_u16()?;
        let end_fuel = c.read_i16()?;
        if (end_cell as usize) >= MAX_CELLS {
            return Err(format!("archetype end_cell {} >= MAX_CELLS", end_cell));
        }
        archetypes.push(EndgameArchetype {
            archetype_id,
            end_cell,
            end_fuel,
        });
    }

    Ok(DecodedDayBroadcast {
        day_1idx,
        budget_ms,
        road_state,
        spot_stocks,
        match_chains,
        agent_cells,
        agent_fuels,
        scenarios,
        archetypes,
    })
}

struct DecodedPrewarm {
    next_day_1idx: i32,
    road_state: Vec<i32>,
    match_chains: BitMask256,
    agent_cells: Vec<i32>,
    agent_fuels: Vec<i32>,
}

fn encode_prewarm_payload(
    next_day_1idx: i32,
    road_state: &[i32],
    match_chains: &BitMask256,
    agent_cells: &[i32],
    agent_fuels: &[i32],
) -> Vec<u8> {
    let nc = road_state.len().min(MAX_CELLS);
    let na = agent_cells.len().min(agent_fuels.len()).min(MAX_AGENTS);
    let mut w = BufWriterVec::with_capacity(48 + nc * 4 + na * 8);
    w.write_i32(next_day_1idx);
    w.write_i32_vec(&road_state[..nc]);
    for word in &match_chains.w {
        w.write_u64(*word);
    }
    w.write_i32_vec(&agent_cells[..na]);
    w.write_i32_vec(&agent_fuels[..na]);
    w.into_vec()
}

fn decode_prewarm_payload(bytes: &[u8]) -> Result<DecodedPrewarm, String> {
    let mut c = ByteCursor::new(bytes);
    let next_day_1idx = c.read_i32()?;
    if next_day_1idx <= 0 || next_day_1idx > 1024 {
        return Err(format!("invalid next_day_1idx {} in Prewarm", next_day_1idx));
    }
    let road_state = c.read_i32_vec(MAX_CELLS, "road_state")?;
    let mut match_chains = BitMask256::default();
    for word in &mut match_chains.w {
        *word = c.read_u64()?;
    }
    let agent_cells = c.read_i32_vec(MAX_AGENTS, "agent_cells")?;
    let agent_fuels = c.read_i32_vec(MAX_AGENTS, "agent_fuels")?;
    if agent_cells.len() != agent_fuels.len() {
        return Err("prewarm agent_cells / agent_fuels length mismatch".to_string());
    }
    Ok(DecodedPrewarm {
        next_day_1idx,
        road_state,
        match_chains,
        agent_cells,
        agent_fuels,
    })
}

pub(crate) fn encode_route_columns_payload(cols: &[PatrolColumn]) -> Vec<u8> {
    let n = cols.len().min(MAX_COLUMNS_PER_FRAME);
    let mut w = BufWriterVec::with_capacity(4 + n * 96);
    w.write_u16(n as u16);
    for col in &cols[..n] {
        w.write_u8(col.patrol_slot);
        w.write_bitmask256_compact(&col.spot_mask);
        w.write_bitmask256_compact(&col.chain_mask);
        w.write_u16(col.udon_count);
        w.write_u16(col.steps_used);
        w.write_u16(col.end_cell);
        w.write_i16(col.end_fuel);
        w.write_u8(col.need_refuel_count);
        w.write_i16(col.req_cell);
        w.write_u16(col.req_earliest_t);
        w.write_u16(col.req_latest_t);
        w.write_i64(col.road_risk_cost);
        w.write_i64(col.continuation_val);
        w.write_u8(col.source_tag);

        let act_len = col.acts_kind.len().min(col.acts_val.len()).min(MAX_STEPS);
        w.write_u16(act_len as u16);
        w.write_slice(&col.acts_kind[..act_len]);
        for &v in &col.acts_val[..act_len] {
            w.write_i16(v);
        }
    }
    w.into_vec()
}

pub(crate) fn decode_route_columns_payload(bytes: &[u8]) -> Result<Vec<PatrolColumn>, String> {
    let mut c = ByteCursor::new(bytes);
    let count = c.read_u16()? as usize;
    if count > MAX_COLUMNS_PER_FRAME {
        return Err(format!(
            "route columns count {} exceeds max {}",
            count, MAX_COLUMNS_PER_FRAME
        ));
    }
    let mut out = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let patrol_slot = c.read_u8()?;
        if (patrol_slot as usize) >= MAX_AGENTS {
            return Err(format!("patrol_slot {} >= MAX_AGENTS", patrol_slot));
        }
        let spot_mask = c.read_bitmask256_compact()?;
        let chain_mask = c.read_bitmask256_compact()?;
        let udon_count = c.read_u16()?;
        let steps_used = c.read_u16()?;
        if (steps_used as usize) > MAX_STEPS {
            return Err(format!("steps_used {} > MAX_STEPS", steps_used));
        }
        let end_cell = c.read_u16()?;
        if (end_cell as usize) >= MAX_CELLS {
            return Err(format!("end_cell {} >= MAX_CELLS", end_cell));
        }
        let end_fuel = c.read_i16()?;
        if end_fuel < 0 {
            return Err(format!("negative end_fuel {}", end_fuel));
        }
        let need_refuel_count = c.read_u8()?;
        if need_refuel_count > 1 {
            return Err(format!("invalid need_refuel_count {}", need_refuel_count));
        }
        let req_cell = c.read_i16()?;
        let req_earliest_t = c.read_u16()?;
        let req_latest_t = c.read_u16()?;
        if need_refuel_count == 1 {
            if req_cell < 0 || (req_cell as usize) >= MAX_CELLS {
                return Err(format!("invalid refuel req_cell {}", req_cell));
            }
            if req_earliest_t > req_latest_t || (req_latest_t as usize) > MAX_STEPS {
                return Err(format!(
                    "invalid refuel window [{}..={}]",
                    req_earliest_t, req_latest_t
                ));
            }
        } else if req_cell != -1 || req_earliest_t != 0 || req_latest_t != 0 {
            return Err("non-refuel column carries non-empty refuel metadata".to_string());
        }

        let road_risk_cost = c.read_i64()?;
        let continuation_val = c.read_i64()?;
        let source_tag = c.read_u8()?;

        let act_len = c.read_u16()? as usize;
        if act_len > MAX_STEPS {
            return Err(format!("act_len {} > MAX_STEPS", act_len));
        }
        if act_len.saturating_mul(3) > c.remaining() {
            return Err("truncated PatrolColumn actions".to_string());
        }
        let acts_kind = c.read_slice(act_len)?.to_vec();
        let mut acts_val = Vec::with_capacity(act_len);
        for &k in &acts_kind {
            let v = c.read_i16()?;
            match k {
                0 => {
                    if !(0..6).contains(&v) {
                        return Err(format!("invalid move direction {}", v));
                    }
                }
                1 => {
                    if v <= 0 || (v as usize) > MAX_STEPS {
                        return Err(format!("invalid wait duration {}", v));
                    }
                }
                _ => return Err(format!("invalid action kind {}", k)),
            }
            acts_val.push(v);
        }

        let route_hash = compute_route_hash(patrol_slot, &acts_kind, &acts_val);
        out.push(PatrolColumn {
            patrol_slot,
            spot_mask,
            chain_mask,
            udon_count,
            steps_used,
            end_cell,
            end_fuel,
            need_refuel_count,
            req_cell,
            req_earliest_t,
            req_latest_t,
            road_risk_cost,
            continuation_val,
            acts_kind,
            acts_val,
            route_hash,
            source_tag: if source_tag == 0 {
                SOURCE_BEAM_REMOTE_PC2
            } else {
                source_tag
            },
        });
    }
    Ok(out)
}

fn encode_oracle_scores_payload(scores: &[(u16, i64)]) -> Vec<u8> {
    let n = scores.len().min(MAX_ARCHETYPES_PER_FRAME);
    let mut w = BufWriterVec::with_capacity(2 + n * 10);
    w.write_u16(n as u16);
    for &(cell, score) in &scores[..n] {
        w.write_u16(cell);
        w.write_i64(score);
    }
    w.into_vec()
}

fn decode_oracle_scores_payload(bytes: &[u8]) -> Result<Vec<(u16, i64)>, String> {
    let mut c = ByteCursor::new(bytes);
    let n = c.read_u16()? as usize;
    if n > MAX_ARCHETYPES_PER_FRAME {
        return Err(format!("oracle scores count {} exceeds max", n));
    }
    if n.saturating_mul(10) > c.remaining() {
        return Err("truncated oracle scores payload".to_string());
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let end_cell = c.read_u16()?;
        if (end_cell as usize) >= MAX_CELLS {
            return Err(format!("oracle end_cell {} >= MAX_CELLS", end_cell));
        }
        let score = c.read_i64()?;
        out.push((end_cell, score));
    }
    Ok(out)
}

mod commander;
pub use commander::ClusterCommander;
#[cfg(test)]
use commander::*;

mod worker;
pub use worker::{run_worker_blocking, spawn_worker_background, ClusterWorkerHandle};
use worker::*;

#[cfg(test)]
mod tests;
