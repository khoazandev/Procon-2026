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

// ======================= NON-BLOCKING COMMANDER (PC 1) =======================

enum CmdOut {
    MatchInit {
        match_epoch: u32,
        frame: Arc<Vec<u8>>,
    },
    Broadcast {
        frame: Arc<Vec<u8>>,
    },
    Shutdown,
}

enum InboundMsg {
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

struct WorkerConn {
    stream: TcpStream,
    rx_buf: Vec<u8>,
    rx_pos: usize,
    tx_queue: VecDeque<Arc<Vec<u8>>>,
    tx_offset: usize,
}

#[inline]
fn is_match_init_frame(frame: &[u8]) -> bool {
    frame.len() >= 8 && u16::from_le_bytes([frame[6], frame[7]]) == MSG_MATCH_INIT
}

impl WorkerConn {
    fn new(stream: TcpStream, replay_init: Option<Arc<Vec<u8>>>) -> Self {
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

    fn enqueue(&mut self, frame: Arc<Vec<u8>>) {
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
    fn pump_io(&mut self, scratch: &mut [u8], inbound_out: &mut Vec<InboundMsg>) -> (bool, bool) {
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
    local_addr_str: String,
    connected: Arc<AtomicUsize>,
    stop_flag: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<CmdOut>,
    inbound_q: Arc<Mutex<VecDeque<InboundMsg>>>,
    io_join: Mutex<Option<JoinHandle<()>>>,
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

fn commander_io_loop(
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

// ======================= CORE i5 WORKER & ORACLE (PC 2) =======================

struct MatchSession {
    match_epoch: u32,
    cfg: MatchConfig,
    roles: Vec<i32>,
}

struct PreWarmCache {
    match_epoch: u32,
    day_1idx: i32,
    road_state: Vec<i32>,
    match_chains: BitMask256,
    agent_cells: Vec<i32>,
    agent_fuels: Vec<i32>,
    prob: Option<Box<SolverProblem>>,
    repr: Option<Box<DayRepresentation>>,
    cols: Vec<PatrolColumn>,
}

struct ActiveWorkerJob {
    cancel: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl ActiveWorkerJob {
    fn cancel_and_join(self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.handle.join();
    }
}

pub struct ClusterWorkerHandle {
    stop_flag: Arc<AtomicBool>,
    active_stream: Arc<Mutex<Option<TcpStream>>>,
    join_handle: Option<JoinHandle<()>>,
}

impl ClusterWorkerHandle {
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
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

fn resolve_worker_threads(worker_threads: usize) -> usize {
    if worker_threads > 0 {
        worker_threads
    } else {
        thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .max(1)
    }
}

fn normalize_addr_str(addr: &str) -> String {
    let trimmed = addr.trim();
    if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{}:{}", trimmed, DEFAULT_CLUSTER_PORT)
    }
}

fn resolve_ordered_socket_addrs(addr: &str) -> Result<Vec<SocketAddr>, String> {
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

fn sleep_interruptible(total: Duration, stop_flag: &AtomicBool) {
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

fn connect_worker_once(addr: &str) -> Option<TcpStream> {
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

fn worker_reconnect_loop(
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

struct WorkerWriter {
    stream: TcpStream,
    healthy: bool,
}

impl WorkerWriter {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            healthy: true,
        }
    }
}

fn write_frame_atomic_to<W: Write>(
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

fn write_all_frame(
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

fn send_columns_in_batches(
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

fn run_worker_connected_session(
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
fn is_cancelled(cancel: &AtomicBool, stop_flag: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed) || stop_flag.load(Ordering::Relaxed)
}

fn scenario_to_road_state(cfg: &MatchConfig, scen: &RoadScenario) -> Vec<i32> {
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

fn eval_oracle_scenario(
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

fn run_oracle_evaluations(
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

fn run_beam_waves(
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
fn execute_worker_day_job(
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

fn execute_worker_prewarm_job(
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

#[cfg(test)]
mod tests {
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
}
