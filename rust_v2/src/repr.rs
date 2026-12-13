use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrd};
use std::thread;

use crate::grid::{BitMask256, GridInfo, MAX_AGENTS, MAX_CELLS, MAX_CHAINS, MAX_SPOTS};
use crate::wire::{MatchConfig, OpponentTeamObs};

pub const MAX_PARETO_K: usize = 6;
pub const MAX_PARETO_NODES: usize = 280;

#[derive(Clone, Debug)]
pub struct OpponentTeamRecord {
    pub team_id: i32,
    pub prev_pos: [i32; MAX_AGENTS],
    pub prev_fuel: [i32; MAX_AGENTS],
    pub num_agents: usize,
    pub inferred_tanker_mask: u8,
    pub is_active: bool,
    pub seen: bool,
}

impl Default for OpponentTeamRecord {
    fn default() -> Self {
        Self {
            team_id: -1,
            prev_pos: [-1; MAX_AGENTS],
            prev_fuel: [0; MAX_AGENTS],
            num_agents: 0,
            inferred_tanker_mask: 0,
            is_active: true,
            seen: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CrowdStateHistory {
    pub teams: Vec<OpponentTeamRecord>,
    pub active_teams_ema: f32,
    pub jam_drift_bias: f32,
    pub m_eff: f32,
    pub prev_road_state: [i32; MAX_CELLS],
    pub prev_expected_rival_stays: [f32; MAX_CELLS],
    pub has_prev: bool,
}

impl Default for CrowdStateHistory {
    fn default() -> Self {
        Self {
            teams: Vec::new(),
            active_teams_ema: 0.0,
            jam_drift_bias: 0.0,
            m_eff: 1.0,
            prev_road_state: [0; MAX_CELLS],
            prev_expected_rival_stays: [0.0; MAX_CELLS],
            has_prev: false,
        }
    }
}

impl CrowdStateHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(
        &mut self,
        cfg: &MatchConfig,
        day_0idx: i32,
        road_state: &[i32],
        parsed_others: &[OpponentTeamObs],
        our_prev_road_stays: Option<&[i32]>,
    ) {
        let fuel_limit = cfg.fuel_limit;
        let prev_m_eff = self.m_eff.max(1.0);

        for obs in parsed_others {
            let tid = obs.team_id;
            let (idx, was_seen) = if let Some(pos) = self.teams.iter().position(|r| r.team_id == tid) {
                (pos, self.teams[pos].seen)
            } else {
                let mut rec = OpponentTeamRecord::default();
                rec.team_id = tid;
                self.teams.push(rec);
                (self.teams.len() - 1, false)
            };

            let rec = &mut self.teams[idx];
            if day_0idx > 0 && was_seen {
                let na = obs.agents.len().min(MAX_AGENTS);
                let prev_na = rec.num_agents;

                for k in 0..na {
                    let cur = &obs.agents[k];
                    if k < prev_na {
                        let prev_p = rec.prev_pos[k];
                        let prev_f = rec.prev_fuel[k];
                        let moved = cur.pos != prev_p;
                        let no_fuel_loss = cur.fuel >= prev_f;

                        let mut shared_at_prev = false;
                        for other_k in 0..prev_na {
                            if other_k != k && rec.prev_pos[other_k] == prev_p {
                                shared_at_prev = true;
                                break;
                            }
                        }

                        if moved && no_fuel_loss && !shared_at_prev {
                            rec.inferred_tanker_mask |= 1 << k;
                        }
                    }
                    if cur.kind == Some(1) {
                        rec.inferred_tanker_mask |= 1 << k;
                    }
                }

                let mut any_moved = false;
                let mut all_unmoved_full_fuel = true;
                for k in 0..na {
                    let cur = &obs.agents[k];
                    if k < prev_na {
                        if cur.pos != rec.prev_pos[k] {
                            any_moved = true;
                            all_unmoved_full_fuel = false;
                        }
                    }
                    if cur.fuel < fuel_limit {
                        all_unmoved_full_fuel = false;
                    }
                }

                if any_moved {
                    rec.is_active = true;
                } else if all_unmoved_full_fuel {
                    rec.is_active = false;
                } else {
                    rec.is_active = true;
                }

                rec.num_agents = na;
                for (k, ag) in obs.agents.iter().take(MAX_AGENTS).enumerate() {
                    rec.prev_pos[k] = ag.pos;
                    rec.prev_fuel[k] = ag.fuel;
                }
            } else {
                rec.is_active = true;
                rec.num_agents = obs.agents.len().min(MAX_AGENTS);
                for (k, ag) in obs.agents.iter().take(MAX_AGENTS).enumerate() {
                    rec.prev_pos[k] = ag.pos;
                    rec.prev_fuel[k] = ag.fuel;
                    if ag.kind == Some(1) {
                        rec.inferred_tanker_mask |= 1 << k;
                    }
                }
                rec.seen = true;
            }
        }

        let est_active = {
            let mut active_weight_sum = 0.0f32;
            let mut seen_cnt = 0usize;
            for r in &self.teams {
                if r.seen {
                    active_weight_sum += if r.is_active { 1.0 } else { 0.05 };
                    seen_cnt += 1;
                }
            }
            if seen_cnt > 0 {
                let active_ratio = active_weight_sum / (seen_cnt as f32);
                let rival_cnt = (cfg.players - 1).max(0) as f32;
                1.0 + rival_cnt * active_ratio
            } else {
                cfg.players as f32
            }
        };

        if day_0idx <= 1 || self.active_teams_ema <= 0.0 {
            self.active_teams_ema = est_active;
        } else {
            self.active_teams_ema = 0.65 * self.active_teams_ema + 0.35 * est_active;
        }
        self.m_eff = self.active_teams_ema.clamp(1.0, 64.0);

        let num_cells = cfg.num_cells.min(MAX_CELLS);
        if self.has_prev {
            let road_cnt = cfg
                .is_road
                .iter()
                .take(num_cells)
                .filter(|&&r| r != 0)
                .count()
                .max(1) as f32;
            let obs_congested = road_state
                .iter()
                .take(num_cells)
                .enumerate()
                .filter(|&(c, &s)| cfg.is_road.get(c).copied().unwrap_or(0) != 0 && s >= 1)
                .count() as f32;
            let pred_congested = (0..num_cells)
                .filter(|&c| {
                    if cfg.is_road.get(c).copied().unwrap_or(0) == 0 {
                        return false;
                    }
                    let our_s = our_prev_road_stays
                        .and_then(|s| s.get(c))
                        .copied()
                        .unwrap_or(0) as f32;
                    ((self.prev_expected_rival_stays[c] + our_s) / prev_m_eff) >= cfg.busy as f32
                })
                .count() as f32;
            let diff = (obs_congested - pred_congested) / road_cnt;
            self.jam_drift_bias = (0.65 * self.jam_drift_bias + 0.35 * diff).clamp(-1.0, 1.0);
        }

        for (c, &st) in road_state.iter().enumerate().take(MAX_CELLS) {
            self.prev_road_state[c] = st;
        }

        let day_idx_usize = day_0idx.max(0) as usize;
        let cur_ds = cfg.day_steps.get(day_idx_usize).copied().unwrap_or(60);
        let eff_for_pred = (self.m_eff + self.jam_drift_bias * (cfg.players as f32)).clamp(1.0, 64.0);
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, road_state);
        self.prev_expected_rival_stays = compute_expected_rival_stays(
            cfg,
            &grid,
            &cfg.spot_stock,
            cur_ds,
            eff_for_pred,
            Some(&self.teams),
        );

        self.has_prev = true;
    }

    pub fn record_expected_stays(&mut self, expected_stays: &[f32]) {
        let n = expected_stays.len().min(MAX_CELLS);
        self.prev_expected_rival_stays[..n].copy_from_slice(&expected_stays[..n]);
    }

    pub fn is_inferred_tanker(&self, team_id: i32, agent_idx: usize) -> bool {
        if agent_idx >= MAX_AGENTS {
            return false;
        }
        if let Some(rec) = self.teams.iter().find(|r| r.team_id == team_id) {
            ((rec.inferred_tanker_mask >> agent_idx) & 1) != 0
        } else {
            false
        }
    }

    pub fn active_teams_estimate(&self) -> f32 {
        if self.active_teams_ema > 0.0 {
            self.active_teams_ema
        } else {
            1.0
        }
    }
}

#[derive(Clone, Copy)]
pub struct RoadScenario {
    pub step_cost_x4: [u8; MAX_CELLS],
    pub p_jam_pct: [u8; MAX_CELLS],
}

impl Default for RoadScenario {
    fn default() -> Self {
        Self {
            step_cost_x4: [0; MAX_CELLS],
            p_jam_pct: [0; MAX_CELLS],
        }
    }
}

pub struct CrowdFlowField {
    pub m_total: i32,
    pub m_active: f32,
    pub m_eff: f32,
    pub expected_rival_stays: [f32; MAX_CELLS],
    pub p_busy_next: [f32; MAX_CELLS],
    pub p_jam_next: [f32; MAX_CELLS],
    pub scenarios: [RoadScenario; 3],
    pub marginal_road_risk: [u64; MAX_CELLS],
    pub eve_of_bottleneck_true: bool,
    pub fragile_roads_true: bool,
}

impl CrowdFlowField {
    pub fn apply_mc_summary(&mut self, cfg: &MatchConfig, mc: &crate::gpu_mc::CrowdMcSummary) {
        let num_cells = cfg.num_cells.min(MAX_CELLS);
        let players_f = (cfg.players.max(1)) as f32;
        let t_busy = (cfg.busy.max(0.0) as f32) * players_f;
        let t_jam = ((cfg.jammed.max(0.0) as f32) * players_f).max(t_busy);
        let eff_denom = self.m_eff.max(1.0);

        let mut road_cnt = 0usize;
        let mut old_jam_sum = 0.0f32;
        for c in 0..num_cells {
            if cfg.is_road.get(c).copied().unwrap_or(0) != 0 {
                road_cnt += 1;
                old_jam_sum += self.p_jam_next[c];
            }
        }
        let old_p_jam_mean = if road_cnt > 0 {
            old_jam_sum / (road_cnt as f32)
        } else {
            0.0
        };
        let had_non_jam_eve = self.eve_of_bottleneck_true && (old_p_jam_mean <= 0.18);
        let had_non_jam_fragile = self.fragile_roads_true && (old_p_jam_mean <= 0.05);

        let road_cost = |stays: f32| -> u8 {
            if stays >= t_jam {
                4
            } else if stays >= t_busy {
                2
            } else {
                1
            }
        };

        let mut new_jam_sum = 0.0f32;
        let mut any_high_jam = false;

        for c in 0..num_cells {
            if cfg.is_road.get(c).copied().unwrap_or(0) != 0 {
                let old_est_risk = self.p_jam_next[c] * 180_000.0
                    + self.p_busy_next[c] * 50_000.0
                    + (self.expected_rival_stays[c] / eff_denom) * 25_000.0;
                let status_risk =
                    ((self.marginal_road_risk[c] as f32) - old_est_risk).clamp(0.0, 120_000.0);

                let pb = mc.p_busy[c].clamp(0.0, 1.0);
                let pj = mc.p_jam[c].clamp(0.0, 1.0);
                self.p_busy_next[c] = pb;
                self.p_jam_next[c] = pj;
                self.expected_rival_stays[c] = mc.p50_stays[c].max(0.0);

                let jam_pct = (pj * 100.0).round().clamp(0.0, 100.0) as u8;
                self.scenarios[0].step_cost_x4[c] = road_cost(mc.p50_stays[c]);
                self.scenarios[1].step_cost_x4[c] = road_cost(mc.p75_stays[c]);
                self.scenarios[2].step_cost_x4[c] = road_cost(mc.p90_stays[c]);
                self.scenarios[0].p_jam_pct[c] = jam_pct;
                self.scenarios[1].p_jam_pct[c] = jam_pct;
                self.scenarios[2].p_jam_pct[c] = jam_pct;

                let prob_risk = pj * 180_000.0 + pb * 50_000.0;
                let stay_risk = (mc.p75_stays[c].max(0.0) / players_f) * 25_000.0;
                let total_r = (status_risk + prob_risk + stay_risk).clamp(0.0, 250_000.0);
                self.marginal_road_risk[c] = total_r.round() as u64;

                new_jam_sum += pj;
                if pj >= 0.50 {
                    any_high_jam = true;
                }
            } else {
                self.p_busy_next[c] = 0.0;
                self.p_jam_next[c] = 0.0;
                self.marginal_road_risk[c] = 0;
                if mc.scenarios[0].step_cost_x4[c] != 0 || self.scenarios[0].step_cost_x4[c] == 0 {
                    self.scenarios[0].step_cost_x4[c] = mc.scenarios[0].step_cost_x4[c];
                    self.scenarios[1].step_cost_x4[c] = mc.scenarios[1].step_cost_x4[c];
                    self.scenarios[2].step_cost_x4[c] = mc.scenarios[2].step_cost_x4[c];
                }
                self.scenarios[0].p_jam_pct[c] = 0;
                self.scenarios[1].p_jam_pct[c] = 0;
                self.scenarios[2].p_jam_pct[c] = 0;
            }
        }

        let p_jam_mean = if road_cnt > 0 {
            new_jam_sum / (road_cnt as f32)
        } else {
            0.0
        };
        self.eve_of_bottleneck_true = had_non_jam_eve || p_jam_mean > 0.18 || any_high_jam;
        self.fragile_roads_true = had_non_jam_fragile || p_jam_mean > 0.05;
    }
}

pub struct IslandBridgePotential {
    pub w_tom: f64,
    pub num_islands: usize,
    pub cell_island: [i16; MAX_CELLS],
    pub island_chain_mask: [BitMask256; 32],
    pub singleton_brand_mask: BitMask256,
    pub spot_jam_safety: [u16; MAX_SPOTS],
    pub spot_bridge_potential: [i64; MAX_SPOTS],
    pub bridge_relays: [i32; 16],
    pub bridge_relay_cnt: usize,
}

impl IslandBridgePotential {
    pub fn dispense_eod_islands(
        &self,
        num_patrols: usize,
        remaining_chains: &BitMask256,
    ) -> [usize; MAX_AGENTS] {
        let mut assignment = [0usize; MAX_AGENTS];
        if self.num_islands == 0 {
            return assignment;
        }

        let mut covered = BitMask256::default();
        let np = num_patrols.min(MAX_AGENTS);

        for p in 0..np {
            let mut best_isl = 0usize;
            let mut best_unc = -1i32;
            let mut best_tot = -1i32;

            for isl in 0..self.num_islands.min(32) {
                let mask = &self.island_chain_mask[isl];
                let mut unc_mask = *mask;
                for i in 0..4 {
                    unc_mask.w[i] &= !covered.w[i];
                    unc_mask.w[i] &= remaining_chains.w[i];
                }
                let unc = unc_mask.popcount();
                let tot = mask.popcount();

                if unc > best_unc || (unc == best_unc && tot > best_tot) {
                    best_unc = unc;
                    best_tot = tot;
                    best_isl = isl;
                }
            }

            assignment[p] = best_isl;
            covered.bitor_assign(&self.island_chain_mask[best_isl]);
        }

        assignment
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacroArc {
    pub steps: u16,
    pub fuel: u16,
    pub jam_exposure: u16,
    pub road_stays: u16,
    pub dir_offset: u32,
    pub dir_len: u16,
    pub flags: u16,
    pub pass_sp: [i16; 2],
}

impl Default for MacroArc {
    fn default() -> Self {
        Self {
            steps: 0,
            fuel: 0,
            jam_exposure: 0,
            road_stays: 0,
            dir_offset: 0,
            dir_len: 0,
            flags: 0,
            pass_sp: [-1, -1],
        }
    }
}

pub struct MacroParetoGraph {
    pub num_nodes: usize,
    pub node_cells: [i32; MAX_PARETO_NODES],
    pub spot_to_node: [u16; MAX_SPOTS],
    pub agent_to_node: [u16; MAX_AGENTS],
    pub relay_to_node: [u16; 16],
    pub arcs: Vec<[MacroArc; MAX_PARETO_K]>,
    pub arc_cnt: Vec<u8>,
    pub dir_pool: Vec<u8>,
}

impl MacroParetoGraph {
    pub fn arcs_between(&self, u: usize, v: usize) -> &[MacroArc] {
        if u >= self.num_nodes || v >= self.num_nodes {
            return &[];
        }
        let idx = u * self.num_nodes + v;
        if idx >= self.arc_cnt.len() {
            return &[];
        }
        let cnt = self.arc_cnt[idx] as usize;
        &self.arcs[idx][..cnt]
    }

    pub fn best_arc_within_fuel(
        &self,
        u: usize,
        v: usize,
        max_fuel: u16,
        max_steps: u16,
    ) -> Option<&MacroArc> {
        let arcs = self.arcs_between(u, v);
        let mut best: Option<&MacroArc> = None;
        for arc in arcs {
            if arc.fuel <= max_fuel && arc.steps <= max_steps {
                match best {
                    None => best = Some(arc),
                    Some(b) => {
                        if arc.steps < b.steps
                            || (arc.steps == b.steps
                                && (arc.fuel < b.fuel || arc.jam_exposure < b.jam_exposure))
                        {
                            best = Some(arc);
                        }
                    }
                }
            }
        }
        best
    }

    pub fn arc_dirs(&self, arc: &MacroArc) -> &[u8] {
        let start = arc.dir_offset as usize;
        let end = start + arc.dir_len as usize;
        if end <= self.dir_pool.len() {
            &self.dir_pool[start..end]
        } else {
            &[]
        }
    }
}

pub struct DayRepresentation {
    pub crowd: CrowdFlowField,
    pub potential: IslandBridgePotential,
    pub pareto: MacroParetoGraph,
}

#[derive(Clone, Copy, Default)]
struct SearchLabel {
    cell: u16,
    steps: u16,
    fuel: u16,
    jam_exposure: u16,
    road_stays: u16,
    prev_label: u32,
    dir_from_prev: u8,
    pruned: bool,
}

const PARETO_ARENA_CAP: usize = 32768;

struct ParetoSearchWorkspace {
    label_arena: Vec<SearchLabel>,
    arena_len: usize,
    bucket_head: [i32; 1024],
    queue_next: Vec<i32>,
    cell_labels: [[u32; MAX_PARETO_K]; MAX_CELLS],
    cell_label_cnt: [u8; MAX_CELLS],
    min_fuel: [u16; MAX_CELLS],
    max_step_seen: usize,
    queue_len: usize,
}

impl ParetoSearchWorkspace {
    fn new() -> Self {
        Self {
            label_arena: vec![SearchLabel::default(); PARETO_ARENA_CAP],
            arena_len: 0,
            bucket_head: [-1; 1024],
            queue_next: vec![-1; PARETO_ARENA_CAP],
            cell_labels: [[0; MAX_PARETO_K]; MAX_CELLS],
            cell_label_cnt: [0; MAX_CELLS],
            min_fuel: [u16::MAX; MAX_CELLS],
            max_step_seen: 0,
            queue_len: 0,
        }
    }

    fn reset(&mut self, num_cells: usize) {
        self.arena_len = 0;
        let limit = (self.max_step_seen + 2).min(1024);
        self.bucket_head[..limit].fill(-1);
        self.cell_label_cnt[..num_cells].fill(0);
        self.min_fuel[..num_cells].fill(u16::MAX);
        self.max_step_seen = 0;
        self.queue_len = 0;
    }
}

#[derive(Clone, Copy, Default)]
struct TransEdge {
    target: u16,
    prob: f32,
}

fn compute_expected_rival_stays(
    cfg: &MatchConfig,
    grid: &GridInfo,
    spot_stocks: &[i32],
    cur_ds: i32,
    m_eff: f32,
    teams: Option<&[OpponentTeamRecord]>,
) -> [f32; MAX_CELLS] {
    let num_cells = cfg.num_cells.min(MAX_CELLS);

    let mut smooth_step_cost = [0u8; MAX_CELLS];
    for c in 0..num_cells {
        smooth_step_cost[c] = match cfg.terrain[c] {
            0 => 2,
            1 => 3,
            3 => 1,
            _ => 0,
        };
    }

    let mut phi = [crate::grid::INF_DIST; MAX_CELLS];
    let mut pq: std::collections::BinaryHeap<std::cmp::Reverse<(i32, usize)>> =
        std::collections::BinaryHeap::new();

    let mut has_active_spot = false;
    for s in 0..cfg.num_spots {
        if spot_stocks.get(s).copied().unwrap_or(0) > 0 {
            has_active_spot = true;
            let c_i32 = cfg.spot_cell[s];
            if c_i32 >= 0 && (c_i32 as usize) < num_cells {
                let c = c_i32 as usize;
                phi[c] = 0;
                pq.push(std::cmp::Reverse((0, c)));
            }
        }
    }
    if !has_active_spot {
        for s in 0..cfg.num_spots {
            let c_i32 = cfg.spot_cell[s];
            if c_i32 >= 0 && (c_i32 as usize) < num_cells {
                let c = c_i32 as usize;
                phi[c] = 0;
                pq.push(std::cmp::Reverse((0, c)));
            }
        }
    }

    while let Some(std::cmp::Reverse((d, u))) = pq.pop() {
        if d > phi[u] {
            continue;
        }
        for dir in 0..6 {
            let nxt = grid.neigh[u][dir];
            if nxt >= 0 {
                let v = nxt as usize;
                if grid.is_pond[v] == 0 {
                    let nd = d + smooth_step_cost[v] as i32;
                    if nd < phi[v] {
                        phi[v] = nd;
                        pq.push(std::cmp::Reverse((nd, v)));
                    }
                }
            }
        }
    }

    let mut trans_edges = [[TransEdge::default(); 6]; MAX_CELLS];
    let mut trans_cnt = [0u8; MAX_CELLS];

    for u in 0..num_cells {
        if grid.is_pond[u] != 0 {
            continue;
        }
        let mut down_neighs = [0usize; 6];
        let mut down_weights = [0.0f32; 6];
        let mut cnt = 0;
        let mut weight_sum = 0.0f32;

        for dir in 0..6 {
            let nxt = grid.neigh[u][dir];
            if nxt >= 0 {
                let v = nxt as usize;
                if grid.is_pond[v] == 0 && phi[v] < phi[u] {
                    let diff = (phi[u] - phi[v]) as f32;
                    let w = (-0.8 * (smooth_step_cost[v] as f32 - diff)).exp();
                    down_neighs[cnt] = v;
                    down_weights[cnt] = w;
                    weight_sum += w;
                    cnt += 1;
                }
            }
        }

        if cnt > 0 && weight_sum > 1e-6 {
            trans_cnt[u] = cnt as u8;
            for i in 0..cnt {
                trans_edges[u][i] = TransEdge {
                    target: down_neighs[i] as u16,
                    prob: down_weights[i] / weight_sum,
                };
            }
        }
    }

    let mut mass = [0.0f32; MAX_CELLS];
    let mut inject_positions = Vec::new();
    if let Some(team_list) = teams {
        for team in team_list {
            if team.seen && team.is_active {
                for k in 0..team.num_agents {
                    let p = team.prev_pos[k];
                    if p >= 0 && (p as usize) < num_cells {
                        inject_positions.push(p as usize);
                    }
                }
            }
        }
    }
    if inject_positions.is_empty() {
        for &s in &cfg.agent_starts {
            if s >= 0 && (s as usize) < num_cells {
                inject_positions.push(s as usize);
            }
        }
    }

    let rival_teams = (m_eff - 1.0).max(0.0);
    let mass_per_agent = if !inject_positions.is_empty() {
        (rival_teams * (cfg.num_agents as f32)) / (inject_positions.len() as f32)
    } else {
        0.0
    };
    for &pos in &inject_positions {
        mass[pos] += mass_per_agent;
    }

    let hops = ((cur_ds / 3) as usize).clamp(6, 24);
    let mut expected_rival_stays = [0.0f32; MAX_CELLS];

    for _ in 0..hops {
        let mut next_mass = [0.0f32; MAX_CELLS];
        for u in 0..num_cells {
            let m = mass[u];
            if m <= 1e-5 {
                continue;
            }
            if cfg.is_road[u] != 0 {
                expected_rival_stays[u] += m * 0.8;
            }

            let num_t = trans_cnt[u] as usize;
            if num_t > 0 {
                for i in 0..num_t {
                    let edge = trans_edges[u][i];
                    next_mass[edge.target as usize] += m * edge.prob;
                }
            } else {
                next_mass[u] += m * 0.3;
            }
        }
        mass = next_mass;
    }

    expected_rival_stays
}

impl DayRepresentation {
    pub fn build(
        cfg: &MatchConfig,
        road_state: &[i32],
        prev_road_stays: Option<&[i32]>,
        spot_stocks: &[i32],
        match_collected_chains: &BitMask256,
        agent_types: &[i32],
        agent_cells: &[i32],
        current_day_1idx: i32,
        crowd_hist: Option<&CrowdStateHistory>,
    ) -> Box<Self> {
        Self::build_with_thread_limit(
            cfg, road_state, prev_road_stays, spot_stocks, match_collected_chains,
            agent_types, agent_cells, current_day_1idx, crowd_hist, usize::MAX,
        )
    }

    pub(crate) fn build_with_thread_limit(
        cfg: &MatchConfig,
        road_state: &[i32],
        prev_road_stays: Option<&[i32]>,
        spot_stocks: &[i32],
        _match_collected_chains: &BitMask256,
        _agent_types: &[i32],
        agent_cells: &[i32],
        current_day_1idx: i32,
        crowd_hist: Option<&CrowdStateHistory>,
        worker_limit: usize,
    ) -> Box<Self> {
        let num_cells = cfg.num_cells.min(MAX_CELLS);
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, road_state);

        let m_total = cfg.players;
        let m_active = crowd_hist
            .map(|h| h.active_teams_estimate())
            .unwrap_or(cfg.players as f32);
        let m_eff = crowd_hist
            .map(|h| {
                let drift_adj = h.jam_drift_bias * (cfg.players as f32);
                (h.m_eff + drift_adj).clamp(1.0, 64.0)
            })
            .unwrap_or(m_active)
            .clamp(1.0, 64.0);

        let day_0idx = (current_day_1idx - 1).max(0) as usize;
        let cur_ds = cfg.day_steps.get(day_0idx).copied().unwrap_or(60);
        let next_day_0idx = current_day_1idx as usize;
        let next_ds = cfg.day_steps.get(next_day_0idx).copied().unwrap_or(0);
        let is_last_day = (day_0idx + 1) >= cfg.day_steps.len();

        let w_tom = if is_last_day {
            0.0
        } else {
            ((next_ds as f64) / (cur_ds.max(1) as f64))
                .powf(1.35)
                .clamp(0.35, 3.20)
        };

        let expected_rival_stays = compute_expected_rival_stays(
            cfg,
            &grid,
            spot_stocks,
            cur_ds,
            m_eff,
            crowd_hist.map(|h| h.teams.as_slice()),
        );

        let mut p_busy_next = [0.0f32; MAX_CELLS];
        let mut p_jam_next = [0.0f32; MAX_CELLS];
        let t_busy = cfg.busy as f32 * m_eff;
        let t_jam = cfg.jammed as f32 * m_eff;

        for c in 0..num_cells {
            if cfg.is_road[c] != 0 {
                let our_s = if current_day_1idx >= 2 {
                    prev_road_stays
                        .and_then(|s| s.get(c))
                        .copied()
                        .unwrap_or(0) as f32
                } else {
                    0.0
                };
                if cfg.players <= 1 {
                    let proj = our_s + (grid.step_cost[c] as f32);
                    if proj >= t_jam {
                        p_busy_next[c] = 0.98;
                        p_jam_next[c] = 0.92;
                    } else if proj >= t_busy {
                        p_busy_next[c] = 0.75;
                        p_jam_next[c] = 0.08;
                    } else {
                        p_busy_next[c] = 0.05;
                        p_jam_next[c] = 0.01;
                    }
                } else {
                    let total_s = expected_rival_stays[c] + our_s;
                    let lambda = total_s.max(0.0);
                    let mu = lambda;
                    let sigma = lambda.sqrt().max(0.8);

                    let z_busy = (t_busy - mu) / sigma;
                    let z_jam = (t_jam - mu) / sigma;

                    p_busy_next[c] = (1.0 / (1.0 + (-1.702 * (-z_busy)).exp())).clamp(0.0, 1.0);
                    p_jam_next[c] = (1.0 / (1.0 + (-1.702 * (-z_jam)).exp())).clamp(0.0, 1.0);
                }
            }
        }

        let mut scenarios = [RoadScenario::default(); 3];
        for c in 0..num_cells {
            if cfg.is_road[c] != 0 {
                let jam_pct = (p_jam_next[c] * 100.0).round().clamp(0.0, 100.0) as u8;

                // Scenario 0: P50 (median)
                scenarios[0].step_cost_x4[c] = if p_jam_next[c] >= 0.50 {
                    4
                } else if p_busy_next[c] >= 0.50 {
                    2
                } else {
                    1
                };
                scenarios[0].p_jam_pct[c] = jam_pct;

                // Scenario 1: P75
                scenarios[1].step_cost_x4[c] = if p_jam_next[c] >= 0.25 {
                    4
                } else if p_busy_next[c] >= 0.25 {
                    2
                } else {
                    1
                };
                scenarios[1].p_jam_pct[c] = jam_pct;

                // Scenario 2: CVaR-P90
                scenarios[2].step_cost_x4[c] = if p_jam_next[c] >= 0.10 {
                    4
                } else if p_busy_next[c] >= 0.10 {
                    2
                } else {
                    1
                };
                scenarios[2].p_jam_pct[c] = jam_pct;
            } else {
                let cost = grid.step_cost[c];
                scenarios[0].step_cost_x4[c] = cost;
                scenarios[1].step_cost_x4[c] = cost;
                scenarios[2].step_cost_x4[c] = cost;
            }
        }

        let mut marginal_road_risk = [0u64; MAX_CELLS];
        for c in 0..num_cells {
            if cfg.is_road[c] != 0 {
                let r_state = road_state.get(c).copied().unwrap_or(0);
                let status_risk = match r_state {
                    1 => 45_000.0,
                    2 => 120_000.0,
                    _ => 0.0,
                };
                let prob_risk = p_jam_next[c] * 180_000.0 + p_busy_next[c] * 50_000.0;
                let stay_risk = (expected_rival_stays[c] / m_eff) * 25_000.0;
                let total_r = (status_risk + prob_risk + stay_risk).clamp(0.0, 250_000.0);
                marginal_road_risk[c] = total_r.round() as u64;
            }
        }

        let road_cnt = cfg.is_road.iter().take(num_cells).filter(|&&r| r != 0).count();
        let p_jam_mean = if road_cnt > 0 {
            cfg.is_road
                .iter()
                .take(num_cells)
                .enumerate()
                .filter(|(_, &r)| r != 0)
                .map(|(c, _)| p_jam_next[c])
                .sum::<f32>()
                / (road_cnt as f32)
        } else {
            0.0
        };

        let eve_of_bottleneck_true = next_ds <= 75 || p_jam_mean > 0.18;
        let fragile_roads_true =
            p_jam_mean > 0.05 || road_state.iter().take(num_cells).any(|&s| s >= 1);

        let crowd = CrowdFlowField {
            m_total,
            m_active,
            m_eff,
            expected_rival_stays,
            p_busy_next,
            p_jam_next,
            scenarios,
            marginal_road_risk,
            eve_of_bottleneck_true,
            fragile_roads_true,
        };

        // Island Connected Components
        let mut cell_island = [-1i16; MAX_CELLS];
        let mut num_islands = 0usize;
        let mut stack = [0usize; MAX_CELLS];

        for c in 0..num_cells {
            let is_plain_or_road = cfg.terrain[c] == 0 || cfg.terrain[c] == 3;
            if is_plain_or_road
                && grid.step_cost[c] <= 2
                && p_jam_next[c] < 0.50
                && cell_island[c] < 0
            {
                if num_islands >= 32 {
                    break;
                }
                let isl_id = num_islands as i16;
                num_islands += 1;
                let mut stack_len = 0;
                stack[stack_len] = c;
                stack_len += 1;
                cell_island[c] = isl_id;

                while stack_len > 0 {
                    stack_len -= 1;
                    let u = stack[stack_len];
                    for dir in 0..6 {
                        let nxt = grid.neigh[u][dir];
                        if nxt >= 0 {
                            let nid = nxt as usize;
                            let n_plain_road = cfg.terrain[nid] == 0 || cfg.terrain[nid] == 3;
                            if n_plain_road
                                && grid.step_cost[nid] <= 2
                                && p_jam_next[nid] < 0.50
                                && cell_island[nid] < 0
                            {
                                cell_island[nid] = isl_id;
                                stack[stack_len] = nid;
                                stack_len += 1;
                            }
                        }
                    }
                }
            }
        }

        if num_islands == 0 {
            num_islands = 1;
            for c in 0..num_cells {
                if grid.is_pond[c] == 0 {
                    cell_island[c] = 0;
                }
            }
        } else {
            // BFS fill remaining passable cells to nearest safe island
            let mut bfs_q = [0usize; MAX_CELLS];
            let mut head = 0;
            let mut tail = 0;
            for c in 0..num_cells {
                if cell_island[c] >= 0 {
                    bfs_q[tail] = c;
                    tail += 1;
                }
            }
            while head < tail {
                let u = bfs_q[head];
                head += 1;
                let isl = cell_island[u];
                for dir in 0..6 {
                    let nxt = grid.neigh[u][dir];
                    if nxt >= 0 {
                        let nid = nxt as usize;
                        if cell_island[nid] < 0 && grid.is_pond[nid] == 0 {
                            cell_island[nid] = isl;
                            bfs_q[tail] = nid;
                            tail += 1;
                        }
                    }
                }
            }
            for s in 0..cfg.num_spots {
                let c_i32 = cfg.spot_cell[s];
                if c_i32 >= 0 && (c_i32 as usize) < num_cells {
                    let c = c_i32 as usize;
                    if cell_island[c] < 0 {
                        cell_island[c] = 0;
                    }
                }
            }
        }

        let mut island_chain_mask = [BitMask256::default(); 32];
        for s in 0..cfg.num_spots {
            let c_i32 = cfg.spot_cell[s];
            if c_i32 >= 0 && (c_i32 as usize) < num_cells {
                let isl = cell_island[c_i32 as usize];
                if isl >= 0 && (isl as usize) < 32 {
                    island_chain_mask[isl as usize].set(cfg.spot_chain[s]);
                }
            }
        }

        let mut brand_counts = [0usize; MAX_CHAINS];
        for s in 0..cfg.num_spots {
            let st = spot_stocks.get(s).copied().unwrap_or(0);
            if st > 0 {
                let ch_i32 = cfg.spot_chain[s];
                if ch_i32 >= 0 && (ch_i32 as usize) < MAX_CHAINS {
                    brand_counts[ch_i32 as usize] += 1;
                }
            }
        }
        let mut singleton_brand_mask = BitMask256::default();
        for (ch, &cnt) in brand_counts.iter().enumerate() {
            if cnt == 1 {
                singleton_brand_mask.set(ch as i32);
            }
        }

        let mut spot_jam_safety = [0u16; MAX_SPOTS];
        for s in 0..cfg.num_spots.min(MAX_SPOTS) {
            let c_i32 = cfg.spot_cell[s];
            if c_i32 >= 0 && (c_i32 as usize) < num_cells {
                let c = c_i32 as usize;
                let mut safe_cnt = 0u16;
                for dir in 0..6 {
                    let nxt = grid.neigh[c][dir];
                    if nxt >= 0 {
                        let nid = nxt as usize;
                        if p_jam_next[nid] < 0.50 && grid.step_cost[nid] <= 2 {
                            safe_cnt += 1;
                        }
                    }
                }
                spot_jam_safety[s] = safe_cnt;
            }
        }

        let mut spot_bridge_potential = [0i64; MAX_SPOTS];
        for s in 0..cfg.num_spots.min(MAX_SPOTS) {
            let st = spot_stocks.get(s).copied().unwrap_or(0);
            let mut pot = (st as i64) * 100;
            let ch = cfg.spot_chain[s];
            if singleton_brand_mask.get(ch) {
                pot += 2000;
            }
            pot += (spot_jam_safety[s] as i64) * 50;
            spot_bridge_potential[s] = pot;
        }

        // Bridge relays selection
        let mut relay_candidates: Vec<(i64, usize)> = Vec::with_capacity(num_cells);
        for c in 0..num_cells {
            if grid.is_pond[c] != 0 {
                continue;
            }
            let mut touched_islands = 0u32;
            for dir in 0..6 {
                let nxt = grid.neigh[c][dir];
                if nxt >= 0 {
                    let nid = nxt as usize;
                    let isl = cell_island[nid];
                    if isl >= 0 && (isl as usize) < 32 {
                        touched_islands |= 1 << isl;
                    }
                }
            }
            let distinct_islands = touched_islands.count_ones();
            let plain_bonus = if cfg.terrain[c] == 0 { 500 } else { 0 };
            let score = (distinct_islands as i64) * 10_000
                + plain_bonus
                - (marginal_road_risk[c] as i64 / 10);
            relay_candidates.push((score, c));
        }
        relay_candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0));

        let mut bridge_relays = [0i32; 16];
        let mut bridge_relay_cnt = 0usize;
        for &(_, cell) in &relay_candidates {
            if bridge_relay_cnt >= 16 {
                break;
            }
            let is_spot = cfg.cell_spot.get(cell).copied().unwrap_or(-1) >= 0;
            if !is_spot {
                bridge_relays[bridge_relay_cnt] = cell as i32;
                bridge_relay_cnt += 1;
            }
        }

        let potential = IslandBridgePotential {
            w_tom,
            num_islands,
            cell_island,
            island_chain_mask,
            singleton_brand_mask,
            spot_jam_safety,
            spot_bridge_potential,
            bridge_relays,
            bridge_relay_cnt,
        };

        // Build MacroParetoGraph
        let mut num_nodes = 0usize;
        let mut node_cells = [0i32; MAX_PARETO_NODES];
        let mut spot_to_node = [u16::MAX; MAX_SPOTS];
        let mut agent_to_node = [u16::MAX; MAX_AGENTS];
        let mut relay_to_node = [u16::MAX; 16];
        let mut cell_to_node = vec![-1i16; num_cells];

        let mut register_node = |c_i32: i32| -> u16 {
            if c_i32 >= 0 && (c_i32 as usize) < num_cells {
                let c = c_i32 as usize;
                if cell_to_node[c] >= 0 {
                    return cell_to_node[c] as u16;
                }
                if num_nodes < MAX_PARETO_NODES {
                    let n = num_nodes;
                    node_cells[n] = c_i32;
                    cell_to_node[c] = n as i16;
                    num_nodes += 1;
                    return n as u16;
                }
            }
            u16::MAX
        };

        for s in 0..cfg.num_spots {
            let node = register_node(cfg.spot_cell[s]);
            if s < MAX_SPOTS {
                spot_to_node[s] = node;
            }
        }

        for (a, &c_i32) in agent_cells.iter().enumerate().take(cfg.num_agents) {
            let node = register_node(c_i32);
            if a < MAX_AGENTS {
                agent_to_node[a] = node;
            }
        }

        for r in 0..potential.bridge_relay_cnt.min(16) {
            relay_to_node[r] = register_node(potential.bridge_relays[r]);
        }

        let total_pairs = num_nodes * num_nodes;
        let mut arcs = vec![[MacroArc::default(); MAX_PARETO_K]; total_pairs];
        let mut arc_cnt = vec![0u8; total_pairs];
        let mut dir_pool = Vec::with_capacity(65536);

        let cur_ds_u16 = cur_ds as u16;
        let max_search_steps = (cur_ds_u16 + 8).max(64).min(1020);
        let max_search_fuel = (cfg.fuel_limit as u16).min(1000);

        let hw_t = thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
        let n_workers = if num_nodes < 8 {
            1
        } else if cfg!(test) {
            hw_t.clamp(2, 4).min(num_nodes)
        } else {
            hw_t.clamp(2, 16).min(num_nodes)
        }.min(worker_limit);

        struct NodeRowOut {
            row_arcs: Vec<[MacroArc; MAX_PARETO_K]>,
            row_cnt: Vec<u8>,
            row_dirs: Vec<u8>,
        }

        let compute_row = |u: usize, ws: &mut ParetoSearchWorkspace| -> NodeRowOut {
            let mut row_arcs = vec![[MacroArc::default(); MAX_PARETO_K]; num_nodes];
            let mut row_cnt = vec![0u8; num_nodes];
            let mut row_dirs = Vec::with_capacity(num_nodes * 16);
            let mut scratch_dirs = [0u8; 1024];
            let mut scratch_cells = [0u16; 1024];

            let src_cell = node_cells[u] as usize;
            ws.reset(num_cells);

            let arena = &mut ws.label_arena[..];
            let q_next = &mut ws.queue_next[..];
            let p_jam_s0 = &crowd.scenarios[0].p_jam_pct;

            arena[0] = SearchLabel {
                cell: src_cell as u16,
                steps: 0,
                fuel: 0,
                jam_exposure: 0,
                road_stays: 0,
                prev_label: u32::MAX,
                dir_from_prev: 255,
                pruned: false,
            };
            q_next[0] = -1;
            ws.arena_len = 1;
            ws.cell_labels[src_cell][0] = 0;
            ws.cell_label_cnt[src_cell] = 1;
            ws.min_fuel[src_cell] = 0;
            ws.bucket_head[0] = 0;
            ws.queue_len = 1;

            let cur_limit = (max_search_steps as usize + 1).min(1024);
            for cur_step in 0..cur_limit {
                if ws.queue_len == 0 {
                    break;
                }
                while ws.bucket_head[cur_step] != -1 {
                    let cur_idx = ws.bucket_head[cur_step] as usize;
                    ws.bucket_head[cur_step] = q_next[cur_idx];
                    ws.queue_len -= 1;

                    let cur_lab = arena[cur_idx];
                    if cur_lab.pruned {
                        continue;
                    }

                    let c = cur_lab.cell as usize;
                    let step_delta = grid.step_cost[c] as u16;
                    let fuel_delta = grid.fuel_cost[c] as u16;
                    let cand_steps = cur_lab.steps + step_delta;
                    let cand_fuel = cur_lab.fuel + fuel_delta;

                    if cand_steps > max_search_steps || cand_fuel > max_search_fuel {
                        continue;
                    }

                    for dir in 0..6 {
                        let nxt = grid.neigh[c][dir];
                        if nxt < 0 {
                            continue;
                        }
                        let nid = nxt as usize;

                        if cand_fuel > ws.min_fuel[nid] || ws.arena_len >= PARETO_ARENA_CAP {
                            continue;
                        }

                        let cand_jam = cur_lab.jam_exposure + p_jam_s0[nid] as u16;
                        let cand_stays = cur_lab.road_stays
                            + if grid.is_road[nid] != 0 {
                                grid.step_cost[nid] as u16
                            } else {
                                0
                            };

                        let k = ws.cell_label_cnt[nid] as usize;

                        if cand_fuel < ws.min_fuel[nid] {
                            ws.min_fuel[nid] = cand_fuel;
                            if k > 0 {
                                let last_idx = ws.cell_labels[nid][k - 1] as usize;
                                if arena[last_idx].steps == cand_steps {
                                    arena[last_idx].pruned = true;
                                    let new_idx = ws.arena_len;
                                    arena[new_idx] = SearchLabel {
                                        cell: nid as u16,
                                        steps: cand_steps,
                                        fuel: cand_fuel,
                                        jam_exposure: cand_jam,
                                        road_stays: cand_stays,
                                        prev_label: cur_idx as u32,
                                        dir_from_prev: dir as u8,
                                        pruned: false,
                                    };
                                    q_next[new_idx] = ws.bucket_head[cand_steps as usize];
                                    ws.bucket_head[cand_steps as usize] = new_idx as i32;
                                    ws.cell_labels[nid][k - 1] = new_idx as u32;
                                    ws.arena_len = new_idx + 1;
                                    ws.queue_len += 1;
                                    if (cand_steps as usize) > ws.max_step_seen {
                                        ws.max_step_seen = cand_steps as usize;
                                    }
                                    continue;
                                }
                            }
                            if k < MAX_PARETO_K {
                                let new_idx = ws.arena_len;
                                arena[new_idx] = SearchLabel {
                                    cell: nid as u16,
                                    steps: cand_steps,
                                    fuel: cand_fuel,
                                    jam_exposure: cand_jam,
                                    road_stays: cand_stays,
                                    prev_label: cur_idx as u32,
                                    dir_from_prev: dir as u8,
                                    pruned: false,
                                };
                                q_next[new_idx] = ws.bucket_head[cand_steps as usize];
                                ws.bucket_head[cand_steps as usize] = new_idx as i32;
                                ws.cell_labels[nid][k] = new_idx as u32;
                                ws.cell_label_cnt[nid] += 1;
                                ws.arena_len = new_idx + 1;
                                ws.queue_len += 1;
                                if (cand_steps as usize) > ws.max_step_seen {
                                    ws.max_step_seen = cand_steps as usize;
                                }
                            }
                            continue;
                        }

                        // cand_fuel == ws.min_fuel[nid]
                        let mut replace_idx = None;
                        let mut dominated = false;
                        for i in 0..k {
                            let exist_idx = ws.cell_labels[nid][i] as usize;
                            let exist = &arena[exist_idx];
                            if exist.steps == cand_steps && exist.fuel == cand_fuel {
                                if (cand_jam, cand_stays) < (exist.jam_exposure, exist.road_stays) {
                                    replace_idx = Some(i);
                                } else {
                                    dominated = true;
                                }
                                break;
                            }
                        }
                        if dominated {
                            continue;
                        }

                        if let Some(r_slot) = replace_idx {
                            let old_idx = ws.cell_labels[nid][r_slot] as usize;
                            arena[old_idx].pruned = true;
                            let new_idx = ws.arena_len;
                            arena[new_idx] = SearchLabel {
                                cell: nid as u16,
                                steps: cand_steps,
                                fuel: cand_fuel,
                                jam_exposure: cand_jam,
                                road_stays: cand_stays,
                                prev_label: cur_idx as u32,
                                dir_from_prev: dir as u8,
                                pruned: false,
                            };
                            q_next[new_idx] = ws.bucket_head[cand_steps as usize];
                            ws.bucket_head[cand_steps as usize] = new_idx as i32;
                            ws.cell_labels[nid][r_slot] = new_idx as u32;
                            ws.arena_len = new_idx + 1;
                            ws.queue_len += 1;
                            if (cand_steps as usize) > ws.max_step_seen {
                                ws.max_step_seen = cand_steps as usize;
                            }
                        }
                    }
                }
            }

            for v in 0..num_nodes {
                if u == v {
                    continue;
                }
                let dst_cell = node_cells[v] as usize;
                let cnt = ws.cell_label_cnt[dst_cell] as usize;
                if cnt == 0 {
                    continue;
                }

                let mut active = [SearchLabel::default(); MAX_PARETO_K];
                let mut active_cnt = 0;
                for i in 0..cnt {
                    let lab = arena[ws.cell_labels[dst_cell][i] as usize];
                    if !lab.pruned {
                        active[active_cnt] = lab;
                        active_cnt += 1;
                    }
                }
                if active_cnt == 0 {
                    continue;
                }

                active[..active_cnt].sort_unstable_by(|a, b| {
                    a.steps
                        .cmp(&b.steps)
                        .then_with(|| b.fuel.cmp(&a.fuel))
                        .then_with(|| b.jam_exposure.cmp(&a.jam_exposure))
                });

                let mut arc_slot = 0;
                for lab in &active[..active_cnt] {
                    let mut curr_lab = *lab;
                    let mut d_len = 0usize;
                    while curr_lab.prev_label != u32::MAX && d_len < 1024 {
                        scratch_dirs[d_len] = curr_lab.dir_from_prev;
                        scratch_cells[d_len] = curr_lab.cell;
                        d_len += 1;
                        curr_lab = arena[curr_lab.prev_label as usize];
                    }

                    let dir_offset = row_dirs.len() as u32;
                    let dir_len = d_len as u16;
                    scratch_dirs[..d_len].reverse();
                    scratch_cells[..d_len].reverse();
                    row_dirs.extend_from_slice(&scratch_dirs[..d_len]);

                    // Record up to 2 stocked intermediate pass-through spots along u -> v
                    let mut pass_sp = [-1i16, -1i16];
                    let mut pc = 0usize;
                    for &ic_u16 in scratch_cells[..d_len.saturating_sub(1)].iter() {
                        let ic = ic_u16 as usize;
                        if ic < cfg.cell_spot.len() {
                            let sp = cfg.cell_spot[ic];
                            if sp >= 0
                                && (sp as usize) < spot_stocks.len()
                                && spot_stocks[sp as usize] > 0
                                && pass_sp[0] != sp as i16
                            {
                                pass_sp[pc] = sp as i16;
                                pc += 1;
                                if pc >= 2 {
                                    break;
                                }
                            }
                        }
                    }

                    row_arcs[v][arc_slot] = MacroArc {
                        steps: lab.steps,
                        fuel: lab.fuel,
                        jam_exposure: lab.jam_exposure,
                        road_stays: lab.road_stays,
                        dir_offset,
                        dir_len,
                        flags: 0,
                        pass_sp,
                    };
                    arc_slot += 1;
                }
                row_cnt[v] = arc_slot as u8;
            }

            NodeRowOut {
                row_arcs,
                row_cnt,
                row_dirs,
            }
        };

        let mut row_outs: Vec<Option<NodeRowOut>> = (0..num_nodes).map(|_| None).collect();
        if n_workers <= 1 {
            let mut ws = ParetoSearchWorkspace::new();
            for (u, slot) in row_outs.iter_mut().enumerate() {
                *slot = Some(compute_row(u, &mut ws));
            }
        } else {
            let next_u = AtomicUsize::new(0);
            let worker_lists: Vec<std::sync::Mutex<Vec<(usize, NodeRowOut)>>> =
                (0..n_workers).map(|_| std::sync::Mutex::new(Vec::new())).collect();
            thread::scope(|scope| {
                for wl in &worker_lists {
                    let next_ref = &next_u;
                    scope.spawn(move || {
                        let mut ws = ParetoSearchWorkspace::new();
                        let mut local = Vec::new();
                        loop {
                            let u = next_ref.fetch_add(1, AtomicOrd::Relaxed);
                            if u >= num_nodes {
                                break;
                            }
                            local.push((u, compute_row(u, &mut ws)));
                        }
                        *wl.lock().unwrap() = local;
                    });
                }
            });
            for wl in worker_lists {
                for (u, ro) in wl.into_inner().unwrap() {
                    row_outs[u] = Some(ro);
                }
            }
        }

        for (u, ro_opt) in row_outs.into_iter().enumerate() {
            if let Some(ro) = ro_opt {
                let base_dir_off = dir_pool.len() as u32;
                dir_pool.extend_from_slice(&ro.row_dirs);
                let row_base = u * num_nodes;
                for v in 0..num_nodes {
                    let c = ro.row_cnt[v] as usize;
                    arc_cnt[row_base + v] = c as u8;
                    for slot in 0..c {
                        let mut a = ro.row_arcs[v][slot];
                        a.dir_offset += base_dir_off;
                        arcs[row_base + v][slot] = a;
                    }
                }
            }
        }

        let pareto = MacroParetoGraph {
            num_nodes,
            node_cells,
            spot_to_node,
            agent_to_node,
            relay_to_node,
            arcs,
            arc_cnt,
            dir_pool,
        };

        Box::new(Self {
            crowd,
            potential,
            pareto,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{BitMask256, GridInfo};
    use crate::json::parse_json;
    use crate::wire::{parse_day_info, parse_match_config, parse_others, MatchConfig, OpponentAgentObs};

    fn make_synthetic_corridor_cfg() -> MatchConfig {
        // 6x5 grid (wire terrain: 0=PLAIN[2s,1f], 1=ROAD[1s,2f], 2=MOUNTAIN[3s,2f], 3=POND).
        // Start cell (0,0)=0, Spot 0 at (5,0)=5:
        // - Upper road arc: (0,0)->(1,0)->(2,0)->(3,0)->(4,0)->(5,0) = (6s, 9f)
        // - Pure plain arc: (0,0)->(1,1)->(2,1)->(3,1)->(4,1)->(5,1)->(5,0) = (12s, 6f)
        // - Unsupported concave Pareto arcs:
        //   (0,0)->(1,0)->(2,0)->(3,1)->(4,1)->(5,1)->(5,0) = (10s, 8f) [strictly concave: 10 + 2*8 = 26 > 24!]
        //   (0,0)->(1,0)->(2,1)->(3,1)->(4,1)->(5,1)->(5,0) = (11s, 7f) [strictly concave: 11 + 2*7 = 25 > 24!]
        // If rem_steps=10 and rem_fuel=8, ONLY the unsupported (10s, 8f) Pareto arc is feasible!
        let src = r#"{
          "map": {
            "width": 6,
            "height": 5,
            "cells": [
              [0, 1, 1, 1, 1, 0],
              [0, 0, 0, 0, 0, 0],
              [0, 1, 1, 0, 0, 0],
              [0, 0, 0, 1, 1, 1],
              [0, 0, 0, 0, 0, 0]
            ]
          },
          "spots": [
            {"id": 0, "x": 5, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 5, "y": 4, "brand": 1, "stocks": 1}
          ],
          "agents": [0, 24],
          "daySteps": [90, 60, 180],
          "fuelLimits": 80,
          "busyThreshold": 2.0,
          "jammedThreshold": 5.0,
          "players": 20
        }"#;
        parse_match_config(&parse_json(src).unwrap()).unwrap()
    }

    #[test]
    fn test_parse_others_afk_and_20_player_crowd_risk_nonzero() {
        let cfg = make_synthetic_corridor_cfg();
        let day0_json = parse_json(r#"{
          "day": 0,
          "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}],
          "traffics": [],
          "others": [
            {"id": 2, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]},
            {"id": 3, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]},
            {"id": 4, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]}
          ]
        }"#).unwrap();
        let day1_json = parse_json(r#"{
          "day": 1,
          "agents": [{"pos": 5, "fuel": 71}, {"pos": 24, "fuel": 80}],
          "traffics": [{"pos": 1, "status": 1}, {"pos": 2, "status": 2}],
          "others": [
            {"id": 2, "agents": [{"pos": 5, "fuel": 71}, {"pos": 19, "fuel": 80}]},
            {"id": 3, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]},
            {"id": 4, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]}
          ]
        }"#).unwrap();

        let d0 = parse_day_info(&day0_json).unwrap();
        let d1 = parse_day_info(&day1_json).unwrap();
        let oth0 = parse_others(&d0.others, cfg.num_cells);
        let oth1 = parse_others(&d1.others, cfg.num_cells);
        assert_eq!(oth1.len(), 3);
        assert_eq!(oth1[0].team_id, 2);

        let mut hist = CrowdStateHistory::new();
        hist.update(&cfg, d0.day, &d0.build_road_state(cfg.num_cells), &oth0, None);
        hist.update(&cfg, d1.day, &d1.build_road_state(cfg.num_cells), &oth1, None);

        // Team 2 moved (agent 0 used fuel -> patrol; agent 1 moved from 24->19 keeping fuel 80 -> tanker!).
        // Teams 3 & 4 stayed motionless with full fuel -> AFK!
        assert!(hist.is_inferred_tanker(2, 1), "agent 1 of team 2 moved without fuel loss -> tanker");
        assert!(hist.active_teams_estimate() < 10.0, "AFK teams must reduce active_teams_estimate from 20");

        let rs1 = d1.build_road_state(cfg.num_cells);
        let repr = DayRepresentation::build(
            &cfg,
            &rs1,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &[0, 1],
            &[5, 24],
            2, // Day 2 (1-indexed), next day has 180 steps vs 60 today
            Some(&hist),
        );
        let max_risk = repr.crowd.marginal_road_risk[..cfg.num_cells].iter().copied().max().unwrap_or(0);
        assert!(max_risk > 0, "20-player marginal_road_risk must NOT be zeroed out");
        assert!(repr.potential.w_tom > 1.0, "w_tom={} should boost positioning before 180-step Day 3", repr.potential.w_tom);

        // Finding 2: Verify prev_expected_rival_stays is populated by update and jam_drift_bias calibrates m_eff
        assert!(
            hist.prev_expected_rival_stays.iter().any(|&v| v > 0.0),
            "prev_expected_rival_stays must be populated after update even when agents stand on plain cells"
        );
        assert!(
            hist.jam_drift_bias > 0.0,
            "unexpected Day 1 road congestion must produce positive jam_drift_bias, got {}",
            hist.jam_drift_bias
        );
        assert!(
            repr.crowd.m_eff > hist.m_eff,
            "DayRepresentation::build must consume positive jam_drift_bias to calibrate m_eff upward ({} vs {})",
            repr.crowd.m_eff,
            hist.m_eff
        );

        // Verify record_expected_stays + negative drift reduces calibrated m_eff
        let mut high_stays = [0.0f32; MAX_CELLS];
        high_stays[1] = 200.0;
        high_stays[2] = 200.0;
        high_stays[3] = 200.0;
        high_stays[4] = 200.0;
        hist.record_expected_stays(&high_stays);
        assert_eq!(hist.prev_expected_rival_stays[1], 200.0);

        // Finding 1: Verify first-time observation on day_0idx = 2 keeps newly observed team active
        let mid_match_obs = vec![OpponentTeamObs {
            team_id: 5,
            agents: vec![OpponentAgentObs { pos: 0, fuel: 80, kind: None }],
        }];
        let empty_rs = vec![0i32; cfg.num_cells];
        hist.update(&cfg, 2, &empty_rs, &mid_match_obs, None);
        assert!(
            hist.teams.iter().find(|t| t.team_id == 5).unwrap().is_active,
            "Newly observed team on day_0idx = 2 must stay active on first observation"
        );
        assert!(
            hist.jam_drift_bias < 0.0,
            "zero observed congestion after high predicted stays must shift jam_drift_bias negative, got {}",
            hist.jam_drift_bias
        );
        let repr_neg = DayRepresentation::build(
            &cfg,
            &empty_rs,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &[0, 1],
            &[5, 24],
            3,
            Some(&hist),
        );
        assert!(
            repr_neg.crowd.m_eff < hist.m_eff,
            "negative jam_drift_bias must calibrate m_eff downward ({} vs {})",
            repr_neg.crowd.m_eff,
            hist.m_eff
        );

        // Subsequent stationary full-fuel observation of team 5 on day_0idx = 3 marks it AFK
        hist.update(&cfg, 3, &empty_rs, &mid_match_obs, None);
        assert!(
            !hist.teams.iter().find(|t| t.team_id == 5).unwrap().is_active,
            "Previously seen team remaining unmoved with full fuel on day_0idx = 3 must be marked AFK"
        );
    }

    #[test]
    fn test_macro_pareto_graph_guards_negative_cells_and_max_pareto_nodes() {
        let mut cfg = make_synthetic_corridor_cfg();
        let rs = vec![0i32; cfg.num_cells];

        // 1. Negative agent_cells and negative spot_cell must never wrap around as usize or panic
        cfg.spot_cell[1] = -1;
        let repr_neg = DayRepresentation::build(
            &cfg,
            &rs,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &[0, 0],
            &[-1, 24],
            1,
            None,
        );
        assert_eq!(repr_neg.pareto.spot_to_node[1], u16::MAX);
        assert_eq!(repr_neg.pareto.agent_to_node[0], u16::MAX);
        assert!(repr_neg
            .pareto
            .arcs_between(repr_neg.pareto.agent_to_node[0] as usize, 0)
            .is_empty());

        // 2. Exceeding MAX_PARETO_NODES (270 spots + 8 agents + 16 relays = 294 > 280) caps cleanly at 280
        let mut big = make_synthetic_corridor_cfg();
        big.width = 20;
        big.height = 20;
        big.num_cells = 400;
        big.terrain = vec![0i32; 400];
        big.is_road = vec![0u8; 400];
        big.cell_spot = vec![-1i32; 400];
        big.num_spots = 270;
        big.spot_cell = (0..270).collect();
        for s in 0..270 {
            big.cell_spot[s] = s as i32;
        }
        big.spot_chain = (0..270).map(|s| (s % 64) as i32).collect();
        big.spot_stock = vec![1i32; 270];
        big.num_agents = 8;
        big.agent_starts = (270..278).collect();
        big.day_steps = vec![8];
        big.fuel_limit = 8;

        let big_rs = vec![0i32; 400];
        let repr_big = DayRepresentation::build(
            &big,
            &big_rs,
            None,
            &big.spot_stock,
            &BitMask256::default(),
            &[0; 8],
            &big.agent_starts,
            1,
            None,
        );
        assert_eq!(repr_big.pareto.num_nodes, MAX_PARETO_NODES);
        assert_eq!(repr_big.pareto.relay_to_node[15], u16::MAX);
    }

    #[test]
    fn test_macro_pareto_graph_retains_multiple_nondominated_arcs_and_valid_dirs() {
        let cfg = make_synthetic_corridor_cfg();
        let rs = vec![0i32; cfg.num_cells];
        let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);
        let repr = DayRepresentation::build(
            &cfg,
            &rs,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &[0, 0],
            &cfg.agent_starts,
            1,
            None,
        );
        let u = repr.pareto.agent_to_node[0] as usize;
        let v = repr.pareto.spot_to_node[0] as usize;
        let arcs = repr.pareto.arcs_between(u, v);
        assert!(arcs.len() >= 3, "expected >=3 non-dominated Pareto arcs including unsupported (10s, 8f), got {:?}", arcs);
        let unsupported = repr
            .pareto
            .best_arc_within_fuel(u, v, 8, 10)
            .expect("must find unsupported concave (10s, 8f) arc missed by linear scalarization");
        assert_eq!((unsupported.steps, unsupported.fuel), (10, 8));

        // Verify strictly decreasing fuel as steps increase along Pareto frontier, and verify exact walk!
        for w in arcs.windows(2) {
            assert!(w[0].steps <= w[1].steps);
            assert!(w[0].fuel > w[1].fuel || (w[0].fuel == w[1].fuel && w[0].jam_exposure > w[1].jam_exposure));
        }
        for arc in arcs {
            let mut cur = cfg.agent_starts[0] as usize;
            let mut st = 0u16;
            let mut fl = 0u16;
            for &d in repr.pareto.arc_dirs(arc) {
                assert!(d < 6);
                st += g.step_cost[cur] as u16;
                fl += g.fuel_cost[cur] as u16;
                let nxt = g.neigh[cur][d as usize];
                assert!(nxt >= 0, "arc stepped into pond/oob");
                cur = nxt as usize;
            }
            assert_eq!(cur as i32, cfg.spot_cell[0]);
            assert_eq!(st, arc.steps);
            assert_eq!(fl, arc.fuel);
        }
    }

    #[test]
    fn test_day_representation_on_final_m1_and_mock_q01() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let fm1_s = std::fs::read_to_string(root.join("official/jp/maps/final_m1.json")).unwrap();
        let cfg_fm1 = parse_match_config(&parse_json(&fm1_s).unwrap()).unwrap();
        let rs = vec![0i32; cfg_fm1.num_cells];
        let roles = vec![0i32; cfg_fm1.num_agents];
        let mut min_ms = f64::MAX;
        let mut best_repr = None;
        for _ in 0..4 {
            let t0 = std::time::Instant::now();
            let repr = DayRepresentation::build(
                &cfg_fm1,
                &rs,
                None,
                &cfg_fm1.spot_stock,
                &BitMask256::default(),
                &roles,
                &cfg_fm1.agent_starts,
                1,
                None,
            );
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if ms < min_ms {
                min_ms = ms;
                best_repr = Some(repr);
            }
        }
        let repr = best_repr.unwrap();
        assert!(min_ms < 40.0, "best-of-4 DayRepresentation took {:.2}ms", min_ms);
        assert!(repr.potential.num_islands >= 1);
        assert!(repr.pareto.num_nodes >= cfg_fm1.num_spots);
    }
}
