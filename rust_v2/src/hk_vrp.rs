use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{INF_DIST, MAX_AGENTS, MAX_CELLS, MAX_CHAINS, MAX_SPOTS, SplitMix64};
use crate::polish::canonical_plan_score;
use crate::sim::{simulate_day_trace, FlatPlan};
use crate::solver::{
    decode_and_score, hex_cell_dist, normalize_refuels, CandidateState, DecodeWorkspace,
    DecodedMetrics, SolverProblem,
};

pub const HK_MAX_K: usize = 13;
const SA_HK_MAX_K: usize = 10;
const VND_HK_MAX_K: usize = 11;
const HK_INF_U16: u16 = 60_000;
const ARCHIVE_CAP: usize = 8;
const EVAL_CACHE_BITS: usize = 13;
const EVAL_CACHE_SIZE: usize = 1usize << EVAL_CACHE_BITS;
const EVAL_CACHE_MASK: usize = EVAL_CACHE_SIZE - 1;

#[repr(align(64))]
#[derive(Clone, Copy, Default)]
struct EvalCacheSlot {
    key: u64,
    eval: PatrolEval,
}

const _: () = assert!(std::mem::size_of::<EvalCacheSlot>() == 64);

/// Reusable scratch buffers for exact Held-Karp bitmask TSP (`k <= HK_MAX_K`) + L2 memoization cache.
pub struct HkScratch {
    dp_s: Vec<u16>,
    dp_f: Vec<u16>,
    parent: Vec<u8>,
    eval_cache: Vec<EvalCacheSlot>,
}

impl HkScratch {
    pub fn new() -> Self {
        let cap = (1usize << HK_MAX_K) * HK_MAX_K;
        Self {
            dp_s: vec![HK_INF_U16; cap],
            dp_f: vec![HK_INF_U16; cap],
            parent: vec![0u8; cap],
            eval_cache: vec![EvalCacheSlot::default(); EVAL_CACHE_SIZE],
        }
    }
}

impl Default for HkScratch {
    fn default() -> Self {
        Self::new()
    }
}

#[inline(always)]
fn first_leg_steps(prob: &SolverProblem, mode_idx: usize, start_c: i32, dst_c: i32) -> i32 {
    if start_c == dst_c && start_c >= 0 && prob.grid.step_cost[start_c as usize] == 1 {
        1
    } else {
        prob.p_steps(mode_idx, start_c, dst_c)
    }
}

/// Exact open Hamiltonian path from `prob.agent_cell[aid]` visiting every spot in `spots`
/// under APSP patrol mode `mode_idx` (`0`=fast, `1`=eco, `2`=balanced, `3`=detour).
/// Minimizes `(steps, fuel)` lexicographically. Falls back to NN + 2-opt if `spots.len() > HK_MAX_K`.
pub fn solve_patrol_held_karp(
    prob: &SolverProblem,
    aid: usize,
    spots: &[u16],
    mode_idx: usize,
    want_order: bool,
    scratch: &mut HkScratch,
) -> (i32, i32, i32, Vec<u16>) {
    solve_patrol_held_karp_ext(prob, aid, spots, mode_idx, want_order, false, scratch)
}

fn solve_patrol_held_karp_ext(
    prob: &SolverProblem,
    aid: usize,
    spots: &[u16],
    mode_idx: usize,
    want_order: bool,
    prefer_outer_end: bool,
    scratch: &mut HkScratch,
) -> (i32, i32, i32, Vec<u16>) {
    let start_c = prob.agent_cell[aid];
    let k = spots.len();
    if k == 0 {
        return (0, 0, start_c, Vec::new());
    }
    if k == 1 {
        let sc = prob.spot_cell[spots[0] as usize];
        let s = prob.p_steps(mode_idx, start_c, sc);
        let f = prob.p_fuel(mode_idx, start_c, sc);
        if s >= INF_DIST {
            return (INF_DIST, INF_DIST, start_c, Vec::new());
        }
        let ord = if want_order { vec![spots[0]] } else { Vec::new() };
        return (s, f, sc, ord);
    }
    if k == 2 {
        let c0 = prob.spot_cell[spots[0] as usize];
        let c1 = prob.spot_cell[spots[1] as usize];
        let s01 = prob.p_steps(mode_idx, start_c, c0).saturating_add(prob.p_steps(mode_idx, c0, c1));
        let f01 = prob.p_fuel(mode_idx, start_c, c0).saturating_add(prob.p_fuel(mode_idx, c0, c1));
        let s10 = prob.p_steps(mode_idx, start_c, c1).saturating_add(prob.p_steps(mode_idx, c1, c0));
        let f10 = prob.p_fuel(mode_idx, start_c, c1).saturating_add(prob.p_fuel(mode_idx, c1, c0));
        if s01 >= INF_DIST && s10 >= INF_DIST {
            return (INF_DIST, INF_DIST, start_c, Vec::new());
        }
        if !prefer_outer_end {
            if (s01, f01) <= (s10, f10) {
                let ord = if want_order { vec![spots[0], spots[1]] } else { Vec::new() };
                return (s01, f01, c1, ord);
            } else {
                let ord = if want_order { vec![spots[1], spots[0]] } else { Vec::new() };
                return (s10, f10, c0, ord);
            }
        } else {
            let gw = prob.grid.w.max(1);
            let gh = (prob.grid.n as i32 / gw).max(1);
            let ctr = (gh / 2) * gw + (gw / 2);
            let r1 = hex_cell_dist(gw, ctr, c1);
            let r0 = hex_cell_dist(gw, ctr, c0);
            let min_s = s01.min(s10);
            let ok01 = s01 <= prob.day_steps && s01 <= min_s + 6;
            let ok10 = s10 <= prob.day_steps && s10 <= min_s + 6;
            let pick01 = if ok01 && ok10 {
                (r1 * 4 - (s01 - min_s) * 3) >= (r0 * 4 - (s10 - min_s) * 3)
            } else {
                (s01, f01) <= (s10, f10)
            };
            if pick01 {
                let ord = if want_order { vec![spots[0], spots[1]] } else { Vec::new() };
                return (s01, f01, c1, ord);
            } else {
                let ord = if want_order { vec![spots[1], spots[0]] } else { Vec::new() };
                return (s10, f10, c0, ord);
            }
        }
    }
    if k > HK_MAX_K {
        return solve_patrol_nn_2opt(prob, aid, spots, mode_idx, want_order);
    }

    let mut cells = [0i32; HK_MAX_K];
    let mut d_s = [[HK_INF_U16; HK_MAX_K]; HK_MAX_K];
    let mut d_f = [[HK_INF_U16; HK_MAX_K]; HK_MAX_K];
    for i in 0..k {
        cells[i] = prob.spot_cell[spots[i] as usize];
    }
    for i in 0..k {
        let ci = cells[i];
        d_s[i][i] = 0;
        d_f[i][i] = 0;
        for j in 0..k {
            if i == j {
                continue;
            }
            let st = prob.p_steps(mode_idx, ci, cells[j]);
            let fl = prob.p_fuel(mode_idx, ci, cells[j]);
            if st < INF_DIST {
                d_s[i][j] = st.min(HK_INF_U16 as i32 - 1) as u16;
                d_f[i][j] = fl.min(HK_INF_U16 as i32 - 1) as u16;
            }
        }
    }

    let full = (1usize << k) - 1;
    let total_entries = (full + 1) * k;
    scratch.dp_s[..total_entries].fill(HK_INF_U16);
    scratch.dp_f[..total_entries].fill(HK_INF_U16);

    for i in 0..k {
        let st = first_leg_steps(prob, mode_idx, start_c, cells[i]);
        let fl = prob.p_fuel(mode_idx, start_c, cells[i]);
        if st < INF_DIST {
            let idx = (1usize << i) * k + i;
            scratch.dp_s[idx] = st.min(HK_INF_U16 as i32 - 1) as u16;
            scratch.dp_f[idx] = fl.min(HK_INF_U16 as i32 - 1) as u16;
        }
    }

    for mask in 1..full {
        let base = mask * k;
        let rem_all = full ^ mask;
        let mut um = mask;
        while um != 0 {
            let u = um.trailing_zeros() as usize;
            um &= um - 1;
            let cs = scratch.dp_s[base + u];
            if cs >= HK_INF_U16 {
                continue;
            }
            let cf = scratch.dp_f[base + u];
            let mut vm = rem_all;
            while vm != 0 {
                let v = vm.trailing_zeros() as usize;
                vm &= vm - 1;
                let es = d_s[u][v];
                if es >= HK_INF_U16 {
                    continue;
                }
                let ns = cs.saturating_add(es);
                let nf = cf.saturating_add(d_f[u][v]);
                let nidx = (mask | (1usize << v)) * k + v;
                let cur_bs = scratch.dp_s[nidx];
                if ns < cur_bs || (ns == cur_bs && nf < scratch.dp_f[nidx]) {
                    scratch.dp_s[nidx] = ns;
                    scratch.dp_f[nidx] = nf;
                    if want_order {
                        scratch.parent[nidx] = u as u8;
                    }
                }
            }
        }
    }

    let fbase = full * k;
    let mut best_u = 0usize;
    let mut best_s = HK_INF_U16;
    let mut best_f = HK_INF_U16;
    for u in 0..k {
        let s = scratch.dp_s[fbase + u];
        let f = scratch.dp_f[fbase + u];
        if s < best_s || (s == best_s && f < best_f) {
            best_s = s;
            best_f = f;
            best_u = u;
        }
    }

    if best_s >= HK_INF_U16 {
        return (INF_DIST, INF_DIST, start_c, Vec::new());
    }
    if prefer_outer_end && prob.grid.w > 0 {
        let gw = prob.grid.w;
        let gh = (prob.grid.n as i32 / gw).max(1);
        let ctr = (gh / 2) * gw + (gw / 2);
        let min_s = best_s as i32;
        let mut best_outer_val = i32::MIN;
        for u in 0..k {
            let s = scratch.dp_s[fbase + u] as i32;
            let f = scratch.dp_f[fbase + u];
            if s <= prob.day_steps && s <= min_s + 6 {
                let rad = hex_cell_dist(gw, ctr, cells[u]);
                let val = rad * 4 - (s - min_s) * 3;
                if val > best_outer_val || (val == best_outer_val && (s as u16, f) < (best_s, best_f)) {
                    best_outer_val = val;
                    best_u = u;
                    best_s = s as u16;
                    best_f = f;
                }
            }
        }
    }

    let order = if want_order {
        let mut ord = vec![0u16; k];
        let mut cur_mask = full;
        let mut cur_u = best_u;
        for pos in (0..k).rev() {
            ord[pos] = spots[cur_u];
            if pos > 0 {
                let prev_u = scratch.parent[cur_mask * k + cur_u] as usize;
                cur_mask ^= 1usize << cur_u;
                cur_u = prev_u;
            }
        }
        ord
    } else {
        Vec::new()
    };

    (best_s as i32, best_f as i32, cells[best_u], order)
}

/// Zero-allocation Nearest-Neighbor + 2-opt into stack buffer `out_ord`.
fn solve_patrol_nn_2opt_buf(
    prob: &SolverProblem,
    aid: usize,
    spots: &[u16],
    mode_idx: usize,
    out_ord: &mut [u16; MAX_SPOTS],
) -> (i32, i32, i32, usize) {
    let start_c = prob.agent_cell[aid];
    let k = spots.len().min(MAX_SPOTS);
    if k == 0 {
        return (0, 0, start_c, 0);
    }
    let mut used = [false; MAX_SPOTS];
    let mut cur_c = start_c;
    for slot in 0..k {
        let mut best_i = usize::MAX;
        let mut best_d = INF_DIST;
        for i in 0..k {
            if !used[i] {
                let d = prob.p_steps(mode_idx, cur_c, prob.spot_cell[spots[i] as usize]);
                if d < best_d {
                    best_d = d;
                    best_i = i;
                }
            }
        }
        if best_i == usize::MAX {
            return (INF_DIST, INF_DIST, start_c, 0);
        }
        used[best_i] = true;
        out_ord[slot] = spots[best_i];
        cur_c = prob.spot_cell[spots[best_i] as usize];
    }

    for _ in 0..4 {
        let mut improved = false;
        for i in 0..k {
            let prev_c = if i == 0 {
                start_c
            } else {
                prob.spot_cell[out_ord[i - 1] as usize]
            };
            for j in (i + 1)..k {
                let next_c = if j + 1 < k {
                    Some(prob.spot_cell[out_ord[j + 1] as usize])
                } else {
                    None
                };
                let mut old_c = prob.p_steps(mode_idx, prev_c, prob.spot_cell[out_ord[i] as usize]);
                let mut new_c = prob.p_steps(mode_idx, prev_c, prob.spot_cell[out_ord[j] as usize]);
                for m in i..j {
                    let a = prob.spot_cell[out_ord[m] as usize];
                    let b = prob.spot_cell[out_ord[m + 1] as usize];
                    old_c = old_c.saturating_add(prob.p_steps(mode_idx, a, b));
                    new_c = new_c.saturating_add(prob.p_steps(mode_idx, b, a));
                }
                if let Some(nc) = next_c {
                    old_c = old_c.saturating_add(prob.p_steps(mode_idx, prob.spot_cell[out_ord[j] as usize], nc));
                    new_c = new_c.saturating_add(prob.p_steps(mode_idx, prob.spot_cell[out_ord[i] as usize], nc));
                }
                if new_c < old_c {
                    out_ord[i..=j].reverse();
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }

    // Or-opt-1 open-path vertex relocation (crucial for asymmetric road penalties & open endpoint!)
    for _ in 0..3 {
        let mut improved = false;
        for i in 0..k {
            let sp_i = out_ord[i];
            let ci = prob.spot_cell[sp_i as usize];
            let prev_i = if i == 0 {
                start_c
            } else {
                prob.spot_cell[out_ord[i - 1] as usize]
            };
            let rem_gain = if i + 1 < k {
                let next_i = prob.spot_cell[out_ord[i + 1] as usize];
                prob.p_steps(mode_idx, prev_i, ci)
                    .saturating_add(prob.p_steps(mode_idx, ci, next_i))
                    .saturating_sub(prob.p_steps(mode_idx, prev_i, next_i))
            } else {
                prob.p_steps(mode_idx, prev_i, ci)
            };
            let mut best_pos = i;
            let mut best_ins = rem_gain;
            for pos in 0..k {
                if pos == i {
                    continue;
                }
                let prev_p = if pos == 0 {
                    start_c
                } else {
                    let idx_p = if pos > i { pos } else { pos - 1 };
                    prob.spot_cell[out_ord[idx_p] as usize]
                };
                let ins_cost = if pos + 1 < k {
                    let idx_n = if pos >= i { pos + 1 } else { pos };
                    let next_p = prob.spot_cell[out_ord[idx_n] as usize];
                    prob.p_steps(mode_idx, prev_p, ci)
                        .saturating_add(prob.p_steps(mode_idx, ci, next_p))
                        .saturating_sub(prob.p_steps(mode_idx, prev_p, next_p))
                } else {
                    prob.p_steps(mode_idx, prev_p, ci)
                };
                if ins_cost < best_ins {
                    best_ins = ins_cost;
                    best_pos = pos;
                }
            }
            if best_pos != i {
                if best_pos < i {
                    out_ord.copy_within(best_pos..i, best_pos + 1);
                } else {
                    out_ord.copy_within((i + 1)..=best_pos, i);
                }
                out_ord[best_pos] = sp_i;
                improved = true;
            }
        }
        if !improved {
            break;
        }
    }

    let mut tot_s = 0i32;
    let mut tot_f = 0i32;
    let mut prev = start_c;
    for idx in 0..k {
        let sc = prob.spot_cell[out_ord[idx] as usize];
        let s = if idx == 0 {
            first_leg_steps(prob, mode_idx, prev, sc)
        } else {
            prob.p_steps(mode_idx, prev, sc)
        };
        if s >= INF_DIST {
            return (INF_DIST, INF_DIST, start_c, 0);
        }
        tot_s += s;
        tot_f += prob.p_fuel(mode_idx, prev, sc);
        prev = sc;
    }
    (tot_s, tot_f, prev, k)
}

/// Zero-allocation L1-resident Held-Karp (`k <= SA_HK_MAX_K == 10`, ~3.5us) for inner SA loop!
#[inline]
fn solve_patrol_hk_fast(
    prob: &SolverProblem,
    aid: usize,
    spots: &[u16],
    mode_idx: usize,
    mut out_ord: Option<&mut [u16; MAX_SPOTS]>,
    scratch: &mut HkScratch,
) -> (i32, i32, i32, usize) {
    let start_c = prob.agent_cell[aid];
    let k = spots.len();
    if k == 0 {
        return (0, 0, start_c, 0);
    }
    if k == 1 {
        let sc = prob.spot_cell[spots[0] as usize];
        let s = first_leg_steps(prob, mode_idx, start_c, sc);
        let f = prob.p_fuel(mode_idx, start_c, sc);
        if s >= INF_DIST {
            return (INF_DIST, INF_DIST, start_c, 0);
        }
        if let Some(buf) = out_ord.as_deref_mut() {
            buf[0] = spots[0];
        }
        return (s, f, sc, 1);
    }
    if k == 2 {
        let c0 = prob.spot_cell[spots[0] as usize];
        let c1 = prob.spot_cell[spots[1] as usize];
        let s01 = first_leg_steps(prob, mode_idx, start_c, c0).saturating_add(prob.p_steps(mode_idx, c0, c1));
        let f01 = prob.p_fuel(mode_idx, start_c, c0).saturating_add(prob.p_fuel(mode_idx, c0, c1));
        let s10 = first_leg_steps(prob, mode_idx, start_c, c1).saturating_add(prob.p_steps(mode_idx, c1, c0));
        let f10 = prob.p_fuel(mode_idx, start_c, c1).saturating_add(prob.p_fuel(mode_idx, c1, c0));
        if s01 >= INF_DIST && s10 >= INF_DIST {
            return (INF_DIST, INF_DIST, start_c, 0);
        }
        if (s01, f01) <= (s10, f10) {
            if let Some(buf) = out_ord.as_deref_mut() {
                buf[0] = spots[0];
                buf[1] = spots[1];
            }
            return (s01, f01, c1, 2);
        } else {
            if let Some(buf) = out_ord.as_deref_mut() {
                buf[0] = spots[1];
                buf[1] = spots[0];
            }
            return (s10, f10, c0, 2);
        }
    }
    if k > SA_HK_MAX_K {
        let mut tmp = [0u16; MAX_SPOTS];
        let res = solve_patrol_nn_2opt_buf(prob, aid, spots, mode_idx, &mut tmp);
        if let Some(buf) = out_ord {
            buf[..res.3].copy_from_slice(&tmp[..res.3]);
        }
        return res;
    }

    let want_order = out_ord.is_some();
    let mut cells = [0i32; SA_HK_MAX_K];
    let mut d_s = [[HK_INF_U16; SA_HK_MAX_K]; SA_HK_MAX_K];
    let mut d_f = [[HK_INF_U16; SA_HK_MAX_K]; SA_HK_MAX_K];
    for i in 0..k {
        cells[i] = prob.spot_cell[spots[i] as usize];
    }
    for i in 0..k {
        let ci = cells[i];
        d_s[i][i] = 0;
        d_f[i][i] = 0;
        for j in 0..k {
            if i == j {
                continue;
            }
            let st = prob.p_steps(mode_idx, ci, cells[j]);
            let fl = prob.p_fuel(mode_idx, ci, cells[j]);
            if st < INF_DIST {
                d_s[i][j] = st.min(HK_INF_U16 as i32 - 1) as u16;
                d_f[i][j] = fl.min(HK_INF_U16 as i32 - 1) as u16;
            }
        }
    }

    let full = (1usize << k) - 1;
    let total_entries = (full + 1) * k;
    scratch.dp_s[..total_entries].fill(HK_INF_U16);
    scratch.dp_f[..total_entries].fill(HK_INF_U16);

    for i in 0..k {
        let st = first_leg_steps(prob, mode_idx, start_c, cells[i]);
        let fl = prob.p_fuel(mode_idx, start_c, cells[i]);
        if st < INF_DIST {
            let idx = (1usize << i) * k + i;
            scratch.dp_s[idx] = st.min(HK_INF_U16 as i32 - 1) as u16;
            scratch.dp_f[idx] = fl.min(HK_INF_U16 as i32 - 1) as u16;
        }
    }

    for mask in 1..full {
        let base = mask * k;
        let rem_all = full ^ mask;
        let mut um = mask;
        while um != 0 {
            let u = um.trailing_zeros() as usize;
            um &= um - 1;
            let cs = scratch.dp_s[base + u];
            if cs >= HK_INF_U16 {
                continue;
            }
            let cf = scratch.dp_f[base + u];
            let mut vm = rem_all;
            while vm != 0 {
                let v = vm.trailing_zeros() as usize;
                vm &= vm - 1;
                let es = d_s[u][v];
                if es >= HK_INF_U16 {
                    continue;
                }
                let ns = cs.saturating_add(es);
                let nf = cf.saturating_add(d_f[u][v]);
                let nidx = (mask | (1usize << v)) * k + v;
                let cur_bs = scratch.dp_s[nidx];
                if ns < cur_bs || (ns == cur_bs && nf < scratch.dp_f[nidx]) {
                    scratch.dp_s[nidx] = ns;
                    scratch.dp_f[nidx] = nf;
                    if want_order {
                        scratch.parent[nidx] = u as u8;
                    }
                }
            }
        }
    }

    let fbase = full * k;
    let mut best_u = 0usize;
    let mut best_s = HK_INF_U16;
    let mut best_f = HK_INF_U16;
    for u in 0..k {
        let s = scratch.dp_s[fbase + u];
        let f = scratch.dp_f[fbase + u];
        if s < best_s || (s == best_s && f < best_f) {
            best_s = s;
            best_f = f;
            best_u = u;
        }
    }
    if best_s >= HK_INF_U16 {
        return (INF_DIST, INF_DIST, start_c, 0);
    }

    if let Some(buf) = out_ord {
        let mut cur_mask = full;
        let mut cur_u = best_u;
        for pos in (0..k).rev() {
            buf[pos] = spots[cur_u];
            if pos > 0 {
                let prev_u = scratch.parent[cur_mask * k + cur_u] as usize;
                cur_mask ^= 1usize << cur_u;
                cur_u = prev_u;
            }
        }
    }
    (best_s as i32, best_f as i32, cells[best_u], k)
}

/// Fast Nearest-Neighbor + 2-opt fallback when a single patrol is assigned `> HK_MAX_K` spots.
fn solve_patrol_nn_2opt(
    prob: &SolverProblem,
    aid: usize,
    spots: &[u16],
    mode_idx: usize,
    want_order: bool,
) -> (i32, i32, i32, Vec<u16>) {
    let start_c = prob.agent_cell[aid];
    let k = spots.len();
    let mut used = vec![false; k];
    let mut ord = Vec::with_capacity(k);
    let mut cur_c = start_c;
    for _ in 0..k {
        let mut best_i = usize::MAX;
        let mut best_d = INF_DIST;
        for i in 0..k {
            if !used[i] {
                let d = prob.p_steps(mode_idx, cur_c, prob.spot_cell[spots[i] as usize]);
                if d < best_d {
                    best_d = d;
                    best_i = i;
                }
            }
        }
        if best_i == usize::MAX {
            return (INF_DIST, INF_DIST, start_c, Vec::new());
        }
        used[best_i] = true;
        ord.push(spots[best_i]);
        cur_c = prob.spot_cell[spots[best_i] as usize];
    }

    // 2-opt polish on open path
    for _ in 0..4 {
        let mut improved = false;
        for i in 0..k {
            let prev_c = if i == 0 {
                start_c
            } else {
                prob.spot_cell[ord[i - 1] as usize]
            };
            for j in (i + 1)..k {
                let next_c = if j + 1 < k {
                    Some(prob.spot_cell[ord[j + 1] as usize])
                } else {
                    None
                };
                let mut old_c = prob.p_steps(mode_idx, prev_c, prob.spot_cell[ord[i] as usize]);
                let mut new_c = prob.p_steps(mode_idx, prev_c, prob.spot_cell[ord[j] as usize]);
                for m in i..j {
                    let a = prob.spot_cell[ord[m] as usize];
                    let b = prob.spot_cell[ord[m + 1] as usize];
                    old_c = old_c.saturating_add(prob.p_steps(mode_idx, a, b));
                    new_c = new_c.saturating_add(prob.p_steps(mode_idx, b, a));
                }
                if let Some(nc) = next_c {
                    old_c = old_c.saturating_add(prob.p_steps(mode_idx, prob.spot_cell[ord[j] as usize], nc));
                    new_c = new_c.saturating_add(prob.p_steps(mode_idx, prob.spot_cell[ord[i] as usize], nc));
                }
                if new_c < old_c {
                    ord[i..=j].reverse();
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }

    // Or-opt-1 open-path vertex relocation (crucial for asymmetric road penalties & open endpoint!)
    for _ in 0..3 {
        let mut improved = false;
        for i in 0..k {
            let sp_i = ord[i];
            let ci = prob.spot_cell[sp_i as usize];
            let prev_i = if i == 0 {
                start_c
            } else {
                prob.spot_cell[ord[i - 1] as usize]
            };
            let rem_gain = if i + 1 < k {
                let next_i = prob.spot_cell[ord[i + 1] as usize];
                prob.p_steps(mode_idx, prev_i, ci)
                    .saturating_add(prob.p_steps(mode_idx, ci, next_i))
                    .saturating_sub(prob.p_steps(mode_idx, prev_i, next_i))
            } else {
                prob.p_steps(mode_idx, prev_i, ci)
            };
            let mut best_pos = i;
            let mut best_ins = rem_gain;
            for pos in 0..k {
                if pos == i {
                    continue;
                }
                let prev_p = if pos == 0 {
                    start_c
                } else {
                    let idx_p = if pos > i { pos } else { pos - 1 };
                    prob.spot_cell[ord[idx_p] as usize]
                };
                let ins_cost = if pos + 1 < k {
                    let idx_n = if pos >= i { pos + 1 } else { pos };
                    let next_p = prob.spot_cell[ord[idx_n] as usize];
                    prob.p_steps(mode_idx, prev_p, ci)
                        .saturating_add(prob.p_steps(mode_idx, ci, next_p))
                        .saturating_sub(prob.p_steps(mode_idx, prev_p, next_p))
                } else {
                    prob.p_steps(mode_idx, prev_p, ci)
                };
                if ins_cost < best_ins {
                    best_ins = ins_cost;
                    best_pos = pos;
                }
            }
            if best_pos != i {
                if best_pos < i {
                    ord.copy_within(best_pos..i, best_pos + 1);
                } else {
                    ord.copy_within((i + 1)..=best_pos, i);
                }
                ord[best_pos] = sp_i;
                improved = true;
            }
        }
        if !improved {
            break;
        }
    }

    let mut tot_s = 0i32;
    let mut tot_f = 0i32;
    let mut prev = start_c;
    for (idx, &sp) in ord.iter().enumerate() {
        let sc = prob.spot_cell[sp as usize];
        let s = if idx == 0 {
            first_leg_steps(prob, mode_idx, prev, sc)
        } else {
            prob.p_steps(mode_idx, prev, sc)
        };
        if s >= INF_DIST {
            return (INF_DIST, INF_DIST, start_c, Vec::new());
        }
        tot_s += s;
        tot_f += prob.p_fuel(mode_idx, prev, sc);
        prev = sc;
    }
    (tot_s, tot_f, prev, if want_order { ord } else { Vec::new() })
}

#[derive(Clone, Copy, Default)]
struct PatrolEval {
    steps: i32,
    fuel: i32,
    eff_steps: i32,
    f_over: i32,
    min_tk_d: i32,
    alt_no_rf_steps: i32,
    alt_no_rf_fuel: i32,
    low_fuel_pen: i32,
    end_cell: i16,
    alt_no_rf_end: i16,
    rf_cell: i16,
    rf_patrol_t: i16,
    rf_rem_s: i16,
    rf_tk_d: i16,
    rf2_cell: i16,
    rf2_patrol_t: i16,
    rf2_rem_s: i16,
    need_rf: u8,
    best_mode: u8,
    alt_no_rf_mode: u8,
}

#[derive(Clone)]
struct PartitionSnap {
    key: (u8, i32, i32, i32, i64, i32, i32), // (strict_feas, cov, new_m, -s_over, -lf_pen, -makespan, -sum_s)
    hash: u64,
    p_spots: Vec<Vec<u16>>,
    p_modes: Vec<u8>,
    p_need_rf: Vec<u8>,
}

struct ActiveProblemView {
    nc: usize,
    chain_id: Vec<i32>,
    is_new_match: Vec<bool>,
    chain_spots: Vec<Vec<u16>>,
    spot_to_cidx: [i16; MAX_SPOTS],
    cell_rf_node: [u8; MAX_CELLS],
    rf_node_cnt: usize,
    tk_node_dist: Vec<u16>,
}

impl ActiveProblemView {
    fn build(prob: &SolverProblem) -> Self {
        let mut chain_spots_raw: Vec<Vec<u16>> = vec![Vec::new(); prob.num_chains.min(MAX_CHAINS)];
        for s in 0..prob.num_spots {
            if prob.spot_stock[s] > 0 {
                let ch = prob.spot_chain[s];
                if ch >= 0 && (ch as usize) < chain_spots_raw.len() {
                    chain_spots_raw[ch as usize].push(s as u16);
                }
            }
        }
        let mut chain_id = Vec::new();
        let mut is_new_match = Vec::new();
        let mut chain_spots = Vec::new();
        let mut spot_to_cidx = [-1i16; MAX_SPOTS];
        for (ch, sps) in chain_spots_raw.into_iter().enumerate() {
            if sps.is_empty() {
                continue;
            }
            let cidx = chain_id.len();
            for &s in &sps {
                spot_to_cidx[s as usize] = cidx as i16;
            }
            chain_id.push(ch as i32);
            is_new_match.push(!prob.match_chain_mask.get(ch as i32));
            chain_spots.push(sps);
        }
        let mut cell_rf_node = [u8::MAX; MAX_CELLS];
        let mut rf_nodes: Vec<i32> = Vec::with_capacity(MAX_AGENTS + prob.num_spots);
        if prob.num_tankers == 1 {
            for &aid in &prob.patrol_ids[..prob.num_patrols] {
                let c = prob.agent_cell[aid];
                if c >= 0 && (c as usize) < MAX_CELLS && cell_rf_node[c as usize] == u8::MAX && rf_nodes.len() < 254 {
                    cell_rf_node[c as usize] = rf_nodes.len() as u8;
                    rf_nodes.push(c);
                }
            }
            for s in 0..prob.num_spots {
                let c = prob.spot_cell[s];
                if c >= 0 && (c as usize) < MAX_CELLS && cell_rf_node[c as usize] == u8::MAX && rf_nodes.len() < 254 {
                    cell_rf_node[c as usize] = rf_nodes.len() as u8;
                    rf_nodes.push(c);
                }
            }
        }
        let rf_node_cnt = rf_nodes.len();
        let mut tk_node_dist = vec![u16::MAX; rf_node_cnt * rf_node_cnt];
        for (u, &cu) in rf_nodes.iter().enumerate() {
            for (v, &cv) in rf_nodes.iter().enumerate() {
                let d = prob.t_steps(cu, cv);
                if d >= 0 && d < 60_000 {
                    tk_node_dist[u * rf_node_cnt + v] = d as u16;
                }
            }
        }
        Self {
            nc: chain_id.len(),
            chain_id,
            is_new_match,
            chain_spots,
            spot_to_cidx,
            cell_rf_node,
            rf_node_cnt,
            tk_node_dist,
        }
    }

    #[inline(always)]
    fn tk_steps(&self, c1: i16, c2: i16) -> i32 {
        if c1 < 0 || c2 < 0 {
            return INF_DIST;
        }
        let u = self.cell_rf_node[c1 as usize] as usize;
        let v = self.cell_rf_node[c2 as usize] as usize;
        if u < self.rf_node_cnt && v < self.rf_node_cnt {
            let d = self.tk_node_dist[u * self.rf_node_cnt + v];
            if d < 60_000 {
                d as i32
            } else {
                INF_DIST
            }
        } else {
            INF_DIST
        }
    }
}

/// Exact 0-1 knapsack over `<= HK_MAX_K` tour legs choosing `{fast_mode, 1 (eco)}` per leg
/// to minimize total steps subject to `total_fuel <= max_fuel`.
/// Exact Multiple-Choice Knapsack over `<= HK_MAX_K + 4` tour legs choosing `{fast_mode, 1(eco), 2(bal), 3(det)}`
/// per leg to minimize total steps subject to `total_fuel <= max_fuel` (`0` heap allocations).
#[inline]
fn min_steps_mixed_modes(
    prob: &SolverProblem,
    start_c: i32,
    ord: &[u16],
    fast_mode: usize,
    max_fuel: i32,
) -> Option<(i32, i32)> {
    if ord.is_empty() {
        return (max_fuel >= 0).then_some((0, 0));
    }
    if max_fuel < 0 || ord.len() > HK_MAX_K + 4 {
        return None;
    }
    let mut base_s = 0i32;
    let mut base_f = 0i32;
    let mut leg_opts = [([(0usize, 0i32); 3], 0usize, usize::MAX); HK_MAX_K + 4];
    let mut lcnt = 0usize;
    let mut prev = start_c;
    let m_list: &[usize] = if prob.compact_apsp {
        &[0, 1]
    } else {
        &[0, 1, 2, 3]
    };
    for (leg_i, &sp) in ord.iter().enumerate() {
        let dst = prob.spot_cell[sp as usize];
        let mut raw = [(INF_DIST, INF_DIST); 4];
        let mut rlen = 0usize;
        for &m in m_list {
            let eff_m = if m == 0 { fast_mode } else { m };
            let sm = if leg_i == 0 {
                first_leg_steps(prob, eff_m, prev, dst)
            } else {
                prob.p_steps(eff_m, prev, dst)
            };
            let fm = prob.p_fuel(eff_m, prev, dst);
            if sm < INF_DIST && fm < INF_DIST {
                raw[rlen] = (fm, sm);
                rlen += 1;
            }
        }
        prev = dst;
        if rlen == 0 {
            return None;
        }
        let mut lo_f = INF_DIST;
        let mut lo_s = INF_DIST;
        for &(fm, sm) in &raw[..rlen] {
            if (fm, sm) < (lo_f, lo_s) {
                lo_f = fm;
                lo_s = sm;
            }
        }
        base_s += lo_s;
        base_f += lo_f;
        let mut choices = [(0usize, 0i32); 3];
        let mut ccnt = 0usize;
        let mut min_dw = usize::MAX;
        for &(fm, sm) in &raw[..rlen] {
            if fm > lo_f && sm < lo_s {
                let dw = (fm - lo_f) as usize;
                let dv = lo_s - sm;
                let mut merged = false;
                for item in &mut choices[..ccnt] {
                    if item.0 == dw {
                        if dv > item.1 {
                            item.1 = dv;
                        }
                        merged = true;
                        break;
                    }
                }
                if !merged && ccnt < 3 {
                    choices[ccnt] = (dw, dv);
                    ccnt += 1;
                }
                if dw < min_dw {
                    min_dw = dw;
                }
            }
        }
        if ccnt > 0 && lcnt < leg_opts.len() {
            leg_opts[lcnt] = (choices, ccnt, min_dw);
            lcnt += 1;
        }
    }
    if base_f > max_fuel {
        return None;
    }
    let cap = (max_fuel - base_f).min(100) as usize;
    if cap == 0 || lcnt == 0 {
        return Some((base_s, base_f));
    }
    let mut dp_save = [0i32; 101];
    for &(ref choices, ccnt, min_dw) in &leg_opts[..lcnt] {
        if min_dw == 0 || min_dw > cap {
            continue;
        }
        for w in (min_dw..=cap).rev() {
            let mut best = dp_save[w];
            for &(dw, dv) in &choices[..ccnt] {
                if w >= dw {
                    let cand = dp_save[w - dw] + dv;
                    if cand > best {
                        best = cand;
                    }
                }
            }
            dp_save[w] = best;
        }
    }
    let mut best_save = 0i32;
    let mut best_extra = 0usize;
    for (w, &sv) in dp_save[..=cap].iter().enumerate() {
        if sv > best_save {
            best_save = sv;
            best_extra = w;
        }
    }
    Some((base_s - best_save, base_f + best_extra as i32))
}

#[inline]
pub(crate) fn resolve_single_ov_split_enabled(
    matheuristic_mode: bool,
    players: i32,
    is_test_build: bool,
) -> bool {
    if !matheuristic_mode {
        return false;
    }
    if let Some(v) = crate::solver::solo_env_flag("HEXUDON_CAND_SINGLE_OV_SPLIT") {
        return v;
    }
    if is_test_build || players != 1 {
        return false;
    }
    crate::solver::solo_env_flag("HEXUDON_DISABLE_VN_COMBO") != Some(true)
}

#[inline]
fn single_ov_split_enabled(prob: &SolverProblem) -> bool {
    resolve_single_ov_split_enabled(prob.matheuristic_mode, prob.players, cfg!(test))
}

#[inline]
fn eval_patrol_hk(
    prob: &SolverProblem,
    p_slot: usize,
    spots: &[u16],
    mode_idx: usize,
    refuel_overhead: i32,
    scratch: &mut HkScratch,
) -> PatrolEval {
    let aid = prob.patrol_ids[p_slot];
    let start_f = prob.agent_fuel[aid];
    let start_c = prob.agent_cell[aid];
    let k_spots = spots.len();
    let mut cache_idx = 0usize;
    let mut cache_key = 0u64;
    if k_spots > 0 && k_spots <= 16 {
        let mut h = 0x9E37_79B9_7F4A_7C15u64
            ^ ((prob.current_day as u64) << 48)
            ^ ((prob.day_steps as u64) << 32)
            ^ ((aid as u64) << 24)
            ^ ((mode_idx as u64) << 20)
            ^ (((refuel_overhead as u64) & 0xFF) << 12)
            ^ ((start_f as u64) & 0xFFF);
        h = h.wrapping_add((start_c as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
        // Route heuristics and tie-breaking can depend on the input order.
        for &sp in spots {
            h ^= (sp as u64).wrapping_add(1).wrapping_mul(0x94D0_49BB_1331_11EB);
            h = h.rotate_left(13).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        }
        h ^= h >> 31;
        if h == 0 {
            h = 1;
        }
        cache_key = h;
        cache_idx = (h as usize) & EVAL_CACHE_MASK;
        let slot = &scratch.eval_cache[cache_idx];
        if slot.key == cache_key {
            return slot.eval;
        }
    }

    let mut ord0_buf = [0u16; MAX_SPOTS];
    let need_ord0 = !spots.is_empty() && spots.len() <= HK_MAX_K + 4 && (mode_idx != 1 || prob.num_tankers > 0);
    let (mut steps, mut fuel, mut end_cell, ord0_len) = solve_patrol_hk_fast(
        prob,
        aid,
        spots,
        mode_idx,
        if need_ord0 { Some(&mut ord0_buf) } else { None },
        scratch,
    );
    let mut best_mode = mode_idx as u8;

    if steps >= INF_DIST {
        return PatrolEval {
            steps: 500,
            fuel: 500,
            eff_steps: 500,
            f_over: 500,
            min_tk_d: INF_DIST,
            alt_no_rf_steps: INF_DIST,
            alt_no_rf_fuel: INF_DIST,
            low_fuel_pen: 0,
            end_cell: end_cell as i16,
            alt_no_rf_end: end_cell as i16,
            rf_cell: -1,
            rf_patrol_t: 0,
            rf_rem_s: 500,
            rf_tk_d: 30_000,
            rf2_cell: -1,
            rf2_patrol_t: 0,
            rf2_rem_s: 500,
            need_rf: 0,
            best_mode,
            alt_no_rf_mode: best_mode,
        };
    }
    let mut min_tk_d = INF_DIST;
    let mut rf_cell = start_c;
    let mut rf_patrol_t = 0i32;
    let mut rf_rem_s = steps;
    let mut rf_tk_d = INF_DIST;
    let mut rf2_cell = -1i32;
    let mut rf2_patrol_t = 0i32;
    let mut rf2_rem_s = steps;
    let mut wait_1 = refuel_overhead;
    let dyn_rf_overhead = if prob.num_tankers > 0 && fuel > start_f {
        if ord0_len > 0 {
            let mut best_strict_w = INF_DIST;
            let mut best_strict_done = INF_DIST;
            let mut best_relax_w = INF_DIST;
            let mut relax_meta = (start_c, 0i32, steps, INF_DIST);
            let mut best_late_key = (-1i32, INF_DIST);
            let mut cum_s = 0i32;
            let mut cum_f = 0i32;
            let mut prev_c = start_c;
            for i in 0..ord0_len {
                let rem_need = fuel - cum_f;
                let mut eff_pre_s = cum_s;
                let mut eff_suf_s = steps - cum_s;
                let mut mixed_strict = cum_f <= start_f && rem_need <= prob.fuel_limit;
                if !mixed_strict && mode_idx != 1 && i <= HK_MAX_K + 4 && (ord0_len - i) <= HK_MAX_K + 4 {
                    let pre_ok = if cum_f <= start_f {
                        Some((cum_s, cum_f))
                    } else if cum_f <= start_f + 16 {
                        min_steps_mixed_modes(prob, start_c, &ord0_buf[..i], mode_idx, start_f)
                    } else {
                        None
                    };
                    if let Some((ps, _)) = pre_ok {
                        let suf_ok = if rem_need <= prob.fuel_limit {
                            Some((steps - cum_s, rem_need))
                        } else if rem_need <= prob.fuel_limit + 16 {
                            min_steps_mixed_modes(prob, prev_c, &ord0_buf[i..ord0_len], mode_idx, prob.fuel_limit)
                        } else {
                            None
                        };
                        if let Some((ss, _)) = suf_ok {
                            eff_pre_s = ps;
                            eff_suf_s = ss;
                            mixed_strict = true;
                        }
                    }
                }
                let relax_ok = !mixed_strict && cum_f <= start_f + 4 && rem_need <= prob.fuel_limit + 6;
                if mixed_strict || relax_ok {
                    let mut td_min = INF_DIST;
                    for ti in 0..prob.num_tankers {
                        let d = prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], prev_c);
                        if d < td_min {
                            td_min = d;
                        }
                    }
                    if td_min < min_tk_d {
                        min_tk_d = td_min;
                    }
                    if td_min < INF_DIST {
                        let t_meet = 1.max(td_min.max(eff_pre_s));
                        let tot_w = ((t_meet + eff_suf_s) - steps).max(0).min(28);
                        if mixed_strict {
                            if (tot_w, t_meet) < (best_strict_w, best_strict_done) {
                                best_strict_w = tot_w;
                                best_strict_done = t_meet;
                                rf_cell = prev_c;
                                rf_patrol_t = eff_pre_s;
                                rf_rem_s = eff_suf_s;
                                rf_tk_d = td_min;
                            }
                            let det_over = ((eff_pre_s + eff_suf_s) - steps).max(0);
                            if det_over <= 4 && (eff_pre_s, -eff_suf_s) > (best_late_key.0, -best_late_key.1) {
                                best_late_key = (eff_pre_s, eff_suf_s);
                                rf2_cell = prev_c;
                                rf2_patrol_t = eff_pre_s;
                                rf2_rem_s = eff_suf_s;
                            }
                        } else if relax_ok && tot_w + 2 < best_relax_w {
                            best_relax_w = tot_w + 2;
                            relax_meta = (prev_c, eff_pre_s, eff_suf_s, td_min);
                        }
                    }
                }
                let sc = prob.spot_cell[ord0_buf[i] as usize];
                let leg_s = if i == 0 {
                    first_leg_steps(prob, mode_idx, prev_c, sc).max(0)
                } else {
                    prob.p_steps(mode_idx, prev_c, sc).max(0)
                };
                let leg_f = prob.p_fuel(mode_idx, prev_c, sc).max(0);
                let next_cf = cum_f.saturating_add(leg_f);
                let mid_strict = cum_f < start_f
                    && ((fuel - cum_f) > prob.fuel_limit || next_cf > start_f)
                    && (fuel - next_cf) <= prob.fuel_limit;
                let mid_relax = !mid_strict
                    && cum_f <= start_f + 2
                    && (fuel - next_cf) <= prob.fuel_limit + 6;
                if (mid_strict || mid_relax) && leg_f > 0 {
                    let f_min = ((fuel - prob.fuel_limit) - cum_f).clamp(1, leg_f);
                    let f_max = (start_f - cum_f).clamp(f_min, leg_f);
                    let mut best_mid_pair: Option<(i32, i32, i32, i32)> = None;
                    for ti in 0..prob.num_tankers {
                        let tc = prob.agent_cell[prob.tanker_ids[ti]];
                        let d1 = prob.t_steps(tc, prev_c);
                        let d2 = prob.t_steps(tc, sc);
                        if d1 < INF_DIST && d2 < INF_DIST {
                            let f_into = if d2 < d1 { f_max } else { f_min };
                            let t_m = (cum_s + (leg_s * f_into) / leg_f).max(1);
                            let dm = ((leg_f - f_into) * d1 + f_into * d2) / leg_f;
                            let bw = (dm - t_m).max(0);
                            let mc = if f_into * 2 >= leg_f { sc } else { prev_c };
                            if best_mid_pair.is_none_or(|(obw, odm, _, _)| (bw, dm) < (obw, odm)) {
                                best_mid_pair = Some((bw, dm, t_m, mc));
                            }
                        }
                    }
                    if let Some((bw, td_mid, t_mid, mc_mid)) = best_mid_pair {
                        if td_mid < min_tk_d {
                            min_tk_d = td_mid;
                        }
                        let base_w = bw.min(28);
                        let rem_mid = (steps - t_mid).max(0);
                        let done_mid = 1.max(td_mid.max(t_mid));
                        if mid_strict {
                            if (base_w, done_mid) < (best_strict_w, best_strict_done) {
                                best_strict_w = base_w;
                                best_strict_done = done_mid;
                                rf_cell = mc_mid;
                                rf_patrol_t = t_mid;
                                rf_rem_s = rem_mid;
                                rf_tk_d = td_mid;
                            }
                            let t_late = (cum_s + (leg_s * f_max) / leg_f).max(1);
                            let rem_late = (steps - t_late).max(0);
                            let mc_late = if f_max * 2 >= leg_f { sc } else { prev_c };
                            if (t_late, -rem_late) > (best_late_key.0, -best_late_key.1) {
                                best_late_key = (t_late, rem_late);
                                rf2_cell = mc_late;
                                rf2_patrol_t = t_late;
                                rf2_rem_s = rem_late;
                            }
                        } else if mid_relax && base_w + 2 < best_relax_w {
                            best_relax_w = base_w + 2;
                            relax_meta = (mc_mid, t_mid, rem_mid, td_mid);
                        }
                    }
                }
                cum_s = cum_s.saturating_add(leg_s);
                cum_f = next_cf;
                prev_c = sc;
            }
            if best_strict_w < INF_DIST {
                wait_1 = best_strict_w;
            } else if best_relax_w < INF_DIST {
                wait_1 = best_relax_w;
                rf_cell = relax_meta.0;
                rf_patrol_t = relax_meta.1;
                rf_rem_s = relax_meta.2;
                rf_tk_d = relax_meta.3;
                if rf2_cell < 0 {
                    rf2_cell = rf_cell;
                    rf2_patrol_t = rf_patrol_t;
                    rf2_rem_s = rf_rem_s;
                }
            } else {
                for ti in 0..prob.num_tankers {
                    let tc = prob.agent_cell[prob.tanker_ids[ti]];
                    let d = prob.t_steps(tc, start_c).min(prob.t_steps(tc, end_cell));
                    if d < min_tk_d {
                        min_tk_d = d;
                    }
                }
                rf_tk_d = min_tk_d;
                wait_1 = 22;
            }
        } else {
            for ti in 0..prob.num_tankers {
                let tc = prob.agent_cell[prob.tanker_ids[ti]];
                let d = prob.t_steps(tc, start_c).min(prob.t_steps(tc, end_cell));
                if d < min_tk_d {
                    min_tk_d = d;
                }
            }
            rf_tk_d = min_tk_d;
        }
        if min_tk_d < INF_DIST {
            if start_f < 16 {
                (min_tk_d / 2).max(refuel_overhead).min(28)
            } else {
                refuel_overhead + ((min_tk_d - 10).max(0) / 4).min(14)
            }
        } else {
            refuel_overhead
        }
    } else {
        0
    };

    let mut alt_no_rf_steps = INF_DIST;
    let mut alt_no_rf_fuel = INF_DIST;
    let mut alt_no_rf_end = end_cell;
    let mut alt_no_rf_mode = best_mode;

    // If primary mode overflows starting fuel, evaluate mixed `{mode_idx, eco(1)}` leg DP & pure eco(1)
    // to find the exact minimum-step zero-refuel tour (`fuel <= start_f`), with zero heap allocations!
    if fuel > start_f
        && mode_idx != 1
        && !spots.is_empty()
        && (prob.num_tankers == 0 || steps <= prob.day_steps + 14)
    {
        let primary_eff = if prob.num_tankers > 0 {
            steps + wait_1
        } else {
            INF_DIST
        };
        let end0 = end_cell;
        let mut best_fit: Option<(i32, i32, i32, u8)> = None;
        if ord0_len > 0 {
            if let Some((ms, mf)) =
                min_steps_mixed_modes(prob, start_c, &ord0_buf[..ord0_len], mode_idx, start_f)
            {
                best_fit = Some((ms, mf, end0, mode_idx as u8));
            }
        }
        let mut ord_alt = [0u16; MAX_SPOTS];
        let mut es = INF_DIST;
        let mut ef = INF_DIST;
        let mut eend = end_cell;
        let alt_m_list: &[usize] = if prob.compact_apsp || mode_idx == 2 {
            &[1]
        } else {
            &[1, 3, 2]
        };
        for &am in alt_m_list {
            let (as_v, af_v, aend_v, a_len) =
                solve_patrol_hk_fast(prob, aid, spots, am, Some(&mut ord_alt), scratch);
            if am == 1 {
                es = as_v;
                ef = af_v;
                eend = aend_v;
            }
            if as_v < INF_DIST {
                if af_v <= start_f {
                    let cand = (as_v, af_v, aend_v, am as u8);
                    if best_fit.is_none_or(|b| (cand.0, cand.1) < (b.0, b.1)) {
                        best_fit = Some(cand);
                    }
                }
                if a_len > 0 {
                    if let Some((msa, mfa)) =
                        min_steps_mixed_modes(prob, start_c, &ord_alt[..a_len], mode_idx, start_f)
                    {
                        let cand = (msa, mfa, aend_v, am as u8);
                        if best_fit.is_none_or(|b| (cand.0, cand.1) < (b.0, b.1)) {
                            best_fit = Some(cand);
                        }
                    }
                }
            }
        }
        if let Some((ms, mf, mend, mtag)) = best_fit {
            if ms <= primary_eff && (ms <= prob.day_steps || prob.num_tankers == 0 || ms <= steps) {
                steps = ms;
                fuel = mf;
                end_cell = mend;
                best_mode = mtag;
            } else {
                alt_no_rf_steps = ms;
                alt_no_rf_fuel = mf;
                alt_no_rf_end = mend;
                alt_no_rf_mode = mtag;
            }
        } else if prob.num_tankers == 0 && es < INF_DIST && ef < fuel {
            steps = es;
            fuel = ef;
            end_cell = eend;
            best_mode = 1;
        }
    }

    let (need_rf, f_over) = if fuel <= start_f {
        (0u8, 0i32)
    } else if prob.num_tankers == 0 {
        (0u8, fuel - start_f)
    } else if fuel <= start_f + prob.fuel_limit - 4 {
        (1u8, 0i32)
    } else if fuel <= start_f + prob.fuel_limit * 2 - 8 {
        (2u8, 0i32)
    } else {
        (2u8, fuel - (start_f + prob.fuel_limit * 2 - 8))
    };

    let eff_steps = match need_rf {
        0 => steps,
        1 => steps + wait_1,
        _ => steps + wait_1 + dyn_rf_overhead,
    };
    let mut low_fuel_pen = 0i64;
    if !prob.is_last_day && prob.num_tankers > 0 && need_rf == 0 {
        let ef = start_f - fuel;
        let check_line = if prob.next_day_steps <= 72 {
            prob.danger_fuel_line
        } else {
            prob.starve_fuel_line
        };
        if ef < check_line {
            let mut min_td = i32::MAX;
            for ti in 0..prob.num_tankers {
                let d = hex_cell_dist(prob.grid.w, end_cell, prob.agent_cell[prob.tanker_ids[ti]]);
                if d < min_td {
                    min_td = d;
                }
            }
            if ef < 7 && min_td > 6 {
                low_fuel_pen += 55_000 + ((7 - ef) as i64) * 8_000;
            } else if ef < prob.starve_fuel_line {
                low_fuel_pen += ((prob.starve_fuel_line - ef) as i64) * 1_800;
            }
            if prob.next_day_steps <= 72 && ef < prob.danger_fuel_line && min_td > 7 {
                low_fuel_pen += ((prob.danger_fuel_line - ef) as i64) * 1_500;
            }
        }
    }

    let out_eval = PatrolEval {
        steps,
        fuel,
        eff_steps,
        f_over,
        min_tk_d,
        alt_no_rf_steps: if need_rf == 1 { alt_no_rf_steps } else { INF_DIST },
        alt_no_rf_fuel,
        low_fuel_pen: low_fuel_pen.min(i32::MAX as i64) as i32,
        end_cell: end_cell as i16,
        alt_no_rf_end: alt_no_rf_end as i16,
        rf_cell: rf_cell as i16,
        rf_patrol_t: rf_patrol_t.clamp(0, 30_000) as i16,
        rf_rem_s: rf_rem_s.clamp(0, 30_000) as i16,
        rf_tk_d: rf_tk_d.clamp(0, 30_000) as i16,
        rf2_cell: rf2_cell as i16,
        rf2_patrol_t: rf2_patrol_t.clamp(0, 30_000) as i16,
        rf2_rem_s: rf2_rem_s.clamp(0, 30_000) as i16,
        need_rf,
        best_mode,
        alt_no_rf_mode,
    };
    if cache_key != 0 {
        scratch.eval_cache[cache_idx] = EvalCacheSlot {
            key: cache_key,
            eval: out_eval,
        };
    }
    out_eval
}

#[inline]
fn best_spot_for_patrol(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    cidx: usize,
    aid: usize,
    cur_spots: &[u16],
    mode_idx: usize,
) -> u16 {
    let sps = &view.chain_spots[cidx];
    if sps.len() == 1 {
        return sps[0];
    }
    let start_c = prob.agent_cell[aid];
    let mut best_sp = sps[0];
    let mut best_d = INF_DIST;
    for &sp in sps {
        let sc = prob.spot_cell[sp as usize];
        let mut d = prob.p_steps(mode_idx, start_c, sc);
        for &ex in cur_spots {
            let de = prob.p_steps(mode_idx, prob.spot_cell[ex as usize], sc);
            if de < d {
                d = de;
            }
        }
        if d < best_d {
            best_d = d;
            best_sp = sp;
        }
    }
    best_sp
}

#[inline]
fn compute_partition_hash(p_spots: &[Vec<u16>]) -> u64 {
    let mut h: u64 = 0x517c_c1b7_2722_0a95;
    for sps in p_spots {
        let mut sx: u64 = 0;
        for &sp in sps {
            let mut x = ((sp as u64) + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            x ^= x >> 30;
            sx ^= x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        h = h.rotate_left(7).wrapping_add(sx ^ ((sps.len() as u64) << 17));
    }
    h
}

struct PartitionState {
    assign_p: Vec<i8>,
    assign_s: Vec<u16>,
    p_chains: Vec<Vec<usize>>,
    p_spots: Vec<Vec<u16>>,
    p_eval: Vec<PatrolEval>,
    cov_cnt: i32,
    new_match_cnt: i32,
    single_tk_w: i32,
    eod_disp_w: i32,
    eod_disp_h: i32,
    eod_quad_mask: u8,
    starve_tom_line: i32,
    starve_patrol_fuel: [i32; MAX_AGENTS],
}

impl PartitionState {
    fn new(np: usize, nc: usize) -> Self {
        Self {
            assign_p: vec![-1i8; nc],
            assign_s: vec![0u16; nc],
            p_chains: vec![Vec::with_capacity(16); np],
            p_spots: vec![Vec::with_capacity(16); np],
            p_eval: vec![PatrolEval::default(); np],
            cov_cnt: 0,
            new_match_cnt: 0,
            single_tk_w: 0,
            eod_disp_w: 0,
            eod_disp_h: 0,
            eod_quad_mask: 0,
            starve_tom_line: 0,
            starve_patrol_fuel: [0; MAX_AGENTS],
        }
    }

    #[inline]
    fn add_chain(&mut self, view: &ActiveProblemView, p: usize, cidx: usize, sp: u16) {
        debug_assert_eq!(self.assign_p[cidx], -1);
        self.assign_p[cidx] = p as i8;
        self.assign_s[cidx] = sp;
        self.p_chains[p].push(cidx);
        self.p_spots[p].push(sp);
        self.cov_cnt += 1;
        if view.is_new_match[cidx] {
            self.new_match_cnt += 1;
        }
    }

    #[inline]
    fn remove_chain_at(&mut self, view: &ActiveProblemView, p: usize, pos: usize) -> (usize, u16) {
        let cidx = self.p_chains[p].swap_remove(pos);
        let sp = self.p_spots[p].swap_remove(pos);
        self.assign_p[cidx] = -1;
        self.cov_cnt -= 1;
        if view.is_new_match[cidx] {
            self.new_match_cnt -= 1;
        }
        (cidx, sp)
    }

    #[inline]
    fn resolve_rf_plan(
        &self,
        view: &ActiveProblemView,
        ds: i32,
        rf_cap: i32,
    ) -> (
        i32,
        i64,
        i32,
        i32,
        i32,
        i32,
        [u8; MAX_AGENTS],
        [u8; MAX_AGENTS],
        [i32; MAX_AGENTS],
    ) {
        let np = self.p_eval.len().min(MAX_AGENTS);
        let mut eff_modes = [0u8; MAX_AGENTS];
        let mut eff_rf = [0u8; MAX_AGENTS];
        let mut eff_s_arr = [0i32; MAX_AGENTS];
        let mut rf_list = [0usize; MAX_AGENTS];
        let mut rc = 0usize;
        let mut f_over = 0i32;
        let mut base_rf = 0i32;
        for p in 0..np {
            let ev = &self.p_eval[p];
            eff_modes[p] = ev.best_mode;
            eff_rf[p] = ev.need_rf;
            eff_s_arr[p] = ev.eff_steps;
            f_over += ev.f_over;
            base_rf += ev.need_rf as i32;
            if ev.need_rf > 0 {
                rf_list[rc] = p;
                rc += 1;
            }
        }
        if self.single_tk_w == 0 || base_rf <= 1 || rc <= 1 || rc > 6 {
            let mut s_over = 0i32;
            let mut s_over_sq = 0i64;
            let mut makespan = 0i32;
            let mut sum_steps = 0i32;
            for p in 0..np {
                let es = eff_s_arr[p];
                if es > ds {
                    let ov = es - ds;
                    s_over += ov;
                    s_over_sq += (ov as i64) * (ov as i64);
                }
                if es > makespan {
                    makespan = es;
                }
                sum_steps += es;
            }
            let rf_over = (base_rf - rf_cap).max(0);
            return (
                s_over,
                s_over_sq,
                f_over,
                rf_over,
                makespan,
                sum_steps,
                eff_modes,
                eff_rf,
                eff_s_arr,
            );
        }

        // Exact 2^rc (`<= 64`, typically `4` or `8`) subset allocation over `{keep_rf, switch_to_alt_no_rf}`
        // on single-Tanker fleets using L1-cached `view.tk_steps` + early-1st / late-2nd anchor decoupling!
        let full_mask = (1usize << rc) - 1;
        let mut best_mask = full_mask;
        let mut best_tuple = (i32::MAX, i64::MAX, i32::MAX, i32::MAX);
        let mut best_out = (0i32, 0i64, 0i32, 0i32, 0i32);

        let pair_fin = |e1: &PatrolEval, e2: &PatrolEval| -> (i32, i32) {
            let done_1 = 1.max((e1.rf_patrol_t as i32).max(e1.rf_tk_d as i32));
            let fin_1 = done_1 + e1.rf_rem_s as i32;
            let mut best_fin_2 = INF_DIST;
            let d12 = view.tk_steps(e1.rf_cell, e2.rf_cell);
            if d12 < INF_DIST {
                best_fin_2 = 1.max((e2.rf_patrol_t as i32).max(done_1 + d12)) + e2.rf_rem_s as i32;
            }
            if e2.rf2_cell >= 0 {
                let d12_l = view.tk_steps(e1.rf_cell, e2.rf2_cell);
                if d12_l < INF_DIST {
                    let fin_2l = 1.max((e2.rf2_patrol_t as i32).max(done_1 + d12_l)) + e2.rf2_rem_s as i32;
                    if fin_2l < best_fin_2 {
                        best_fin_2 = fin_2l;
                    }
                }
            }
            if best_fin_2 >= INF_DIST {
                let d_fb = (hex_cell_dist(self.single_tk_w, e1.rf_cell as i32, e2.rf_cell as i32) * 2).max(1);
                best_fin_2 = 1.max((e2.rf_patrol_t as i32).max(done_1 + d_fb)) + e2.rf_rem_s as i32;
            }
            (fin_1, best_fin_2)
        };

        for mask in 0..=full_mask {
            let mut valid = true;
            for b in 0..rc {
                if ((mask >> b) & 1) == 0 {
                    let ev = &self.p_eval[rf_list[b]];
                    if ev.need_rf != 1 || ev.alt_no_rf_steps >= INF_DIST {
                        valid = false;
                        break;
                    }
                }
            }
            if !valid {
                continue;
            }
            let mut s_over = 0i32;
            let mut s_over_sq = 0i64;
            let mut total_rf = 0i32;
            let mut makespan = 0i32;
            let mut sum_steps = 0i32;
            let mut kept = [0usize; MAX_AGENTS];
            let mut kc = 0usize;
            for p in 0..np {
                let ev = &self.p_eval[p];
                let mut use_alt = false;
                if ev.need_rf > 0 {
                    for b in 0..rc {
                        if rf_list[b] == p {
                            if ((mask >> b) & 1) == 0 {
                                use_alt = true;
                            } else {
                                kept[kc] = p;
                                kc += 1;
                            }
                            break;
                        }
                    }
                }
                let es = if use_alt {
                    ev.alt_no_rf_steps
                } else {
                    total_rf += ev.need_rf as i32;
                    ev.eff_steps
                };
                if es > ds {
                    let ov = es - ds;
                    s_over += ov;
                    s_over_sq += (ov as i64) * (ov as i64);
                }
                if es > makespan {
                    makespan = es;
                }
                sum_steps += es;
            }
            let mut rf_over = (total_rf - rf_cap).max(0);
            if total_rf >= 2 {
                if ds <= 72 && total_rf >= 3 {
                    rf_over += total_rf - 2;
                }
                for a in 0..kc {
                    for b in (a + 1)..kc {
                        let ea = &self.p_eval[kept[a]];
                        let eb = &self.p_eval[kept[b]];
                        if ea.rf_cell >= 0
                            && eb.rf_cell >= 0
                            && ea.rf_tk_d < 30_000
                            && eb.rf_tk_d < 30_000
                        {
                            let (fin_a1, fin_b1) = pair_fin(ea, eb);
                            let ov_ab = (fin_a1 - ds).max(0) + (fin_b1 - ds).max(0);

                            let (fin_b2, fin_a2) = pair_fin(eb, ea);
                            let ov_ba = (fin_b2 - ds).max(0) + (fin_a2 - ds).max(0);

                            let coupled_ov = ov_ab.min(ov_ba);
                            let indep_ov = (ea.eff_steps - ds).max(0) + (eb.eff_steps - ds).max(0);
                            if coupled_ov != indep_ov {
                                s_over = (s_over + coupled_ov - indep_ov).max(0);
                                let extra_ov = coupled_ov - indep_ov;
                                if extra_ov > 0 {
                                    s_over_sq += (extra_ov as i64) * (extra_ov as i64);
                                }
                            }
                            let pair_ms = if ov_ab <= ov_ba {
                                fin_a1.max(fin_b1)
                            } else {
                                fin_b2.max(fin_a2)
                            };
                            if pair_ms > makespan {
                                makespan = pair_ms;
                            }
                        } else {
                            let d_tk = ea.min_tk_d.min(eb.min_tk_d).min(ds);
                            let span = hex_cell_dist(self.single_tk_w, ea.end_cell as i32, eb.end_cell as i32);
                            if d_tk + span / 2 > ds - 2 {
                                rf_over += 1;
                            }
                        }
                    }
                }
            }
            let tup = (s_over + rf_over * 2, s_over_sq, makespan, sum_steps);
            if tup < best_tuple {
                best_tuple = tup;
                best_mask = mask;
                best_out = (s_over, s_over_sq, rf_over, makespan, sum_steps);
            }
        }
        for b in 0..rc {
            if ((best_mask >> b) & 1) == 0 {
                let p = rf_list[b];
                let ev = &self.p_eval[p];
                eff_modes[p] = ev.alt_no_rf_mode;
                eff_rf[p] = 0;
                eff_s_arr[p] = ev.alt_no_rf_steps;
            }
        }
        (
            best_out.0,
            best_out.1,
            f_over,
            best_out.2,
            best_out.3,
            best_out.4,
            eff_modes,
            eff_rf,
            eff_s_arr,
        )
    }

    #[inline]
    fn score(
        &self,
        view: &ActiveProblemView,
        ds: i32,
        rf_cap: i32,
        only_full_bonus: bool,
    ) -> (i64, i32, i32, i32, i32, i32, i64) {
        let (s_over, s_over_sq, f_over, rf_over, makespan, sum_steps, _, eff_rf, _) =
            self.resolve_rf_plan(view, ds, rf_cap);
        let mut total_rf = 0i32;
        let mut lf_pen = 0i64;
        let mut starve_tom_cnt = 0i32;
        for (p_idx, ev) in self.p_eval.iter().enumerate() {
            let nrf = if p_idx < MAX_AGENTS { eff_rf[p_idx] } else { ev.need_rf };
            total_rf += nrf as i32;
            lf_pen += ev.low_fuel_pen as i64;
            if self.starve_tom_line > 0 && p_idx < MAX_AGENTS {
                let used_f = if nrf == 0 && ev.need_rf > 0 && ev.alt_no_rf_fuel < INF_DIST {
                    ev.alt_no_rf_fuel
                } else {
                    ev.fuel
                };
                let est_ef = if nrf > 0 {
                    (100 - (ev.fuel / 2)).max(45)
                } else {
                    self.starve_patrol_fuel[p_idx] - used_f
                };
                if est_ef < self.starve_tom_line {
                    starve_tom_cnt += 1;
                }
            }
        }
        if self.starve_tom_line > 0 && starve_tom_cnt >= 2 {
            if starve_tom_cnt >= 3 {
                lf_pen += ((starve_tom_cnt - 2) as i64) * 145_000 + 55_000;
            } else if total_rf >= 1 {
                lf_pen += 45_000;
            }
        }
        if self.eod_disp_w > 0 && self.p_eval.len() >= 4 {
            let w = self.eod_disp_w;
            let h = self.eod_disp_h;
            let min_sep = (w * 3) / 8;
            let mut q_cnt = [0u8; 4];
            let mut q_mask = 0u8;
            let mut has_dup_q = false;
            let mut center_cnt = 0usize;
            for (a, ea) in self.p_eval.iter().enumerate() {
                let ec_a = (if a < MAX_AGENTS && eff_rf[a] == 0 && ea.need_rf > 0 {
                    ea.alt_no_rf_end
                } else {
                    ea.end_cell
                }) as i32;
                if ec_a >= 0 {
                    let px = ec_a % w;
                    let py = ec_a / w;
                    for (b_off, eb) in self.p_eval[(a + 1)..].iter().enumerate() {
                        let b = a + 1 + b_off;
                        let ec_b = (if b < MAX_AGENTS && eff_rf[b] == 0 && eb.need_rf > 0 {
                            eb.alt_no_rf_end
                        } else {
                            eb.end_cell
                        }) as i32;
                        let d = hex_cell_dist(w, ec_a, ec_b);
                        if d < min_sep {
                            lf_pen += ((min_sep - d) as i64) * 4_500;
                        }
                    }
                    if w >= 24 && (px - w / 2).abs() <= 3 && (py - h / 2).abs() <= 3 {
                        center_cnt += 1;
                        continue;
                    }
                    let q = usize::from(px >= w / 2) + 2 * usize::from(py >= h / 2);
                    q_cnt[q] += 1;
                    q_mask |= 1u8 << q;
                    if q_cnt[q] >= 2 {
                        has_dup_q = true;
                    }
                }
            }
            if has_dup_q || center_cnt > 0 {
                let miss_q = (self.eod_quad_mask & !q_mask).count_ones() as i64;
                lf_pen += miss_q * 55_000;
            }
        }
        let mut sc: i64 = (self.cov_cnt as i64) * 1_000_000 + (self.new_match_cnt as i64) * 180_000;
        if s_over > 0 {
            let base = if only_full_bonus { 120_000 } else { 180_000 };
            sc -= base + (s_over as i64) * 125_000 + s_over_sq * 7_500;
        }
        if f_over > 0 {
            sc -= 260_000 + (f_over as i64) * 140_000;
        }
        if rf_over > 0 {
            sc -= (rf_over as i64) * 240_000;
        }
        sc -= lf_pen;
        sc -= (makespan as i64) * 280 + (sum_steps as i64) * 45;
        (sc, s_over, f_over, rf_over, makespan, sum_steps, lf_pen)
    }
}

fn push_archive(
    view: &ActiveProblemView,
    archive: &mut Vec<PartitionSnap>,
    st: &PartitionState,
    ds: i32,
    rf_cap: i32,
    num_tankers: usize,
) {
    let (_, s_over, f_over, rf_over, makespan, sum_steps, lf_pen) = st.score(view, ds, rf_cap, false);
    let strict_feas = u8::from(s_over == 0 && f_over == 0 && rf_over == 0);
    if strict_feas == 0 && !(num_tankers > 0 && s_over <= 10 && f_over == 0 && rf_over == 0) {
        return;
    }
    let key = (
        strict_feas,
        st.cov_cnt,
        st.new_match_cnt,
        -s_over,
        -lf_pen,
        -makespan,
        -sum_steps,
    );
    if archive.len() >= ARCHIVE_CAP && key <= archive[ARCHIVE_CAP - 1].key {
        return;
    }
    let (_, _, _, _, _, _, eff_m, eff_r, _) = st.resolve_rf_plan(view, ds, rf_cap);
    let np = st.p_eval.len().min(MAX_AGENTS);
    let h = compute_partition_hash(&st.p_spots);
    if let Some(existing) = archive.iter_mut().find(|a| a.hash == h) {
        if key > existing.key {
            existing.key = key;
            existing.p_spots = st.p_spots.clone();
            existing.p_modes = eff_m[..np].to_vec();
            existing.p_need_rf = eff_r[..np].to_vec();
            archive.sort_unstable_by(|a, b| b.key.cmp(&a.key));
        }
        return;
    }
    archive.push(PartitionSnap {
        key,
        hash: h,
        p_spots: st.p_spots.clone(),
        p_modes: eff_m[..np].to_vec(),
        p_need_rf: eff_r[..np].to_vec(),
    });
    archive.sort_unstable_by(|a, b| b.key.cmp(&a.key));
    if archive.len() > ARCHIVE_CAP {
        archive.truncate(ARCHIVE_CAP);
    }
}

fn push_cov_archive(
    view: &ActiveProblemView,
    cov_archive: &mut Vec<PartitionSnap>,
    st: &PartitionState,
    ds: i32,
    rf_cap: i32,
    num_tankers: usize,
) {
    let (_, s_over, f_over, rf_over, makespan, sum_steps, lf_pen) = st.score(view, ds, rf_cap, false);
    let max_s_over = if num_tankers > 0 { 14 } else { 4 };
    if f_over > 0 || rf_over > 1 || s_over > max_s_over {
        return;
    }
    let strict_feas = i32::from(s_over == 0 && f_over == 0 && rf_over == 0);
    let key = (
        1u8,
        st.cov_cnt,
        st.new_match_cnt,
        strict_feas * 100 - s_over - rf_over * 8,
        -lf_pen,
        -makespan,
        -sum_steps,
    );
    const COV_CAP: usize = 4;
    if cov_archive.len() >= COV_CAP && key <= cov_archive[COV_CAP - 1].key {
        return;
    }
    let (_, _, _, _, _, _, eff_m, eff_r, _) = st.resolve_rf_plan(view, ds, rf_cap);
    let np = st.p_eval.len().min(MAX_AGENTS);
    let h = compute_partition_hash(&st.p_spots);
    if let Some(existing) = cov_archive.iter_mut().find(|a| a.hash == h) {
        if key > existing.key {
            existing.key = key;
            existing.p_spots = st.p_spots.clone();
            existing.p_modes = eff_m[..np].to_vec();
            existing.p_need_rf = eff_r[..np].to_vec();
            cov_archive.sort_unstable_by(|a, b| b.key.cmp(&a.key));
        }
        return;
    }
    cov_archive.push(PartitionSnap {
        key,
        hash: h,
        p_spots: st.p_spots.clone(),
        p_modes: eff_m[..np].to_vec(),
        p_need_rf: eff_r[..np].to_vec(),
    });
    cov_archive.sort_unstable_by(|a, b| b.key.cmp(&a.key));
    if cov_archive.len() > COV_CAP {
        cov_archive.truncate(COV_CAP);
    }
}

fn init_partition_worker(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    init_state_opt: Option<&CandidateState>,
    alt_init_opt: Option<&CandidateState>,
    tid: usize,
    mode_idx: usize,
    refuel_overhead: i32,
    rng: &mut SplitMix64,
    scratch: &mut HkScratch,
) -> PartitionState {
    let np = prob.num_patrols;
    let nc = view.nc;
    let mut st = PartitionState::new(np, nc);
    if prob.num_tankers == 1 {
        st.single_tk_w = prob.grid.w;
        if !prob.is_last_day && prob.next_day_steps <= 70 && np >= 3 {
            st.starve_tom_line = ((prob.next_day_steps * 60) / 100).clamp(32, 42);
            for p in 0..np.min(MAX_AGENTS) {
                st.starve_patrol_fuel[p] = prob.agent_fuel[prob.patrol_ids[p]];
            }
        }
    }
    if !prob.is_last_day && prob.next_day_steps <= 72 && np >= 4 && prob.grid.w >= 16 {
        let w = prob.grid.w;
        let h = (prob.grid.n as i32 / w).max(1);
        let mut q_ch = [0u8; 4];
        for c in 0..nc {
            if let Some(&sp) = view.chain_spots[c].first() {
                let sc = prob.spot_cell[sp as usize];
                if sc >= 0 {
                    let q = usize::from((sc % w) >= w / 2) + 2 * usize::from((sc / w) >= h / 2);
                    q_ch[q] = q_ch[q].saturating_add(1);
                }
            }
        }
        let mut qm = 0u8;
        for q in 0..4 {
            if q_ch[q] >= 2 {
                qm |= 1u8 << q;
            }
        }
        st.eod_disp_w = w;
        st.eod_disp_h = h;
        st.eod_quad_mask = qm;
    }

    // Seed from incumbent on tid % 8 == 0, alt_init (e.g. Call 1's best 32/32 near-feasible basin
    // or yesterday's pendulum) on tid % 8 == 2 or (tid % 8 == 4 when alt_init covers >= nc - 1),
    // leaving plenty of fresh multi-start Regret-2 & Voronoi full-coverage workers!
    let alt_is_full = alt_init_opt.is_some_and(|ast| {
        let tot: usize = (0..np).map(|p| ast.len[prob.patrol_ids[p]] as usize).sum();
        tot >= nc.saturating_sub(1)
    });
    let seed_st_opt = if tid % 8 == 0 {
        init_state_opt
    } else if tid % 8 == 2 || (alt_is_full && (tid % 8 == 4 || tid % 8 == 5)) {
        alt_init_opt
    } else {
        None
    };
    if let Some(init_st) = seed_st_opt {
        for p in 0..np {
            let aid = prob.patrol_ids[p];
            let l = init_st.len[aid] as usize;
            for i in 0..l {
                let sp = init_st.route[aid][i] as usize;
                if sp < prob.num_spots {
                    let cidx = view.spot_to_cidx[sp];
                    if cidx >= 0 && st.assign_p[cidx as usize] == -1 {
                        st.add_chain(view, p, cidx as usize, sp as u16);
                    }
                }
            }
        }
    }

    // Collect remaining unassigned chains and insert them greedily with exact Held-Karp delta
    let mut rem: Vec<usize> = (0..nc).filter(|&c| st.assign_p[c] == -1).collect();
    if tid % 4 == 1 || tid % 8 == 4 {
        // Farthest-from-patrols first (packs hard corner chains early on both full & partial workers!)
        rem.sort_unstable_by_key(|&c| {
            let mut best_d = INF_DIST;
            for &sp in &view.chain_spots[c] {
                let sc = prob.spot_cell[sp as usize];
                for p in 0..np {
                    let d = prob.p_steps(mode_idx, prob.agent_cell[prob.patrol_ids[p]], sc);
                    if d < best_d {
                        best_d = d;
                    }
                }
            }
            std::cmp::Reverse(best_d)
        });
    } else {
        // Random shuffle for diverse multi-start Voronoi / greedy basins
        for i in (1..rem.len()).rev() {
            let j = rng.rand_int(i + 1);
            rem.swap(i, j);
        }
    }

    for p in 0..np {
        st.p_eval[p] = eval_patrol_hk(prob, p, &st.p_spots[p], mode_idx, refuel_overhead, scratch);
    }

    let assign_all = (tid & 1) == 0 || tid % 3 != 2;
    let use_regret2 = tid % 4 == 3 || tid % 8 == 6;
    let ds = prob.day_steps;
    if use_regret2 && np >= 2 {
        while !rem.is_empty() {
            let mut best_ri = usize::MAX;
            let mut best_reg = i64::MIN;
            let mut pick_p = usize::MAX;
            let mut pick_sp = 0u16;
            let mut pick_ev = PatrolEval::default();
            for (ri, &cidx) in rem.iter().enumerate() {
                let mut c1 = i64::MAX / 4;
                let mut c2 = i64::MAX / 4;
                let mut bp = usize::MAX;
                let mut bsp = view.chain_spots[cidx][0];
                let mut bev = PatrolEval::default();
                for p in 0..np {
                    let aid = prob.patrol_ids[p];
                    let sp = best_spot_for_patrol(prob, view, cidx, aid, &st.p_spots[p], mode_idx);
                    st.p_spots[p].push(sp);
                    let ev = eval_patrol_hk(prob, p, &st.p_spots[p], mode_idx, refuel_overhead, scratch);
                    st.p_spots[p].pop();
                    let ov = (ev.eff_steps - ds).max(0) as i64;
                    let delta = (ev.eff_steps - st.p_eval[p].eff_steps) as i64;
                    let cost = ov * 10_000 + (ev.f_over as i64) * 12_000 + (ev.eff_steps as i64) * 20 + delta * 10;
                    if cost < c1 {
                        c2 = c1;
                        c1 = cost;
                        bp = p;
                        bsp = sp;
                        bev = ev;
                    } else if cost < c2 {
                        c2 = cost;
                    }
                }
                let reg = (c2 - c1) * 2 - c1 / 8;
                if reg > best_reg {
                    best_reg = reg;
                    best_ri = ri;
                    pick_p = bp;
                    pick_sp = bsp;
                    pick_ev = bev;
                }
            }
            if best_ri == usize::MAX {
                break;
            }
            let cidx = rem.swap_remove(best_ri);
            if pick_p < np && (assign_all || pick_ev.eff_steps <= ds + 6) {
                st.add_chain(view, pick_p, cidx, pick_sp);
                st.p_eval[pick_p] = pick_ev;
            }
        }
    } else {
        for cidx in rem {
            let mut best_p = usize::MAX;
            let mut best_sp = view.chain_spots[cidx][0];
            let mut best_ev = PatrolEval::default();
            let mut best_cost = i64::MAX;

            for p in 0..np {
                let aid = prob.patrol_ids[p];
                let sp = best_spot_for_patrol(prob, view, cidx, aid, &st.p_spots[p], mode_idx);
                st.p_spots[p].push(sp);
                let ev = eval_patrol_hk(prob, p, &st.p_spots[p], mode_idx, refuel_overhead, scratch);
                st.p_spots[p].pop();

                let ov = (ev.eff_steps - ds).max(0) as i64;
                let delta = (ev.eff_steps - st.p_eval[p].eff_steps) as i64;
                let cost = ov * 10_000 + (ev.f_over as i64) * 12_000 + (ev.eff_steps as i64) * 20 + delta * 10;
                if cost < best_cost {
                    best_cost = cost;
                    best_p = p;
                    best_sp = sp;
                    best_ev = ev;
                }
            }

            if best_p < np && (assign_all || best_ev.eff_steps <= ds + 6) {
                st.add_chain(view, best_p, cidx, best_sp);
                st.p_eval[best_p] = best_ev;
            }
        }
    }

    st
}

fn build_candidate_from_snap_ext(
    prob: &SolverProblem,
    snap: &PartitionSnap,
    eod_topup: bool,
    prefer_outer_end: bool,
    scratch: &mut HkScratch,
) -> CandidateState {
    let mut st = CandidateState::default();
    let np = prob.num_patrols;
    let mut total_rf_used = snap.p_need_rf.iter().map(|&r| r as usize).sum::<usize>();
    for p in 0..np {
        let aid = prob.patrol_ids[p];
        let mode_idx = snap.p_modes.get(p).copied().unwrap_or(0) as usize;
        let need_rf_hint = snap.p_need_rf.get(p).copied().unwrap_or(1);
        let (s0, mut tot_f, _end_c, mut ord) =
            solve_patrol_held_karp_ext(prob, aid, &snap.p_spots[p], mode_idx, true, prefer_outer_end, scratch);
        if need_rf_hint == 0 && !ord.is_empty() && (s0 > prob.day_steps || tot_f > prob.agent_fuel[aid]) {
            let start_f = prob.agent_fuel[aid];
            let ds_lim = prob.day_steps;
            let better_fit = |(cs, cf): (i32, i32), (bs, bf): (i32, i32)| -> bool {
                (cs <= ds_lim, -cs, -cf) > (bs <= ds_lim, -bs, -bf)
            };
            let mut best_m: Option<(i32, i32)> = (tot_f <= start_f).then_some((s0, tot_f));
            if let Some(m0) = min_steps_mixed_modes(prob, prob.agent_cell[aid], &ord, 0, start_f) {
                if best_m.is_none_or(|b| better_fit(m0, b)) {
                    best_m = Some(m0);
                }
            }
            if let Some((_, mf0)) = best_m {
                tot_f = mf0;
            }
            let alt_modes: &[usize] = if prob.compact_apsp { &[0, 1] } else { &[0, 1, 3, 2] };
            for &am in alt_modes {
                if am == mode_idx {
                    continue;
                }
                let (sa, fa, _ea, orda) =
                    solve_patrol_held_karp_ext(prob, aid, &snap.p_spots[p], am, true, prefer_outer_end, scratch);
                if !orda.is_empty() {
                    let mut cand_a: Option<(i32, i32)> = (fa <= start_f).then_some((sa, fa));
                    if let Some(ma) = min_steps_mixed_modes(prob, prob.agent_cell[aid], &orda, 0, start_f) {
                        if cand_a.is_none_or(|ca| better_fit(ma, ca)) {
                            cand_a = Some(ma);
                        }
                    }
                    if let Some((msa, mfa)) = cand_a {
                        if best_m.is_none_or(|b| better_fit((msa, mfa), b)) {
                            best_m = Some((msa, mfa));
                            ord = orda;
                            tot_f = mfa;
                        }
                    }
                }
            }
        }
        let k = ord.len().min(MAX_SPOTS);
        st.len[aid] = k as u8;
        for i in 0..k {
            st.route[aid][i] = ord[i] as i16;
        }
        if prob.num_tankers > 0 && k > 0 {
            let start_f = prob.agent_fuel[aid];
            let need_rf = snap.p_need_rf.get(p).copied().unwrap_or(1);
            let mut rf_slot = 0usize;
            if need_rf == 1 {
                let mut cum_s = [0i32; MAX_SPOTS + 1];
                let mut cum_f = [0i32; MAX_SPOTS + 1];
                let mut prev_c = prob.agent_cell[aid];
                for i in 0..k {
                    let sc = prob.spot_cell[ord[i] as usize];
                    let ls = if i == 0 {
                        first_leg_steps(prob, mode_idx, prev_c, sc).max(0)
                    } else {
                        prob.p_steps(mode_idx, prev_c, sc).max(0)
                    };
                    cum_s[i + 1] = cum_s[i].saturating_add(ls);
                    cum_f[i + 1] = cum_f[i].saturating_add(prob.p_fuel(mode_idx, prev_c, sc).max(0));
                    prev_c = sc;
                }
                let mut best_anchor: Option<i16> = None;
                let mut best_cost = i64::MAX;
                for pass in 0..2 {
                    for i in 0..k {
                        let cf = cum_f[i];
                        let rem_need = cum_f[k] - cf;
                        let cell_i = if i == 0 {
                            prob.agent_cell[aid]
                        } else {
                            prob.spot_cell[ord[i - 1] as usize]
                        };
                        let mut pre_s_i = cum_s[i];
                        let mut suf_extra_s = 0i32;
                        let ok = if pass == 0 {
                            if cf <= start_f && rem_need <= prob.fuel_limit {
                                true
                            } else if mode_idx != 1 && cf <= start_f + 16 && rem_need <= prob.fuel_limit + 16 {
                                let po = if cf <= start_f {
                                    Some((cum_s[i], cf))
                                } else {
                                    min_steps_mixed_modes(prob, prob.agent_cell[aid], &ord[..i], mode_idx, start_f)
                                };
                                let so = if rem_need <= prob.fuel_limit {
                                    Some((cum_s[k] - cum_s[i], rem_need))
                                } else {
                                    min_steps_mixed_modes(prob, cell_i, &ord[i..k], mode_idx, prob.fuel_limit)
                                };
                                if let (Some((ps, _)), Some((ss, _))) = (po, so) {
                                    pre_s_i = ps;
                                    suf_extra_s = (ss - (cum_s[k] - cum_s[i])).max(0);
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } else {
                            cf <= start_f + 4 && rem_need <= prob.fuel_limit + 6
                        };
                        if ok {
                            let mut td = INF_DIST;
                            for ti in 0..prob.num_tankers {
                                let d = prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], cell_i);
                                if d < td {
                                    td = d;
                                }
                            }
                            if td < INF_DIST {
                                let t_meet = 1.max(td.max(pre_s_i));
                                let wait_s = ((t_meet - cum_s[i]).max(0) + suf_extra_s) as i64;
                                let road_pen = if prob.fragile_roads
                                    && cell_i >= 0
                                    && prob.grid.is_road[cell_i as usize] != 0
                                {
                                    (wait_s + 1) * 14
                                } else {
                                    0
                                };
                                let cost = wait_s * 120 + (td as i64) * 3 + road_pen - (i as i64) * 2;
                                if cost < best_cost {
                                    best_cost = cost;
                                    best_anchor = Some(i as i16);
                                }
                            }
                        }
                        // Mid-leg `PatrolIntercept` along leg `i` (`anchor = i + 1`, `missing_leg == true`!)
                        let next_cf = cum_f[i + 1];
                        let mid_ok = if pass == 0 {
                            cf < start_f
                                && (rem_need > prob.fuel_limit || next_cf > start_f)
                                && (cum_f[k] - next_cf) <= prob.fuel_limit
                        } else {
                            cf <= start_f + 2 && (cum_f[k] - next_cf) <= prob.fuel_limit + 6
                        };
                        if mid_ok {
                            let c_prev = if i == 0 {
                                prob.agent_cell[aid]
                            } else {
                                prob.spot_cell[ord[i - 1] as usize]
                            };
                            let c_dst = prob.spot_cell[ord[i] as usize];
                            let leg_f = (next_cf - cf).max(1);
                            let leg_s = (cum_s[i + 1] - cum_s[i]).max(1);
                            let f_min = ((cum_f[k] - prob.fuel_limit) - cf).clamp(1, leg_f);
                            let f_max = (start_f - cf).clamp(f_min, leg_f);
                            let mut best_mid: Option<(i64, i32)> = None;
                            for ti in 0..prob.num_tankers {
                                let tc = prob.agent_cell[prob.tanker_ids[ti]];
                                let d1 = prob.t_steps(tc, c_prev);
                                let d2 = prob.t_steps(tc, c_dst);
                                if d1 < INF_DIST && d2 < INF_DIST {
                                    let f_into = if d2 < d1 { f_max } else { f_min };
                                    let t_mid = (cum_s[i] + (leg_s * f_into) / leg_f).max(1);
                                    let dm = ((leg_f - f_into) * d1 + f_into * d2) / leg_f;
                                    let ws = (dm - t_mid).max(0) as i64;
                                    if best_mid.is_none_or(|(ows, odm)| (ws, dm) < (ows, odm)) {
                                        best_mid = Some((ws, dm));
                                    }
                                }
                            }
                            if let Some((wait_s, td)) = best_mid {
                                let cost = wait_s * 120 + (td as i64) * 3 + 6 - (i as i64) * 2;
                                if cost < best_cost {
                                    best_cost = cost;
                                    best_anchor = Some((i + 1) as i16);
                                }
                            }
                        }
                    }
                    if best_anchor.is_some() {
                        break;
                    }
                }
                if let Some(ba) = best_anchor {
                    st.mid_refuel[aid][0] = ba;
                    rf_slot = 1;
                }
            }
            if need_rf > 0 && rf_slot == 0 {
                let mut rem_f = start_f;
                let mut prev_c = prob.agent_cell[aid];
                for i in 0..k {
                    let sc = prob.spot_cell[ord[i] as usize];
                    let leg_f = prob.p_fuel(mode_idx, prev_c, sc).max(0);
                    if rem_f < leg_f + 2 && rf_slot < 2 {
                        st.mid_refuel[aid][rf_slot] = i as i16;
                        rf_slot += 1;
                        rem_f = prob.fuel_limit;
                    }
                    rem_f -= leg_f;
                    prev_c = sc;
                }
            }
            let topup_line = if prob.next_day_steps <= 70 {
                prob.danger_fuel_line.max(40)
            } else {
                prob.danger_fuel_line
            };
            if eod_topup
                && rf_slot == 0
                && total_rf_used <= prob.num_tankers
                && !prob.is_last_day
                && tot_f <= start_f
                && (start_f - tot_f) < topup_line
            {
                let mut cum_s = [0i32; MAX_SPOTS + 1];
                let mut cum_f = [0i32; MAX_SPOTS + 1];
                let mut prev_c = prob.agent_cell[aid];
                for i in 0..k {
                    let sc = prob.spot_cell[ord[i] as usize];
                    let ls = if i == 0 {
                        first_leg_steps(prob, mode_idx, prev_c, sc).max(0)
                    } else {
                        prob.p_steps(mode_idx, prev_c, sc).max(0)
                    };
                    cum_s[i + 1] = cum_s[i].saturating_add(ls);
                    cum_f[i + 1] = cum_f[i].saturating_add(prob.p_fuel(mode_idx, prev_c, sc).max(0));
                    prev_c = sc;
                }
                let mut best_ti: Option<usize> = None;
                let mut best_tcost = i64::MAX;
                for i in 1..=k {
                    let eod_f = prob.fuel_limit - (cum_f[k] - cum_f[i]);
                    if eod_f < topup_line + 12 {
                        continue;
                    }
                    let cell_i = prob.spot_cell[ord[i - 1] as usize];
                    let mut td = INF_DIST;
                    for ti in 0..prob.num_tankers {
                        let d = prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], cell_i);
                        if d < td {
                            td = d;
                        }
                    }
                    let wait_s = (td - cum_s[i]).max(0);
                    if td < INF_DIST && wait_s <= 6 && cum_s[k] + wait_s <= prob.day_steps {
                        let cost = (wait_s as i64) * 100 + (td as i64) * 3 - (eod_f as i64);
                        if cost < best_tcost {
                            best_tcost = cost;
                            best_ti = Some(i);
                        }
                    }
                }
                if let Some(bi) = best_ti {
                    st.mid_refuel[aid][0] = bi as i16;
                    total_rf_used += 1;
                }
            }
            normalize_refuels(&mut st, aid);
        }
    }
    // Exact O(ka * kb) joint 2-patrol rendezvous optimizer for single-Tanker fleets!
    if prob.num_tankers == 1 {
        let mut rf1_ps: Vec<usize> = Vec::with_capacity(4);
        for p in 0..np {
            let aid = prob.patrol_ids[p];
            let has_single_rf = snap.p_need_rf.get(p).copied().unwrap_or(0) == 1
                || (eod_topup && st.mid_refuel[aid][0] >= 0 && st.mid_refuel[aid][1] < 0);
            if has_single_rf && st.len[aid] >= 1 {
                rf1_ps.push(p);
            }
        }
        if rf1_ps.len() == 2 {
            let pa = rf1_ps[0];
            let pb = rf1_ps[1];
            let aid_a = prob.patrol_ids[pa];
            let aid_b = prob.patrol_ids[pb];
            let ma = snap.p_modes.get(pa).copied().unwrap_or(0) as usize;
            let mb = snap.p_modes.get(pb).copied().unwrap_or(0) as usize;
            let ka = st.len[aid_a] as usize;
            let kb = st.len[aid_b] as usize;
            let sfa = prob.agent_fuel[aid_a];
            let sfb = prob.agent_fuel[aid_b];
            let tc0 = prob.agent_cell[prob.tanker_ids[0]];
            let ds = prob.day_steps;

            let mut csa = [0i32; MAX_SPOTS + 1];
            let mut cfa = [0i32; MAX_SPOTS + 1];
            let mut prev = prob.agent_cell[aid_a];
            for i in 0..ka {
                let sc = prob.spot_cell[st.route[aid_a][i] as usize];
                let lsa = if i == 0 {
                    first_leg_steps(prob, ma, prev, sc).max(0)
                } else {
                    prob.p_steps(ma, prev, sc).max(0)
                };
                csa[i + 1] = csa[i].saturating_add(lsa);
                cfa[i + 1] = cfa[i].saturating_add(prob.p_fuel(ma, prev, sc).max(0));
                prev = sc;
            }
            let mut csb = [0i32; MAX_SPOTS + 1];
            let mut cfb = [0i32; MAX_SPOTS + 1];
            prev = prob.agent_cell[aid_b];
            for j in 0..kb {
                let sc = prob.spot_cell[st.route[aid_b][j] as usize];
                let lsb = if j == 0 {
                    first_leg_steps(prob, mb, prev, sc).max(0)
                } else {
                    prob.p_steps(mb, prev, sc).max(0)
                };
                csb[j + 1] = csb[j].saturating_add(lsb);
                cfb[j + 1] = cfb[j].saturating_add(prob.p_fuel(mb, prev, sc).max(0));
                prev = sc;
            }

            let build_anchors = |aid_x: usize, mx: usize, kx: usize, sfx: i32, cs: &[i32], cf: &[i32], pass: usize| {
                let mut ord_u16 = [0u16; MAX_SPOTS];
                for z in 0..kx {
                    ord_u16[z] = st.route[aid_x][z] as u16;
                }
                let mut list: Vec<(i16, i32, i32, i32)> = Vec::with_capacity(kx * 2);
                for i in 0..kx {
                    let cfi = cf[i];
                    let rem_f = cf[kx] - cfi;
                    let c_prev = if i == 0 {
                        prob.agent_cell[aid_x]
                    } else {
                        prob.spot_cell[st.route[aid_x][i - 1] as usize]
                    };
                    let mut pre_s = cs[i];
                    let mut suf_s = cs[kx] - cs[i];
                    let ok_v = if pass == 0 {
                        if cfi <= sfx && rem_f <= prob.fuel_limit {
                            true
                        } else if mx != 1 && cfi <= sfx + 16 && rem_f <= prob.fuel_limit + 16 {
                            let po = if cfi <= sfx {
                                Some((cs[i], cfi))
                            } else {
                                min_steps_mixed_modes(prob, prob.agent_cell[aid_x], &ord_u16[..i], mx, sfx)
                            };
                            let so = if rem_f <= prob.fuel_limit {
                                Some((cs[kx] - cs[i], rem_f))
                            } else {
                                min_steps_mixed_modes(prob, c_prev, &ord_u16[i..kx], mx, prob.fuel_limit)
                            };
                            if let (Some((ps, _)), Some((ss, _))) = (po, so) {
                                pre_s = ps;
                                suf_s = ss;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        cfi <= sfx + 4 && rem_f <= prob.fuel_limit + 6
                    };
                    if ok_v {
                        list.push((i as i16, c_prev, pre_s, suf_s));
                    }
                    let ncf = cf[i + 1];
                    let ok_m = if pass == 0 {
                        cfi < sfx
                            && (rem_f > prob.fuel_limit || ncf > sfx)
                            && (cf[kx] - ncf) <= prob.fuel_limit
                    } else {
                        cfi <= sfx + 2 && (cf[kx] - ncf) <= prob.fuel_limit + 6
                    };
                    if ok_m {
                        let c_dst = prob.spot_cell[st.route[aid_x][i] as usize];
                        let lf = (ncf - cfi).max(1);
                        let ls = (cs[i + 1] - cs[i]).max(1);
                        let f_min = ((cf[kx] - prob.fuel_limit) - cfi).clamp(1, lf);
                        let f_max = (sfx - cfi).clamp(f_min, lf);
                        let d_prev = prob.t_steps(tc0, c_prev);
                        let d_dst = prob.t_steps(tc0, c_dst);
                        let f_in = if d_dst < d_prev { f_max } else { f_min };
                        let t_m = (cs[i] + (ls * f_in) / lf).max(1);
                        let mc = if f_in * 2 >= lf { c_dst } else { c_prev };
                        list.push(((i + 1) as i16, mc, t_m, (cs[kx] - t_m).max(0)));
                    }
                }
                list
            };

            let mut best_pair: Option<(i16, i16)> = None;
            let mut best_key = (i32::MAX, i32::MAX, i32::MAX);
            for pass in 0..2 {
                let cands_a = build_anchors(aid_a, ma, ka, sfa, &csa, &cfa, pass);
                let cands_b = build_anchors(aid_b, mb, kb, sfb, &csb, &cfb, pass);
                for &(anch_a, ca, ta, rem_a) in &cands_a {
                    let da = prob.t_steps(tc0, ca);
                    if da >= INF_DIST {
                        continue;
                    }
                    for &(anch_b, cb, tb, rem_b) in &cands_b {
                        let db = prob.t_steps(tc0, cb);
                        if db >= INF_DIST {
                            continue;
                        }
                        let d_ab = prob.t_steps(ca, cb);
                        let d_ba = prob.t_steps(cb, ca);

                        let mut ov_ab = i32::MAX / 2;
                        let mut ms_ab = i32::MAX / 2;
                        let mut wt_ab = i32::MAX / 2;
                        if d_ab < INF_DIST {
                            let done_a = 1.max(ta.max(da));
                            let fin_a = done_a + rem_a;
                            let fin_b = 1.max(tb.max(done_a + d_ab)) + rem_b;
                            ov_ab = (fin_a - ds).max(0) + (fin_b - ds).max(0);
                            ms_ab = fin_a.max(fin_b);
                            wt_ab = (done_a - ta).max(0) + (done_a + d_ab - tb).max(0);
                        }
                        let mut ov_ba = i32::MAX / 2;
                        let mut ms_ba = i32::MAX / 2;
                        let mut wt_ba = i32::MAX / 2;
                        if d_ba < INF_DIST {
                            let done_b = 1.max(tb.max(db));
                            let fin_b = done_b + rem_b;
                            let fin_a = 1.max(ta.max(done_b + d_ba)) + rem_a;
                            ov_ba = (fin_b - ds).max(0) + (fin_a - ds).max(0);
                            ms_ba = fin_a.max(fin_b);
                            wt_ba = (done_b - tb).max(0) + (done_b + d_ba - ta).max(0);
                        }
                        let key = if (ov_ab, ms_ab, wt_ab) <= (ov_ba, ms_ba, wt_ba) {
                            (ov_ab, ms_ab, wt_ab)
                        } else {
                            (ov_ba, ms_ba, wt_ba)
                        };
                        if key < best_key {
                            best_key = key;
                            best_pair = Some((anch_a, anch_b));
                        }
                    }
                }
                if best_pair.is_some() {
                    break;
                }
            }
            if let Some((bia, bib)) = best_pair {
                st.mid_refuel[aid_a] = [bia, -1];
                st.mid_refuel[aid_b] = [bib, -1];
                normalize_refuels(&mut st, aid_a);
                normalize_refuels(&mut st, aid_b);
            }
        }
    }
    st
}

#[inline]
fn plan_signature(plan: &FlatPlan, num_agents: usize) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let na = num_agents.min(MAX_AGENTS);
    for a in 0..na {
        let lo = plan.offsets[a].max(0) as usize;
        let hi = (plan.offsets[a + 1].max(0) as usize).min(plan.total_len).min(plan.kinds.len());
        h ^= (hi.saturating_sub(lo)) as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        for i in lo..hi {
            h ^= ((plan.kinds[i] as u64) << 8) ^ (plan.vals[i] as u16 as u64);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

#[allow(clippy::too_many_arguments)]
fn try_spatial_boundary_move(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    ov_ps: &[usize],
    ov_cnt: usize,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    only_full_bonus: bool,
    temp: f64,
    cur_sc: &mut i64,
    rng: &mut SplitMix64,
    scratch: &mut HkScratch,
) -> Option<(i32, i32, i32)> {
    let np = prob.num_patrols;
    let p1 = if ov_cnt > 0 && rng.rand_int(100) < 80 {
        ov_ps[rng.rand_int(ov_cnt)]
    } else {
        rng.rand_int(np)
    };
    if st.p_chains[p1].is_empty() {
        return None;
    }
    let pos1 = rng.rand_int(st.p_chains[p1].len());
    let c1 = st.p_chains[p1][pos1];
    let s1_old = st.p_spots[p1][pos1];
    let cell1 = prob.spot_cell[s1_old as usize];
    let mut best_p2 = usize::MAX;
    let mut best_pos2 = 0usize;
    let mut best_d = INF_DIST;
    for cand_p in 0..np {
        if cand_p == p1 {
            continue;
        }
        if st.p_spots[cand_p].is_empty() {
            let d = prob.p_steps(mode_idx, prob.agent_cell[prob.patrol_ids[cand_p]], cell1);
            if d < best_d {
                best_d = d;
                best_p2 = cand_p;
                best_pos2 = 0;
            }
        } else {
            for (j, &sp2) in st.p_spots[cand_p].iter().enumerate() {
                let sc2 = prob.spot_cell[sp2 as usize];
                let d = prob
                    .p_steps(mode_idx, cell1, sc2)
                    .min(prob.p_steps(mode_idx, sc2, cell1));
                if d < best_d {
                    best_d = d;
                    best_p2 = cand_p;
                    best_pos2 = j;
                }
            }
        }
    }
    if best_p2 >= np {
        return None;
    }
    if st.p_chains[best_p2].is_empty() || rng.rand_int(100) < 55 {
        let new_sp = best_spot_for_patrol(
            prob,
            view,
            c1,
            prob.patrol_ids[best_p2],
            &st.p_spots[best_p2],
            mode_idx,
        );
        let old_ev1 = st.p_eval[p1];
        let old_ev2 = st.p_eval[best_p2];
        st.remove_chain_at(view, p1, pos1);
        st.add_chain(view, best_p2, c1, new_sp);
        st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
        st.p_eval[best_p2] = eval_patrol_hk(prob, best_p2, &st.p_spots[best_p2], mode_idx, refuel_overhead, scratch);
        let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view, ds, rf_cap, only_full_bonus);
        let delta = new_sc - *cur_sc;
        if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
            *cur_sc = new_sc;
            Some((s_ov, f_ov, rf_ov))
        } else {
            let last2 = st.p_chains[best_p2].len() - 1;
            st.remove_chain_at(view, best_p2, last2);
            st.add_chain(view, p1, c1, s1_old);
            st.p_eval[p1] = old_ev1;
            st.p_eval[best_p2] = old_ev2;
            None
        }
    } else {
        let c2 = st.p_chains[best_p2][best_pos2];
        let s2_old = st.p_spots[best_p2][best_pos2];
        let s1_new = best_spot_for_patrol(
            prob,
            view,
            c1,
            prob.patrol_ids[best_p2],
            &st.p_spots[best_p2],
            mode_idx,
        );
        let s2_new = best_spot_for_patrol(
            prob,
            view,
            c2,
            prob.patrol_ids[p1],
            &st.p_spots[p1],
            mode_idx,
        );
        let old_ev1 = st.p_eval[p1];
        let old_ev2 = st.p_eval[best_p2];
        st.p_chains[p1][pos1] = c2;
        st.p_spots[p1][pos1] = s2_new;
        st.assign_p[c2] = p1 as i8;
        st.assign_s[c2] = s2_new;
        st.p_chains[best_p2][best_pos2] = c1;
        st.p_spots[best_p2][best_pos2] = s1_new;
        st.assign_p[c1] = best_p2 as i8;
        st.assign_s[c1] = s1_new;
        st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
        st.p_eval[best_p2] = eval_patrol_hk(prob, best_p2, &st.p_spots[best_p2], mode_idx, refuel_overhead, scratch);
        let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view, ds, rf_cap, only_full_bonus);
        let delta = new_sc - *cur_sc;
        if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
            *cur_sc = new_sc;
            Some((s_ov, f_ov, rf_ov))
        } else {
            st.p_chains[p1][pos1] = c1;
            st.p_spots[p1][pos1] = s1_old;
            st.assign_p[c1] = p1 as i8;
            st.assign_s[c1] = s1_old;
            st.p_chains[best_p2][best_pos2] = c2;
            st.p_spots[best_p2][best_pos2] = s2_old;
            st.assign_p[c2] = best_p2 as i8;
            st.assign_s[c2] = s2_old;
            st.p_eval[p1] = old_ev1;
            st.p_eval[best_p2] = old_ev2;
            None
        }
    }
}

/// 2-Patrol Adjacent Sector Ruin-and-Regret-Reinsert:
/// Pools all chains assigned to `(p1, p2)` and re-partitions them from highest anchor-regret
/// down to boundary chains using exact Held-Karp `eval_patrol_hk` marginal cost, untangling
/// crossed sectors in a single move!
#[allow(clippy::too_many_arguments)]
fn try_two_patrol_repartition(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    ov_ps: &[usize],
    ov_cnt: usize,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    only_full_bonus: bool,
    temp: f64,
    cur_sc: &mut i64,
    rng: &mut SplitMix64,
    scratch: &mut HkScratch,
) -> Option<(i32, i32, i32)> {
    let np = prob.num_patrols;
    if np < 2 {
        return None;
    }
    let p1 = if ov_cnt > 0 && rng.rand_int(100) < 82 {
        ov_ps[rng.rand_int(ov_cnt)]
    } else {
        rng.rand_int(np)
    };
    if st.p_chains[p1].is_empty() {
        return None;
    }
    let c1_start = prob.agent_cell[prob.patrol_ids[p1]];
    let p2 = if rng.rand_int(100) < 68 {
        let mut bp = usize::MAX;
        let mut bd = i32::MAX;
        for cand_p in 0..np {
            if cand_p == p1 {
                continue;
            }
            let d = hex_cell_dist(
                prob.grid.w,
                c1_start,
                prob.agent_cell[prob.patrol_ids[cand_p]],
            );
            if d < bd {
                bd = d;
                bp = cand_p;
            }
        }
        if bp < np {
            bp
        } else {
            let mut rp = rng.rand_int(np - 1);
            if rp >= p1 {
                rp += 1;
            }
            rp
        }
    } else {
        let mut rp = rng.rand_int(np - 1);
        if rp >= p1 {
            rp += 1;
        }
        rp
    };
    let n1 = st.p_chains[p1].len();
    let n2 = st.p_chains[p2].len();
    if n1 + n2 < 3 || n1 + n2 > 22 {
        return None;
    }

    let mut saved1 = [(0usize, 0u16); 24];
    let mut saved2 = [(0usize, 0u16); 24];
    let mut pooled = [(0i32, 0usize); 24];
    let mut pcnt = 0usize;
    let aid1 = prob.patrol_ids[p1];
    let aid2 = prob.patrol_ids[p2];
    let old_ev1 = st.p_eval[p1];
    let old_ev2 = st.p_eval[p2];

    for i in 0..n1 {
        saved1[i] = (st.p_chains[p1][i], st.p_spots[p1][i]);
    }
    for i in 0..n2 {
        saved2[i] = (st.p_chains[p2][i], st.p_spots[p2][i]);
    }
    while !st.p_chains[p1].is_empty() {
        let (cidx, _) = st.remove_chain_at(view, p1, st.p_chains[p1].len() - 1);
        let sp0 = view.chain_spots[cidx][0] as usize;
        let d1 = prob.p_steps(mode_idx, prob.agent_cell[aid1], prob.spot_cell[sp0]).min(200);
        let d2 = prob.p_steps(mode_idx, prob.agent_cell[aid2], prob.spot_cell[sp0]).min(200);
        let reg = (d1 - d2).abs() * 4 + (rng.rand_int(7) as i32);
        pooled[pcnt] = (-reg, cidx);
        pcnt += 1;
    }
    while !st.p_chains[p2].is_empty() {
        let (cidx, _) = st.remove_chain_at(view, p2, st.p_chains[p2].len() - 1);
        let sp0 = view.chain_spots[cidx][0] as usize;
        let d1 = prob.p_steps(mode_idx, prob.agent_cell[aid1], prob.spot_cell[sp0]).min(200);
        let d2 = prob.p_steps(mode_idx, prob.agent_cell[aid2], prob.spot_cell[sp0]).min(200);
        let reg = (d1 - d2).abs() * 4 + (rng.rand_int(7) as i32);
        pooled[pcnt] = (-reg, cidx);
        pcnt += 1;
    }
    pooled[..pcnt].sort_unstable();

    st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
    st.p_eval[p2] = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, scratch);

    for &(_, cidx) in &pooled[..pcnt] {
        let sp1 = best_spot_for_patrol(prob, view, cidx, aid1, &st.p_spots[p1], mode_idx);
        st.p_spots[p1].push(sp1);
        let ev1 = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
        st.p_spots[p1].pop();

        let sp2 = best_spot_for_patrol(prob, view, cidx, aid2, &st.p_spots[p2], mode_idx);
        st.p_spots[p2].push(sp2);
        let ev2 = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, scratch);
        st.p_spots[p2].pop();

        let ov1 = (ev1.eff_steps - ds).max(0) as i64 + (st.p_eval[p2].eff_steps - ds).max(0) as i64;
        let ov2 = (st.p_eval[p1].eff_steps - ds).max(0) as i64 + (ev2.eff_steps - ds).max(0) as i64;
        let c1_val = ov1 * 12_000
            + (ev1.f_over as i64) * 14_000
            + (ev1.eff_steps.max(st.p_eval[p2].eff_steps) as i64) * 28
            + ((ev1.eff_steps + st.p_eval[p2].eff_steps) as i64) * 12;
        let c2_val = ov2 * 12_000
            + (ev2.f_over as i64) * 14_000
            + (st.p_eval[p1].eff_steps.max(ev2.eff_steps) as i64) * 28
            + ((st.p_eval[p1].eff_steps + ev2.eff_steps) as i64) * 12;
        if c1_val <= c2_val {
            st.add_chain(view, p1, cidx, sp1);
            st.p_eval[p1] = ev1;
        } else {
            st.add_chain(view, p2, cidx, sp2);
            st.p_eval[p2] = ev2;
        }
    }

    let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view, ds, rf_cap, only_full_bonus);
    let delta = new_sc - *cur_sc;
    if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
        *cur_sc = new_sc;
        Some((s_ov, f_ov, rf_ov))
    } else {
        while !st.p_chains[p1].is_empty() {
            st.remove_chain_at(view, p1, st.p_chains[p1].len() - 1);
        }
        while !st.p_chains[p2].is_empty() {
            st.remove_chain_at(view, p2, st.p_chains[p2].len() - 1);
        }
        for &(cidx, sp) in &saved1[..n1] {
            st.add_chain(view, p1, cidx, sp);
        }
        for &(cidx, sp) in &saved2[..n2] {
            st.add_chain(view, p2, cidx, sp);
        }
        st.p_eval[p1] = old_ev1;
        st.p_eval[p2] = old_ev2;
        None
    }
}

/// Guided 3-Patrol Cascading Boundary Ejection (`p1 --c1--> p2 --c2--> p3`):
/// Moves a spot `c1` off an overloaded patrol `p1` onto its nearest neighbor `p2`, and deterministically
/// evaluates top spatial boundary handoffs `c2` from `p2` to `p3 != p1, p2` using exact cached Held-Karp!
#[allow(clippy::too_many_arguments)]
fn try_guided_ejection_chain(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    ov_ps: &[usize],
    ov_cnt: usize,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    only_full_bonus: bool,
    temp: f64,
    cur_sc: &mut i64,
    rng: &mut SplitMix64,
    scratch: &mut HkScratch,
) -> bool {
    let np = prob.num_patrols;
    if np < 3 || ov_cnt == 0 {
        return false;
    }
    let p1 = ov_ps[rng.rand_int(ov_cnt)];
    if st.p_chains[p1].is_empty() {
        return false;
    }
    let pos1 = rng.rand_int(st.p_chains[p1].len());
    let c1 = st.p_chains[p1][pos1];
    let sp1_old = st.p_spots[p1][pos1];
    let sc1_cell = prob.spot_cell[sp1_old as usize];

    // Pick neighbor patrol `p2 != p1` closest to `sc1_cell` (with slight randomized tie-break)
    let mut p2 = usize::MAX;
    let mut best_d2 = INF_DIST;
    for cand_p in 0..np {
        if cand_p == p1 {
            continue;
        }
        let aid_c = prob.patrol_ids[cand_p];
        let mut d = prob.p_steps(mode_idx, prob.agent_cell[aid_c], sc1_cell);
        for &ex_sp in &st.p_spots[cand_p] {
            let de = prob.p_steps(mode_idx, prob.spot_cell[ex_sp as usize], sc1_cell);
            if de < d {
                d = de;
            }
        }
        let noisy_d = d.saturating_add(rng.rand_int(5) as i32);
        if noisy_d < best_d2 {
            best_d2 = noisy_d;
            p2 = cand_p;
        }
    }
    if p2 >= np || st.p_chains[p2].is_empty() {
        return false;
    }
    let orig_len2 = st.p_chains[p2].len();
    let old_ev1 = st.p_eval[p1];
    let old_ev2 = st.p_eval[p2];

    let s1_on_p2 = best_spot_for_patrol(prob, view, c1, prob.patrol_ids[p2], &st.p_spots[p2], mode_idx);
    st.remove_chain_at(view, p1, pos1);
    st.add_chain(view, p2, c1, s1_on_p2);
    st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, scratch);
    let mid_ev2 = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, scratch);
    st.p_eval[p2] = mid_ev2;

    if mid_ev2.eff_steps <= ds {
        let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
        let delta = new_sc - *cur_sc;
        if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
            *cur_sc = new_sc;
            return true;
        }
    }

    // Rank original `(pos2, p3)` boundary candidates by spatial proximity to `p3` (`<= 6` top pairs)
    let mut cands: [(i32, usize, usize); 32] = [(INF_DIST, 0, 0); 32];
    let mut c_len = 0usize;
    for pos2 in 0..orig_len2 {
        let sp2 = st.p_spots[p2][pos2];
        let sc2_cell = prob.spot_cell[sp2 as usize];
        for p3 in 0..np {
            if p3 == p1 || p3 == p2 {
                continue;
            }
            let aid3 = prob.patrol_ids[p3];
            let mut d3 = prob.p_steps(mode_idx, prob.agent_cell[aid3], sc2_cell);
            for &ex_sp in &st.p_spots[p3] {
                let de = prob.p_steps(mode_idx, prob.spot_cell[ex_sp as usize], sc2_cell);
                if de < d3 {
                    d3 = de;
                }
            }
            if c_len < cands.len() {
                cands[c_len] = (d3, pos2, p3);
                c_len += 1;
            }
        }
    }
    if c_len == 0 {
        let last2 = st.p_chains[p2].len() - 1;
        st.remove_chain_at(view, p2, last2);
        st.add_chain(view, p1, c1, sp1_old);
        st.p_eval[p1] = old_ev1;
        st.p_eval[p2] = old_ev2;
        return false;
    }
    cands[..c_len].sort_unstable_by_key(|x| x.0);
    let eval_lim = c_len.min(3);

    let mut best_choice: Option<(i64, usize, usize, u16, PatrolEval, PatrolEval)> = None;
    for &(_, pos2, p3) in &cands[..eval_lim] {
        let c2 = st.p_chains[p2][pos2];
        let sp2_old = st.p_spots[p2][pos2];
        let old_ev3 = st.p_eval[p3];
        let s2_on_p3 = best_spot_for_patrol(prob, view, c2, prob.patrol_ids[p3], &st.p_spots[p3], mode_idx);

        // Temporarily swap-remove pos2 from p2 (note: newly added c1 at orig_len2 moves into pos2!)
        st.remove_chain_at(view, p2, pos2);
        st.add_chain(view, p3, c2, s2_on_p3);
        let ev2_try = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, scratch);
        let ev3_try = eval_patrol_hk(prob, p3, &st.p_spots[p3], mode_idx, refuel_overhead, scratch);
        st.p_eval[p2] = ev2_try;
        st.p_eval[p3] = ev3_try;
        let sc_try = st.score(view, ds, rf_cap, only_full_bonus).0;

        if best_choice.as_ref().is_none_or(|b| sc_try > b.0) {
            best_choice = Some((sc_try, pos2, p3, s2_on_p3, ev2_try, ev3_try));
        }

        // Restore p3 and p2 (`pos2` currently holds `c1` unless `pos2 == st.p_chains[p2].len()`)
        let last3 = st.p_chains[p3].len() - 1;
        st.remove_chain_at(view, p3, last3);
        st.add_chain(view, p2, c2, sp2_old);
        let end2 = st.p_chains[p2].len() - 1;
        if pos2 < end2 {
            st.p_chains[p2].swap(pos2, end2);
            st.p_spots[p2].swap(pos2, end2);
        }
        st.p_eval[p2] = mid_ev2;
        st.p_eval[p3] = old_ev3;
    }

    if let Some((best_sc_try, pos2, p3, s2_on_p3, ev2_best, ev3_best)) = best_choice {
        let delta = best_sc_try - *cur_sc;
        if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
            let (c2, _) = st.remove_chain_at(view, p2, pos2);
            st.add_chain(view, p3, c2, s2_on_p3);
            st.p_eval[p2] = ev2_best;
            st.p_eval[p3] = ev3_best;
            *cur_sc = best_sc_try;
            return true;
        }
    }

    let last2 = st.p_chains[p2].len() - 1;
    st.remove_chain_at(view, p2, last2);
    st.add_chain(view, p1, c1, sp1_old);
    st.p_eval[p1] = old_ev1;
    st.p_eval[p2] = old_ev2;
    false
}

#[inline]
fn adapt_spot_vnd(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    sp: u16,
    target_p: usize,
    mode_idx: usize,
    cur_spots: &[u16],
) -> u16 {
    if !prob.has_multi_spot_chains {
        return sp;
    }
    let cidx = view.spot_to_cidx.get(sp as usize).copied().unwrap_or(-1);
    if cidx >= 0 {
        best_spot_for_patrol(prob, view, cidx as usize, prob.patrol_ids[target_p], cur_spots, mode_idx)
    } else {
        sp
    }
}

/// Exact Deterministic Multi-Neighborhood VND Polisher (`polish_spots_vnd`):
/// Runs steepest-descent over:
///   1. All-pairs 1-Relocate & 2-Swap from overloaded patrols
///   2. Exact `2^8` Boundary Set-Partitioning between overloaded `p1` and each `p2`
///   3. All-triples 2-Hop Cascading Path (`p1 -> p2 -> p3`) & Boundary 3-Cycle (`p1 -> p2 -> p3 -> p1`)
/// Operates directly on `st.p_spots` + `st.p_eval` using `HkScratch` bitmask memoization (`< 1.5ms`)!
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn polish_spots_vnd(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    max_passes: usize,
    deadline: Instant,
    scratch: &mut HkScratch,
) -> bool {
    polish_spots_vnd_ext(
        prob,
        view,
        st,
        mode_idx,
        refuel_overhead,
        ds,
        rf_cap,
        max_passes,
        single_ov_split_enabled(prob),
        deadline,
        scratch,
    )
}

#[allow(clippy::too_many_arguments)]
fn polish_spots_vnd_ext(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    max_passes: usize,
    allow_single_ov_split: bool,
    deadline: Instant,
    scratch: &mut HkScratch,
) -> bool {
    let np = prob.num_patrols;
    if np < 2 {
        return false;
    }
    let vnd_key = |s: &PartitionState| -> (i32, i32, i32, i32, i32) {
        let (_, s_ov, f_ov, rf_ov, ms, ss, _) = s.score(view, ds, rf_cap, false);
        (s_ov + f_ov * 2 + rf_ov * 14, s_ov, f_ov + rf_ov, ms, ss)
    };
    let mut improved_any = false;
    for _pass in 0..max_passes {
        if Instant::now() >= deadline {
            break;
        }
        let cur_key = vnd_key(st);
        if cur_key.0 == 0 {
            break;
        }
        let mut is_ov = [false; MAX_AGENTS];
        for p in 0..np.min(MAX_AGENTS) {
            if st.p_eval[p].eff_steps > ds
                || st.p_eval[p].f_over > 0
                || (cur_key.2 > 0 && st.p_eval[p].need_rf > 0)
            {
                is_ov[p] = true;
            }
        }

        // Pass 1: Exact All-Pairs 1-Relocate & 2-Swap
        let mut best_12: Option<(
            (i32, i32, i32, i32, i32),
            usize,
            usize,
            Vec<u16>,
            Vec<u16>,
            PatrolEval,
            PatrolEval,
        )> = None;
        for p1 in 0..np.min(MAX_AGENTS) {
            if !is_ov[p1] || st.p_spots[p1].is_empty() {
                continue;
            }
            let orig1 = st.p_spots[p1].clone();
            let oev1 = st.p_eval[p1];
            for p2 in 0..np {
                if p2 == p1 {
                    continue;
                }
                if Instant::now() >= deadline {
                    break;
                }
                let orig2 = st.p_spots[p2].clone();
                let oev2 = st.p_eval[p2];

                // 1a. All 1-Relocates p1[i] -> p2 (staying within fast bitmask HK cache VND_HK_MAX_K)
                if orig2.len() < VND_HK_MAX_K {
                    for i in 0..orig1.len() {
                        let mut n1 = orig1.clone();
                        let sp_i = n1.swap_remove(i);
                        let sp_i2 = adapt_spot_vnd(prob, view, sp_i, p2, mode_idx, &orig2);
                        let mut n2 = orig2.clone();
                        n2.push(sp_i2);
                        let ev1 = eval_patrol_hk(prob, p1, &n1, mode_idx, refuel_overhead, scratch);
                        let ev2 = eval_patrol_hk(prob, p2, &n2, mode_idx, refuel_overhead, scratch);
                        st.p_eval[p1] = ev1;
                        st.p_eval[p2] = ev2;
                        let k = vnd_key(st);
                        if k < cur_key && best_12.as_ref().is_none_or(|b| k < b.0) {
                            best_12 = Some((k, p1, p2, n1, n2, ev1, ev2));
                        }
                    }
                }

                // 1b. All 2-Swaps p1[i] <-> p2[j]
                if orig1.len() <= 14 && orig2.len() <= VND_HK_MAX_K {
                    for i in 0..orig1.len() {
                        for j in 0..orig2.len() {
                            let mut n1 = orig1.clone();
                            let mut n2 = orig2.clone();
                            let sp_i = n1[i];
                            let sp_j = n2[j];
                            n1[i] = sp_j;
                            n2[j] = sp_i;
                            if prob.has_multi_spot_chains {
                                let a_j = adapt_spot_vnd(prob, view, sp_j, p1, mode_idx, &orig1);
                                let a_i = adapt_spot_vnd(prob, view, sp_i, p2, mode_idx, &orig2);
                                n1[i] = a_j;
                                n2[j] = a_i;
                            }
                            let ev1 = eval_patrol_hk(prob, p1, &n1, mode_idx, refuel_overhead, scratch);
                            let ev2 = eval_patrol_hk(prob, p2, &n2, mode_idx, refuel_overhead, scratch);
                            st.p_eval[p1] = ev1;
                            st.p_eval[p2] = ev2;
                            let k = vnd_key(st);
                            if k < cur_key && best_12.as_ref().is_none_or(|b| k < b.0) {
                                best_12 = Some((k, p1, p2, n1, n2, ev1, ev2));
                            }
                        }
                    }
                }

                st.p_eval[p1] = oev1;
                st.p_eval[p2] = oev2;
            }
        }
        if let Some((_, p1, p2, n1, n2, ev1, ev2)) = best_12 {
            st.p_spots[p1] = n1;
            st.p_spots[p2] = n2;
            st.p_eval[p1] = ev1;
            st.p_eval[p2] = ev2;
            improved_any = true;
            continue;
        }

        if Instant::now() >= deadline {
            break;
        }

        // Pass 2: Exact `2^8` Pairwise Boundary Set-Partitioning
        let mut best_bip: Option<(
            (i32, i32, i32, i32, i32),
            usize,
            usize,
            Vec<u16>,
            Vec<u16>,
            PatrolEval,
            PatrolEval,
        )> = None;
        for p1 in 0..np.min(MAX_AGENTS) {
            if !is_ov[p1] || st.p_spots[p1].is_empty() {
                continue;
            }
            let aid1 = prob.patrol_ids[p1];
            let oev1 = st.p_eval[p1];
            for p2 in 0..np {
                if p2 == p1 || st.p_spots[p2].is_empty() {
                    continue;
                }
                if Instant::now() >= deadline {
                    break;
                }
                let n_tot = st.p_spots[p1].len() + st.p_spots[p2].len();
                if !(4..=20).contains(&n_tot) {
                    continue;
                }
                let aid2 = prob.patrol_ids[p2];
                let oev2 = st.p_eval[p2];
                let mut pooled: [(i32, i32, u16); 24] = [(0, 0, 0); 24];
                let mut cnt = 0usize;
                for &sp in st.p_spots[p1].iter().chain(st.p_spots[p2].iter()) {
                    let sc = prob.spot_cell[sp as usize];
                    let d1 = prob.p_steps(mode_idx, prob.agent_cell[aid1], sc).min(200);
                    let d2 = prob.p_steps(mode_idx, prob.agent_cell[aid2], sc).min(200);
                    let diff = d1 - d2;
                    pooled[cnt] = (-diff.abs(), diff, sp);
                    cnt += 1;
                }
                pooled[..cnt].sort_unstable();
                let b_cnt = cnt.min(7);
                let core_cnt = cnt - b_cnt;
                let max_per = ((cnt + 1) / 2 + 2).min(VND_HK_MAX_K);
                let mut core1: Vec<u16> = Vec::with_capacity(12);
                let mut core2: Vec<u16> = Vec::with_capacity(12);
                for &(_, diff, sp) in &pooled[..core_cnt] {
                    if (diff <= 0 && core1.len() < max_per.saturating_sub(1))
                        || core2.len() >= max_per.saturating_sub(1)
                    {
                        core1.push(adapt_spot_vnd(prob, view, sp, p1, mode_idx, &core1));
                    } else {
                        core2.push(adapt_spot_vnd(prob, view, sp, p2, mode_idx, &core2));
                    }
                }
                let boundary = &pooled[core_cnt..cnt];
                let mut try1 = Vec::with_capacity(12);
                let mut try2 = Vec::with_capacity(12);
                for mask in 0..(1usize << b_cnt) {
                    if (mask & 15) == 0 && Instant::now() >= deadline {
                        break;
                    }
                    let add1 = mask.count_ones() as usize;
                    let add2 = b_cnt - add1;
                    if core1.len() + add1 > max_per || core2.len() + add2 > max_per {
                        continue;
                    }
                    try1.clear();
                    try1.extend_from_slice(&core1);
                    try2.clear();
                    try2.extend_from_slice(&core2);
                    for (bi, &(_, _, sp)) in boundary.iter().enumerate() {
                        if ((mask >> bi) & 1) == 0 {
                            let s_a = adapt_spot_vnd(prob, view, sp, p1, mode_idx, &try1);
                            try1.push(s_a);
                        } else {
                            let s_b = adapt_spot_vnd(prob, view, sp, p2, mode_idx, &try2);
                            try2.push(s_b);
                        }
                    }
                    let ev1 = eval_patrol_hk(prob, p1, &try1, mode_idx, refuel_overhead, scratch);
                    let ev2 = eval_patrol_hk(prob, p2, &try2, mode_idx, refuel_overhead, scratch);
                    st.p_eval[p1] = ev1;
                    st.p_eval[p2] = ev2;
                    let k = vnd_key(st);
                    if k < cur_key && best_bip.as_ref().is_none_or(|b| k < b.0) {
                        best_bip = Some((k, p1, p2, try1.clone(), try2.clone(), ev1, ev2));
                    }
                }
                st.p_eval[p1] = oev1;
                st.p_eval[p2] = oev2;
            }
        }
        if let Some((_, p1, p2, n1, n2, ev1, ev2)) = best_bip {
            st.p_spots[p1] = n1;
            st.p_spots[p2] = n2;
            st.p_eval[p1] = ev1;
            st.p_eval[p2] = ev2;
            improved_any = true;
            continue;
        }

        if np < 3 || Instant::now() >= deadline {
            break;
        }

        // Pass 3: Exact Boundary 2-Hop Path (`p1 -> p2 -> p3`) & 3-Cycle (`p1 -> p2 -> p3 -> p1`)
        let mut best_3: Option<(
            (i32, i32, i32, i32, i32),
            usize,
            usize,
            usize,
            Vec<u16>,
            Vec<u16>,
            Vec<u16>,
            PatrolEval,
            PatrolEval,
            PatrolEval,
        )> = None;
        let spot_dist_to_p = |sp: u16, target_p: usize, spots_t: &[u16]| -> i32 {
            let sc = prob.spot_cell[sp as usize];
            let mut d = prob.p_steps(mode_idx, prob.agent_cell[prob.patrol_ids[target_p]], sc);
            for &ex in spots_t {
                let de = prob.p_steps(mode_idx, prob.spot_cell[ex as usize], sc);
                if de < d {
                    d = de;
                }
            }
            d
        };
        for p1 in 0..np.min(MAX_AGENTS) {
            if !is_ov[p1] || st.p_spots[p1].is_empty() {
                continue;
            }
            let orig1 = st.p_spots[p1].clone();
            if orig1.len() > VND_HK_MAX_K + 1 {
                continue;
            }
            let oev1 = st.p_eval[p1];
            for p2 in 0..np {
                if p2 == p1 || st.p_spots[p2].is_empty() || st.p_spots[p2].len() > VND_HK_MAX_K {
                    continue;
                }
                if Instant::now() >= deadline {
                    break;
                }
                let orig2 = st.p_spots[p2].clone();
                let oev2 = st.p_eval[p2];
                let mut ord_i: Vec<(i32, usize)> = (0..orig1.len())
                    .map(|i| (spot_dist_to_p(orig1[i], p2, &orig2), i))
                    .collect();
                ord_i.sort_unstable();
                ord_i.truncate(3);

                for p3 in 0..np {
                    if p3 == p1 || p3 == p2 || st.p_spots[p3].len() > VND_HK_MAX_K {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    let orig3 = st.p_spots[p3].clone();
                    let oev3 = st.p_eval[p3];
                    let mut ord_j: Vec<(i32, usize)> = (0..orig2.len())
                        .map(|j| (spot_dist_to_p(orig2[j], p3, &orig3), j))
                        .collect();
                    ord_j.sort_unstable();
                    ord_j.truncate(3);

                    let mut ord_k: Vec<(i32, usize)> = (0..orig3.len())
                        .map(|k_idx| (spot_dist_to_p(orig3[k_idx], p1, &orig1), k_idx))
                        .collect();
                    ord_k.sort_unstable();
                    ord_k.truncate(2);

                    for &(_, i) in &ord_i {
                        let mut mid1 = orig1.clone();
                        let sp_i = mid1.swap_remove(i);
                        if mid1.len() > VND_HK_MAX_K {
                            continue;
                        }
                        let sp_i2 = adapt_spot_vnd(prob, view, sp_i, p2, mode_idx, &orig2);
                        let ev1_path = eval_patrol_hk(prob, p1, &mid1, mode_idx, refuel_overhead, scratch);

                        for &(_, j) in &ord_j {
                            let mut n2 = orig2.clone();
                            let sp_j = n2[j];
                            n2[j] = sp_i2;
                            let ev2_new = eval_patrol_hk(prob, p2, &n2, mode_idx, refuel_overhead, scratch);

                            // 3a. 2-Hop Path: p1[i] -> p2, p2[j] -> p3
                            let sp_j3 = adapt_spot_vnd(prob, view, sp_j, p3, mode_idx, &orig3);
                            if orig3.len() < VND_HK_MAX_K {
                                let mut n3_path = orig3.clone();
                                n3_path.push(sp_j3);
                                let ev3_path = eval_patrol_hk(prob, p3, &n3_path, mode_idx, refuel_overhead, scratch);
                                st.p_eval[p1] = ev1_path;
                                st.p_eval[p2] = ev2_new;
                                st.p_eval[p3] = ev3_path;
                                let k_path = vnd_key(st);
                                if k_path < cur_key && best_3.as_ref().is_none_or(|b| k_path < b.0) {
                                    best_3 = Some((
                                        k_path,
                                        p1,
                                        p2,
                                        p3,
                                        mid1.clone(),
                                        n2.clone(),
                                        n3_path,
                                        ev1_path,
                                        ev2_new,
                                        ev3_path,
                                    ));
                                }
                            }

                            // 3b. 3-Cycle: p1[i] -> p2, p2[j] -> p3, p3[k] -> p1
                            if mid1.len() < SA_HK_MAX_K {
                                for &(_, k_idx) in &ord_k {
                                    let mut n3_cyc = orig3.clone();
                                    let sp_k = n3_cyc[k_idx];
                                    n3_cyc[k_idx] = sp_j3;
                                    let sp_k1 = adapt_spot_vnd(prob, view, sp_k, p1, mode_idx, &mid1);
                                    let mut n1_cyc = mid1.clone();
                                    n1_cyc.push(sp_k1);
                                    let ev1_cyc = eval_patrol_hk(prob, p1, &n1_cyc, mode_idx, refuel_overhead, scratch);
                                    let ev3_cyc = eval_patrol_hk(prob, p3, &n3_cyc, mode_idx, refuel_overhead, scratch);
                                    st.p_eval[p1] = ev1_cyc;
                                    st.p_eval[p2] = ev2_new;
                                    st.p_eval[p3] = ev3_cyc;
                                    let k_cyc = vnd_key(st);
                                    if k_cyc < cur_key && best_3.as_ref().is_none_or(|b| k_cyc < b.0) {
                                        best_3 = Some((
                                            k_cyc,
                                            p1,
                                            p2,
                                            p3,
                                            n1_cyc,
                                            n2.clone(),
                                            n3_cyc,
                                            ev1_cyc,
                                            ev2_new,
                                            ev3_cyc,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    st.p_eval[p1] = oev1;
                    st.p_eval[p2] = oev2;
                    st.p_eval[p3] = oev3;
                }
            }
        }
        if let Some((_, p1, p2, p3, n1, n2, n3, ev1, ev2, ev3)) = best_3 {
            st.p_spots[p1] = n1;
            st.p_spots[p2] = n2;
            st.p_spots[p3] = n3;
            st.p_eval[p1] = ev1;
            st.p_eval[p2] = ev2;
            st.p_eval[p3] = ev3;
            improved_any = true;
            continue;
        }

        // Pass 4: Single-Overload Split-2-Spot Ejection, 3-Hop Chain & Coupled 2-Hop+1-Hop Relief
        if allow_single_ov_split
            && Instant::now() < deadline
            && try_single_overload_vnd_pass(
                prob,
                view,
                st,
                mode_idx,
                refuel_overhead,
                ds,
                rf_cap,
                deadline,
                scratch,
            )
        {
            improved_any = true;
            continue;
        }
        break;
    }
    improved_any
}

#[allow(clippy::too_many_arguments)]
fn try_single_overload_vnd_pass(
    prob: &SolverProblem,
    view: &ActiveProblemView,
    st: &mut PartitionState,
    mode_idx: usize,
    refuel_overhead: i32,
    ds: i32,
    rf_cap: i32,
    deadline: Instant,
    scratch: &mut HkScratch,
) -> bool {
    let np = prob.num_patrols.min(MAX_AGENTS);
    if !prob.matheuristic_mode || np < 3 || Instant::now() >= deadline {
        return false;
    }
    let vnd_key = |s: &PartitionState| -> (i32, i32, i32, i32, i32) {
        let (_, s_ov, f_ov, rf_ov, ms, ss, _) = s.score(view, ds, rf_cap, false);
        (s_ov + f_ov * 2 + rf_ov * 14, s_ov, f_ov + rf_ov, ms, ss)
    };
    let cur_key = vnd_key(st);
    if cur_key.0 == 0 {
        return false;
    }
    let (_, _, _, _, _, _, _, _, eff_s_rf) = st.resolve_rf_plan(view, ds, rf_cap);
    let mut eff_load = [0i32; MAX_AGENTS];
    let mut ov_cnt = 0usize;
    let mut p_ov = usize::MAX;
    let mut best_ov_amt = (0i32, 0i32);
    for p in 0..np {
        eff_load[p] = eff_s_rf[p].max(st.p_eval[p].eff_steps);
        if eff_load[p] > ds && !st.p_spots[p].is_empty() {
            ov_cnt += 1;
            let amt = (eff_load[p] - ds, st.p_eval[p].f_over);
            if p_ov == usize::MAX || amt > best_ov_amt {
                best_ov_amt = amt;
                p_ov = p;
            }
        }
    }
    if ov_cnt == 0 || p_ov == usize::MAX {
        return false;
    }

    let spot_dist_to_p = |sp: u16, target_p: usize, spots_t: &[u16]| -> i32 {
        let sc = prob.spot_cell[sp as usize];
        let mut d = prob.p_steps(mode_idx, prob.agent_cell[prob.patrol_ids[target_p]], sc);
        for &ex in spots_t {
            let de = prob.p_steps(mode_idx, prob.spot_cell[ex as usize], sc);
            if de < d {
                d = de;
            }
        }
        d
    };

    let orig_ov = st.p_spots[p_ov].clone();
    let oev_ov = st.p_eval[p_ov];
    let len_ov = orig_ov.len();

    // Move A: Split 2-Spot Ejection from `p_ov` (`p_ov` sheds `(s1, s2)` to `(p_a, p_b)`, `p_a != p_b`)
    if (2..=VND_HK_MAX_K).contains(&len_ov) {
        let mut rec_p = [[usize::MAX; 2]; VND_HK_MAX_K];
        let mut rec_cnt = [0usize; VND_HK_MAX_K];
        let mut rec_spots: [[Vec<u16>; 2]; VND_HK_MAX_K] = Default::default();
        let mut rec_eval = [[PatrolEval::default(); 2]; VND_HK_MAX_K];

        for idx in 0..len_ov {
            let mut cands = [(i32::MAX, usize::MAX); MAX_AGENTS];
            let mut cc = 0usize;
            for p in 0..np {
                if p != p_ov && st.p_spots[p].len() < VND_HK_MAX_K {
                    cands[cc] = (spot_dist_to_p(orig_ov[idx], p, &st.p_spots[p]), p);
                    cc += 1;
                }
            }
            cands[..cc].sort_unstable();
            let take = cc.min(2);
            rec_cnt[idx] = take;
            for slot in 0..take {
                let p = cands[slot].1;
                let sp_ad = adapt_spot_vnd(prob, view, orig_ov[idx], p, mode_idx, &st.p_spots[p]);
                let mut np_vec = st.p_spots[p].clone();
                np_vec.push(sp_ad);
                let ev_p = eval_patrol_hk(prob, p, &np_vec, mode_idx, refuel_overhead, scratch);
                rec_p[idx][slot] = p;
                rec_spots[idx][slot] = np_vec;
                rec_eval[idx][slot] = ev_p;
            }
        }

        let mut best_a: Option<(
            (i32, i32, i32, i32, i32),
            usize,
            usize,
            Vec<u16>,
            Vec<u16>,
            Vec<u16>,
            PatrolEval,
            PatrolEval,
            PatrolEval,
        )> = None;

        for idx1 in 0..len_ov {
            if rec_cnt[idx1] == 0 {
                continue;
            }
            if Instant::now() >= deadline {
                break;
            }
            for idx2 in (idx1 + 1)..len_ov {
                if rec_cnt[idx2] == 0 {
                    continue;
                }
                let mut n_ov = orig_ov.clone();
                n_ov.swap_remove(idx2);
                n_ov.swap_remove(idx1);
                let ev_ov = eval_patrol_hk(prob, p_ov, &n_ov, mode_idx, refuel_overhead, scratch);
                st.p_eval[p_ov] = ev_ov;
                for sa in 0..rec_cnt[idx1] {
                    let p_a = rec_p[idx1][sa];
                    let oev_a = st.p_eval[p_a];
                    st.p_eval[p_a] = rec_eval[idx1][sa];
                    for sb in 0..rec_cnt[idx2] {
                        let p_b = rec_p[idx2][sb];
                        if p_b == p_a {
                            continue;
                        }
                        let oev_b = st.p_eval[p_b];
                        st.p_eval[p_b] = rec_eval[idx2][sb];
                        let k = vnd_key(st);
                        st.p_eval[p_b] = oev_b;
                        if k < cur_key && best_a.as_ref().is_none_or(|b| k < b.0) {
                            best_a = Some((
                                k,
                                p_a,
                                p_b,
                                n_ov.clone(),
                                rec_spots[idx1][sa].clone(),
                                rec_spots[idx2][sb].clone(),
                                ev_ov,
                                rec_eval[idx1][sa],
                                rec_eval[idx2][sb],
                            ));
                        }
                    }
                    st.p_eval[p_a] = oev_a;
                }
                st.p_eval[p_ov] = oev_ov;
            }
        }

        if let Some((_, p_a, p_b, n_ov, n_a, n_b, ev_ov, ev_a, ev_b)) = best_a {
            st.p_spots[p_ov] = n_ov;
            st.p_spots[p_a] = n_a;
            st.p_spots[p_b] = n_b;
            st.p_eval[p_ov] = ev_ov;
            st.p_eval[p_a] = ev_a;
            st.p_eval[p_b] = ev_b;
            return true;
        }
    }

    if np < 4 || Instant::now() >= deadline {
        return false;
    }

    // Move B: 3-Hop Chain (`p_ov -> p_m1 -> p_m2 -> p_sl`) & Coupled `(p_ov -s1-> p_mid -s2-> p_a) + (p_ov -s3-> p_b)`
    let mut slack_ps = [0usize; MAX_AGENTS];
    let mut slack_cnt = 0usize;
    for p in 0..np {
        if p != p_ov && eff_load[p] < ds && st.p_spots[p].len() < VND_HK_MAX_K {
            slack_ps[slack_cnt] = p;
            slack_cnt += 1;
        }
    }
    if slack_cnt == 0 {
        return false;
    }

    let mut best_b: Option<(
        (i32, i32, i32, i32, i32),
        [(usize, Vec<u16>, PatrolEval); 4],
    )> = None;

    // Move B1: 3-Hop Chain (`p_ov -s1-> p_m1 -s2-> p_m2 -s3-> p_sl`)
    if len_ov <= VND_HK_MAX_K + 1 {
        for idx1 in 0..len_ov {
            if Instant::now() >= deadline {
                break;
            }
            let mut n_ov = orig_ov.clone();
            let s1 = n_ov.swap_remove(idx1);
            if n_ov.len() > VND_HK_MAX_K {
                continue;
            }
            let ev_ov = eval_patrol_hk(prob, p_ov, &n_ov, mode_idx, refuel_overhead, scratch);

            let mut m1_cands = [(i32::MAX, usize::MAX); MAX_AGENTS];
            let mut m1_cnt = 0usize;
            for p in 0..np {
                if p != p_ov && !st.p_spots[p].is_empty() && st.p_spots[p].len() <= VND_HK_MAX_K {
                    m1_cands[m1_cnt] = (spot_dist_to_p(s1, p, &st.p_spots[p]), p);
                    m1_cnt += 1;
                }
            }
            m1_cands[..m1_cnt].sort_unstable();

            for &(_, p_m1) in &m1_cands[..m1_cnt.min(2)] {
                let orig_m1 = st.p_spots[p_m1].clone();
                let oev_m1 = st.p_eval[p_m1];
                let s1_m1 = adapt_spot_vnd(prob, view, s1, p_m1, mode_idx, &orig_m1);

                let mut m2_cands = [(i32::MAX, usize::MAX); MAX_AGENTS];
                let mut m2_cnt = 0usize;
                for p in 0..np {
                    if p != p_ov
                        && p != p_m1
                        && !st.p_spots[p].is_empty()
                        && st.p_spots[p].len() <= VND_HK_MAX_K
                    {
                        let mut best_d = i32::MAX;
                        for &sp_m1 in &orig_m1 {
                            let d = spot_dist_to_p(sp_m1, p, &st.p_spots[p]);
                            if d < best_d {
                                best_d = d;
                            }
                        }
                        m2_cands[m2_cnt] = (best_d, p);
                        m2_cnt += 1;
                    }
                }
                m2_cands[..m2_cnt].sort_unstable();

                for &(_, p_m2) in &m2_cands[..m2_cnt.min(2)] {
                    if Instant::now() >= deadline {
                        break;
                    }
                    let orig_m2 = st.p_spots[p_m2].clone();
                    let oev_m2 = st.p_eval[p_m2];

                    let mut ord_j = [(i32::MAX, 0usize); VND_HK_MAX_K + 1];
                    let m1_len = orig_m1.len();
                    for j in 0..m1_len {
                        ord_j[j] = (spot_dist_to_p(orig_m1[j], p_m2, &orig_m2), j);
                    }
                    ord_j[..m1_len].sort_unstable();

                    for &(_, idx2) in &ord_j[..m1_len.min(2)] {
                        let s2 = orig_m1[idx2];
                        let mut n_m1 = orig_m1.clone();
                        n_m1[idx2] = s1_m1;
                        let ev_m1 = eval_patrol_hk(prob, p_m1, &n_m1, mode_idx, refuel_overhead, scratch);
                        let s2_m2 = adapt_spot_vnd(prob, view, s2, p_m2, mode_idx, &orig_m2);

                        for &p_sl in &slack_ps[..slack_cnt] {
                            if p_sl == p_m1 || p_sl == p_m2 {
                                continue;
                            }
                            let orig_sl = st.p_spots[p_sl].clone();
                            let oev_sl = st.p_eval[p_sl];

                            let mut ord_k = [(i32::MAX, 0usize); VND_HK_MAX_K + 1];
                            let m2_len = orig_m2.len();
                            for k_i in 0..m2_len {
                                ord_k[k_i] = (spot_dist_to_p(orig_m2[k_i], p_sl, &orig_sl), k_i);
                            }
                            ord_k[..m2_len].sort_unstable();

                            for &(_, idx3) in &ord_k[..m2_len.min(2)] {
                                let s3 = orig_m2[idx3];
                                let mut n_m2 = orig_m2.clone();
                                n_m2[idx3] = s2_m2;
                                let ev_m2 = eval_patrol_hk(prob, p_m2, &n_m2, mode_idx, refuel_overhead, scratch);
                                let s3_sl = adapt_spot_vnd(prob, view, s3, p_sl, mode_idx, &orig_sl);
                                let mut n_sl = orig_sl.clone();
                                n_sl.push(s3_sl);
                                let ev_sl = eval_patrol_hk(prob, p_sl, &n_sl, mode_idx, refuel_overhead, scratch);

                                st.p_eval[p_ov] = ev_ov;
                                st.p_eval[p_m1] = ev_m1;
                                st.p_eval[p_m2] = ev_m2;
                                st.p_eval[p_sl] = ev_sl;
                                let k = vnd_key(st);
                                st.p_eval[p_ov] = oev_ov;
                                st.p_eval[p_m1] = oev_m1;
                                st.p_eval[p_m2] = oev_m2;
                                st.p_eval[p_sl] = oev_sl;

                                if k < cur_key && best_b.as_ref().is_none_or(|b| k < b.0) {
                                    best_b = Some((
                                        k,
                                        [
                                            (p_ov, n_ov.clone(), ev_ov),
                                            (p_m1, n_m1.clone(), ev_m1),
                                            (p_m2, n_m2, ev_m2),
                                            (p_sl, n_sl, ev_sl),
                                        ],
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Move B2: Coupled `(p_ov -s1-> p_mid -s2-> p_a)` + `(p_ov -s3-> p_b)` (explicit `<= 120` HK-call cap)
    const MOVE_B2_MAX_HK_CALLS: usize = 120;
    if (2..=VND_HK_MAX_K + 1).contains(&len_ov) && slack_cnt >= 2 && Instant::now() < deadline {
        let mut b2_hk_calls = 0usize;
        'b2_search: for &p_a in &slack_ps[..slack_cnt] {
            for &p_b in &slack_ps[..slack_cnt] {
                if p_b == p_a {
                    continue;
                }
                for p_mid in 0..np {
                    if p_mid == p_ov
                        || p_mid == p_a
                        || p_mid == p_b
                        || st.p_spots[p_mid].is_empty()
                        || st.p_spots[p_mid].len() > VND_HK_MAX_K
                    {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        break 'b2_search;
                    }
                    let orig_mid = &st.p_spots[p_mid];
                    let orig_a = &st.p_spots[p_a];
                    let orig_b = &st.p_spots[p_b];

                    let mut best_mid_1 = (i32::MAX, usize::MAX);
                    let mut best_mid_2 = (i32::MAX, usize::MAX);
                    let mut best_b_1 = (i32::MAX, usize::MAX);
                    let mut best_b_2 = (i32::MAX, usize::MAX);
                    for i in 0..len_ov {
                        let dm = (spot_dist_to_p(orig_ov[i], p_mid, orig_mid), i);
                        if dm < best_mid_1 {
                            best_mid_2 = best_mid_1;
                            best_mid_1 = dm;
                        } else if dm < best_mid_2 {
                            best_mid_2 = dm;
                        }
                        let db = (spot_dist_to_p(orig_ov[i], p_b, orig_b), i);
                        if db < best_b_1 {
                            best_b_2 = best_b_1;
                            best_b_1 = db;
                        } else if db < best_b_2 {
                            best_b_2 = db;
                        }
                    }

                    let mut idx2 = 0usize;
                    let mut best_d2 = i32::MAX;
                    for (j, &sp_m) in orig_mid.iter().enumerate() {
                        let d2 = spot_dist_to_p(sp_m, p_a, orig_a);
                        if d2 < best_d2 {
                            best_d2 = d2;
                            idx2 = j;
                        }
                    }

                    let mut pairs = [(usize::MAX, usize::MAX); 2];
                    let mut pair_cnt = 0usize;
                    if best_mid_1.1 != best_b_1.1 {
                        pairs[0] = (best_mid_1.1, best_b_1.1);
                        pair_cnt = 1;
                    } else {
                        if best_b_2.1 != usize::MAX {
                            pairs[pair_cnt] = (best_mid_1.1, best_b_2.1);
                            pair_cnt += 1;
                        }
                        if best_mid_2.1 != usize::MAX {
                            pairs[pair_cnt] = (best_mid_2.1, best_b_1.1);
                            pair_cnt += 1;
                        }
                    }

                    let orig_mid_c = orig_mid.clone();
                    let orig_a_c = orig_a.clone();
                    let orig_b_c = orig_b.clone();
                    let oev_mid = st.p_eval[p_mid];
                    let oev_a = st.p_eval[p_a];
                    let oev_b = st.p_eval[p_b];

                    for &(idx1, idx3) in &pairs[..pair_cnt] {
                        if b2_hk_calls + 4 > MOVE_B2_MAX_HK_CALLS || Instant::now() >= deadline {
                            break 'b2_search;
                        }
                        b2_hk_calls += 4;

                        let s1 = orig_ov[idx1];
                        let s3 = orig_ov[idx3];
                        let (lo, hi) = if idx1 < idx3 { (idx1, idx3) } else { (idx3, idx1) };
                        let mut n_ov = orig_ov.clone();
                        n_ov.swap_remove(hi);
                        n_ov.swap_remove(lo);

                        let s2 = orig_mid_c[idx2];
                        let mut n_mid = orig_mid_c.clone();
                        n_mid[idx2] = adapt_spot_vnd(prob, view, s1, p_mid, mode_idx, &orig_mid_c);

                        let mut n_a = orig_a_c.clone();
                        n_a.push(adapt_spot_vnd(prob, view, s2, p_a, mode_idx, &orig_a_c));

                        let mut n_b = orig_b_c.clone();
                        n_b.push(adapt_spot_vnd(prob, view, s3, p_b, mode_idx, &orig_b_c));

                        let ev_ov = eval_patrol_hk(prob, p_ov, &n_ov, mode_idx, refuel_overhead, scratch);
                        let ev_mid = eval_patrol_hk(prob, p_mid, &n_mid, mode_idx, refuel_overhead, scratch);
                        let ev_a = eval_patrol_hk(prob, p_a, &n_a, mode_idx, refuel_overhead, scratch);
                        let ev_b = eval_patrol_hk(prob, p_b, &n_b, mode_idx, refuel_overhead, scratch);

                        st.p_eval[p_ov] = ev_ov;
                        st.p_eval[p_mid] = ev_mid;
                        st.p_eval[p_a] = ev_a;
                        st.p_eval[p_b] = ev_b;
                        let k = vnd_key(st);
                        st.p_eval[p_ov] = oev_ov;
                        st.p_eval[p_mid] = oev_mid;
                        st.p_eval[p_a] = oev_a;
                        st.p_eval[p_b] = oev_b;

                        if k < cur_key && best_b.as_ref().is_none_or(|b| k < b.0) {
                            best_b = Some((
                                k,
                                [
                                    (p_ov, n_ov, ev_ov),
                                    (p_mid, n_mid, ev_mid),
                                    (p_a, n_a, ev_a),
                                    (p_b, n_b, ev_b),
                                ],
                            ));
                        }
                    }
                }
            }
        }
    }

    if let Some((_, updates)) = best_b {
        for (p, n_spots, ev) in updates {
            st.p_spots[p] = n_spots;
            st.p_eval[p] = ev;
        }
        return true;
    }
    false
}

/// Multi-threaded exact Held-Karp Bitmask-TSP Partition VRP Packer.
/// Searches directly in chain-partition space with exact per-patrol open-TSP evaluation,
/// then decodes and strictly verifies the top distinct basins into valid `FlatPlan`s.
pub fn run_held_karp_vrp_pack(
    prob: &SolverProblem,
    init_state_opt: Option<&CandidateState>,
    budget_ms: f64,
    max_iters_per_thread: Option<u64>,
    seed: u64,
    threads: usize,
) -> Vec<FlatPlan> {
    run_held_karp_vrp_pack_with_alt(
        prob,
        init_state_opt,
        None,
        budget_ms,
        max_iters_per_thread,
        seed,
        threads,
    )
}

pub fn run_held_karp_vrp_pack_with_alt(
    prob: &SolverProblem,
    init_state_opt: Option<&CandidateState>,
    alt_init_opt: Option<&CandidateState>,
    budget_ms: f64,
    max_iters_per_thread: Option<u64>,
    seed: u64,
    threads: usize,
) -> Vec<FlatPlan> {
    run_held_karp_vrp_pack_ex(
        prob,
        init_state_opt,
        alt_init_opt,
        budget_ms,
        max_iters_per_thread,
        seed,
        threads,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_held_karp_vrp_pack_ex(
    prob: &SolverProblem,
    init_state_opt: Option<&CandidateState>,
    alt_init_opt: Option<&CandidateState>,
    budget_ms: f64,
    max_iters_per_thread: Option<u64>,
    seed: u64,
    threads: usize,
    best_full_out: Option<&mut Option<CandidateState>>,
) -> Vec<FlatPlan> {
    if prob.num_patrols < 2
        || prob.day_steps <= 0
        || prob.apsp_steps.is_empty()
        || budget_ms <= 1.0
    {
        return Vec::new();
    }
    let view = ActiveProblemView::build(prob);
    if view.nc == 0 {
        return Vec::new();
    }

    let nt = threads.clamp(1, 16);
    let np = prob.num_patrols;
    let nc = view.nc;
    let ds = prob.day_steps;
    let refuel_overhead = if prob.num_tankers == 0 {
        0
    } else if prob.num_tankers == 1 {
        9
    } else {
        6
    };
    let rf_cap = if prob.num_tankers == 0 {
        0
    } else {
        (prob.num_tankers as i32) * ((ds / 15).clamp(2, 6))
    };

    // Reserve ~22% of budget (at least 5ms, max 35ms) for exact decode + strict simulation verification,
    // plus ~4.5% (2..10ms) for exact deterministic VND polish (`polish_spots_vnd`).
    let decode_reserve = (budget_ms * 0.22).clamp(5.0, 35.0).min(budget_ms * 0.42);
    let vnd_reserve = (budget_ms * 0.045).clamp(1.5, 10.0).min(budget_ms * 0.15);
    let search_ms = (budget_ms - decode_reserve - vnd_reserve).max(1.5);
    let search_deadline = Instant::now() + Duration::from_secs_f64(search_ms / 1000.0);
    let vnd_outer_deadline = Instant::now() + Duration::from_secs_f64((search_ms + vnd_reserve) / 1000.0);

    let hk_trace = std::env::var_os("HEXUDON_HK_TRACE").is_some();
    let single_ov_split = single_ov_split_enabled(prob);
    let mut per_thread_out: Vec<Vec<(i64, i32, u64, FlatPlan)>> = vec![Vec::new(); nt];
    let mut per_thread_diag: Vec<(i32, i32, i32, i32, u64, Vec<(usize, i32, u8)>)> =
        vec![(999, 999, 999, 0, 0, Vec::new()); nt];
    let mut per_thread_full: Vec<Option<((i32, i32, i32), CandidateState)>> = vec![None; nt];

    thread::scope(|scope| {
        for (tid, ((out_slot, diag_slot), full_slot)) in per_thread_out
            .iter_mut()
            .zip(per_thread_diag.iter_mut())
            .zip(per_thread_full.iter_mut())
            .enumerate()
        {
            let view_ref = &view;
            scope.spawn(move || {
                let view = view_ref;
                let mut rng = SplitMix64::new(
                    seed ^ 0x484B_5652_5032_3036u64
                        ^ ((tid as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                );
                let mut scratch = HkScratch::new();
                let only_full_bonus = if prob.day_steps <= 68 {
                    tid % 4 != 3
                } else {
                    (tid & 1) == 0
                };
                let mode_idx = if only_full_bonus && prob.day_steps <= 68 && prob.num_tankers > 0 {
                    0usize
                } else {
                    match tid % 3 {
                        0 => 0usize,
                        1 => 2usize,
                        _ => {
                            if prob.fuel_limit <= 80 || prob.num_tankers == 1 {
                                1usize
                            } else {
                                0usize
                            }
                        }
                    }
                };

                let mut st = init_partition_worker(
                    prob,
                    view_ref,
                    init_state_opt,
                    alt_init_opt,
                    tid,
                    mode_idx,
                    refuel_overhead,
                    &mut rng,
                    &mut scratch,
                );
                let mut cur_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                let mut best_sc = cur_sc;
                let mut archive: Vec<PartitionSnap> = Vec::with_capacity(ARCHIVE_CAP + 1);
                let mut cov_archive: Vec<PartitionSnap> = Vec::with_capacity(5);
                push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                if hk_trace && st.cov_cnt == nc as i32 {
                    let (so, _, fo, ro, _, _, _, eff_r, eff_s) = st.resolve_rf_plan(view_ref, ds, rf_cap);
                    diag_slot.0 = so;
                    diag_slot.1 = fo;
                    diag_slot.2 = ro;
                    diag_slot.5 = (0..np)
                        .map(|p| (st.p_spots[p].len(), eff_s[p], eff_r[p]))
                        .collect();
                }

                let t_start = 260_000.0f64;
                let t_end = 1_200.0f64;
                let mut temp = t_start;
                let mut stag = 0u32;
                let mut iter = 0u64;
                let mut late_dropped = false;
                let hard_iter_cap = max_iters_per_thread.unwrap_or(u64::MAX);
                let start_inst = Instant::now();

                loop {
                    if iter >= hard_iter_cap {
                        break;
                    }
                    if (iter & 63) == 0 {
                        let now = Instant::now();
                        if now >= search_deadline {
                            break;
                        }
                        let frac = (now.duration_since(start_inst).as_secs_f64()
                            / (search_ms / 1000.0))
                            .clamp(0.0, 1.0);
                        temp = t_start * (t_end / t_start).powf(frac);
                        // Only allow `tid % 4 == 2` to drop a chain at 85% budget, keeping 8 full
                        // threads (`tid % 2 == 0` / `tid % 4 == 1`) polishing 100% `nc/nc` down to `temp = 1,200`!
                        if only_full_bonus
                            && (tid % 4 == 2)
                            && !late_dropped
                            && frac >= 0.85
                            && archive.first().map_or(true, |a| a.key.0 == 0 || a.key.1 < nc as i32)
                        {
                            late_dropped = true;
                            for _ in 0..2usize {
                                let (_, cur_ov, _, _, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                                if cur_ov <= 0 {
                                    break;
                                }
                                let mut best_drop: Option<(i32, usize, usize, PatrolEval)> = None;
                                for p in 0..np {
                                    if st.p_eval[p].eff_steps <= ds {
                                        continue;
                                    }
                                    let old_ov = st.p_eval[p].eff_steps - ds;
                                    for pos in 0..st.p_spots[p].len() {
                                        let sp_saved = st.p_spots[p].swap_remove(pos);
                                        let ev = eval_patrol_hk(
                                            prob,
                                            p,
                                            &st.p_spots[p],
                                            mode_idx,
                                            refuel_overhead,
                                            &mut scratch,
                                        );
                                        if pos < st.p_spots[p].len() {
                                            let last = st.p_spots[p][pos];
                                            st.p_spots[p][pos] = sp_saved;
                                            st.p_spots[p].push(last);
                                        } else {
                                            st.p_spots[p].push(sp_saved);
                                        }
                                        let new_ov = (ev.eff_steps - ds).max(0);
                                        let gain = (old_ov - new_ov) * 100 + (st.p_eval[p].eff_steps - ev.eff_steps);
                                        if best_drop.as_ref().map_or(true, |b| gain > b.0) {
                                            best_drop = Some((gain, p, pos, ev));
                                        }
                                    }
                                }
                                if let Some((_, dp, dpos, dev)) = best_drop {
                                    st.remove_chain_at(view_ref, dp, dpos);
                                    st.p_eval[dp] = dev;
                                    cur_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                    push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                                    push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                    iter += 1;

                    // Ruin-and-recreate stagnation kick
                    if stag >= 1_600 {
                        stag = 0;
                        let ruin_k = (2 + rng.rand_int(3)).min(st.cov_cnt.max(0) as usize);
                        let mut removed: Vec<usize> = Vec::with_capacity(ruin_k);
                        for _ in 0..ruin_k {
                            let p = rng.rand_int(np);
                            if !st.p_chains[p].is_empty() {
                                let pos = rng.rand_int(st.p_chains[p].len());
                                let (cidx, _) = st.remove_chain_at(view_ref, p, pos);
                                removed.push(cidx);
                            }
                        }
                        for p in 0..np {
                            st.p_eval[p] = eval_patrol_hk(
                                prob,
                                p,
                                &st.p_spots[p],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                        }
                        for cidx in removed {
                            let mut bp = 0usize;
                            let mut bsp = view_ref.chain_spots[cidx][0];
                            let mut bev = PatrolEval::default();
                            let mut bcost = i64::MAX;
                            for p in 0..np {
                                let sp = best_spot_for_patrol(
                                    prob,
                                    view_ref,
                                    cidx,
                                    prob.patrol_ids[p],
                                    &st.p_spots[p],
                                    mode_idx,
                                );
                                st.p_spots[p].push(sp);
                                let ev = eval_patrol_hk(
                                    prob,
                                    p,
                                    &st.p_spots[p],
                                    mode_idx,
                                    refuel_overhead,
                                    &mut scratch,
                                );
                                st.p_spots[p].pop();
                                let ov = (ev.eff_steps - ds).max(0) as i64;
                                let cost = ov * 10_000 + (ev.eff_steps as i64) * 20;
                                if cost < bcost {
                                    bcost = cost;
                                    bp = p;
                                    bsp = sp;
                                    bev = ev;
                                }
                            }
                            st.add_chain(view_ref, bp, cidx, bsp);
                            st.p_eval[bp] = bev;
                        }
                        cur_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                        push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                        push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                        continue;
                    }

                    // Pick overloaded patrol if any exist (70% bias)
                    let mut ov_ps = [0usize; MAX_AGENTS];
                    let mut ov_cnt = 0usize;
                    for p in 0..np {
                        if st.p_eval[p].eff_steps > ds && !st.p_chains[p].is_empty() {
                            ov_ps[ov_cnt] = p;
                            ov_cnt += 1;
                        }
                    }

                    let roll = rng.rand_int(100);
                    let accepted = if roll < 32 {
                        // Move 1: Relocate chain p1 -> p2
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 72 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        if st.p_chains[p1].is_empty() {
                            false
                        } else {
                            let mut p2 = rng.rand_int(np - 1);
                            if p2 >= p1 {
                                p2 += 1;
                            }
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let cidx = st.p_chains[p1][pos1];
                            let old_sp = st.p_spots[p1][pos1];
                            let new_sp = best_spot_for_patrol(
                                prob,
                                view_ref,
                                cidx,
                                prob.patrol_ids[p2],
                                &st.p_spots[p2],
                                mode_idx,
                            );
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];

                            st.remove_chain_at(view_ref, p1, pos1);
                            st.add_chain(view_ref, p2, cidx, new_sp);
                            st.p_eval[p1] = eval_patrol_hk(
                                prob,
                                p1,
                                &st.p_spots[p1],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            st.p_eval[p2] = eval_patrol_hk(
                                prob,
                                p2,
                                &st.p_spots[p2],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                            let delta = new_sc - cur_sc;
                            if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                cur_sc = new_sc;
                                true
                            } else {
                                let last2 = st.p_chains[p2].len() - 1;
                                st.remove_chain_at(view_ref, p2, last2);
                                st.add_chain(view_ref, p1, cidx, old_sp);
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                false
                            }
                        }
                    } else if roll < 58 {
                        // Move 2: Cross-patrol swap c1 in p1 <-> c2 in p2
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 65 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        let mut p2 = rng.rand_int(np - 1);
                        if p2 >= p1 {
                            p2 += 1;
                        }
                        if st.p_chains[p1].is_empty() || st.p_chains[p2].is_empty() {
                            false
                        } else {
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let pos2 = rng.rand_int(st.p_chains[p2].len());
                            let c1 = st.p_chains[p1][pos1];
                            let s1_old = st.p_spots[p1][pos1];
                            let c2 = st.p_chains[p2][pos2];
                            let s2_old = st.p_spots[p2][pos2];
                            let s1_new = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c1,
                                prob.patrol_ids[p2],
                                &st.p_spots[p2],
                                mode_idx,
                            );
                            let s2_new = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c2,
                                prob.patrol_ids[p1],
                                &st.p_spots[p1],
                                mode_idx,
                            );
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];

                            st.p_chains[p1][pos1] = c2;
                            st.p_spots[p1][pos1] = s2_new;
                            st.assign_p[c2] = p1 as i8;
                            st.assign_s[c2] = s2_new;

                            st.p_chains[p2][pos2] = c1;
                            st.p_spots[p2][pos2] = s1_new;
                            st.assign_p[c1] = p2 as i8;
                            st.assign_s[c1] = s1_new;

                            st.p_eval[p1] = eval_patrol_hk(
                                prob,
                                p1,
                                &st.p_spots[p1],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            st.p_eval[p2] = eval_patrol_hk(
                                prob,
                                p2,
                                &st.p_spots[p2],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                            let delta = new_sc - cur_sc;
                            if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                cur_sc = new_sc;
                                true
                            } else {
                                st.p_chains[p1][pos1] = c1;
                                st.p_spots[p1][pos1] = s1_old;
                                st.assign_p[c1] = p1 as i8;
                                st.assign_s[c1] = s1_old;

                                st.p_chains[p2][pos2] = c2;
                                st.p_spots[p2][pos2] = s2_old;
                                st.assign_p[c2] = p2 as i8;
                                st.assign_s[c2] = s2_old;

                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                false
                            }
                        }
                    } else if roll < 78 && np >= 3 {
                        // Move 3: 2-hop ejection chain p1 -> p2 -> p3
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 75 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        let mut p2 = rng.rand_int(np - 1);
                        if p2 >= p1 {
                            p2 += 1;
                        }
                        let mut p3 = rng.rand_int(np - 2);
                        let (lo, hi) = if p1 < p2 { (p1, p2) } else { (p2, p1) };
                        if p3 >= lo {
                            p3 += 1;
                        }
                        if p3 >= hi {
                            p3 += 1;
                        }
                        if st.p_chains[p1].is_empty() || st.p_chains[p2].is_empty() {
                            false
                        } else {
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let pos2 = rng.rand_int(st.p_chains[p2].len());
                            let c1 = st.p_chains[p1][pos1];
                            let s1_old = st.p_spots[p1][pos1];
                            let c2 = st.p_chains[p2][pos2];
                            let s2_old = st.p_spots[p2][pos2];
                            let s1_new = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c1,
                                prob.patrol_ids[p2],
                                &st.p_spots[p2],
                                mode_idx,
                            );
                            let s2_new = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c2,
                                prob.patrol_ids[p3],
                                &st.p_spots[p3],
                                mode_idx,
                            );
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];
                            let old_ev3 = st.p_eval[p3];

                            st.remove_chain_at(view_ref, p1, pos1);
                            st.p_chains[p2][pos2] = c1;
                            st.p_spots[p2][pos2] = s1_new;
                            st.assign_p[c1] = p2 as i8;
                            st.assign_s[c1] = s1_new;
                            st.assign_p[c2] = -1;
                            st.cov_cnt -= 1;
                            if view_ref.is_new_match[c2] {
                                st.new_match_cnt -= 1;
                            }
                            st.add_chain(view_ref, p3, c2, s2_new);
                            // Restore c1 count (remove_chain_at decremented it, re-placed directly in p2)
                            st.cov_cnt += 1;
                            if view_ref.is_new_match[c1] {
                                st.new_match_cnt += 1;
                            }

                            st.p_eval[p1] = eval_patrol_hk(
                                prob,
                                p1,
                                &st.p_spots[p1],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            st.p_eval[p2] = eval_patrol_hk(
                                prob,
                                p2,
                                &st.p_spots[p2],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            st.p_eval[p3] = eval_patrol_hk(
                                prob,
                                p3,
                                &st.p_spots[p3],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                            let delta = new_sc - cur_sc;
                            if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                cur_sc = new_sc;
                                true
                            } else {
                                let last3 = st.p_chains[p3].len() - 1;
                                st.remove_chain_at(view_ref, p3, last3);
                                st.p_chains[p2][pos2] = c2;
                                st.p_spots[p2][pos2] = s2_old;
                                st.assign_p[c2] = p2 as i8;
                                st.assign_s[c2] = s2_old;
                                st.cov_cnt += 1;
                                if view_ref.is_new_match[c2] {
                                    st.new_match_cnt += 1;
                                }
                                st.assign_p[c1] = -1;
                                st.cov_cnt -= 1;
                                if view_ref.is_new_match[c1] {
                                    st.new_match_cnt -= 1;
                                }
                                st.add_chain(view_ref, p1, c1, s1_old);
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                st.p_eval[p3] = old_ev3;
                                false
                            }
                        }
                    } else if roll < 91 && (!only_full_bonus || (nc as i32) > st.cov_cnt) {
                        // Move 4: Insert uncovered OR swap uncovered OR drop from overloaded (flexible threads only)
                        let uncov_cnt = (nc as i32) - st.cov_cnt;
                        if uncov_cnt > 0 && (only_full_bonus || ov_cnt == 0 || rng.rand_int(100) < 70) {
                            let target_k = rng.rand_int(uncov_cnt as usize);
                            let mut seen = 0usize;
                            let mut c_in = 0usize;
                            for c in 0..nc {
                                if st.assign_p[c] == -1 {
                                    if seen == target_k {
                                        c_in = c;
                                        break;
                                    }
                                    seen += 1;
                                }
                            }
                            let p = rng.rand_int(np);
                            let sp_in = best_spot_for_patrol(
                                prob,
                                view_ref,
                                c_in,
                                prob.patrol_ids[p],
                                &st.p_spots[p],
                                mode_idx,
                            );
                            let old_ev = st.p_eval[p];
                            if !only_full_bonus && !st.p_chains[p].is_empty() && rng.rand_int(100) < 35 {
                                // Replace an existing chain on p with c_in
                                let pos = rng.rand_int(st.p_chains[p].len());
                                let (c_out, sp_out) = st.remove_chain_at(view_ref, p, pos);
                                st.add_chain(view_ref, p, c_in, sp_in);
                                st.p_eval[p] = eval_patrol_hk(
                                    prob,
                                    p,
                                    &st.p_spots[p],
                                    mode_idx,
                                    refuel_overhead,
                                    &mut scratch,
                                );
                                let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                let delta = new_sc - cur_sc;
                                if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                    cur_sc = new_sc;
                                    true
                                } else {
                                    let last = st.p_chains[p].len() - 1;
                                    st.remove_chain_at(view_ref, p, last);
                                    st.add_chain(view_ref, p, c_out, sp_out);
                                    st.p_eval[p] = old_ev;
                                    false
                                }
                            } else {
                                // Pure insert
                                st.add_chain(view_ref, p, c_in, sp_in);
                                st.p_eval[p] = eval_patrol_hk(
                                    prob,
                                    p,
                                    &st.p_spots[p],
                                    mode_idx,
                                    refuel_overhead,
                                    &mut scratch,
                                );
                                let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                let delta = new_sc - cur_sc;
                                if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                    cur_sc = new_sc;
                                    true
                                } else {
                                    let last = st.p_chains[p].len() - 1;
                                    st.remove_chain_at(view_ref, p, last);
                                    st.p_eval[p] = old_ev;
                                    false
                                }
                            }
                        } else if !only_full_bonus && ov_cnt > 0 {
                            // Drop one chain from an overloaded patrol to test a clean feasible basin
                            let p = ov_ps[rng.rand_int(ov_cnt)];
                            let pos = rng.rand_int(st.p_chains[p].len());
                            let old_ev = st.p_eval[p];
                            let (c_out, sp_out) = st.remove_chain_at(view_ref, p, pos);
                            st.p_eval[p] = eval_patrol_hk(
                                prob,
                                p,
                                &st.p_spots[p],
                                mode_idx,
                                refuel_overhead,
                                &mut scratch,
                            );
                            let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                            let delta = new_sc - cur_sc;
                            if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                cur_sc = new_sc;
                                true
                            } else {
                                st.add_chain(view_ref, p, c_out, sp_out);
                                st.p_eval[p] = old_ev;
                                false
                            }
                        } else {
                            false
                        }
                    } else if prob.has_multi_spot_chains {
                        // Move 5: GTSP Branch spot switch + cross-patrol migration to nearest patrol
                        let cidx = rng.rand_int(nc);
                        let p1 = st.assign_p[cidx];
                        let sps = &view_ref.chain_spots[cidx];
                        if p1 >= 0 && sps.len() > 1 {
                            let p1u = p1 as usize;
                            let pos1 = st.p_chains[p1u].iter().position(|&x| x == cidx).unwrap();
                            let old_sp = st.p_spots[p1u][pos1];
                            let new_sp = sps[rng.rand_int(sps.len())];
                            if new_sp != old_sp {
                                let new_sc_cell = prob.spot_cell[new_sp as usize];
                                let mut p2u = p1u;
                                if rng.rand_int(100) < 60 {
                                    let mut best_d = INF_DIST;
                                    for cand_p in 0..np {
                                        let d = prob.p_steps(
                                            mode_idx,
                                            prob.agent_cell[prob.patrol_ids[cand_p]],
                                            new_sc_cell,
                                        );
                                        if d < best_d {
                                            best_d = d;
                                            p2u = cand_p;
                                        }
                                    }
                                }
                                if p2u == p1u {
                                    let old_ev1 = st.p_eval[p1u];
                                    st.p_spots[p1u][pos1] = new_sp;
                                    st.assign_s[cidx] = new_sp;
                                    st.p_eval[p1u] = eval_patrol_hk(
                                        prob,
                                        p1u,
                                        &st.p_spots[p1u],
                                        mode_idx,
                                        refuel_overhead,
                                        &mut scratch,
                                    );
                                    let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                    let delta = new_sc - cur_sc;
                                    if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                        cur_sc = new_sc;
                                        true
                                    } else {
                                        st.p_spots[p1u][pos1] = old_sp;
                                        st.assign_s[cidx] = old_sp;
                                        st.p_eval[p1u] = old_ev1;
                                        false
                                    }
                                } else {
                                    let old_ev1 = st.p_eval[p1u];
                                    let old_ev2 = st.p_eval[p2u];
                                    st.remove_chain_at(view_ref, p1u, pos1);
                                    st.add_chain(view_ref, p2u, cidx, new_sp);
                                    st.p_eval[p1u] = eval_patrol_hk(
                                        prob,
                                        p1u,
                                        &st.p_spots[p1u],
                                        mode_idx,
                                        refuel_overhead,
                                        &mut scratch,
                                    );
                                    st.p_eval[p2u] = eval_patrol_hk(
                                        prob,
                                        p2u,
                                        &st.p_spots[p2u],
                                        mode_idx,
                                        refuel_overhead,
                                        &mut scratch,
                                    );
                                    let new_sc = st.score(view, ds, rf_cap, only_full_bonus).0;
                                    let delta = new_sc - cur_sc;
                                    if delta >= 0 || rng.rand_f64() < ((delta as f64) / temp).exp() {
                                        cur_sc = new_sc;
                                        true
                                    } else {
                                        let last2 = st.p_chains[p2u].len() - 1;
                                        st.remove_chain_at(view_ref, p2u, last2);
                                        st.add_chain(view_ref, p1u, cidx, old_sp);
                                        st.p_eval[p1u] = old_ev1;
                                        st.p_eval[p2u] = old_ev2;
                                        false
                                    }
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else if ov_cnt > 0 && np >= 3 && rng.rand_int(100) < 12 {
                        try_guided_ejection_chain(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            only_full_bonus,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        )
                    } else if rng.rand_int(100) < 38 {
                        try_two_patrol_repartition(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            only_full_bonus,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        )
                        .is_some()
                    } else {
                        try_spatial_boundary_move(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            only_full_bonus,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        )
                        .is_some()
                    };

                    if accepted {
                        push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                        push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                        if hk_trace {
                            let (so, _, fo, ro, _, _, _, eff_r, eff_s) = st.resolve_rf_plan(view_ref, ds, rf_cap);
                            if so == 0 && fo == 0 && ro == 0 && st.cov_cnt > diag_slot.3 {
                                diag_slot.3 = st.cov_cnt;
                            }
                            if st.cov_cnt == nc as i32
                                && (so, fo, ro) < (diag_slot.0, diag_slot.1, diag_slot.2)
                            {
                                diag_slot.0 = so;
                                diag_slot.1 = fo;
                                diag_slot.2 = ro;
                                diag_slot.5 = (0..np)
                                    .map(|p| (st.p_spots[p].len(), eff_s[p], eff_r[p]))
                                    .collect();
                            }
                        }
                        if cur_sc > best_sc {
                            best_sc = cur_sc;
                            stag = 0;
                        } else {
                            stag += 1;
                        }
                    } else {
                        stag += 1;
                    }
                }

                // Run Exact Deterministic Multi-Neighborhood VND (`polish_spots_vnd`) on top near-feasible
                // `nc/nc` partitions so 1-moves, 2-swaps, 2^8 boundary bipartitions, and 3-cycles close the final gap!
                let vnd_deadline = vnd_outer_deadline;
                let vnd_seeds: Vec<Vec<Vec<u16>>> = cov_archive
                    .iter()
                    .filter(|s| s.key.1 == nc as i32 && s.key.3 < 100)
                    .take(2)
                    .map(|s| s.p_spots.clone())
                    .collect();
                for seed_spots in vnd_seeds {
                    if Instant::now() >= vnd_deadline {
                        break;
                    }
                    st.p_spots = seed_spots;
                    st.cov_cnt = nc as i32;
                    st.new_match_cnt = view_ref.is_new_match.iter().filter(|&&b| b).count() as i32;
                    for p in 0..np {
                        st.p_eval[p] = eval_patrol_hk(
                            prob,
                            p,
                            &st.p_spots[p],
                            mode_idx,
                            refuel_overhead,
                            &mut scratch,
                        );
                    }
                    if polish_spots_vnd_ext(
                        prob,
                        view_ref,
                        &mut st,
                        mode_idx,
                        refuel_overhead,
                        ds,
                        rf_cap,
                        6,
                        single_ov_split,
                        vnd_deadline,
                        &mut scratch,
                    ) {
                        push_archive(view_ref, &mut archive, &st, ds, rf_cap, prob.num_tankers);
                        push_cov_archive(view_ref, &mut cov_archive, &st, ds, rf_cap, prob.num_tankers);
                        if hk_trace {
                            let (so, _, fo, ro, _, _, _, eff_r, eff_s) = st.resolve_rf_plan(view_ref, ds, rf_cap);
                            if so == 0 && fo == 0 && ro == 0 && st.cov_cnt > diag_slot.3 {
                                diag_slot.3 = st.cov_cnt;
                            }
                            if (so, fo, ro) < (diag_slot.0, diag_slot.1, diag_slot.2) {
                                diag_slot.0 = so;
                                diag_slot.1 = fo;
                                diag_slot.2 = ro;
                                diag_slot.5 = (0..np)
                                    .map(|p| (st.p_spots[p].len(), eff_s[p], eff_r[p]))
                                    .collect();
                            }
                        }
                    }
                }

                // Decode & strictly verify top coverage-first + strict-feasible archive partitions
                let mut eval_snaps: Vec<PartitionSnap> = Vec::with_capacity(7);
                for s in cov_archive.into_iter().take(4).chain(archive.into_iter().take(4)) {
                    if !eval_snaps.iter().any(|e| e.hash == s.hash) {
                        eval_snaps.push(s);
                        if eval_snaps.len() >= 6 {
                            break;
                        }
                    }
                }
                if eval_snaps.is_empty() {
                    eval_snaps.push(PartitionSnap {
                        key: (0, st.cov_cnt, st.new_match_cnt, 0, 0, 0, 0),
                        hash: compute_partition_hash(&st.p_spots),
                        p_spots: st.p_spots.clone(),
                        p_modes: st.p_eval.iter().map(|e| e.best_mode).collect(),
                        p_need_rf: st.p_eval.iter().map(|e| e.need_rf).collect(),
                    });
                }

                let mut ws = DecodeWorkspace::new();
                let mut plan = FlatPlan::default();
                let mut metrics = DecodedMetrics::default();
                for snap in &eval_snaps {
                    // Variants: 0 = default mid_refuel, 1 = +eod_topup, 2 = zero mid_refuel,
                    // 3 = early mid_refuel rescue on truncated patrols,
                    // 4 = staggered early-wave0 + late-wave0 single-tanker dispatch,
                    // 5 = outer-pendulum Held-Karp endpoint orientation for tight next days!
                    let try_variants: &[u8] = if prob.num_tankers > 0 && !prob.is_last_day && prob.next_day_steps <= 72 {
                        &[0, 5, 4, 3, 1, 2]
                    } else if prob.num_tankers > 0 && !prob.is_last_day {
                        &[0, 4, 3, 1, 2]
                    } else if prob.num_tankers > 0 {
                        &[0, 4, 3, 2]
                    } else if !prob.is_last_day && prob.next_day_steps <= 72 {
                        &[0, 5]
                    } else {
                        &[0]
                    };
                    let mut v0_reached = [0u8; MAX_AGENTS];
                    let mut v0_had_trunc = false;
                    for &vmode in try_variants {
                        if vmode == 3 && !v0_had_trunc {
                            continue;
                        }
                        let mut cand = build_candidate_from_snap_ext(
                            prob,
                            snap,
                            vmode == 1,
                            vmode == 5,
                            &mut scratch,
                        );
                        if vmode == 2 {
                            let mut had_rf = false;
                            for p in 0..np {
                                let aid = prob.patrol_ids[p];
                                if cand.mid_refuel[aid][0] >= 0 || cand.mid_refuel[aid][1] >= 0 {
                                    cand.mid_refuel[aid] = [-1, -1];
                                    had_rf = true;
                                }
                            }
                            if !had_rf {
                                continue;
                            }
                        } else if vmode == 4 {
                            if prob.num_tankers != 1 {
                                continue;
                            }
                            let tc0 = prob.agent_cell[prob.tanker_ids[0]];
                            let mut late_cnt = 0usize;
                            let mut near_aid = usize::MAX;
                            let mut near_d = INF_DIST;
                            for p in 0..np {
                                let aid = prob.patrol_ids[p];
                                let r0 = cand.mid_refuel[aid][0];
                                if r0 >= 2 && (r0 as u8) <= cand.len[aid] {
                                    late_cnt += 1;
                                    let c_f = if cand.len[aid] > 0 {
                                        prob.spot_cell[cand.route[aid][0] as usize]
                                    } else {
                                        prob.agent_cell[aid]
                                    };
                                    let d = prob
                                        .t_steps(tc0, prob.agent_cell[aid])
                                        .min(prob.t_steps(tc0, c_f));
                                    if d < near_d {
                                        near_d = d;
                                        near_aid = aid;
                                    }
                                }
                            }
                            if late_cnt < 2 || near_aid == usize::MAX {
                                continue;
                            }
                            let early_pos = if prob.t_steps(tc0, prob.agent_cell[near_aid]) <= 6 {
                                0i16
                            } else {
                                1i16
                            };
                            cand.mid_refuel[near_aid][0] = early_pos;
                            normalize_refuels(&mut cand, near_aid);
                        } else if vmode == 3 {
                            let mut changed_rf = false;
                            for p in 0..np {
                                let aid = prob.patrol_ids[p];
                                if v0_reached[aid] < cand.len[aid] && cand.len[aid] >= 1 {
                                    let cur_rf = cand.mid_refuel[aid][0];
                                    let max_pos = (cand.len[aid] as i16 - 1).max(0);
                                    let new_rf = if cur_rf < 0 {
                                        (v0_reached[aid] as i16).clamp(1.min(max_pos), max_pos)
                                    } else if cur_rf > 1 {
                                        (cur_rf / 2).max(1)
                                    } else {
                                        0
                                    };
                                    if new_rf != cur_rf {
                                        cand.mid_refuel[aid][0] = new_rf;
                                        normalize_refuels(&mut cand, aid);
                                        changed_rf = true;
                                    }
                                }
                            }
                            if !changed_rf {
                                continue;
                            }
                        }
                        decode_and_score(prob, &cand, &mut ws, &mut plan, &mut metrics);
                        if vmode == 0 {
                            v0_reached = metrics.reached_len;
                            for p in 0..np {
                                let aid = prob.patrol_ids[p];
                                if metrics.reached_len[aid] < cand.len[aid] {
                                    v0_had_trunc = true;
                                }
                            }
                        }
                        if !metrics.valid {
                            continue;
                        }
                        let tr = simulate_day_trace(
                            &prob.grid,
                            prob.day_steps,
                            prob.fuel_limit,
                            prob.num_spots,
                            prob.num_agents,
                            &prob.cell_spot[..prob.grid.n],
                            &prob.spot_chain[..prob.num_spots],
                            &prob.spot_stock[..prob.num_spots],
                            &prob.agent_type[..prob.num_agents],
                            &prob.agent_cell[..prob.num_agents],
                            &prob.agent_fuel[..prob.num_agents],
                            Some(&prob.agent_daily_coll[..prob.num_agents]),
                            &plan,
                            true,
                        );
                        if tr.valid {
                            let sc = canonical_plan_score(prob, &tr);
                            let sig = plan_signature(&plan, prob.num_agents);
                            out_slot.push((sc, tr.daily_chains, sig, plan.clone()));
                        }
                    }
                    // Exhaustive 1-patrol & coupled 2-patrol refuel-anchor sweep if `vmode` left any patrol truncated!
                    if v0_had_trunc && prob.num_tankers > 0 {
                        let base_cand = build_candidate_from_snap_ext(prob, snap, false, false, &mut scratch);
                        let mut trunc_aids = [usize::MAX; MAX_AGENTS];
                        let mut trunc_cnt = 0usize;
                        let mut rf_aids = [usize::MAX; MAX_AGENTS];
                        let mut rf_cnt = 0usize;
                        for p in 0..np {
                            let aid = prob.patrol_ids[p];
                            if v0_reached[aid] < base_cand.len[aid] {
                                trunc_aids[trunc_cnt] = aid;
                                trunc_cnt += 1;
                            }
                            if base_cand.mid_refuel[aid][0] >= 0 && base_cand.len[aid] >= 1 {
                                rf_aids[rf_cnt] = aid;
                                rf_cnt += 1;
                            }
                        }
                        if trunc_cnt == 1 && base_cand.len[trunc_aids[0]] >= 2 {
                            let trunc_aid = trunc_aids[0];
                            let k_tr = base_cand.len[trunc_aid] as i16;
                            for r_pos in 0..=k_tr {
                                if r_pos == base_cand.mid_refuel[trunc_aid][0] {
                                    continue;
                                }
                                let mut cand_r = base_cand.clone();
                                cand_r.mid_refuel[trunc_aid] = [r_pos, -1];
                                normalize_refuels(&mut cand_r, trunc_aid);
                                decode_and_score(prob, &cand_r, &mut ws, &mut plan, &mut metrics);
                                if !metrics.valid || metrics.reached_len[trunc_aid] < cand_r.len[trunc_aid] {
                                    continue;
                                }
                                let tr = simulate_day_trace(
                                    &prob.grid,
                                    prob.day_steps,
                                    prob.fuel_limit,
                                    prob.num_spots,
                                    prob.num_agents,
                                    &prob.cell_spot[..prob.grid.n],
                                    &prob.spot_chain[..prob.num_spots],
                                    &prob.spot_stock[..prob.num_spots],
                                    &prob.agent_type[..prob.num_agents],
                                    &prob.agent_cell[..prob.num_agents],
                                    &prob.agent_fuel[..prob.num_agents],
                                    Some(&prob.agent_daily_coll[..prob.num_agents]),
                                    &plan,
                                    true,
                                );
                                if tr.valid {
                                    let sc = canonical_plan_score(prob, &tr);
                                    let sig = plan_signature(&plan, prob.num_agents);
                                    out_slot.push((sc, tr.daily_chains, sig, plan.clone()));
                                }
                            }
                        }
                        let pair_opt: Option<(usize, usize)> = if prob.num_tankers == 1 {
                            if trunc_cnt == 2 {
                                Some((trunc_aids[0], trunc_aids[1]))
                            } else if trunc_cnt == 1 {
                                let ta = trunc_aids[0];
                                rf_aids[..rf_cnt]
                                    .iter()
                                    .copied()
                                    .find(|&oa| oa != ta)
                                    .map(|oa| (ta, oa))
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some((a0, a1)) = pair_opt {
                            let k0 = base_cand.len[a0] as i16;
                            let k1 = base_cand.len[a1] as i16;
                            if k0 >= 1 && k1 >= 1 {
                                let dense = (k0 as i32 + 1) * (k1 as i32 + 1) <= 132;
                                let step0 = if !dense && k0 > 6 { 2i16 } else { 1i16 };
                                let step1 = if !dense && k1 > 6 { 2i16 } else { 1i16 };
                                let mut r0 = 0i16;
                                while r0 <= k0 {
                                    let mut r1 = 0i16;
                                    while r1 <= k1 {
                                        let mut cand_r = base_cand.clone();
                                        cand_r.mid_refuel[a0] = [r0, -1];
                                        cand_r.mid_refuel[a1] = [r1, -1];
                                        normalize_refuels(&mut cand_r, a0);
                                        normalize_refuels(&mut cand_r, a1);
                                        decode_and_score(prob, &cand_r, &mut ws, &mut plan, &mut metrics);
                                        if metrics.valid
                                            && metrics.reached_len[a0] >= cand_r.len[a0]
                                            && metrics.reached_len[a1] >= cand_r.len[a1]
                                        {
                                            let tr = simulate_day_trace(
                                                &prob.grid,
                                                prob.day_steps,
                                                prob.fuel_limit,
                                                prob.num_spots,
                                                prob.num_agents,
                                                &prob.cell_spot[..prob.grid.n],
                                                &prob.spot_chain[..prob.num_spots],
                                                &prob.spot_stock[..prob.num_spots],
                                                &prob.agent_type[..prob.num_agents],
                                                &prob.agent_cell[..prob.num_agents],
                                                &prob.agent_fuel[..prob.num_agents],
                                                Some(&prob.agent_daily_coll[..prob.num_agents]),
                                                &plan,
                                                true,
                                            );
                                            if tr.valid {
                                                let sc = canonical_plan_score(prob, &tr);
                                                let sig = plan_signature(&plan, prob.num_agents);
                                                out_slot.push((sc, tr.daily_chains, sig, plan.clone()));
                                            }
                                        }
                                        r1 += step1;
                                    }
                                    r0 += step0;
                                }
                            }
                        }
                    }
                }
                if let Some(best_full_snap) = eval_snaps.iter().find(|s| s.key.1 == nc as i32) {
                    let cand_full = build_candidate_from_snap_ext(prob, best_full_snap, false, false, &mut scratch);
                    *full_slot = Some(((-best_full_snap.key.3, -best_full_snap.key.5, -best_full_snap.key.6), cand_full));
                }
                diag_slot.4 = iter;
            });
        }
    });

    if let Some(out_ref) = best_full_out {
        if let Some((_, best_cand)) = per_thread_full
            .into_iter()
            .flatten()
            .min_by_key(|(k, _)| *k)
        {
            *out_ref = Some(best_cand);
        }
    }

    let best_dec_c = per_thread_out
        .iter()
        .flatten()
        .map(|x| x.1)
        .max()
        .unwrap_or(0);
    if hk_trace {
        let tot_iters: u64 = per_thread_diag.iter().map(|d| d.4).sum();
        let best_feas_cov = per_thread_diag.iter().map(|d| d.3).max().unwrap_or(0);
        if let Some(best_full) = per_thread_diag
            .iter()
            .min_by_key(|d| (d.0, d.1, d.2))
        {
            eprintln!(
                "[hk-trace] day={} ds={} ms={:.1} iters={} feas_cov={}/{} min_32_ov=(s={},f={},rf={}) decoded={}/{} patrols={:?}",
                prob.current_day,
                ds,
                budget_ms,
                tot_iters,
                best_feas_cov,
                nc,
                best_full.0,
                best_full.1,
                best_full.2,
                best_dec_c,
                nc,
                best_full.5
            );
        }
    }

    let mut merged: Vec<(i64, i32, u64, FlatPlan)> = per_thread_out.into_iter().flatten().collect();
    // Reserve top 4 slots for highest daily_chains (so pre-EOD-sweep low-fuel 32/32 plans are NEVER
    // buried behind 31/32 plans before `upgrade_tanker_sweep_and_chase` rescues their EOD fuel!),
    // followed by top canonical_plan_score slots.
    merged.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    let mut unique: Vec<FlatPlan> = Vec::with_capacity(8);
    let mut seen_sigs: Vec<u64> = Vec::with_capacity(8);
    for (_, _, sig, ref p) in &merged {
        if !seen_sigs.contains(sig) {
            seen_sigs.push(*sig);
            unique.push(p.clone());
            if unique.len() >= 4 {
                break;
            }
        }
    }
    merged.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, sig, p) in merged {
        if unique.len() >= 8 {
            break;
        }
        if !seen_sigs.contains(&sig) {
            seen_sigs.push(sig);
            unique.push(p);
        }
    }
    unique
}

/// Fast next-day Held-Karp feasibility probe for solo 2-day rolling-horizon lookahead.
/// Returns `(max_feasible_chains, neg_min_full_step_overflow)` without `decode_and_score` overhead.
pub fn eval_next_day_hk_feasibility(
    prob: &SolverProblem,
    init_state_opt: Option<&CandidateState>,
    budget_ms: f64,
    seed: u64,
    threads: usize,
) -> (i32, i32) {
    if prob.num_patrols < 2 || prob.day_steps <= 0 || prob.apsp_steps.is_empty() || budget_ms <= 1.0
    {
        return (0, -999);
    }
    let view = ActiveProblemView::build(prob);
    if view.nc == 0 {
        return (0, 0);
    }

    let nt = threads.clamp(1, 8);
    let np = prob.num_patrols;
    let nc = view.nc;
    let ds = prob.day_steps;
    let refuel_overhead = if prob.num_tankers == 0 {
        0
    } else if prob.num_tankers == 1 {
        9
    } else {
        6
    };
    let rf_cap = if prob.num_tankers == 0 {
        0
    } else {
        (prob.num_tankers as i32) * ((ds / 15).clamp(2, 6))
    };
    let deadline = Instant::now() + Duration::from_secs_f64(budget_ms / 1000.0);
    let mut results = vec![(0i32, -999i32); nt];

    thread::scope(|scope| {
        for (tid, slot) in results.iter_mut().enumerate() {
            let view_ref = &view;
            scope.spawn(move || {
                let mut rng = SplitMix64::new(
                    seed ^ 0x4C4F_4F4B_484B_3236u64
                        ^ ((tid as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                );
                let mut scratch = HkScratch::new();
                let mode_idx = if prob.num_tankers == 0 {
                    tid & 1
                } else if tid % 4 == 3 {
                    1usize
                } else {
                    0usize
                };
                let seed_tid = match tid % 4 {
                    0 => 0usize,
                    1 => 6usize,
                    2 => 3usize,
                    _ => 1usize,
                };
                let mut st = init_partition_worker(
                    prob,
                    view_ref,
                    init_state_opt,
                    None,
                    seed_tid,
                    mode_idx,
                    refuel_overhead,
                    &mut rng,
                    &mut scratch,
                );
                let (mut cur_sc, s_ov0, f_ov0, rf_ov0, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                let mut best_feas_c = if s_ov0 == 0 && f_ov0 == 0 && rf_ov0 == 0 {
                    st.cov_cnt
                } else {
                    0
                };
                let mut min_full_ov = if st.cov_cnt == nc as i32 {
                    s_ov0 + f_ov0 + rf_ov0 * 16
                } else {
                    999
                };
                let mut best_full_spots: Vec<Vec<u16>> = if st.cov_cnt == nc as i32 {
                    st.p_spots.clone()
                } else {
                    Vec::new()
                };

                let t_start = 180_000.0f64;
                let t_end = 1_500.0f64;
                let mut temp = t_start;
                let start_inst = Instant::now();
                let mut iter = 0u64;

                while best_feas_c < nc as i32 {
                    if (iter & 31) == 0 {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        let frac = (now.duration_since(start_inst).as_secs_f64()
                            / (budget_ms / 1000.0))
                            .clamp(0.0, 1.0);
                        temp = t_start * (t_end / t_start).powf(frac);
                    }
                    iter += 1;

                    let mut ov_ps = [0usize; MAX_AGENTS];
                    let mut ov_cnt = 0usize;
                    for p in 0..np {
                        if st.p_eval[p].eff_steps > ds && !st.p_chains[p].is_empty() {
                            ov_ps[ov_cnt] = p;
                            ov_cnt += 1;
                        }
                    }

                    let roll = rng.rand_int(100);
                    let moved = if roll < 45 {
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 75 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        if st.p_chains[p1].is_empty() {
                            false
                        } else {
                            let mut p2 = rng.rand_int(np - 1);
                            if p2 >= p1 {
                                p2 += 1;
                            }
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let cidx = st.p_chains[p1][pos1];
                            let old_sp = st.p_spots[p1][pos1];
                            let new_sp = best_spot_for_patrol(
                                prob,
                                view_ref,
                                cidx,
                                prob.patrol_ids[p2],
                                &st.p_spots[p2],
                                mode_idx,
                            );
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];
                            st.remove_chain_at(view_ref, p1, pos1);
                            st.add_chain(view_ref, p2, cidx, new_sp);
                            st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, &mut scratch);
                            st.p_eval[p2] = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, &mut scratch);
                            let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                            if new_sc >= cur_sc || rng.rand_f64() < (((new_sc - cur_sc) as f64) / temp).exp() {
                                cur_sc = new_sc;
                                if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                    best_feas_c = st.cov_cnt;
                                }
                                if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                    min_full_ov = s_ov + f_ov + rf_ov * 16;
                                    best_full_spots = st.p_spots.clone();
                                }
                                true
                            } else {
                                let last2 = st.p_chains[p2].len() - 1;
                                st.remove_chain_at(view_ref, p2, last2);
                                st.add_chain(view_ref, p1, cidx, old_sp);
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                false
                            }
                        }
                    } else if roll < 68 {
                        if let Some((s_ov, f_ov, rf_ov)) = try_two_patrol_repartition(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            true,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        ) {
                            if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                best_feas_c = st.cov_cnt;
                            }
                            if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                min_full_ov = s_ov + f_ov + rf_ov * 16;
                                best_full_spots = st.p_spots.clone();
                            }
                            true
                        } else {
                            false
                        }
                    } else if roll < 86 {
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 70 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        let mut p2 = rng.rand_int(np - 1);
                        if p2 >= p1 {
                            p2 += 1;
                        }
                        if st.p_chains[p1].is_empty() || st.p_chains[p2].is_empty() {
                            false
                        } else {
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let pos2 = rng.rand_int(st.p_chains[p2].len());
                            let c1 = st.p_chains[p1][pos1];
                            let s1_old = st.p_spots[p1][pos1];
                            let c2 = st.p_chains[p2][pos2];
                            let s2_old = st.p_spots[p2][pos2];
                            let s1_new = best_spot_for_patrol(prob, view_ref, c1, prob.patrol_ids[p2], &st.p_spots[p2], mode_idx);
                            let s2_new = best_spot_for_patrol(prob, view_ref, c2, prob.patrol_ids[p1], &st.p_spots[p1], mode_idx);
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];
                            st.p_chains[p1][pos1] = c2;
                            st.p_spots[p1][pos1] = s2_new;
                            st.assign_p[c2] = p1 as i8;
                            st.assign_s[c2] = s2_new;
                            st.p_chains[p2][pos2] = c1;
                            st.p_spots[p2][pos2] = s1_new;
                            st.assign_p[c1] = p2 as i8;
                            st.assign_s[c1] = s1_new;
                            st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, &mut scratch);
                            st.p_eval[p2] = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, &mut scratch);
                            let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                            if new_sc >= cur_sc || rng.rand_f64() < (((new_sc - cur_sc) as f64) / temp).exp() {
                                cur_sc = new_sc;
                                if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                    best_feas_c = st.cov_cnt;
                                }
                                if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                    min_full_ov = s_ov + f_ov + rf_ov * 16;
                                    best_full_spots = st.p_spots.clone();
                                }
                                true
                            } else {
                                st.p_chains[p1][pos1] = c1;
                                st.p_spots[p1][pos1] = s1_old;
                                st.assign_p[c1] = p1 as i8;
                                st.assign_s[c1] = s1_old;
                                st.p_chains[p2][pos2] = c2;
                                st.p_spots[p2][pos2] = s2_old;
                                st.assign_p[c2] = p2 as i8;
                                st.assign_s[c2] = s2_old;
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                false
                            }
                        }
                    } else if np >= 3 {
                        let p1 = if ov_cnt > 0 && rng.rand_int(100) < 75 {
                            ov_ps[rng.rand_int(ov_cnt)]
                        } else {
                            rng.rand_int(np)
                        };
                        let mut p2 = rng.rand_int(np - 1);
                        if p2 >= p1 {
                            p2 += 1;
                        }
                        let mut p3 = rng.rand_int(np - 2);
                        let (lo, hi) = if p1 < p2 { (p1, p2) } else { (p2, p1) };
                        if p3 >= lo {
                            p3 += 1;
                        }
                        if p3 >= hi {
                            p3 += 1;
                        }
                        if st.p_chains[p1].is_empty() || st.p_chains[p2].is_empty() {
                            false
                        } else {
                            let pos1 = rng.rand_int(st.p_chains[p1].len());
                            let pos2 = rng.rand_int(st.p_chains[p2].len());
                            let c1 = st.p_chains[p1][pos1];
                            let s1_old = st.p_spots[p1][pos1];
                            let c2 = st.p_chains[p2][pos2];
                            let s2_old = st.p_spots[p2][pos2];
                            let s1_new = best_spot_for_patrol(prob, view_ref, c1, prob.patrol_ids[p2], &st.p_spots[p2], mode_idx);
                            let s2_new = best_spot_for_patrol(prob, view_ref, c2, prob.patrol_ids[p3], &st.p_spots[p3], mode_idx);
                            let old_ev1 = st.p_eval[p1];
                            let old_ev2 = st.p_eval[p2];
                            let old_ev3 = st.p_eval[p3];
                            st.remove_chain_at(view_ref, p1, pos1);
                            st.p_chains[p2][pos2] = c1;
                            st.p_spots[p2][pos2] = s1_new;
                            st.assign_p[c1] = p2 as i8;
                            st.assign_s[c1] = s1_new;
                            st.assign_p[c2] = -1;
                            st.cov_cnt -= 1;
                            if view_ref.is_new_match[c2] { st.new_match_cnt -= 1; }
                            st.add_chain(view_ref, p3, c2, s2_new);
                            st.cov_cnt += 1;
                            if view_ref.is_new_match[c1] { st.new_match_cnt += 1; }
                            st.p_eval[p1] = eval_patrol_hk(prob, p1, &st.p_spots[p1], mode_idx, refuel_overhead, &mut scratch);
                            st.p_eval[p2] = eval_patrol_hk(prob, p2, &st.p_spots[p2], mode_idx, refuel_overhead, &mut scratch);
                            st.p_eval[p3] = eval_patrol_hk(prob, p3, &st.p_spots[p3], mode_idx, refuel_overhead, &mut scratch);
                            let (new_sc, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, true);
                            if new_sc >= cur_sc || rng.rand_f64() < (((new_sc - cur_sc) as f64) / temp).exp() {
                                cur_sc = new_sc;
                                if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                    best_feas_c = st.cov_cnt;
                                }
                                if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                    min_full_ov = s_ov + f_ov + rf_ov * 16;
                                    best_full_spots = st.p_spots.clone();
                                }
                                true
                            } else {
                                let last3 = st.p_chains[p3].len() - 1;
                                st.remove_chain_at(view_ref, p3, last3);
                                st.p_chains[p2][pos2] = c2;
                                st.p_spots[p2][pos2] = s2_old;
                                st.assign_p[c2] = p2 as i8;
                                st.assign_s[c2] = s2_old;
                                st.cov_cnt += 1;
                                if view_ref.is_new_match[c2] { st.new_match_cnt += 1; }
                                st.assign_p[c1] = -1;
                                st.cov_cnt -= 1;
                                if view_ref.is_new_match[c1] { st.new_match_cnt -= 1; }
                                st.add_chain(view_ref, p1, c1, s1_old);
                                st.p_eval[p1] = old_ev1;
                                st.p_eval[p2] = old_ev2;
                                st.p_eval[p3] = old_ev3;
                                false
                            }
                        }
                    } else if rng.rand_int(100) < 35 {
                        if let Some((s_ov, f_ov, rf_ov)) = try_two_patrol_repartition(
                            prob,
                            view_ref,
                            &mut st,
                            &ov_ps,
                            ov_cnt,
                            mode_idx,
                            refuel_overhead,
                            ds,
                            rf_cap,
                            true,
                            temp,
                            &mut cur_sc,
                            &mut rng,
                            &mut scratch,
                        ) {
                            if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                                best_feas_c = st.cov_cnt;
                            }
                            if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                                min_full_ov = s_ov + f_ov + rf_ov * 16;
                                best_full_spots = st.p_spots.clone();
                            }
                            true
                        } else {
                            false
                        }
                    } else if let Some((s_ov, f_ov, rf_ov)) = try_spatial_boundary_move(
                        prob,
                        view_ref,
                        &mut st,
                        &ov_ps,
                        ov_cnt,
                        mode_idx,
                        refuel_overhead,
                        ds,
                        rf_cap,
                        true,
                        temp,
                        &mut cur_sc,
                        &mut rng,
                        &mut scratch,
                    ) {
                        if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                            best_feas_c = st.cov_cnt;
                        }
                        if st.cov_cnt == nc as i32 && (s_ov + f_ov + rf_ov * 16) < min_full_ov {
                            min_full_ov = s_ov + f_ov + rf_ov * 16;
                            best_full_spots = st.p_spots.clone();
                        }
                        true
                    } else {
                        false
                    };
                    let _ = moved;
                }
                if best_feas_c < nc as i32 && !best_full_spots.is_empty() {
                    st.p_spots = best_full_spots;
                    st.cov_cnt = st.p_spots.iter().map(|v| v.len() as i32).sum();
                    for p in 0..np {
                        st.p_eval[p] = eval_patrol_hk(prob, p, &st.p_spots[p], mode_idx, refuel_overhead, &mut scratch);
                    }
                    for _ in 0..10 {
                        let (_, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, false);
                        let cur_tot = s_ov + f_ov + rf_ov * 16;
                        if cur_tot == 0 {
                            if st.cov_cnt > best_feas_c {
                                best_feas_c = st.cov_cnt;
                            }
                            break;
                        }
                        let mut best_drop: Option<(i32, usize, usize, PatrolEval)> = None;
                        for p in 0..np {
                            let old_ev = st.p_eval[p];
                            if old_ev.eff_steps <= ds && old_ev.f_over == 0 && (rf_ov == 0 || old_ev.need_rf == 0) {
                                continue;
                            }
                            for pos in 0..st.p_spots[p].len() {
                                let sp_saved = st.p_spots[p].swap_remove(pos);
                                let ev = eval_patrol_hk(prob, p, &st.p_spots[p], mode_idx, refuel_overhead, &mut scratch);
                                if pos < st.p_spots[p].len() {
                                    let last = st.p_spots[p][pos];
                                    st.p_spots[p][pos] = sp_saved;
                                    st.p_spots[p].push(last);
                                } else {
                                    st.p_spots[p].push(sp_saved);
                                }
                                st.p_eval[p] = ev;
                                let (_, ns, nf, nr, _, _, _) = st.score(view_ref, ds, rf_cap, false);
                                st.p_eval[p] = old_ev;
                                let gain = (cur_tot - (ns + nf + nr * 16)) * 100 + (old_ev.eff_steps - ev.eff_steps);
                                if best_drop.as_ref().is_none_or(|b| gain > b.0) {
                                    best_drop = Some((gain, p, pos, ev));
                                }
                            }
                        }
                        if let Some((_, dp, dpos, dev)) = best_drop {
                            st.p_spots[dp].swap_remove(dpos);
                            st.p_eval[dp] = dev;
                            st.cov_cnt -= 1;
                        } else {
                            break;
                        }
                    }
                    let (_, s_ov, f_ov, rf_ov, _, _, _) = st.score(view_ref, ds, rf_cap, false);
                    if s_ov == 0 && f_ov == 0 && rf_ov == 0 && st.cov_cnt > best_feas_c {
                        best_feas_c = st.cov_cnt;
                    }
                }
                *slot = (best_feas_c, -min_full_ov);
            });
        }
    });

    results.into_iter().max().unwrap_or((0, -999))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::BitMask256;
    use crate::wire::parse_match_config;

    fn next_perm(a: &mut [usize]) -> bool {
        if a.len() < 2 {
            return false;
        }
        let mut i = a.len() - 2;
        while a[i] >= a[i + 1] {
            if i == 0 {
                return false;
            }
            i -= 1;
        }
        let mut j = a.len() - 1;
        while a[j] <= a[i] {
            j -= 1;
        }
        a.swap(i, j);
        a[i + 1..].reverse();
        true
    }

    #[test]
    fn test_held_karp_matches_bruteforce_and_packs_valid_plans() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../official/jp/maps/final_m1.json");
        let raw = std::fs::read_to_string(&path).expect("read final_m1.json");
        let jv = crate::json::parse_json(&raw).expect("parse json");
        let cfg = parse_match_config(&jv).expect("parse final_m1.json");
        let road_state = vec![0i32; cfg.num_cells];
        let roles = vec![0, 0, 0, 1, 0, 0, 0]; // PPPTPPP (6P+1T)
        let fuels = vec![cfg.fuel_limit; cfg.num_agents];
        let prob = SolverProblem::from_config(
            &cfg,
            &road_state,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &roles,
            &cfg.agent_starts,
            &fuels,
            1,
            4,
        );

        // 1. Verify exact Held-Karp optimality against all 7! = 5040 permutations
        let aid = prob.patrol_ids[0];
        let spots: Vec<u16> = (0..7).map(|i| (i * 5) as u16).collect();
        let mut scratch = HkScratch::new();
        let (hk_s, hk_f, hk_end, hk_ord) =
            solve_patrol_held_karp(&prob, aid, &spots, 0, true, &mut scratch);
        assert_eq!(hk_ord.len(), spots.len());

        let mut perm: Vec<usize> = (0..spots.len()).collect();
        let mut bf_best = (i32::MAX, i32::MAX);
        loop {
            let mut s = 0i32;
            let mut f = 0i32;
            let mut cur = prob.agent_cell[aid];
            for &idx in &perm {
                let sc = prob.spot_cell[spots[idx] as usize];
                s += prob.p_steps(0, cur, sc);
                f += prob.p_fuel(0, cur, sc);
                cur = sc;
            }
            if (s, f) < bf_best {
                bf_best = (s, f);
            }
            if !next_perm(&mut perm) {
                break;
            }
        }
        assert_eq!((hk_s, hk_f), bf_best, "Held-Karp must match exact brute-force optimum");
        assert_eq!(hk_end, prob.spot_cell[*hk_ord.last().unwrap() as usize]);

        // Verify reconstructed order actually achieves (hk_s, hk_f)
        let mut rec_s = 0i32;
        let mut rec_f = 0i32;
        let mut cur = prob.agent_cell[aid];
        for &sp in &hk_ord {
            let sc = prob.spot_cell[sp as usize];
            rec_s += prob.p_steps(0, cur, sc);
            rec_f += prob.p_fuel(0, cur, sc);
            cur = sc;
        }
        assert_eq!((rec_s, rec_f), bf_best);

        // 2. Verify end-to-end partition packer produces strictly valid high-coverage plans
        let plans = run_held_karp_vrp_pack(&prob, None, 120.0, Some(3_000), 2026, 4);
        assert!(!plans.is_empty(), "HK-VRP must return at least one verified plan");
        let tr = simulate_day_trace(
            &prob.grid,
            prob.day_steps,
            prob.fuel_limit,
            prob.num_spots,
            prob.num_agents,
            &prob.cell_spot[..prob.grid.n],
            &prob.spot_chain[..prob.num_spots],
            &prob.spot_stock[..prob.num_spots],
            &prob.agent_type[..prob.num_agents],
            &prob.agent_cell[..prob.num_agents],
            &prob.agent_fuel[..prob.num_agents],
            None,
            &plans[0],
            true,
        );
        assert!(tr.valid, "Best HK-VRP plan must be strictly valid");
        assert!(
            tr.daily_chains >= 22,
            "Expected >= 22/25 chains on final_m1 Day 1 PPPTPPP, got {}",
            tr.daily_chains
        );
    }

    use crate::solver::ScopedEnvVar;

    #[test]
    fn audit_fix_hk_cache_respects_tour_order() {
        let spots = [1, 4, 6, 12, 18, 22, 25, 32, 35, 39, 43, 46, 52, 56, 59, 62];
        let mut cell_spot = [-1; 64];
        for (spot, &cell) in spots.iter().enumerate() {
            cell_spot[cell as usize] = spot as i32;
        }
        let problem = SolverProblem::from_slices(
            8, 8, 60, 200, 16, 16, 3, 1, 4, &[0; 64], &[0; 64], &cell_spot,
            &spots, &(0..16).collect::<Vec<_>>(), &[1; 16], BitMask256::default(),
            &[0, 0, 0], &[27, 0, 63], &[200; 3], &[BitMask256::default(); 3],
            &[50; 3], None, 2.0, 4.0, 1, 1,
        );
        let mut scratch = HkScratch::new();
        let first = eval_patrol_hk(&problem, 0, &(0..11).collect::<Vec<_>>(), 0, 0, &mut scratch);
        let reordered = [9, 5, 6, 2, 7, 0, 3, 10, 8, 1, 4];
        let cached = eval_patrol_hk(&problem, 0, &reordered, 0, 0, &mut scratch);
        let fresh = eval_patrol_hk(&problem, 0, &reordered, 0, 0, &mut HkScratch::new());
        assert_ne!((first.steps, first.fuel), (fresh.steps, fresh.fuel));
        assert_eq!((cached.steps, cached.fuel), (fresh.steps, fresh.fuel));
    }

    #[test]
    fn test_eval_cache_slot_size_is_64_bytes() {
        assert_eq!(std::mem::size_of::<EvalCacheSlot>(), 64);
    }

    #[test]
    fn test_production_default_single_ov_split_strictly_solo_vn() {
        let _u1 = ScopedEnvVar::remove("HEXUDON_CAND_SINGLE_OV_SPLIT");
        let _u2 = ScopedEnvVar::remove("HEXUDON_DISABLE_VN_COMBO");
        // Production defaults (`is_test_build = false`): ON for solo VN, OFF for multi-team JP or non-matheuristic
        assert!(resolve_single_ov_split_enabled(true, 1, false));
        assert!(!resolve_single_ov_split_enabled(true, 2, false));
        assert!(!resolve_single_ov_split_enabled(true, 10, false));
        assert!(!resolve_single_ov_split_enabled(false, 1, false));
        // Test build defaults (`is_test_build = true`): opt-in so RED-vs-GREEN unit tests stay deterministic
        assert!(!resolve_single_ov_split_enabled(true, 1, true));
        // Clean ablation overrides
        {
            let _dis = ScopedEnvVar::set("HEXUDON_DISABLE_VN_COMBO", "1");
            assert!(!resolve_single_ov_split_enabled(true, 1, false));
        }
        {
            let _off = ScopedEnvVar::set("HEXUDON_CAND_SINGLE_OV_SPLIT", "0");
            assert!(!resolve_single_ov_split_enabled(true, 1, false));
        }
        {
            let _on = ScopedEnvVar::set("HEXUDON_CAND_SINGLE_OV_SPLIT", "1");
            assert!(resolve_single_ov_split_enabled(true, 10, false));
            assert!(resolve_single_ov_split_enabled(true, 1, true));
            assert!(!resolve_single_ov_split_enabled(false, 1, false));
        }
    }

    #[test]
    fn test_single_overload_split_ejection_clears_one_overloaded_patrol_into_two_small_slacks() {
        let w = 20i32;
        let h = 12i32;
        let n = (w * h) as usize;
        let mut terrain = vec![2i32; n];
        let road_state = vec![0i32; n];
        {
            let mut carve = |x: i32, y: i32, t: i32| {
                terrain[(y * w + x) as usize] = t;
            };
            for x in 1..=11 {
                carve(x, 0, 0);
            }
            carve(1, 0, 1);
            for x in 1..=8 {
                carve(x, 3, 0);
            }
            carve(1, 3, 1);
            for y in 0..=5 {
                carve(8, y, 0);
            }
            for x in 8..=13 {
                carve(x, 5, 0);
            }
            carve(12, 0, 0);
            carve(13, 0, 1);
            for y in 1..=5 {
                carve(13, y, 0);
            }
        }

        let cell = |x: i32, y: i32| y * w + x;
        let spot_cells = [
            cell(6, 0),  // 0: sp_0 (P0)
            cell(8, 0),  // 1: s_a  (P1 -> P0)
            cell(8, 3),  // 2: s_b  (P1 -> P2)
            cell(13, 5), // 3: c_core (P1)
            cell(6, 3),  // 4: sp_2 (P2)
        ];
        let mut cell_spot = vec![-1i32; n];
        for (i, &c) in spot_cells.iter().enumerate() {
            cell_spot[c as usize] = i as i32;
        }
        let spot_chain = [0, 1, 2, 3, 4];
        let spot_stock = [2; 5];
        let agent_type = [0, 0, 0];
        let agent_cell = [cell(1, 0), cell(11, 0), cell(1, 3)];
        let agent_fuel = [8, 100, 8];
        let coll = [BitMask256::default(); 3];
        let mut prob = SolverProblem::from_slices(
            w,
            h,
            16,
            100,
            5,
            5,
            3,
            1,
            5,
            &terrain,
            &road_state,
            &cell_spot,
            &spot_cells,
            &spot_chain,
            &spot_stock,
            BitMask256::default(),
            &agent_type,
            &agent_cell,
            &agent_fuel,
            &coll,
            &[16],
            None,
            4.0,
            8.0,
            1,
            1,
        );
        prob.matheuristic_mode = true;
        prob.precompute_apsp(1);

        let view = ActiveProblemView::build(&prob);
        let build_init = |sc: &mut HkScratch| -> PartitionState {
            let mut st = PartitionState::new(3, view.nc);
            for (p, sps) in [&[0u16][..], &[1, 2, 3][..], &[4][..]].into_iter().enumerate() {
                for &sp in sps {
                    let cidx = view.spot_to_cidx[sp as usize] as usize;
                    st.add_chain(&view, p, cidx, sp);
                }
                st.p_eval[p] = eval_patrol_hk(&prob, p, &st.p_spots[p], 0, 0, sc);
            }
            st
        };

        let mut scratch = HkScratch::new();
        let st_init = build_init(&mut scratch);
        assert_eq!(st_init.p_eval[0].eff_steps, 11, "P0 must have 11/16 steps (5 slack)");
        assert_eq!(st_init.p_eval[1].eff_steps, 24, "P1 must have 24/16 steps (+8 overflow)");
        assert_eq!(st_init.p_eval[2].eff_steps, 11, "P2 must have 11/16 steps (5 slack)");

        // 1. Control: with HEXUDON_CAND_SINGLE_OV_SPLIT=0 (even if HEXUDON_VN_COMBO=1), Passes 1-3 stall
        {
            let _combo = ScopedEnvVar::set("HEXUDON_VN_COMBO", "1");
            let _off = ScopedEnvVar::set("HEXUDON_CAND_SINGLE_OV_SPLIT", "0");
            let mut st_off = build_init(&mut scratch);
            let imp_off = polish_spots_vnd(
                &prob,
                &view,
                &mut st_off,
                0,
                0,
                prob.day_steps,
                0,
                6,
                Instant::now() + Duration::from_secs(1),
                &mut scratch,
            );
            assert!(!imp_off, "Passes 1-3 must stall when neither P0 nor P2 has >= 8 slack alone, and =0 override disables single_ov_split");
            assert!(st_off.p_eval.iter().any(|e| e.eff_steps > 16));
        }

        // 2. Enabled: HEXUDON_CAND_SINGLE_OV_SPLIT=1 splits 1 spot to P0 and 1 spot to P2 -> 5/5 chains
        let mut st_on = build_init(&mut scratch);
        let imp_on = {
            let _on = ScopedEnvVar::set("HEXUDON_CAND_SINGLE_OV_SPLIT", "1");
            polish_spots_vnd(
                &prob,
                &view,
                &mut st_on,
                0,
                0,
                prob.day_steps,
                0,
                6,
                Instant::now() + Duration::from_secs(1),
                &mut scratch,
            )
        };
        assert!(imp_on, "Pass 4 split ejection must improve the stalled ov_cnt==1 partition");
        for p in 0..3 {
            assert!(
                st_on.p_eval[p].eff_steps <= 16 && st_on.p_eval[p].f_over == 0,
                "patrol {p} remained overloaded: steps={} f_over={}",
                st_on.p_eval[p].eff_steps,
                st_on.p_eval[p].f_over
            );
        }
        let snap = PartitionSnap {
            key: (1, st_on.cov_cnt, st_on.new_match_cnt, 0, 0, 0, 0),
            hash: compute_partition_hash(&st_on.p_spots),
            p_spots: st_on.p_spots.clone(),
            p_modes: st_on.p_eval.iter().map(|e| e.best_mode).collect(),
            p_need_rf: st_on.p_eval.iter().map(|e| e.need_rf).collect(),
        };
        let cand = build_candidate_from_snap_ext(&prob, &snap, false, false, &mut scratch);
        let mut ws = DecodeWorkspace::new();
        let mut plan = FlatPlan::default();
        let mut metrics = DecodedMetrics::default();
        decode_and_score(&prob, &cand, &mut ws, &mut plan, &mut metrics);
        let tr = crate::polish::simulate_prob_trace(&prob, &plan);
        assert!(tr.valid);
        assert_eq!(tr.daily_chains, 5);
    }

    #[test]
    fn test_single_overload_three_hop_vnd_chain_clears_distant_slack() {
        let w = 32i32;
        let h = 8i32;
        let n = (w * h) as usize;
        let terrain = vec![0i32; n];
        let road_state = vec![0i32; n];
        let cell = |x: i32, y: i32| y * w + x;
        let spot_cells = [
            cell(4, 2),  // 0: P0 core
            cell(10, 2), // 1: P0 -> P1
            cell(20, 2), // 2: P1 -> P2
            cell(30, 2), // 3: P2 -> P3
            cell(30, 6), // 4: P3 core
        ];
        let mut cell_spot = vec![-1i32; n];
        for (i, &c) in spot_cells.iter().enumerate() {
            cell_spot[c as usize] = i as i32;
        }
        let spot_chain = [0, 1, 2, 3, 4];
        let spot_stock = [2; 5];
        let agent_type = [0, 0, 0, 0];
        let agent_cell = [cell(0, 2), cell(12, 2), cell(22, 2), cell(30, 4)];
        let agent_fuel = [100; 4];
        let coll = [BitMask256::default(); 4];
        let mut prob = SolverProblem::from_slices(
            w,
            h,
            16,
            100,
            5,
            5,
            4,
            1,
            5,
            &terrain,
            &road_state,
            &cell_spot,
            &spot_cells,
            &spot_chain,
            &spot_stock,
            BitMask256::default(),
            &agent_type,
            &agent_cell,
            &agent_fuel,
            &coll,
            &[16],
            None,
            4.0,
            8.0,
            1,
            1,
        );
        prob.matheuristic_mode = true;
        prob.precompute_apsp(1);

        let view = ActiveProblemView::build(&prob);
        let build_init = |sc: &mut HkScratch| -> PartitionState {
            let mut st = PartitionState::new(4, view.nc);
            for (p, sps) in [&[0u16, 1][..], &[2][..], &[3][..], &[4][..]].into_iter().enumerate() {
                for &sp in sps {
                    let cidx = view.spot_to_cidx[sp as usize] as usize;
                    st.add_chain(&view, p, cidx, sp);
                }
                st.p_eval[p] = eval_patrol_hk(&prob, p, &st.p_spots[p], 0, 0, sc);
            }
            st
        };
        let mut scratch = HkScratch::new();
        {
            let _off = ScopedEnvVar::set("HEXUDON_CAND_SINGLE_OV_SPLIT", "0");
            let mut st_off = build_init(&mut scratch);
            assert!(!polish_spots_vnd(
                &prob,
                &view,
                &mut st_off,
                0,
                0,
                prob.day_steps,
                0,
                6,
                Instant::now() + Duration::from_secs(1),
                &mut scratch,
            ));
        }

        let mut st_on = build_init(&mut scratch);
        {
            let _on = ScopedEnvVar::set("HEXUDON_CAND_SINGLE_OV_SPLIT", "1");
            assert!(polish_spots_vnd(
                &prob,
                &view,
                &mut st_on,
                0,
                0,
                prob.day_steps,
                0,
                6,
                Instant::now() + Duration::from_secs(1),
                &mut scratch,
            ));
        }
        assert!(st_on.p_eval.iter().all(|e| e.eff_steps <= 16));
    }
}
