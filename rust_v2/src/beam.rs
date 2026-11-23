use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrd};
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{
    BitMask256, SplitMix64, ACT_SAFE_CAP, INF_DIST, MAX_CHAINS,
};
use crate::pool::{
    build_column_from_actions, push_col_act, PatrolColumn, RefuelSource,
};
use crate::repr::DayRepresentation;
use crate::solver::SolverProblem;

#[derive(Clone, Copy, Debug)]
pub struct BeamConfig {
    pub max_width: usize,
    pub max_depth: usize,
    pub time_budget_ms: f64,
    pub seed: u64,
    pub source_tag: u8,
    pub missed_chains_hint: BitMask256,
}

pub struct ChokudaiBeamEngine;

const ACT_ROOT: u8 = 255;
const ACT_WAIT_ONLY: u8 = 254;

#[derive(Clone, Copy)]
struct BeamArenaNode {
    parent: u32,
    depth: u8,
    cur_node: u16,
    cur_cell: u16,
    steps: u16,
    fuel: i16,
    udon_count: u16,
    need_refuel: u8,
    req_cell: i16,
    arc_u: u16,
    arc_v: u16,
    arc_slot: u8,
    wait_after: u16,
    spot_mask: BitMask256,
    chain_mask: BitMask256,
    chain_hash: u64,
    score: i64,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct HeapEntry {
    score: i64,
    idx: u32,
}

impl Ord for HeapEntry {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .cmp(&other.score)
            .then_with(|| other.idx.cmp(&self.idx))
    }
}

impl PartialOrd for HeapEntry {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct ZobristTable {
    keys: Vec<u64>,
    scores: Vec<i64>,
    mask: usize,
}

impl ZobristTable {
    fn new(cap_pow2: usize) -> Self {
        let sz = cap_pow2.next_power_of_two().max(64);
        Self {
            keys: vec![0u64; sz],
            scores: vec![i64::MIN; sz],
            mask: sz - 1,
        }
    }

    #[inline]
    fn check_and_insert(&mut self, raw_key: u64, score: i64) -> bool {
        let key = if raw_key == 0 { 1 } else { raw_key };
        let s0 = (key as usize) & self.mask;
        if self.keys[s0] == key {
            if score > self.scores[s0] {
                self.scores[s0] = score;
                return true;
            }
            return false;
        }
        if self.keys[s0] == 0 {
            self.keys[s0] = key;
            self.scores[s0] = score;
            return true;
        }
        let s1 = (s0 + 1) & self.mask;
        if self.keys[s1] == key {
            if score > self.scores[s1] {
                self.scores[s1] = score;
                return true;
            }
            return false;
        }
        if self.keys[s1] == 0 || score > self.scores[s1] {
            self.keys[s1] = key;
            self.scores[s1] = score;
            return true;
        }
        false
    }
}

fn reconstruct_node_actions(
    prob: &SolverProblem,
    repr: &DayRepresentation,
    arena: &[BeamArenaNode],
    leaf_idx: usize,
) -> (Vec<u8>, Vec<i16>, i32, i32, i32) {
    let mut chain_idxs = Vec::with_capacity(16);
    let mut cur = leaf_idx as u32;
    while cur != u32::MAX {
        let node = &arena[cur as usize];
        if node.parent != u32::MAX {
            chain_idxs.push(cur as usize);
        }
        cur = node.parent;
    }
    chain_idxs.reverse();

    let root = &arena[0];
    let mut kinds = Vec::with_capacity(64);
    let mut vals = Vec::with_capacity(64);
    let mut cur_c = root.cur_cell as i32;
    let mut cur_t = 0i32;

    if root.wait_after > 0 {
        push_col_act(&mut kinds, &mut vals, 1, root.wait_after as i32);
        cur_t += root.wait_after as i32;
    }

    for &idx in &chain_idxs {
        let step_node = &arena[idx];
        if step_node.arc_slot != ACT_WAIT_ONLY && step_node.arc_slot != ACT_ROOT {
            let arcs = repr
                .pareto
                .arcs_between(step_node.arc_u as usize, step_node.arc_v as usize);
            if (step_node.arc_slot as usize) < arcs.len() {
                let arc = &arcs[step_node.arc_slot as usize];
                for &d in repr.pareto.arc_dirs(arc) {
                    let cu = cur_c as usize;
                    let sc = prob.grid.step_cost[cu] as i32;
                    let nb = prob.grid.neigh[cu][d as usize];
                    if nb < 0 || cur_t + sc > prob.day_steps || kinds.len() + 2 > ACT_SAFE_CAP {
                        break;
                    }
                    push_col_act(&mut kinds, &mut vals, 0, d as i32);
                    cur_t += sc;
                    cur_c = nb;
                }
            }
        }
        if step_node.wait_after > 0 && cur_t < prob.day_steps {
            let w = (step_node.wait_after as i32).min(prob.day_steps - cur_t);
            push_col_act(&mut kinds, &mut vals, 1, w);
            cur_t += w;
        }
    }

    let leaf = &arena[leaf_idx];
    let cur_f = leaf.fuel as i32;
    (kinds, vals, cur_c, cur_t, cur_f)
}

fn find_island_target_cell(
    prob: &SolverProblem,
    repr: &DayRepresentation,
    cur_cell: i32,
    target_isl: usize,
    visited_spots: &BitMask256,
) -> Option<i32> {
    if prob.apsp_steps.is_empty() {
        return None;
    }
    let mut best_cell = None;
    let mut best_val = i64::MIN;
    for s in 0..prob.num_spots {
        if prob.spot_stock[s] <= 0 || visited_spots.get(s as i32) {
            continue;
        }
        let sc = prob.spot_cell[s];
        if sc < 0 || (sc as usize) >= prob.grid.n {
            continue;
        }
        let isl = repr.potential.cell_island[sc as usize];
        let d = prob.p_steps(1, cur_cell, sc);
        if d <= 0 || d >= INF_DIST {
            continue;
        }
        let ch = prob.spot_chain[s];
        let mut v = repr.potential.spot_bridge_potential[s] * 10 - (d as i64) * 300;
        if isl == target_isl as i16 {
            v += 50_000;
        }
        if !prob.match_chain_mask.get(ch) {
            v += 80_000;
        }
        if v > best_val {
            best_val = v;
            best_cell = Some(sc);
        }
    }
    best_cell
}

impl ChokudaiBeamEngine {
    pub fn search_patrol_columns(
        prob: &SolverProblem,
        repr: &DayRepresentation,
        cfg: &BeamConfig,
    ) -> Vec<PatrolColumn> {
        Self::search_patrol_columns_with_duals(prob, repr, cfg, None)
    }

    pub fn search_patrol_columns_with_duals(
        prob: &SolverProblem,
        repr: &DayRepresentation,
        cfg: &BeamConfig,
        duals: Option<&[i64; MAX_CHAINS]>,
    ) -> Vec<PatrolColumn> {
        if prob.num_patrols == 0 || prob.day_steps < 0 {
            return Vec::new();
        }
        if prob.day_steps == 0 {
            let mut out = Vec::with_capacity(prob.num_patrols);
            for p in 0..prob.num_patrols {
                if let Some(col) = build_column_from_actions(
                    prob,
                    Some(repr),
                    p,
                    Vec::new(),
                    Vec::new(),
                    RefuelSource::None,
                    cfg.source_tag,
                ) {
                    out.push(col);
                }
            }
            return out;
        }

        let start_all = Instant::now();
        let total_budget_s = (cfg.time_budget_ms.max(2.0)) * 0.001;
        let total_deadline = start_all + Duration::from_secs_f64(total_budget_s);

        let num_nodes = repr.pareto.num_nodes;
        let max_depth = cfg.max_depth.clamp(1, 32);
        let max_width = cfg.max_width.clamp(2, 512);
        let day_steps_u16 = prob.day_steps as u16;

        let mut rng = SplitMix64::new(cfg.seed ^ 0x9E37_79B9_2026_0002);
        let mut zobrist_node = vec![0u64; num_nodes.max(1)];
        for z in &mut zobrist_node {
            *z = rng.next_u64();
        }
        let mut zobrist_fuel = [0u64; 256];
        for z in &mut zobrist_fuel {
            *z = rng.next_u64();
        }
        let mut zobrist_chain = [0u64; MAX_CHAINS];
        for z in &mut zobrist_chain {
            *z = rng.next_u64();
        }

        let mut remaining_chains = BitMask256::default();
        for ch in 0..prob.num_chains.min(MAX_CHAINS) {
            if !prob.match_chain_mask.get(ch as i32) {
                remaining_chains.set(ch as i32);
            }
        }
        let eod_islands = repr
            .potential
            .dispense_eod_islands(prob.num_patrols, &remaining_chains);

        // Precompute top reachable stocked spots per Pareto node
        let mut adj_spots: Vec<Vec<u16>> = vec![Vec::new(); num_nodes];
        for u in 0..num_nodes {
            let mut tmp: Vec<(i32, u16)> = Vec::new();
            for s in 0..prob.num_spots {
                if prob.spot_stock[s] <= 0 {
                    continue;
                }
                let vn = repr.pareto.spot_to_node[s] as usize;
                if vn >= num_nodes || vn == u {
                    continue;
                }
                let arcs = repr.pareto.arcs_between(u, vn);
                if arcs.is_empty() || arcs[0].steps > day_steps_u16 {
                    continue;
                }
                let ch = prob.spot_chain[s];
                let new_b = if !prob.match_chain_mask.get(ch) { 0 } else { 10_000 };
                let miss_b = if cfg.missed_chains_hint.get(ch) { -8_000 } else { 0 };
                let dual_b = duals
                    .and_then(|d| d.get(ch.max(0) as usize).copied())
                    .map_or(0, |v| -((v / 1_000).clamp(0, 12_000) as i32));
                let sing_b = if repr.potential.singleton_brand_mask.get(ch) {
                    -200
                } else {
                    0
                };
                tmp.push((new_b + miss_b + dual_b + sing_b + arcs[0].steps as i32, s as u16));
            }
            tmp.sort_unstable_by_key(|&(k, _)| k);
            if tmp.len() > 56 {
                tmp.truncate(56);
            }
            adj_spots[u] = tmp.into_iter().map(|(_, s)| s).collect();
        }

        // Precompute min tanker travel steps to every cell & refuel Pareto nodes
        let mut min_tk_steps = vec![INF_DIST; prob.grid.n];
        if prob.num_tankers > 0 {
            for c in 0..prob.grid.n {
                let mut best = INF_DIST;
                for ti in 0..prob.num_tankers {
                    let tc = prob.agent_cell[prob.tanker_ids[ti]];
                    let d = if prob.tk_steps.is_empty() {
                        if tc == c as i32 { 0 } else { INF_DIST }
                    } else {
                        prob.t_steps(tc, c as i32)
                    };
                    if d < best {
                        best = d;
                    }
                }
                min_tk_steps[c] = best;
            }
        }

        let mut refuel_nodes: Vec<u16> = Vec::with_capacity(32);
        if prob.num_tankers > 0 {
            if prob.tanker_hub_cell >= 0 {
                for n_idx in 0..num_nodes {
                    if repr.pareto.node_cells[n_idx] == prob.tanker_hub_cell {
                        refuel_nodes.push(n_idx as u16);
                        break;
                    }
                }
            }
            for r in 0..repr.potential.bridge_relay_cnt.min(16) {
                let rn = repr.pareto.relay_to_node[r];
                if (rn as usize) < num_nodes && !refuel_nodes.contains(&rn) {
                    refuel_nodes.push(rn);
                }
            }
            // Also include up to 12 reachable non-road spot nodes sorted by Tanker proximity
            let mut spot_r_cands: Vec<(i32, u16)> = Vec::new();
            for s in 0..prob.num_spots {
                if prob.spot_stock[s] <= 0 {
                    continue;
                }
                let sn = repr.pareto.spot_to_node[s];
                let sc = prob.spot_cell[s] as usize;
                if (sn as usize) < num_nodes
                    && sc < min_tk_steps.len()
                    && min_tk_steps[sc] < INF_DIST
                    && prob.grid.is_road[sc] == 0
                    && !refuel_nodes.contains(&sn)
                {
                    spot_r_cands.push((min_tk_steps[sc], sn));
                }
            }
            spot_r_cands.sort_unstable_by_key(|&(d, _)| d);
            for (_, sn) in spot_r_cands.into_iter().take(12) {
                if !refuel_nodes.contains(&sn) {
                    refuel_nodes.push(sn);
                }
            }
        }

        let refuel_trigger = prob
            .danger_fuel_line
            .max((prob.fuel_limit * 2) / 5)
            .max(8);

        let hw_threads = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(8);
        let n_workers = if cfg!(test) || cfg.time_budget_ms < 14.0 {
            hw_threads.clamp(1, 4).min(prob.num_patrols.max(1))
        } else {
            hw_threads.clamp(2, 16)
        };
        let variants_per_patrol = if cfg!(test) || cfg.time_budget_ms < 22.0 {
            1usize
        } else {
            ((n_workers + prob.num_patrols - 1) / prob.num_patrols.max(1)).clamp(2, 4)
        };

        let mut tasks: Vec<(usize, usize)> =
            Vec::with_capacity(prob.num_patrols * variants_per_patrol);
        for v_idx in 0..variants_per_patrol {
            for p_slot in 0..prob.num_patrols {
                tasks.push((p_slot, v_idx));
            }
        }
        let num_tasks = tasks.len().max(1);
        let waves = ((num_tasks + n_workers - 1) / n_workers).max(1) as f64;
        let per_task_s = ((total_budget_s / waves) * 0.90).max(0.0015);

        let run_beam_task = |p_slot: usize, v_idx: usize| -> Vec<PatrolColumn> {
            let aid = prob.patrol_ids[p_slot];
            let start_c = prob.agent_cell[aid];
            if start_c < 0
                || (start_c as usize) >= prob.grid.n
                || prob.grid.is_pond[start_c as usize] != 0
            {
                return Vec::new();
            }

            let now_i = Instant::now();
            let rem_tot = total_deadline.saturating_duration_since(now_i).as_secs_f64();
            let p_deadline = now_i + Duration::from_secs_f64(per_task_s.min(rem_tot.max(0.001)));

            let mut start_node = repr.pareto.agent_to_node[aid];
            if (start_node as usize) >= num_nodes {
                for n_idx in 0..num_nodes {
                    if repr.pareto.node_cells[n_idx] == start_c {
                        start_node = n_idx as u16;
                        break;
                    }
                }
            }

            let mut patrol_cols: Vec<PatrolColumn> = Vec::with_capacity(36);
            if (start_node as usize) >= num_nodes {
                if v_idx == 0 {
                    let mut wk = Vec::new();
                    let mut wv = Vec::new();
                    push_col_act(&mut wk, &mut wv, 1, prob.day_steps);
                    if let Some(col) = build_column_from_actions(
                        prob,
                        Some(repr),
                        p_slot,
                        wk,
                        wv,
                        RefuelSource::None,
                        cfg.source_tag,
                    ) {
                        patrol_cols.push(col);
                    }
                }
                return patrol_cols;
            }

            let fragile_setup = !prob.is_last_day
                && prob.fragile_roads
                && (prob.eve_of_bottleneck || prob.horizon_min_steps <= 76)
                && prob.day_steps >= 72;
            let eco_jam = if fragile_setup { 8i64 } else { 2i64 };
            let (step_pen_w, fuel_pen_w, sing_mult, jam_mult, v_refuel_trig) = match v_idx {
                0 => (19_000i64, 4_200i64, 1i64, 1i64, refuel_trigger),
                1 => (12_500i64, 5_200i64, 1i64, eco_jam, refuel_trigger),
                2 => (
                    18_500i64,
                    3_000i64,
                    2i64,
                    1i64,
                    ((prob.fuel_limit * 3) / 5).max(refuel_trigger),
                ),
                _ => (13_500i64, 3_800i64, 2i64, eco_jam, refuel_trigger),
            };
            let target_isl = eod_islands[(p_slot + v_idx) % prob.num_patrols.max(1)];
            let mut local_rng = SplitMix64::new(
                cfg.seed
                    ^ ((p_slot as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                    ^ ((v_idx as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)),
            );

            let mut arena: Vec<BeamArenaNode> = Vec::with_capacity(max_width * max_depth * 4 + 16);
            let mut buckets: Vec<BinaryHeap<HeapEntry>> =
                (0..=max_depth).map(|_| BinaryHeap::with_capacity(max_width * 2)).collect();
            let mut dedup: Vec<ZobristTable> = (0..=max_depth)
                .map(|_| ZobristTable::new(max_width * 16))
                .collect();
            let mut popped_cnt = vec![0usize; max_depth + 1];

            // Root state (and automatic standing harvest if start_c has sc >= 2)
            let mut root_spots = BitMask256::default();
            let mut root_chains = BitMask256::default();
            let mut root_ch_hash = 0u64;
            let mut root_udons = 0u16;
            let start_sp = prob.cell_spot[start_c as usize];
            let start_sp_avail = start_sp >= 0
                && (start_sp as usize) < prob.num_spots
                && prob.spot_stock[start_sp as usize] > 0
                && !prob.agent_daily_coll[aid].get(start_sp);

            if start_sp_avail && prob.grid.step_cost[start_c as usize] >= 2 {
                let ch = prob.spot_chain[start_sp as usize];
                root_spots.set(start_sp);
                root_chains.set(ch);
                if ch >= 0 && (ch as usize) < MAX_CHAINS {
                    root_ch_hash ^= zobrist_chain[ch as usize];
                }
                root_udons = 1;
            }

            arena.push(BeamArenaNode {
                parent: u32::MAX,
                depth: 0,
                cur_node: start_node,
                cur_cell: start_c as u16,
                steps: 0,
                fuel: prob.agent_fuel[aid] as i16,
                udon_count: root_udons,
                need_refuel: 0,
                req_cell: -1,
                arc_u: u16::MAX,
                arc_v: u16::MAX,
                arc_slot: ACT_ROOT,
                wait_after: 0,
                spot_mask: root_spots,
                chain_mask: root_chains,
                chain_hash: root_ch_hash,
                score: 0,
            });
            buckets[0].push(HeapEntry { score: 0, idx: 0 });

            // Smooth-road t=0 1-step standing harvest branch
            if start_sp_avail && prob.grid.step_cost[start_c as usize] == 1 && prob.day_steps >= 1 {
                let ch = prob.spot_chain[start_sp as usize];
                let mut sp_m = BitMask256::default();
                let mut ch_m = BitMask256::default();
                sp_m.set(start_sp);
                ch_m.set(ch);
                let ch_h = if ch >= 0 && (ch as usize) < MAX_CHAINS {
                    zobrist_chain[ch as usize]
                } else {
                    0
                };
                let sc_val = if !prob.match_chain_mask.get(ch) {
                    10_000_000
                } else {
                    600_000
                };
                let idx1 = arena.len() as u32;
                arena.push(BeamArenaNode {
                    parent: 0,
                    depth: 1,
                    cur_node: start_node,
                    cur_cell: start_c as u16,
                    steps: 1,
                    fuel: prob.agent_fuel[aid] as i16,
                    udon_count: 1,
                    need_refuel: 0,
                    req_cell: -1,
                    arc_u: u16::MAX,
                    arc_v: u16::MAX,
                    arc_slot: ACT_WAIT_ONLY,
                    wait_after: 1,
                    spot_mask: sp_m,
                    chain_mask: ch_m,
                    chain_hash: ch_h,
                    score: sc_val,
                });
                buckets[1].push(HeapEntry {
                    score: sc_val,
                    idx: idx1,
                });
            }

            let mut pass = 0usize;
            loop {
                if pass >= 1 && Instant::now() >= p_deadline {
                    break;
                }
                let mut any_popped = false;

                for d in 0..max_depth {
                    if pass >= 1 && (d & 3) == 3 && Instant::now() >= p_deadline {
                        break;
                    }
                    if popped_cnt[d] >= max_width {
                        continue;
                    }
                    for _ in 0..2 {
                        if popped_cnt[d] >= max_width {
                            break;
                        }
                        let Some(top) = buckets[d].pop() else {
                            break;
                        };
                        popped_cnt[d] += 1;
                        any_popped = true;

                        let cur = arena[top.idx as usize];
                        let u = cur.cur_node as usize;
                        if u >= num_nodes {
                            continue;
                        }

                        // 1. Expand outgoing MacroParetoGraph arcs to unvisited stocked spots
                        for &sp_u16 in &adj_spots[u] {
                            let sp = sp_u16 as usize;
                            let sp_i32 = sp as i32;
                            if cur.spot_mask.get(sp_i32) || prob.agent_daily_coll[aid].get(sp_i32) {
                                continue;
                            }
                            let v = repr.pareto.spot_to_node[sp] as usize;
                            let arcs = repr.pareto.arcs_between(u, v);
                            if arcs.is_empty() {
                                continue;
                            }

                            let mut first_ok: Option<usize> = None;
                            let mut last_ok: Option<usize> = None;
                            for (ai, arc) in arcs.iter().enumerate() {
                                if cur.steps + arc.steps <= day_steps_u16
                                    && (arc.fuel as i16) <= cur.fuel
                                {
                                    if first_ok.is_none() {
                                        first_ok = Some(ai);
                                    }
                                    last_ok = Some(ai);
                                }
                            }
                            let Some(f_ai) = first_ok else {
                                continue;
                            };
                            let l_ai = last_ok.unwrap_or(f_ai);
                            let slots_to_try = if f_ai == l_ai {
                                [f_ai, usize::MAX]
                            } else {
                                [f_ai, l_ai]
                            };

                            let ch = prob.spot_chain[sp];
                            let dst_cell = prob.spot_cell[sp] as u16;
                            let mut base_spots = cur.spot_mask;
                            base_spots.set(sp_i32);
                            let mut base_chains = cur.chain_mask;
                            let mut base_ch_hash = cur.chain_hash;
                            let was_cov = base_chains.get(ch);
                            if !was_cov {
                                base_chains.set(ch);
                                if ch >= 0 && (ch as usize) < MAX_CHAINS {
                                    base_ch_hash ^= zobrist_chain[ch as usize];
                                }
                            }

                            let chain_gain = if !was_cov {
                                let dual_boost = duals
                                    .and_then(|d| d.get(ch.max(0) as usize).copied())
                                    .unwrap_or(0);
                                let miss_boost = if cfg.missed_chains_hint.get(ch) {
                                    6_500_000i64
                                } else {
                                    0
                                } + dual_boost;
                                if !prob.match_chain_mask.get(ch) {
                                    let sing = if repr.potential.singleton_brand_mask.get(ch) {
                                        2_400_000i64 * sing_mult
                                    } else {
                                        0
                                    };
                                    12_000_000i64 + sing + miss_boost
                                } else {
                                    4_200_000i64
                                        + miss_boost
                                        + if repr.potential.singleton_brand_mask.get(ch) {
                                            650_000i64 * sing_mult
                                        } else {
                                            0
                                        }
                                }
                            } else {
                                0i64
                            };

                            for &ai in &slots_to_try {
                                if ai == usize::MAX {
                                    continue;
                                }
                                let arc = &arcs[ai];
                                let nxt_steps = cur.steps + arc.steps;
                                let nxt_fuel = cur.fuel - arc.fuel as i16;
                                let mut next_spots = base_spots;
                                let mut next_chains = base_chains;
                                let mut next_ch_hash = base_ch_hash;
                                let mut nxt_udons = cur.udon_count + 1;
                                let mut pass_gain = 0i64;
                                for &psp in &arc.pass_sp {
                                    if psp >= 0
                                        && !next_spots.get(psp as i32)
                                        && !prob.agent_daily_coll[aid].get(psp as i32)
                                    {
                                        next_spots.set(psp as i32);
                                        nxt_udons += 1;
                                        pass_gain += 45_000;
                                        let pch = prob.spot_chain[psp as usize];
                                        if !next_chains.get(pch) {
                                            next_chains.set(pch);
                                            if pch >= 0 && (pch as usize) < MAX_CHAINS {
                                                next_ch_hash ^= zobrist_chain[pch as usize];
                                            }
                                            let p_dual = duals
                                                .and_then(|d| d.get(pch.max(0) as usize).copied())
                                                .unwrap_or(0);
                                            let p_miss = if cfg.missed_chains_hint.get(pch) {
                                                6_500_000i64
                                            } else {
                                                0
                                            } + p_dual;
                                            pass_gain += if !prob.match_chain_mask.get(pch) {
                                                12_000_000i64 + p_miss
                                            } else {
                                                4_200_000i64 + p_miss
                                            };
                                        }
                                    }
                                }

                                let isl_bonus = if !prob.is_last_day
                                    && repr.potential.cell_island[dst_cell as usize]
                                        == target_isl as i16
                                {
                                    65_000i64
                                } else {
                                    0i64
                                };
                                let pot_bonus = repr.potential.spot_bridge_potential[sp] * 14;
                                let step_pen = (arc.steps as i64) * step_pen_w;
                                let fuel_pen = if prob.is_last_day {
                                    (arc.fuel as i64) * 500
                                } else {
                                    (arc.fuel as i64) * fuel_pen_w
                                };
                                let jam_pen = ((arc.jam_exposure as i64) * 260
                                    + (arc.road_stays as i64) * 320)
                                    * jam_mult;
                                let jitter = (local_rng.next_u64() & 1023) as i64;

                                let nxt_score = cur.score
                                    + chain_gain
                                    + pass_gain
                                    + 45_000
                                    + pot_bonus
                                    + isl_bonus
                                    - step_pen
                                    - fuel_pen
                                    - jam_pen
                                    + jitter;

                                let f_bucket = ((nxt_fuel.max(0) as usize) >> 2).min(255);
                                let z_key = zobrist_node[v]
                                    ^ zobrist_fuel[f_bucket]
                                    ^ next_ch_hash
                                    ^ ((cur.need_refuel as u64)
                                        .wrapping_mul(0x517c_c1b7_2722_0a95));

                                if dedup[d + 1].check_and_insert(z_key, nxt_score) {
                                    let child_idx = arena.len() as u32;
                                    arena.push(BeamArenaNode {
                                        parent: top.idx,
                                        depth: (d + 1) as u8,
                                        cur_node: v as u16,
                                        cur_cell: dst_cell,
                                        steps: nxt_steps,
                                        fuel: nxt_fuel,
                                        udon_count: nxt_udons,
                                        need_refuel: cur.need_refuel,
                                        req_cell: cur.req_cell,
                                        arc_u: u as u16,
                                        arc_v: v as u16,
                                        arc_slot: ai as u8,
                                        wait_after: 0,
                                        spot_mask: next_spots,
                                        chain_mask: next_chains,
                                        chain_hash: next_ch_hash,
                                        score: nxt_score,
                                    });
                                    buckets[d + 1].push(HeapEntry {
                                        score: nxt_score,
                                        idx: child_idx,
                                    });
                                }
                            }
                        }

                        // 2. Optional 1-stop refuel at current node or hub/bridge/spot relays
                        if prob.num_tankers > 0
                            && cur.need_refuel == 0
                            && (cur.fuel as i32) < v_refuel_trig
                        {
                            // 2a. In-place refuel at cur.cur_cell if tanker can reach it
                            let cur_cu = cur.cur_cell as usize;
                            if cur_cu < min_tk_steps.len() && min_tk_steps[cur_cu] < INF_DIST {
                                let tk_arr = min_tk_steps[cur_cu];
                                let t_meet = 1.max((cur.steps as i32).max(tk_arr));
                                if t_meet <= prob.day_steps {
                                    let wait_len = (t_meet - cur.steps as i32).max(1);
                                    if (cur.steps as i32) + wait_len <= prob.day_steps {
                                        let nxt_steps = (cur.steps as i32 + wait_len) as u16;
                                        let nxt_fuel = prob.fuel_limit as i16;
                                        let fuel_gain =
                                            ((nxt_fuel - cur.fuel).max(0) as i64) * 3_500;
                                        let nxt_score = cur.score + fuel_gain
                                            - (wait_len as i64) * 18_000
                                            - 180_000;
                                        let f_bucket = ((nxt_fuel as usize) >> 2).min(255);
                                        let z_key = zobrist_node[u]
                                            ^ zobrist_fuel[f_bucket]
                                            ^ cur.chain_hash
                                            ^ 0x517c_c1b7_2722_0a95;
                                        if dedup[d + 1].check_and_insert(z_key, nxt_score) {
                                            let child_idx = arena.len() as u32;
                                            arena.push(BeamArenaNode {
                                                parent: top.idx,
                                                depth: (d + 1) as u8,
                                                cur_node: cur.cur_node,
                                                cur_cell: cur.cur_cell,
                                                steps: nxt_steps,
                                                fuel: nxt_fuel,
                                                udon_count: cur.udon_count,
                                                need_refuel: 1,
                                                req_cell: cur.cur_cell as i16,
                                                arc_u: u16::MAX,
                                                arc_v: u16::MAX,
                                                arc_slot: ACT_WAIT_ONLY,
                                                wait_after: wait_len as u16,
                                                spot_mask: cur.spot_mask,
                                                chain_mask: cur.chain_mask,
                                                chain_hash: cur.chain_hash,
                                                score: nxt_score,
                                            });
                                            buckets[d + 1].push(HeapEntry {
                                                score: nxt_score,
                                                idx: child_idx,
                                            });
                                        }
                                    }
                                }
                            }

                            // 2b. Move to top reachable relay / tanker hub / spot node for 0-wait co-loc refuel
                            let mut tried_relays = 0usize;
                            for &rn_u16 in &refuel_nodes {
                                if tried_relays >= 6 {
                                    break;
                                }
                                let rn = rn_u16 as usize;
                                if rn == u || rn >= num_nodes {
                                    continue;
                                }
                                let rc = repr.pareto.node_cells[rn];
                                if rc < 0 || (rc as usize) >= min_tk_steps.len() {
                                    continue;
                                }
                                let tk_arr = min_tk_steps[rc as usize];
                                if tk_arr >= INF_DIST {
                                    continue;
                                }
                                let rem_s = day_steps_u16.saturating_sub(cur.steps);
                                let Some(arc) = repr.pareto.best_arc_within_fuel(
                                    u,
                                    rn,
                                    cur.fuel.max(0) as u16,
                                    rem_s,
                                ) else {
                                    continue;
                                };
                                let arcs = repr.pareto.arcs_between(u, rn);
                                let Some(ai) = arcs.iter().position(|x| x == arc) else {
                                    continue;
                                };
                                let arr_p = (cur.steps + arc.steps) as i32;
                                let ready_t = 1.max(arr_p.max(tk_arr));
                                if ready_t > prob.day_steps {
                                    continue;
                                }
                                tried_relays += 1;
                                let wait_len = (ready_t - arr_p).max(0) as u16;
                                let nxt_steps = ready_t as u16;
                                let nxt_fuel = prob.fuel_limit as i16;
                                let step_cost_tot = (nxt_steps - cur.steps) as i64;
                                let fuel_gain = ((nxt_fuel - cur.fuel).max(0) as i64) * 3_500;
                                let mut next_spots = cur.spot_mask;
                                let mut next_chains = cur.chain_mask;
                                let mut next_ch_hash = cur.chain_hash;
                                let mut nxt_udons = cur.udon_count;
                                let mut spot_gain = 0i64;
                                let r_sp = prob.cell_spot[rc as usize];
                                if r_sp >= 0
                                    && (r_sp as usize) < prob.num_spots
                                    && prob.spot_stock[r_sp as usize] > 0
                                    && !next_spots.get(r_sp)
                                    && !prob.agent_daily_coll[aid].get(r_sp)
                                {
                                    next_spots.set(r_sp);
                                    nxt_udons += 1;
                                    spot_gain += 45_000;
                                    let r_ch = prob.spot_chain[r_sp as usize];
                                    if !next_chains.get(r_ch) {
                                        next_chains.set(r_ch);
                                        if r_ch >= 0 && (r_ch as usize) < MAX_CHAINS {
                                            next_ch_hash ^= zobrist_chain[r_ch as usize];
                                        }
                                        spot_gain += if !prob.match_chain_mask.get(r_ch) {
                                            12_000_000i64
                                        } else {
                                            900_000i64
                                        };
                                    }
                                }
                                let nxt_score = cur.score + fuel_gain + spot_gain
                                    - step_cost_tot * 18_000
                                    - 200_000;
                                let f_bucket = ((nxt_fuel as usize) >> 2).min(255);
                                let z_key = zobrist_node[rn]
                                    ^ zobrist_fuel[f_bucket]
                                    ^ next_ch_hash
                                    ^ 0x517c_c1b7_2722_0a95;
                                if dedup[d + 1].check_and_insert(z_key, nxt_score) {
                                    let child_idx = arena.len() as u32;
                                    arena.push(BeamArenaNode {
                                        parent: top.idx,
                                        depth: (d + 1) as u8,
                                        cur_node: rn_u16,
                                        cur_cell: rc as u16,
                                        steps: nxt_steps,
                                        fuel: nxt_fuel,
                                        udon_count: nxt_udons,
                                        need_refuel: 1,
                                        req_cell: rc as i16,
                                        arc_u: u as u16,
                                        arc_v: rn_u16,
                                        arc_slot: ai as u8,
                                        wait_after: wait_len,
                                        spot_mask: next_spots,
                                        chain_mask: next_chains,
                                        chain_hash: next_ch_hash,
                                        score: nxt_score,
                                    });
                                    buckets[d + 1].push(HeapEntry {
                                        score: nxt_score,
                                        idx: child_idx,
                                    });
                                }
                            }
                        }
                    }
                }

                pass += 1;
                if !any_popped {
                    break;
                }
            }

            // Select diverse top states across all depths to materialize into PatrolColumns
            let mut order: Vec<usize> = (0..arena.len()).collect();
            order.sort_unstable_by(|&a, &b| arena[b].score.cmp(&arena[a].score));

            let emit_cap = max_width.clamp(20, 48);
            let mut chosen_indices: Vec<usize> = Vec::with_capacity(emit_cap);
            let mut seen_chain_hashes: Vec<u64> = Vec::with_capacity(emit_cap);

            // Pass 0: guarantee >= 1 representative per reached chain (both solo and refuel-backed)
            for req_ref in [0u8, 1u8] {
                if req_ref == 1 && prob.num_tankers == 0 {
                    continue;
                }
                for ch in 0..prob.num_chains.min(MAX_CHAINS) {
                    if chosen_indices.len() >= emit_cap {
                        break;
                    }
                    if let Some(&idx) = order.iter().find(|&&i| {
                        (i > 0 || arena.len() == 1)
                            && arena[i].need_refuel == req_ref
                            && arena[i].chain_mask.get(ch as i32)
                    }) {
                        if !chosen_indices.contains(&idx) {
                            let ch_h =
                                arena[idx].chain_hash ^ ((arena[idx].need_refuel as u64) << 63);
                            if !seen_chain_hashes.contains(&ch_h) {
                                seen_chain_hashes.push(ch_h);
                            }
                            chosen_indices.push(idx);
                        }
                    }
                }
            }

            // Pass A: distinct chain_hash states first
            for &idx in &order {
                if chosen_indices.len() >= emit_cap {
                    break;
                }
                if idx == 0 && arena.len() > 1 {
                    continue;
                }
                let ch_h = arena[idx].chain_hash ^ ((arena[idx].need_refuel as u64) << 63);
                if !seen_chain_hashes.contains(&ch_h) {
                    seen_chain_hashes.push(ch_h);
                    chosen_indices.push(idx);
                }
            }
            // Pass B: fill remaining up to emit_cap
            for &idx in &order {
                if chosen_indices.len() >= emit_cap {
                    break;
                }
                if !chosen_indices.contains(&idx) {
                    chosen_indices.push(idx);
                }
            }

            let push_unique_patrol_col = |list: &mut Vec<PatrolColumn>, col: PatrolColumn| {
                if !list.iter().any(|c| {
                    c.route_hash == col.route_hash
                        && c.need_refuel_count == col.need_refuel_count
                        && c.req_cell == col.req_cell
                        && c.acts_kind == col.acts_kind
                        && c.acts_val == col.acts_val
                }) {
                    list.push(col);
                }
            };

            for idx in chosen_indices {
                let node = &arena[idx];
                let (mut kinds, mut vals, end_c, end_t, end_f) =
                    reconstruct_node_actions(prob, repr, &arena, idx);
                let refuel_src = if node.need_refuel > 0 {
                    RefuelSource::PlannedCell(node.req_cell as i32)
                } else {
                    RefuelSource::None
                };

                // Optional EOD IslandBridgePotential positioning variant if spare steps & fuel > safe_fuel_line
                if !prob.is_last_day
                    && end_t < prob.day_steps
                    && end_f > prob.safe_fuel_line
                    && !prob.apsp_dir.is_empty()
                {
                    let on_uncollected_spot = {
                        let sp = prob.cell_spot[end_c as usize];
                        sp >= 0
                            && (sp as usize) < prob.num_spots
                            && !node.spot_mask.get(sp)
                            && !prob.match_chain_mask.get(prob.spot_chain[sp as usize])
                    };
                    if !on_uncollected_spot {
                        if let Some(tgt_c) = find_island_target_cell(
                            prob,
                            repr,
                            end_c,
                            target_isl,
                            &node.spot_mask,
                        ) {
                            let mut pos_k = kinds.clone();
                            let mut pos_v = vals.clone();
                            let mut pc = end_c;
                            let mut pt = end_t;
                            let mut pf = end_f;
                            while pc != tgt_c && pos_k.len() + 2 <= ACT_SAFE_CAP {
                                let d = prob.p_dir(1, pc, tgt_c);
                                if d < 0 {
                                    break;
                                }
                                let cu = pc as usize;
                                let sc = prob.grid.step_cost[cu] as i32;
                                let fc = prob.grid.fuel_cost[cu] as i32;
                                let nb = prob.grid.neigh[cu][d as usize];
                                if nb < 0
                                    || pt + sc > prob.day_steps
                                    || pf - fc < prob.safe_fuel_line
                                {
                                    break;
                                }
                                push_col_act(&mut pos_k, &mut pos_v, 0, d as i32);
                                pt += sc;
                                pf -= fc;
                                pc = nb;
                            }
                            if pt != end_t {
                                if pt < prob.day_steps {
                                    push_col_act(&mut pos_k, &mut pos_v, 1, prob.day_steps - pt);
                                }
                                let r_src2 = if node.need_refuel > 0 {
                                    RefuelSource::PlannedCell(node.req_cell as i32)
                                } else {
                                    RefuelSource::None
                                };
                                if let Some(col_pos) = build_column_from_actions(
                                    prob,
                                    Some(repr),
                                    p_slot,
                                    pos_k,
                                    pos_v,
                                    r_src2,
                                    cfg.source_tag,
                                ) {
                                    push_unique_patrol_col(&mut patrol_cols, col_pos);
                                }
                            }
                        }
                    }
                }

                // Step off road at EOD if parked on road with spare fuel/steps, else pad straight
                let mut mc = end_c;
                let mut mt = end_t;
                let mf = end_f;
                if !prob.is_last_day
                    && mt < prob.day_steps
                    && prob.grid.is_road[mc as usize] != 0
                    && prob.cell_spot[mc as usize] < 0
                    && kinds.len() + 2 <= ACT_SAFE_CAP
                {
                    let cu = mc as usize;
                    let sc = prob.grid.step_cost[cu] as i32;
                    let fc = prob.grid.fuel_cost[cu] as i32;
                    if mt + sc <= prob.day_steps && mf - fc >= prob.starve_fuel_line.max(1) {
                        for dir in 0..6 {
                            let nb = prob.grid.neigh[cu][dir];
                            if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                                push_col_act(&mut kinds, &mut vals, 0, dir as i32);
                                mt += sc;
                                mc = nb;
                                let _ = mc;
                                break;
                            }
                        }
                    }
                }
                if mt < prob.day_steps {
                    push_col_act(&mut kinds, &mut vals, 1, prob.day_steps - mt);
                }

                if let Some(col) = build_column_from_actions(
                    prob,
                    Some(repr),
                    p_slot,
                    kinds,
                    vals,
                    refuel_src,
                    cfg.source_tag,
                ) {
                    push_unique_patrol_col(&mut patrol_cols, col);
                }
            }

            if patrol_cols.is_empty() && v_idx == 0 {
                let mut wk = Vec::new();
                let mut wv = Vec::new();
                push_col_act(&mut wk, &mut wv, 1, prob.day_steps);
                if let Some(col) = build_column_from_actions(
                    prob,
                    Some(repr),
                    p_slot,
                    wk,
                    wv,
                    RefuelSource::None,
                    cfg.source_tag,
                ) {
                    patrol_cols.push(col);
                }
            }

            patrol_cols
        };

        let mut task_outs: Vec<Vec<PatrolColumn>> = (0..tasks.len()).map(|_| Vec::new()).collect();
        if n_workers <= 1 || tasks.len() <= 1 {
            for (ti, &(p_slot, v_idx)) in tasks.iter().enumerate() {
                task_outs[ti] = run_beam_task(p_slot, v_idx);
            }
        } else {
            let next_ti = AtomicUsize::new(0);
            let worker_res: Vec<std::sync::Mutex<Vec<(usize, Vec<PatrolColumn>)>>> =
                (0..n_workers).map(|_| std::sync::Mutex::new(Vec::new())).collect();
            thread::scope(|scope| {
                for wr in &worker_res {
                    let next_ref = &next_ti;
                    let tasks_ref = &tasks;
                    scope.spawn(move || {
                        let mut local = Vec::new();
                        loop {
                            let ti = next_ref.fetch_add(1, AtomicOrd::Relaxed);
                            if ti >= tasks_ref.len() {
                                break;
                            }
                            let (p_slot, v_idx) = tasks_ref[ti];
                            local.push((ti, run_beam_task(p_slot, v_idx)));
                        }
                        *wr.lock().unwrap() = local;
                    });
                }
            });
            for wr in worker_res {
                for (ti, cols) in wr.into_inner().unwrap() {
                    task_outs[ti] = cols;
                }
            }
        }

        let mut all_cols: Vec<PatrolColumn> = Vec::with_capacity(tasks.len() * 24);
        for cols in task_outs {
            all_cols.extend(cols);
        }
        all_cols
    }

    /// Generates anchored patrol columns forced to visit each chain in `target_chains`,
    /// followed by greedy multi-chain extensions so `ExactSetPackingStitcher` can swap in
    /// sparse/missed chains without dropping cluster coverage.
    pub fn seed_uncovered_chain_columns(
        prob: &SolverProblem,
        repr: Option<&DayRepresentation>,
        target_chains: &BitMask256,
        source_tag: u8,
    ) -> Vec<PatrolColumn> {
        Self::seed_uncovered_chain_columns_until(prob, repr, target_chains, source_tag, None)
    }

    pub(crate) fn seed_uncovered_chain_columns_until(
        prob: &SolverProblem,
        repr: Option<&DayRepresentation>,
        target_chains: &BitMask256,
        source_tag: u8,
        deadline: Option<Instant>,
    ) -> Vec<PatrolColumn> {
        let expired = || deadline.is_some_and(|end| Instant::now() >= end);
        if prob.num_patrols == 0
            || prob.day_steps <= 0
            || prob.apsp_steps.is_empty()
            || target_chains.popcount() == 0
            || expired()
        {
            return Vec::new();
        }

        fn mark_visit(
            prob: &SolverProblem,
            aid: usize,
            cell: i32,
            vis_spots: &mut BitMask256,
            vis_chains: &mut BitMask256,
        ) {
            if cell < 0 || (cell as usize) >= prob.grid.n {
                return;
            }
            let sp = prob.cell_spot[cell as usize];
            if sp >= 0
                && (sp as usize) < prob.num_spots
                && prob.spot_stock[sp as usize] > 0
                && !prob.agent_daily_coll[aid].get(sp)
                && !vis_spots.get(sp)
            {
                vis_spots.set(sp);
                vis_chains.set(prob.spot_chain[sp as usize]);
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn walk_leg(
            prob: &SolverProblem,
            aid: usize,
            mode: usize,
            dst: i32,
            cur_c: &mut i32,
            cur_t: &mut i32,
            cur_f: &mut i32,
            kinds: &mut Vec<u8>,
            vals: &mut Vec<i16>,
            vis_spots: &mut BitMask256,
            vis_chains: &mut BitMask256,
        ) -> bool {
            let mut guard = 0usize;
            while *cur_c != dst && kinds.len() + 2 <= ACT_SAFE_CAP && guard < prob.grid.n {
                guard += 1;
                let d = prob.p_dir(mode, *cur_c, dst);
                if d < 0 {
                    return false;
                }
                let cu = *cur_c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][d as usize];
                if nb < 0 || *cur_t + sc > prob.day_steps || *cur_f < fc {
                    return false;
                }
                if *cur_t == 0 && kinds.is_empty() && sc >= 2 {
                    mark_visit(prob, aid, *cur_c, vis_spots, vis_chains);
                }
                push_col_act(kinds, vals, 0, d as i32);
                *cur_t += sc;
                *cur_f -= fc;
                *cur_c = nb;
                mark_visit(prob, aid, *cur_c, vis_spots, vis_chains);
            }
            *cur_c == dst
        }

        #[allow(clippy::too_many_arguments)]
        fn finish_col(
            prob: &SolverProblem,
            repr: Option<&DayRepresentation>,
            p_slot: usize,
            mut kinds: Vec<u8>,
            mut vals: Vec<i16>,
            end_c: i32,
            mut end_t: i32,
            end_f: i32,
            refuel_src: RefuelSource<'_>,
            source_tag: u8,
        ) -> Option<PatrolColumn> {
            if !prob.is_last_day
                && end_t < prob.day_steps
                && prob.grid.is_road[end_c as usize] != 0
                && prob.cell_spot[end_c as usize] < 0
                && kinds.len() + 2 <= ACT_SAFE_CAP
            {
                let cu = end_c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                if end_t + sc <= prob.day_steps && end_f - fc >= prob.starve_fuel_line.max(1) {
                    for dir in 0..6 {
                        let nb = prob.grid.neigh[cu][dir];
                        if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                            push_col_act(&mut kinds, &mut vals, 0, dir as i32);
                            end_t += sc;
                            break;
                        }
                    }
                }
            }
            if end_t < prob.day_steps {
                push_col_act(&mut kinds, &mut vals, 1, prob.day_steps - end_t);
            }
            build_column_from_actions(prob, repr, p_slot, kinds, vals, refuel_src, source_tag)
        }

        #[allow(clippy::too_many_arguments)]
        fn extend_and_emit(
            prob: &SolverProblem,
            repr: Option<&DayRepresentation>,
            target_chains: &BitMask256,
            p_slot: usize,
            aid: usize,
            mode: usize,
            mut cur_c: i32,
            mut cur_t: i32,
            mut cur_f: i32,
            mut kinds: Vec<u8>,
            mut vals: Vec<i16>,
            mut vis_spots: BitMask256,
            mut vis_chains: BitMask256,
            req_cell: Option<i32>,
            source_tag: u8,
            out: &mut Vec<PatrolColumn>,
            deadline: Option<Instant>,
        ) {
            let expired = || deadline.is_some_and(|end| Instant::now() >= end);
            if expired() {
                return;
            }
            let rsrc = || match req_cell {
                Some(rc) => RefuelSource::PlannedCell(rc),
                None => RefuelSource::None,
            };
            if let Some(col) = finish_col(
                prob,
                repr,
                p_slot,
                kinds.clone(),
                vals.clone(),
                cur_c,
                cur_t,
                cur_f,
                rsrc(),
                source_tag,
            ) {
                out.push(col);
            }
            for _ in 0..11 {
                let rem_s = prob.day_steps - cur_t;
                if rem_s <= 0 || expired() {
                    break;
                }
                let mut best_next: Option<(usize, usize)> = None;
                let mut best_sc = i64::MIN;
                for s in 0..prob.num_spots {
                    if prob.spot_stock[s] <= 0
                        || vis_spots.get(s as i32)
                        || prob.agent_daily_coll[aid].get(s as i32)
                    {
                        continue;
                    }
                    let dst = prob.spot_cell[s];
                    for m in [mode, 1usize, 0] {
                        let ds = prob.p_steps(m, cur_c, dst);
                        let df = prob.p_fuel(m, cur_c, dst);
                        if ds <= 0 || ds > rem_s || df > cur_f {
                            continue;
                        }
                        let ch = prob.spot_chain[s];
                        let is_new_daily = !vis_chains.get(ch);
                        if !is_new_daily && !prob.is_last_day && cur_f - df < prob.starve_fuel_line {
                            continue;
                        }
                        let mut sc = 8_000i64 - (ds as i64) * 900 - (df as i64) * 450;
                        if is_new_daily {
                            sc += 450_000;
                            if target_chains.get(ch) {
                                sc += 4_500_000;
                            }
                            if !prob.match_chain_mask.get(ch) {
                                sc += 1_200_000;
                            }
                        }
                        if !prob.is_last_day && cur_f - df < prob.starve_fuel_line {
                            let g = (prob.starve_fuel_line - (cur_f - df)) as i64;
                            sc -= g * g * 1_800;
                        }
                        if sc > best_sc {
                            best_sc = sc;
                            best_next = Some((s, m));
                        }
                    }
                }
                let Some((s_nxt, m_nxt)) = best_next else { break };
                let prev_c_cnt = vis_chains.popcount();
                let dst = prob.spot_cell[s_nxt];
                if !walk_leg(
                    prob,
                    aid,
                    m_nxt,
                    dst,
                    &mut cur_c,
                    &mut cur_t,
                    &mut cur_f,
                    &mut kinds,
                    &mut vals,
                    &mut vis_spots,
                    &mut vis_chains,
                ) {
                    break;
                }
                if vis_chains.popcount() > prev_c_cnt {
                    if let Some(col) = finish_col(
                        prob,
                        repr,
                        p_slot,
                        kinds.clone(),
                        vals.clone(),
                        cur_c,
                        cur_t,
                        cur_f,
                        rsrc(),
                        source_tag,
                    ) {
                        out.push(col);
                    }
                }
            }
        }

        let mut out = Vec::new();
        let mut r_cands = Vec::new();
        if prob.num_tankers > 0 {
            if prob.tanker_hub_cell >= 0 {
                r_cands.push(prob.tanker_hub_cell);
            }
            for p_slot in 0..prob.num_patrols {
                r_cands.push(prob.agent_cell[prob.patrol_ids[p_slot]]);
            }
            for ti in 0..prob.num_tankers {
                r_cands.push(prob.agent_cell[prob.tanker_ids[ti]]);
            }
            for rci in 0..prob.relay_cnt {
                r_cands.push(prob.relay_cells[rci]);
            }
            for s in 0..prob.num_spots {
                r_cands.push(prob.spot_cell[s]);
            }
            r_cands.sort_unstable();
            r_cands.dedup();
        }

        'chains: for ch in 0..prob.num_chains.min(MAX_CHAINS) {
            if !target_chains.get(ch as i32) {
                continue;
            }
            for s0 in 0..prob.num_spots {
                if prob.spot_chain[s0] != ch as i32 || prob.spot_stock[s0] <= 0 {
                    continue;
                }
                let dst0 = prob.spot_cell[s0];
                for p_slot in 0..prob.num_patrols {
                    if expired() {
                        break 'chains;
                    }
                    let aid = prob.patrol_ids[p_slot];
                    if prob.agent_daily_coll[aid].get(s0 as i32) {
                        continue;
                    }
                    let start_c = prob.agent_cell[aid];
                    let init_f = prob.agent_fuel[aid];

                    let mut any_solo = false;
                    for m in [0usize, 1, 3] {
                        if expired() {
                            break 'chains;
                        }
                        let ds = prob.p_steps(m, start_c, dst0);
                        let df = prob.p_fuel(m, start_c, dst0);
                        if ds < 0 || ds > prob.day_steps || df > init_f {
                            continue;
                        }
                        let mut cur_c = start_c;
                        let mut cur_t = 0i32;
                        let mut cur_f = init_f;
                        let mut kinds = Vec::with_capacity(48);
                        let mut vals = Vec::with_capacity(48);
                        let mut vis_spots = BitMask256::default();
                        let mut vis_chains = BitMask256::default();
                        if dst0 == start_c {
                            mark_visit(prob, aid, start_c, &mut vis_spots, &mut vis_chains);
                        } else if !walk_leg(
                            prob,
                            aid,
                            m,
                            dst0,
                            &mut cur_c,
                            &mut cur_t,
                            &mut cur_f,
                            &mut kinds,
                            &mut vals,
                            &mut vis_spots,
                            &mut vis_chains,
                        ) {
                            continue;
                        }
                        any_solo = true;
                        extend_and_emit(
                            prob,
                            repr,
                            target_chains,
                            p_slot,
                            aid,
                            m,
                            cur_c,
                            cur_t,
                            cur_f,
                            kinds,
                            vals,
                            vis_spots,
                            vis_chains,
                            None,
                            source_tag,
                            &mut out,
                            deadline,
                        );
                    }

                    if expired() {
                        break 'chains;
                    }

                    // En-route 2-stop harvest (start_c -> s_mid -> dst0) for distant anchors (>= 14 steps)
                    let ds_direct = prob.p_steps(0, start_c, dst0);
                    if ds_direct >= 14 && ds_direct <= prob.day_steps {
                        let mut best_mid: Option<(usize, usize)> = None;
                        let mut best_mid_sc = i32::MAX;
                        for s_mid in 0..prob.num_spots {
                            if s_mid == s0
                                || prob.spot_stock[s_mid] <= 0
                                || prob.spot_chain[s_mid] == ch as i32
                                || prob.agent_daily_coll[aid].get(s_mid as i32)
                            {
                                continue;
                            }
                            let c_mid = prob.spot_cell[s_mid];
                            if c_mid == start_c || c_mid == dst0 {
                                continue;
                            }
                            for m in [0usize, 1] {
                                let d1 = prob.p_steps(m, start_c, c_mid);
                                let d2 = prob.p_steps(m, c_mid, dst0);
                                let f1 = prob.p_fuel(m, start_c, c_mid);
                                let f2 = prob.p_fuel(m, c_mid, dst0);
                                if d1 <= 0
                                    || d2 <= 0
                                    || d1 + d2 > prob.day_steps
                                    || d1 + d2 > prob.p_steps(m, start_c, dst0).saturating_add(6)
                                    || f1 + f2 > init_f
                                {
                                    continue;
                                }
                                let det_sc = (d1 + d2) * 10
                                    - if target_chains.get(prob.spot_chain[s_mid]) {
                                        60
                                    } else {
                                        0
                                    };
                                if det_sc < best_mid_sc {
                                    best_mid_sc = det_sc;
                                    best_mid = Some((s_mid, m));
                                }
                            }
                        }
                        if let Some((s_mid, m_mid)) = best_mid {
                            let c_mid = prob.spot_cell[s_mid];
                            let mut cur_c = start_c;
                            let mut cur_t = 0i32;
                            let mut cur_f = init_f;
                            let mut kinds = Vec::with_capacity(48);
                            let mut vals = Vec::with_capacity(48);
                            let mut vis_spots = BitMask256::default();
                            let mut vis_chains = BitMask256::default();
                            if walk_leg(
                                prob,
                                aid,
                                m_mid,
                                c_mid,
                                &mut cur_c,
                                &mut cur_t,
                                &mut cur_f,
                                &mut kinds,
                                &mut vals,
                                &mut vis_spots,
                                &mut vis_chains,
                            ) && walk_leg(
                                prob,
                                aid,
                                m_mid,
                                dst0,
                                &mut cur_c,
                                &mut cur_t,
                                &mut cur_f,
                                &mut kinds,
                                &mut vals,
                                &mut vis_spots,
                                &mut vis_chains,
                            ) {
                                extend_and_emit(
                                    prob,
                                    repr,
                                    target_chains,
                                    p_slot,
                                    aid,
                                    m_mid,
                                    cur_c,
                                    cur_t,
                                    cur_f,
                                    kinds,
                                    vals,
                                    vis_spots,
                                    vis_chains,
                                    None,
                                    source_tag,
                                    &mut out,
                                    deadline,
                                );
                            }
                        }
                    }

                    if (!any_solo || init_f < (prob.fuel_limit * 3) / 5)
                        && prob.num_tankers > 0
                        && !prob.tk_steps.is_empty()
                        && prob.p_steps(0, start_c, dst0) <= prob.day_steps
                    {
                        let mut best_rc: Option<(i32, i32)> = None;
                        let mut best_tot_t = INF_DIST;
                        for &rc in &r_cands {
                            if rc < 0 || (rc as usize) >= prob.grid.n || prob.grid.is_pond[rc as usize] != 0 {
                                continue;
                            }
                            let tk_d = (0..prob.num_tankers)
                                .map(|ti| prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], rc))
                                .min()
                                .unwrap_or(INF_DIST);
                            if tk_d >= INF_DIST {
                                continue;
                            }
                            let p_d1 = prob.p_steps(1, start_c, rc);
                            let p_f1 = prob.p_fuel(1, start_c, rc);
                            if p_d1 < 0 || p_f1 > init_f {
                                continue;
                            }
                            let t_meet = 1.max(tk_d.max(p_d1));
                            let p_d2 = prob.p_steps(0, rc, dst0);
                            let p_f2 = prob.p_fuel(0, rc, dst0);
                            if p_d2 < 0 || p_f2 > prob.fuel_limit || t_meet + p_d2 > prob.day_steps {
                                continue;
                            }
                            if t_meet + p_d2 < best_tot_t {
                                best_tot_t = t_meet + p_d2;
                                best_rc = Some((rc, t_meet));
                            }
                        }
                        if let Some((rc, t_meet)) = best_rc {
                            let mut cur_c = start_c;
                            let mut cur_t = 0i32;
                            let mut cur_f = init_f;
                            let mut kinds = Vec::with_capacity(48);
                            let mut vals = Vec::with_capacity(48);
                            let mut vis_spots = BitMask256::default();
                            let mut vis_chains = BitMask256::default();
                            if (rc == start_c
                                || walk_leg(
                                    prob,
                                    aid,
                                    1,
                                    rc,
                                    &mut cur_c,
                                    &mut cur_t,
                                    &mut cur_f,
                                    &mut kinds,
                                    &mut vals,
                                    &mut vis_spots,
                                    &mut vis_chains,
                                ))
                                && cur_t <= t_meet
                            {
                                if rc == start_c && prob.grid.step_cost[start_c as usize] >= 2 {
                                    mark_visit(prob, aid, start_c, &mut vis_spots, &mut vis_chains);
                                }
                                if cur_t < t_meet {
                                    push_col_act(&mut kinds, &mut vals, 1, t_meet - cur_t);
                                    cur_t = t_meet;
                                }
                                cur_f = prob.fuel_limit;
                                if walk_leg(
                                    prob,
                                    aid,
                                    0,
                                    dst0,
                                    &mut cur_c,
                                    &mut cur_t,
                                    &mut cur_f,
                                    &mut kinds,
                                    &mut vals,
                                    &mut vis_spots,
                                    &mut vis_chains,
                                ) {
                                    extend_and_emit(
                                        prob,
                                        repr,
                                        target_chains,
                                        p_slot,
                                        aid,
                                        0,
                                        cur_c,
                                        cur_t,
                                        cur_f,
                                        kinds,
                                        vals,
                                        vis_spots,
                                        vis_chains,
                                        Some(rc),
                                        source_tag,
                                        &mut out,
                                        deadline,
                                    );
                                }
                            }
                        }
                    }

                    // Post-Anchor Refuel: start -> dst0 -> nearest Tanker rendezvous -> harvest more chains
                    if any_solo
                        && prob.num_tankers > 0
                        && !prob.tk_steps.is_empty()
                        && dst0 != start_c
                    {
                        let ds0 = prob.p_steps(1, start_c, dst0);
                        let df0 = prob.p_fuel(1, start_c, dst0);
                        if ds0 > 0 && ds0 < prob.day_steps && df0 <= init_f && init_f - df0 < prob.safe_fuel_line.max(24) {
                            let mut best_post_rc: Option<(i32, i32)> = None;
                            let mut best_post_t = INF_DIST;
                            for &rc in &r_cands {
                                if rc < 0 || (rc as usize) >= prob.grid.n || prob.grid.is_pond[rc as usize] != 0 {
                                    continue;
                                }
                                let tk_d = (0..prob.num_tankers)
                                    .map(|ti| prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], rc))
                                    .min()
                                    .unwrap_or(INF_DIST);
                                let p_d2 = prob.p_steps(1, dst0, rc);
                                let p_f2 = prob.p_fuel(1, dst0, rc);
                                if tk_d >= INF_DIST || p_d2 < 0 || df0 + p_f2 > init_f {
                                    continue;
                                }
                                let t_meet = 1.max(tk_d.max(ds0 + p_d2));
                                if t_meet < prob.day_steps && t_meet < best_post_t {
                                    best_post_t = t_meet;
                                    best_post_rc = Some((rc, t_meet));
                                }
                            }
                            if let Some((rc, t_meet)) = best_post_rc {
                                let mut cur_c = start_c;
                                let mut cur_t = 0i32;
                                let mut cur_f = init_f;
                                let mut kinds = Vec::with_capacity(48);
                                let mut vals = Vec::with_capacity(48);
                                let mut vis_spots = BitMask256::default();
                                let mut vis_chains = BitMask256::default();
                                if walk_leg(
                                    prob,
                                    aid,
                                    1,
                                    dst0,
                                    &mut cur_c,
                                    &mut cur_t,
                                    &mut cur_f,
                                    &mut kinds,
                                    &mut vals,
                                    &mut vis_spots,
                                    &mut vis_chains,
                                ) && (rc == cur_c
                                    || walk_leg(
                                        prob,
                                        aid,
                                        1,
                                        rc,
                                        &mut cur_c,
                                        &mut cur_t,
                                        &mut cur_f,
                                        &mut kinds,
                                        &mut vals,
                                        &mut vis_spots,
                                        &mut vis_chains,
                                    ))
                                    && cur_t <= t_meet
                                {
                                    if cur_t < t_meet {
                                        push_col_act(&mut kinds, &mut vals, 1, t_meet - cur_t);
                                        cur_t = t_meet;
                                    }
                                    cur_f = prob.fuel_limit;
                                    extend_and_emit(
                                        prob,
                                        repr,
                                        target_chains,
                                        p_slot,
                                        aid,
                                        0,
                                        cur_c,
                                        cur_t,
                                        cur_f,
                                        kinds,
                                        vals,
                                        vis_spots,
                                        vis_chains,
                                        Some(rc),
                                        source_tag,
                                        &mut out,
                                        deadline,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chokudai_beam_generates_strict_valid_columns_on_final_m1() {
        use crate::grid::BitMask256;
        use crate::json::parse_json;
        use crate::pool::{ExactSetPackingStitcher, RoutePool, SOURCE_BEAM_LOCAL};
        use crate::repr::DayRepresentation;
        use crate::sim::simulate_day_trace;
        use crate::solver::SolverProblem;
        use crate::wire::parse_match_config;

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let fm1_s = std::fs::read_to_string(root.join("official/jp/maps/final_m1.json")).unwrap();
        let cfg = parse_match_config(&parse_json(&fm1_s).unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let mut roles = vec![0i32; cfg.num_agents];
        roles[cfg.num_agents - 1] = 1; // 1 tanker
        let fuels = vec![cfg.fuel_limit; cfg.num_agents];

        let repr = DayRepresentation::build(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &roles, &cfg.agent_starts, 1, None,
        );
        let prob = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &roles, &cfg.agent_starts, &fuels, 1, 2,
        );

        let cols = ChokudaiBeamEngine::search_patrol_columns(
            &prob,
            &repr,
            &BeamConfig {
                max_width: 32,
                max_depth: 10,
                time_budget_ms: 35.0,
                seed: 2026,
                source_tag: SOURCE_BEAM_LOCAL,
                missed_chains_hint: BitMask256::default(),
            },
        );
        assert!(!cols.is_empty(), "ChokudaiBeamEngine must produce feasible PatrolColumns");
        let mut pool = RoutePool::new(prob.num_patrols);
        for c in cols {
            pool.insert(c);
        }
        let stitched = ExactSetPackingStitcher::stitch_best(&prob, Some(&repr), &pool, None, 20.0).unwrap();
        let tr = simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
        );
        assert!(tr.valid, "stitched beam plan invalid err={}", tr.error_code);
        assert!(tr.daily_chains >= 8, "expected >=8 chains from 35ms beam on final_m1, got {}", tr.daily_chains);
    }

    #[test]
    fn test_chokudai_beam_low_fuel_one_stop_refuel_and_zero_day_steps() {
        use crate::grid::BitMask256;
        use crate::json::parse_json;
        use crate::pool::{ExactSetPackingStitcher, RoutePool, SOURCE_BEAM_LOCAL};
        use crate::repr::DayRepresentation;
        use crate::sim::simulate_day_trace;
        use crate::solver::SolverProblem;
        use crate::wire::parse_match_config;

        let cfg_json = parse_json(r#"{
          "map": {
            "width": 6,
            "height": 1,
            "cells": [[0, 0, 0, 0, 0, 0]]
          },
          "spots": [
            {"id": 0, "x": 4, "y": 0, "brand": 0, "stocks": 1}
          ],
          "agents": [0, 0],
          "daySteps": [16, 16],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let roles = [0, 1];
        let fuels = [1, 20];
        let repr = DayRepresentation::build(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &roles, &cfg.agent_starts, 1, None,
        );
        let prob = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &roles, &cfg.agent_starts, &fuels, 1, 1,
        );

        let cols = ChokudaiBeamEngine::search_patrol_columns(
            &prob,
            &repr,
            &BeamConfig {
                max_width: 16,
                max_depth: 6,
                time_budget_ms: 20.0,
                seed: 77,
                source_tag: SOURCE_BEAM_LOCAL,
                missed_chains_hint: BitMask256::default(),
            },
        );
        assert!(cols.iter().any(|c| c.need_refuel_count == 1 && c.udon_count >= 1));
        let mut pool = RoutePool::new(prob.num_patrols);
        for c in cols {
            pool.insert(c);
        }
        let st = ExactSetPackingStitcher::stitch_best(&prob, Some(&repr), &pool, None, 10.0).unwrap();
        let tr = simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &roles, &cfg.agent_starts, &fuels, None, &st.plan, true,
        );
        assert!(tr.valid && tr.daily_chains == 1);

        // Zero day_steps guard
        let mut cfg0 = cfg.clone();
        cfg0.day_steps[0] = 0;
        let repr0 = DayRepresentation::build(
            &cfg0, &rs, None, &cfg0.spot_stock, &BitMask256::default(),
            &roles, &cfg0.agent_starts, 1, None,
        );
        let prob0 = SolverProblem::from_config(
            &cfg0, &rs, None, &cfg0.spot_stock, &BitMask256::default(),
            &roles, &cfg0.agent_starts, &fuels, 1, 1,
        );
        let cols0 = ChokudaiBeamEngine::search_patrol_columns(
            &prob0,
            &repr0,
            &BeamConfig {
                max_width: 8,
                max_depth: 4,
                time_budget_ms: 5.0,
                seed: 1,
                source_tag: SOURCE_BEAM_LOCAL,
                missed_chains_hint: BitMask256::default(),
            },
        );
        for c in &cols0 {
            assert!(c.acts_kind.is_empty());
        }

        let mut tgt = BitMask256::default();
        tgt.set(0);
        let expired = ChokudaiBeamEngine::seed_uncovered_chain_columns_until(
            &prob, Some(&repr), &tgt, SOURCE_BEAM_LOCAL, Some(Instant::now()),
        );
        assert!(expired.is_empty(), "an expired column phase must return no work");
        let forced = ChokudaiBeamEngine::seed_uncovered_chain_columns(
            &prob,
            Some(&repr),
            &tgt,
            SOURCE_BEAM_LOCAL,
        );
        assert!(
            forced.iter().any(|c| c.chain_mask.get(0)),
            "forced uncovered-chain seeding must cover brand 0"
        );
    }
}
