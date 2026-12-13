use std::cmp::{Ordering, Reverse};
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

#[inline]
fn beam_selection_reserve_s(total_budget_s: f64) -> f64 {
    if total_budget_s <= 0.0 {
        return 0.0;
    }
    (total_budget_s * 0.12)
        .clamp(0.004, 0.080)
        .min(total_budget_s * 0.40)
}

fn select_arena_indices_bounded(
    prob: &SolverProblem,
    arena: &[BeamArenaNode],
    emit_cap: usize,
    deadline: Instant,
) -> Vec<usize> {
    if arena.is_empty() || Instant::now() >= deadline {
        return Vec::new();
    }
    let num_chains = prob.num_chains.min(MAX_CHAINS);
    let mut best_for_chain = vec![(i64::MIN, usize::MAX); 2 * num_chains];
    let top_cap = (emit_cap * 8).min(arena.len()).max(emit_cap);
    let mut top_heap: BinaryHeap<Reverse<(i64, Reverse<usize>)>> =
        BinaryHeap::with_capacity(top_cap + 1);
    let start_i = if arena.len() > 1 { 1 } else { 0 };
    for i in start_i..arena.len() {
        if (i & 255) == 0 && Instant::now() >= deadline {
            return Vec::new();
        }
        let node = &arena[i];
        let r = usize::from(node.need_refuel != 0);
        if r == 0 || prob.num_tankers > 0 {
            for wi in 0..4usize {
                let mut bits = node.chain_mask.w[wi];
                while bits != 0 {
                    let b = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let ch = (wi << 6) + b;
                    if ch < num_chains {
                        let slot = &mut best_for_chain[r * num_chains + ch];
                        if slot.1 == usize::MAX || node.score > slot.0 {
                            *slot = (node.score, i);
                        }
                    }
                }
            }
        }
        let key = (node.score, Reverse(i));
        if top_heap.len() < top_cap {
            top_heap.push(Reverse(key));
        } else if let Some(&worst) = top_heap.peek() {
            if key > worst.0 {
                top_heap.pop();
                top_heap.push(Reverse(key));
            }
        }
    }
    if Instant::now() >= deadline {
        return Vec::new();
    }
    let mut chosen_indices: Vec<usize> = Vec::with_capacity(emit_cap);
    let mut seen_chain_hashes: Vec<u64> = Vec::with_capacity(emit_cap);
    // Pass 0: guarantee >= 1 representative per reached chain (both solo and refuel-backed)
    for req_ref in 0..2usize {
        if req_ref == 1 && prob.num_tankers == 0 {
            continue;
        }
        for ch in 0..num_chains {
            if chosen_indices.len() >= emit_cap {
                break;
            }
            let idx = best_for_chain[req_ref * num_chains + ch].1;
            if idx != usize::MAX && !chosen_indices.contains(&idx) {
                let ch_h = arena[idx].chain_hash ^ ((arena[idx].need_refuel as u64) << 63);
                if !seen_chain_hashes.contains(&ch_h) {
                    seen_chain_hashes.push(ch_h);
                }
                chosen_indices.push(idx);
            }
        }
    }
    let mut top_order: Vec<usize> = top_heap
        .into_iter()
        .map(|Reverse((_, Reverse(idx)))| idx)
        .collect();
    top_order.sort_unstable_by(|&a, &b| {
        arena[b].score.cmp(&arena[a].score).then_with(|| a.cmp(&b))
    });
    // Pass A: distinct chain_hash states first
    for &idx in &top_order {
        if chosen_indices.len() >= emit_cap {
            break;
        }
        let ch_h = arena[idx].chain_hash ^ ((arena[idx].need_refuel as u64) << 63);
        if !seen_chain_hashes.contains(&ch_h) {
            seen_chain_hashes.push(ch_h);
            chosen_indices.push(idx);
        }
    }
    // Pass B: fill remaining up to emit_cap
    for &idx in &top_order {
        if chosen_indices.len() >= emit_cap {
            break;
        }
        if !chosen_indices.contains(&idx) {
            chosen_indices.push(idx);
        }
    }
    if chosen_indices.is_empty() && !arena.is_empty() {
        chosen_indices.push(0);
    }
    chosen_indices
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
        let select_reserve_s = beam_selection_reserve_s(total_budget_s);
        let global_search_deadline = total_deadline
            .checked_sub(Duration::from_secs_f64(select_reserve_s))
            .unwrap_or(start_all);

        let num_nodes = repr.pareto.num_nodes;
        let max_depth = cfg.max_depth.clamp(1, 32);
        let max_width = cfg.max_width.clamp(2, 1_024);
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
        let max_variants = if cfg.max_width > 256 { 6usize } else { 4usize };
        let variants_per_patrol = if cfg!(test) || cfg.time_budget_ms < 22.0 {
            1usize
        } else {
            ((n_workers + prob.num_patrols - 1) / prob.num_patrols.max(1)).clamp(2, max_variants)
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
        let search_budget_s = (total_budget_s - select_reserve_s).max(0.001);
        let per_task_s = ((search_budget_s / waves) * 0.90).max(0.0015);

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
            if now_i >= global_search_deadline {
                return Vec::new();
            }
            let (p_deadline, sel_deadline) = (
                (now_i + Duration::from_secs_f64(per_task_s)).min(global_search_deadline),
                Some(total_deadline),
            );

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
            let (step_pen_w, fuel_pen_w, sing_mult, jam_mult, v_refuel_trig, udon_step_w) =
                match v_idx {
                    0 => (19_000i64, 4_200i64, 1i64, 1i64, refuel_trigger, 45_000i64),
                    1 => (12_500i64, 5_200i64, 1i64, eco_jam, refuel_trigger, 45_000i64),
                    2 => (
                        18_500i64,
                        3_000i64,
                        2i64,
                        1i64,
                        ((prob.fuel_limit * 3) / 5).max(refuel_trigger),
                        45_000i64,
                    ),
                    3 => (13_500i64, 3_800i64, 2i64, eco_jam, refuel_trigger, 45_000i64),
                    4 => (
                        10_500i64,
                        2_800i64,
                        1i64,
                        1i64,
                        ((prob.fuel_limit * 3) / 5).max(refuel_trigger),
                        140_000i64,
                    ),
                    _ => (8_500i64, 3_600i64, 1i64, eco_jam, refuel_trigger, 140_000i64),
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

            loop {
                if Instant::now() >= p_deadline {
                    break;
                }
                let mut any_popped = false;

                for d in 0..max_depth {
                    if (d & 3) == 3 && Instant::now() >= p_deadline {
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
                                    + udon_step_w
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

                if !any_popped {
                    break;
                }
            }

            // Select diverse top states across all depths to materialize into PatrolColumns
            let emit_cap = max_width.clamp(20, 48);
            let chosen_indices: Vec<usize> = if let Some(dl) = sel_deadline {
                select_arena_indices_bounded(prob, &arena, emit_cap, dl)
            } else {
                let mut order: Vec<usize> = (0..arena.len()).collect();
                order.sort_unstable_by(|&a, &b| arena[b].score.cmp(&arena[a].score));

                let mut chosen: Vec<usize> = Vec::with_capacity(emit_cap);
                let mut seen_chain_hashes: Vec<u64> = Vec::with_capacity(emit_cap);

                // Pass 0: guarantee >= 1 representative per reached chain (both solo and refuel-backed)
                for req_ref in [0u8, 1u8] {
                    if req_ref == 1 && prob.num_tankers == 0 {
                        continue;
                    }
                    for ch in 0..prob.num_chains.min(MAX_CHAINS) {
                        if chosen.len() >= emit_cap {
                            break;
                        }
                        if let Some(&idx) = order.iter().find(|&&i| {
                            (i > 0 || arena.len() == 1)
                                && arena[i].need_refuel == req_ref
                                && arena[i].chain_mask.get(ch as i32)
                        }) {
                            if !chosen.contains(&idx) {
                                let ch_h =
                                    arena[idx].chain_hash ^ ((arena[idx].need_refuel as u64) << 63);
                                if !seen_chain_hashes.contains(&ch_h) {
                                    seen_chain_hashes.push(ch_h);
                                }
                                chosen.push(idx);
                            }
                        }
                    }
                }

                // Pass A: distinct chain_hash states first
                for &idx in &order {
                    if chosen.len() >= emit_cap {
                        break;
                    }
                    if idx == 0 && arena.len() > 1 {
                        continue;
                    }
                    let ch_h = arena[idx].chain_hash ^ ((arena[idx].need_refuel as u64) << 63);
                    if !seen_chain_hashes.contains(&ch_h) {
                        seen_chain_hashes.push(ch_h);
                        chosen.push(idx);
                    }
                }
                // Pass B: fill remaining up to emit_cap
                for &idx in &order {
                    if chosen.len() >= emit_cap {
                        break;
                    }
                    if !chosen.contains(&idx) {
                        chosen.push(idx);
                    }
                }
                chosen
            };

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
                if sel_deadline.is_some_and(|dl| Instant::now() >= dl) {
                    break;
                }
                let node = &arena[idx];
                let (mut kinds, mut vals, end_c, end_t, end_f) =
                    reconstruct_node_actions(prob, repr, &arena, idx);
                let refuel_src = if node.need_refuel > 0 {
                    RefuelSource::PlannedCell(node.req_cell as i32)
                } else {
                    RefuelSource::None
                };

                // Optional EOD IslandBridgePotential positioning variant if spare steps & fuel > safe_fuel_line
                if !sel_deadline.is_some_and(|dl| Instant::now() >= dl)
                    && !prob.is_last_day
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
                                if !sel_deadline.is_some_and(|dl| Instant::now() >= dl) {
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

                if sel_deadline.is_some_and(|dl| Instant::now() >= dl) {
                    break;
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

            if patrol_cols.is_empty()
                && v_idx == 0
                && !sel_deadline.is_some_and(|dl| Instant::now() >= dl)
            {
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
                if Instant::now() >= global_search_deadline {
                    break;
                }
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
                            if Instant::now() >= global_search_deadline {
                                break;
                            }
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
}

mod uncovered_seed;

#[cfg(test)]
mod tests;
