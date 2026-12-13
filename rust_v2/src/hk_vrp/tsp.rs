use super::*;

#[repr(align(64))]
#[derive(Clone, Copy, Default)]
pub(super) struct EvalCacheSlot {
    pub(super) key: u64,
    pub(super) eval: PatrolEval,
}

const _: () = assert!(std::mem::size_of::<EvalCacheSlot>() == 64);

/// Reusable scratch buffers for exact Held-Karp bitmask TSP (`k <= HK_MAX_K`) + L2 memoization cache.
pub struct HkScratch {
    pub(super) dp_s: Vec<u16>,
    pub(super) dp_f: Vec<u16>,
    pub(super) parent: Vec<u8>,
    pub(super) eval_cache: Vec<EvalCacheSlot>,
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
pub(super) fn first_leg_steps(prob: &SolverProblem, mode_idx: usize, start_c: i32, dst_c: i32) -> i32 {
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

pub(super) fn solve_patrol_held_karp_ext(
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
pub(super) fn solve_patrol_nn_2opt_buf(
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
pub(super) fn solve_patrol_hk_fast(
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
pub(super) fn solve_patrol_nn_2opt(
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
