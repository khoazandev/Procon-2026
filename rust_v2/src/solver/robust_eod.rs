use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::time::Instant;

use crate::grid::{GridInfo, INF_DIST, MAX_AGENTS, MAX_CHAINS, MAX_SPOTS};
use crate::wire::MatchConfig;

/// True on tight bottleneck eves AND on the last two non-final days (`day >= total_days - 2`).
pub(crate) fn is_robust_critical_eve(cfg: &MatchConfig, day: i32) -> bool {
    let total_days = cfg.day_steps.len() as i32;
    if day < 1 || day >= total_days {
        return false;
    }
    super::is_tight_next_day(cfg, day) || day >= (total_days - 2).max(1)
}

/// Per-agent step slack required in the robust slack-certification rollout (`eff_ds = next_ds - N`).
pub(crate) fn effective_step_slack(cfg: &MatchConfig, day: i32, next_ds: i32) -> i32 {
    if cfg.players <= 1 || next_ds <= 1 || !is_robust_critical_eve(cfg, day) {
        return 0;
    }
    4.min(next_ds / 6)
}

/// Per-patrol fuel slack subtracted in the robust pessimistic/slack rollouts.
pub(crate) fn effective_fuel_slack(cfg: &MatchConfig, day: i32) -> i32 {
    if cfg.players <= 1 || cfg.fuel_limit <= 0 {
        return 0;
    }
    let critical = is_robust_critical_eve(cfg, day);
    let low_fuel = cfg.fuel_limit <= 2 * (cfg.width + cfg.height);
    if !critical && !low_fuel {
        return 0;
    }
    if critical {
        (cfg.fuel_limit / 10).clamp(2, 6).min(cfg.fuel_limit / 4)
    } else {
        (cfg.fuel_limit / 20).clamp(1, 4)
    }
}

pub(crate) fn all_busy_roads(cfg: &MatchConfig) -> Vec<i32> {
    (0..cfg.num_cells)
        .map(|c| i32::from(cfg.is_road.get(c).copied().unwrap_or(0) != 0))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EodEval {
    pub brands: i32,
    pub step_slack: i32,
    pub fuel_slack: i32,
}

#[derive(Clone, Debug)]
pub(crate) struct TargetEod {
    pub spots: [usize; MAX_AGENTS],
    pub req_fuels: [i32; MAX_AGENTS],
    pub len: usize,
    pub score: (i32, i32, i32, i32),
}

/// Precomputed exact forward `(steps, fuel)` distances to every spot on a congested next-day grid,
/// supporting fast O(µs) EOD feasibility screening and free-start open-TSP target discovery.
pub(crate) struct CongestedNextDayOracle {
    num_cells: usize,
    num_spots: usize,
    num_chains: usize,
    step_cost: Vec<u8>,
    spot_cell: Vec<i32>,
    spot_chain: Vec<usize>,
    chain_spots: Vec<Vec<usize>>,
    cell_to_spot_step: Vec<i32>,
    cell_to_spot_fuel: Vec<i32>,
    spot_step: Vec<i32>,
    spot_fuel: Vec<i32>,
}

impl CongestedNextDayOracle {
    pub(crate) fn build(cfg: &MatchConfig, road_state: &[i32]) -> Self {
        Self::build_until(cfg, road_state, None)
            .expect("unbounded oracle build cannot time out")
    }

    pub(crate) fn build_until(
        cfg: &MatchConfig,
        road_state: &[i32],
        deadline: Option<Instant>,
    ) -> Option<Self> {
        if deadline.is_some_and(|dl| Instant::now() >= dl) {
            return None;
        }
        let n = cfg.num_cells;
        let ns = cfg
            .num_spots
            .min(cfg.spot_cell.len())
            .min(cfg.spot_chain.len())
            .min(cfg.spot_stock.len())
            .min(MAX_SPOTS);
        let nc = cfg.num_chains.min(MAX_CHAINS);
        let mut padded_roads = Vec::new();
        let roads_slice: &[i32] = if road_state.len() >= n {
            road_state
        } else {
            padded_roads.resize(n, 0);
            padded_roads[..road_state.len()].copy_from_slice(road_state);
            &padded_roads
        };
        let grid = Box::new(GridInfo::new(cfg.width, cfg.height, &cfg.terrain, roads_slice));

        let mut step_cost = vec![0u8; n];
        step_cost.copy_from_slice(&grid.step_cost[..n]);

        let spot_cell = cfg.spot_cell[..ns].to_vec();
        let mut spot_chain = vec![usize::MAX; ns];
        let mut chain_spots = vec![Vec::new(); nc];
        for s in 0..ns {
            let ch = cfg.spot_chain[s];
            let sc = spot_cell[s];
            if ch >= 0
                && (ch as usize) < nc
                && cfg.spot_stock[s] > 0
                && sc >= 0
                && (sc as usize) < n
                && grid.is_pond[sc as usize] == 0
            {
                let chu = ch as usize;
                spot_chain[s] = chu;
                chain_spots[chu].push(s);
            }
        }

        let mut cell_to_spot_step = vec![INF_DIST; n * ns];
        let mut cell_to_spot_fuel = vec![INF_DIST; n * ns];
        let mut ds = vec![INF_DIST; n];
        let mut fs = vec![INF_DIST; n];
        let mut heap: BinaryHeap<Reverse<(i32, i32, usize)>> = BinaryHeap::new();

        // Reverse Dijkstra from each spot: moving u -> v pays step_cost[u] and fuel_cost[u].
        for s in 0..ns {
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                return None;
            }
            let tgt = spot_cell[s];
            if tgt < 0 || (tgt as usize) >= n || grid.is_pond[tgt as usize] != 0 {
                continue;
            }
            let tgt_u = tgt as usize;
            ds.fill(INF_DIST);
            fs.fill(INF_DIST);
            heap.clear();
            ds[tgt_u] = 0;
            fs[tgt_u] = 0;
            heap.push(Reverse((0, 0, tgt_u)));
            while let Some(Reverse((d, f, v))) = heap.pop() {
                if (d, f) > (ds[v], fs[v]) {
                    continue;
                }
                for dir in 0..6 {
                    let nb = grid.neigh[v][dir];
                    if nb < 0 {
                        continue;
                    }
                    let u = nb as usize;
                    if u >= n || grid.is_pond[u] != 0 {
                        continue;
                    }
                    let nd = d + i32::from(grid.step_cost[u]);
                    let nf = f + i32::from(grid.fuel_cost[u]);
                    if (nd, nf) < (ds[u], fs[u]) {
                        ds[u] = nd;
                        fs[u] = nf;
                        heap.push(Reverse((nd, nf, u)));
                    }
                }
            }
            for u in 0..n {
                cell_to_spot_step[u * ns + s] = ds[u];
                cell_to_spot_fuel[u * ns + s] = fs[u];
            }
        }

        let mut spot_step = vec![INF_DIST; ns * ns];
        let mut spot_fuel = vec![INF_DIST; ns * ns];
        for i in 0..ns {
            let ci = spot_cell[i];
            if ci < 0 || (ci as usize) >= n {
                continue;
            }
            let ciu = ci as usize;
            for j in 0..ns {
                spot_step[i * ns + j] = cell_to_spot_step[ciu * ns + j];
                spot_fuel[i * ns + j] = cell_to_spot_fuel[ciu * ns + j];
            }
        }

        Some(Self {
            num_cells: n,
            num_spots: ns,
            num_chains: nc,
            step_cost,
            spot_cell,
            spot_chain,
            chain_spots,
            cell_to_spot_step,
            cell_to_spot_fuel,
            spot_step,
            spot_fuel,
        })
    }

    #[inline]
    fn c2s_step(&self, cell: usize, spot: usize) -> i32 {
        self.cell_to_spot_step[cell * self.num_spots + spot]
    }

    #[inline]
    fn c2s_fuel(&self, cell: usize, spot: usize) -> i32 {
        self.cell_to_spot_fuel[cell * self.num_spots + spot]
    }

    #[inline]
    fn s2s_step(&self, a: usize, b: usize) -> i32 {
        self.spot_step[a * self.num_spots + b]
    }

    #[inline]
    fn s2s_fuel(&self, a: usize, b: usize) -> i32 {
        self.spot_fuel[a * self.num_spots + b]
    }

    fn path_cost_fixed(&self, start_cell: i32, seq: &[usize]) -> (i32, i32) {
        if seq.is_empty() {
            return (0, 0);
        }
        if start_cell < 0 || (start_cell as usize) >= self.num_cells {
            return (INF_DIST, INF_DIST);
        }
        let s0 = seq[0];
        let sc_u = start_cell as usize;
        let (mut d, mut f) = if start_cell == self.spot_cell[s0] {
            let init_s = if self.step_cost[sc_u] >= 2 { 0 } else { 1 };
            (init_s, 0)
        } else {
            (self.c2s_step(sc_u, s0), self.c2s_fuel(sc_u, s0))
        };
        if d >= INF_DIST {
            return (INF_DIST, INF_DIST);
        }
        for pair in seq.windows(2) {
            let ld = self.s2s_step(pair[0], pair[1]);
            if ld >= INF_DIST {
                return (INF_DIST, INF_DIST);
            }
            d += ld;
            f += self.s2s_fuel(pair[0], pair[1]);
        }
        (d, f)
    }

    fn path_cost_free(&self, seq: &[usize]) -> (i32, i32) {
        if seq.is_empty() {
            return (0, 0);
        }
        let fwd = self.path_cost_fixed(self.spot_cell[seq[0]], seq);
        if seq.len() == 1 {
            return fwd;
        }
        // Reverse traversal starting at seq.last()
        let last = seq[seq.len() - 1];
        let lc = self.spot_cell[last];
        if lc < 0 || (lc as usize) >= self.num_cells {
            return fwd;
        }
        let mut bd = if self.step_cost[lc as usize] >= 2 { 0 } else { 1 };
        let mut bf = 0i32;
        for i in (1..seq.len()).rev() {
            let ld = self.s2s_step(seq[i], seq[i - 1]);
            if ld >= INF_DIST {
                return fwd;
            }
            bd += ld;
            bf += self.s2s_fuel(seq[i], seq[i - 1]);
        }
        if (bd, bf) < fwd {
            (bd, bf)
        } else {
            fwd
        }
    }

    fn two_opt_fixed(
        &self,
        start_cell: i32,
        seq: &mut [usize],
        cap_fuel: i32,
        deadline: Option<Instant>,
    ) {
        let len = seq.len();
        if len <= 2 {
            return;
        }
        let rank = |c: (i32, i32)| -> (i32, i32, i32) { ((c.1 - cap_fuel).max(0), c.0, c.1) };
        let mut cur_rank = rank(self.path_cost_fixed(start_cell, seq));
        for _ in 0..16 {
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                break;
            }
            let mut improved = false;
            for i in 0..len {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return;
                }
                for j in (i + 1)..len {
                    seq[i..=j].reverse();
                    let cand = self.path_cost_fixed(start_cell, seq);
                    if cand.0 < INF_DIST {
                        let cand_rank = rank(cand);
                        if cand_rank < cur_rank {
                            cur_rank = cand_rank;
                            improved = true;
                            continue;
                        }
                    }
                    seq[i..=j].reverse();
                }
            }
            if !improved {
                break;
            }
        }
    }

    fn two_opt_free(&self, seq: &mut Vec<usize>, deadline: Option<Instant>) {
        let len = seq.len();
        if len <= 2 {
            return;
        }
        let mut cur = self.path_cost_free(seq);
        for _ in 0..16 {
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                break;
            }
            let mut improved = false;
            for i in 0..len {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return;
                }
                for j in (i + 1)..len {
                    seq[i..=j].reverse();
                    let cand = self.path_cost_free(seq);
                    if cand < cur {
                        cur = cand;
                        improved = true;
                    } else {
                        seq[i..=j].reverse();
                    }
                }
            }
            if !improved {
                'reloc: for i in 0..len {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        return;
                    }
                    let elem = seq.remove(i);
                    for j in 0..len {
                        if j == i {
                            continue;
                        }
                        seq.insert(j, elem);
                        let cand = self.path_cost_free(seq);
                        if cand < cur {
                            cur = cand;
                            improved = true;
                            break 'reloc;
                        }
                        seq.remove(j);
                    }
                    seq.insert(i, elem);
                }
            }
            if !improved {
                break;
            }
        }
    }

    /// Evaluates an EOD patrol configuration `(p_cells, p_fuels)` under this congested grid
    /// with per-agent step budget `cap_steps` and per-patrol fuel margin `fuel_slack`.
    pub(crate) fn eval_eod_state(
        &self,
        p_cells: &[i32],
        p_fuels: &[i32],
        cap_steps: i32,
        fuel_slack: i32,
    ) -> EodEval {
        self.eval_eod_state_until(p_cells, p_fuels, cap_steps, fuel_slack, None)
            .unwrap_or(EodEval {
                brands: 0,
                step_slack: 0,
                fuel_slack: 0,
            })
    }

    /// Evaluates an EOD patrol configuration `(p_cells, p_fuels)`, returning `None` if `deadline`
    /// expires before evaluation completes.
    pub(crate) fn eval_eod_state_until(
        &self,
        p_cells: &[i32],
        p_fuels: &[i32],
        cap_steps: i32,
        fuel_slack: i32,
        deadline: Option<Instant>,
    ) -> Option<EodEval> {
        if deadline.is_some_and(|dl| Instant::now() >= dl) {
            return None;
        }
        let np = p_cells.len().min(p_fuels.len()).min(MAX_AGENTS);
        if np == 0 || self.num_chains == 0 || self.num_spots == 0 || cap_steps <= 0 {
            return Some(EodEval {
                brands: 0,
                step_slack: 0,
                fuel_slack: 0,
            });
        }
        let mut cap_f = [0i32; MAX_AGENTS];
        for p in 0..np {
            cap_f[p] = (p_fuels[p] - fuel_slack).max(0);
        }

        let mut best = EodEval {
            brands: -1,
            step_slack: i32::MIN,
            fuel_slack: i32::MIN,
        };
        let mut cand_buf: Vec<usize> = Vec::with_capacity(self.num_chains + 2);
        let mut r1_buf: Vec<usize> = Vec::with_capacity(self.num_chains + 2);
        let mut r2_buf: Vec<usize> = Vec::with_capacity(self.num_chains + 2);

        for mode in 0..2u8 {
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                return None;
            }
            let mut routes: Vec<Vec<usize>> = (0..np).map(|_| Vec::new()).collect();
            let mut covered = [false; MAX_CHAINS];
            let mut covered_cnt = 0i32;

            // Cover any brand where a patrol already starts directly on its spot.
            for p in 0..np {
                let c0 = p_cells[p];
                if c0 < 0 || (c0 as usize) >= self.num_cells {
                    continue;
                }
                for s in 0..self.num_spots {
                    if self.spot_cell[s] == c0 {
                        let ch = self.spot_chain[s];
                        if ch < self.num_chains && !covered[ch] {
                            let init_s = if self.step_cost[c0 as usize] >= 2 { 0 } else { 1 };
                            if init_s <= cap_steps {
                                routes[p].push(s);
                                covered[ch] = true;
                                covered_cnt += 1;
                                break;
                            }
                        }
                    }
                }
            }

            // Constructive balanced open-TSP brand insertion.
            loop {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return None;
                }
                let mut cur_costs = [(0i32, 0i32); MAX_AGENTS];
                for p in 0..np {
                    cur_costs[p] = self.path_cost_fixed(p_cells[p], &routes[p]);
                }
                let mut pick: Option<((i32, i32, i32), usize, usize, usize, usize)> = None;
                for ch in 0..self.num_chains {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        return None;
                    }
                    if covered[ch] || self.chain_spots[ch].is_empty() {
                        continue;
                    }
                    let mut best0: Option<((i32, i32, i32), usize, usize, usize)> = None;
                    let mut second_score = i32::MAX;
                    for &s in &self.chain_spots[ch] {
                        for p in 0..np {
                            let rlen = routes[p].len();
                            for pos in 0..=rlen {
                                cand_buf.clear();
                                cand_buf.extend_from_slice(&routes[p][..pos]);
                                cand_buf.push(s);
                                cand_buf.extend_from_slice(&routes[p][pos..]);
                                let (nd, nf) = self.path_cost_fixed(p_cells[p], &cand_buf);
                                if nd <= cap_steps && nf <= cap_f[p] {
                                    let sc = nd * 3 + (nd - cur_costs[p].0) * 2;
                                    let ord = (sc, nd, nf);
                                    if best0.is_none_or(|b| ord < b.0) {
                                        if let Some(prev) = best0 {
                                            if prev.0 .0 < second_score {
                                                second_score = prev.0 .0;
                                            }
                                        }
                                        best0 = Some((ord, p, pos, s));
                                    } else if sc < second_score {
                                        second_score = sc;
                                    }
                                }
                            }
                        }
                    }
                    let Some(((sc0, nd0, _), p0, pos0, s0)) = best0 else {
                        continue;
                    };
                    let key = if mode == 0 {
                        let regret = if second_score == i32::MAX {
                            1_000
                        } else {
                            second_score - sc0
                        };
                        (-regret, -nd0, sc0)
                    } else {
                        (-nd0, sc0, 0)
                    };
                    if pick.is_none_or(|cur_p| key < cur_p.0) {
                        pick = Some((key, ch, p0, pos0, s0));
                    }
                }
                let Some((_, ch, p, pos, s)) = pick else {
                    break;
                };
                routes[p].insert(pos, s);
                self.two_opt_fixed(p_cells[p], &mut routes[p], cap_f[p], deadline);
                covered[ch] = true;
                covered_cnt += 1;
            }

            // Local search: reduce makespan and insert any remaining uncovered brands.
            for _ in 0..20 {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return None;
                }
                let mut costs = [(0i32, 0i32); MAX_AGENTS];
                let mut mk = 0i32;
                let mut tot = 0i32;
                let mut p_max = 0usize;
                for p in 0..np {
                    costs[p] = self.path_cost_fixed(p_cells[p], &routes[p]);
                    tot += costs[p].0;
                    if costs[p].0 > mk || (costs[p].0 == mk && costs[p].1 > costs[p_max].1) {
                        mk = costs[p].0;
                        p_max = p;
                    }
                }
                let mut improved = false;

                // 1. Insert any uncovered brand if space opened up.
                if (covered_cnt as usize) < self.num_chains {
                    for ch in 0..self.num_chains {
                        if deadline.is_some_and(|dl| Instant::now() >= dl) {
                            return None;
                        }
                        if covered[ch] || self.chain_spots[ch].is_empty() {
                            continue;
                        }
                        let mut best_ins: Option<((i32, i32), usize, usize, usize)> = None;
                        for &s in &self.chain_spots[ch] {
                            for p in 0..np {
                                for pos in 0..=routes[p].len() {
                                    cand_buf.clear();
                                    cand_buf.extend_from_slice(&routes[p][..pos]);
                                    cand_buf.push(s);
                                    cand_buf.extend_from_slice(&routes[p][pos..]);
                                    let (nd, nf) = self.path_cost_fixed(p_cells[p], &cand_buf);
                                    if nd <= cap_steps
                                        && nf <= cap_f[p]
                                        && best_ins.is_none_or(|b| (nd, nf) < b.0)
                                    {
                                        best_ins = Some(((nd, nf), p, pos, s));
                                    }
                                }
                            }
                        }
                        if let Some((_, p, pos, s)) = best_ins {
                            routes[p].insert(pos, s);
                            self.two_opt_fixed(p_cells[p], &mut routes[p], cap_f[p], deadline);
                            covered[ch] = true;
                            covered_cnt += 1;
                            improved = true;
                            break;
                        }
                    }
                }
                if improved {
                    continue;
                }

                // 2. Relocate a spot from bottleneck patrol p_max (also trying sibling spots of same brand).
                'reloc_outer: for idx in 0..routes[p_max].len() {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        return None;
                    }
                    let sp = routes[p_max][idx];
                    let ch = self.spot_chain[sp];
                    if ch >= self.num_chains {
                        continue;
                    }
                    r1_buf.clear();
                    r1_buf.extend_from_slice(&routes[p_max][..idx]);
                    r1_buf.extend_from_slice(&routes[p_max][idx + 1..]);
                    self.two_opt_fixed(p_cells[p_max], &mut r1_buf, cap_f[p_max], deadline);
                    let c1 = self.path_cost_fixed(p_cells[p_max], &r1_buf);
                    let r1_feasible = c1.0 <= cap_steps && c1.1 <= cap_f[p_max];

                    for &alt_sp in &self.chain_spots[ch] {
                        if deadline.is_some_and(|dl| Instant::now() >= dl) {
                            return None;
                        }
                        for p2 in 0..np {
                            if p2 == p_max {
                                if alt_sp == sp {
                                    continue;
                                }
                                cand_buf.clear();
                                cand_buf.extend_from_slice(&routes[p_max]);
                                cand_buf[idx] = alt_sp;
                                self.two_opt_fixed(
                                    p_cells[p_max],
                                    &mut cand_buf,
                                    cap_f[p_max],
                                    deadline,
                                );
                                let cr = self.path_cost_fixed(p_cells[p_max], &cand_buf);
                                if cr.0 <= cap_steps && cr.1 <= cap_f[p_max] {
                                    let mut nmk = cr.0;
                                    for p in 0..np {
                                        if p != p_max && costs[p].0 > nmk {
                                            nmk = costs[p].0;
                                        }
                                    }
                                    let ntot = tot - costs[p_max].0 + cr.0;
                                    if (nmk, ntot) < (mk, tot) {
                                        routes[p_max].clear();
                                        routes[p_max].extend_from_slice(&cand_buf);
                                        improved = true;
                                        break 'reloc_outer;
                                    }
                                }
                            } else {
                                if !r1_feasible {
                                    continue;
                                }
                                let mut best_pos: Option<((i32, i32), usize)> = None;
                                for pos in 0..=routes[p2].len() {
                                    cand_buf.clear();
                                    cand_buf.extend_from_slice(&routes[p2][..pos]);
                                    cand_buf.push(alt_sp);
                                    cand_buf.extend_from_slice(&routes[p2][pos..]);
                                    let c2 = self.path_cost_fixed(p_cells[p2], &cand_buf);
                                    if c2.0 <= cap_steps
                                        && c2.1 <= cap_f[p2]
                                        && best_pos.is_none_or(|b| c2 < b.0)
                                    {
                                        best_pos = Some((c2, pos));
                                    }
                                }
                                if let Some((_, pos)) = best_pos {
                                    r2_buf.clear();
                                    r2_buf.extend_from_slice(&routes[p2][..pos]);
                                    r2_buf.push(alt_sp);
                                    r2_buf.extend_from_slice(&routes[p2][pos..]);
                                    self.two_opt_fixed(
                                        p_cells[p2],
                                        &mut r2_buf,
                                        cap_f[p2],
                                        deadline,
                                    );
                                    let c2 = self.path_cost_fixed(p_cells[p2], &r2_buf);
                                    if c2.0 <= cap_steps && c2.1 <= cap_f[p2] {
                                        let mut nmk = c1.0.max(c2.0);
                                        for p in 0..np {
                                            if p != p_max && p != p2 && costs[p].0 > nmk {
                                                nmk = costs[p].0;
                                            }
                                        }
                                        let ntot = tot - costs[p_max].0 - costs[p2].0 + c1.0 + c2.0;
                                        if (nmk, ntot) < (mk, tot) {
                                            routes[p_max].clear();
                                            routes[p_max].extend_from_slice(&r1_buf);
                                            routes[p2].clear();
                                            routes[p2].extend_from_slice(&r2_buf);
                                            improved = true;
                                            break 'reloc_outer;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if improved {
                    continue;
                }

                // 3. Swap one spot between bottleneck patrol p_max and another patrol p2.
                'swap_outer: for idx1 in 0..routes[p_max].len() {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        return None;
                    }
                    let s1 = routes[p_max][idx1];
                    for p2 in 0..np {
                        if p2 == p_max {
                            continue;
                        }
                        if deadline.is_some_and(|dl| Instant::now() >= dl) {
                            return None;
                        }
                        for idx2 in 0..routes[p2].len() {
                            let s2 = routes[p2][idx2];
                            r1_buf.clear();
                            r1_buf.extend_from_slice(&routes[p_max]);
                            r1_buf[idx1] = s2;
                            self.two_opt_fixed(
                                p_cells[p_max],
                                &mut r1_buf,
                                cap_f[p_max],
                                deadline,
                            );
                            let c1 = self.path_cost_fixed(p_cells[p_max], &r1_buf);
                            if c1.0 > mk || c1.0 > cap_steps || c1.1 > cap_f[p_max] {
                                continue;
                            }
                            r2_buf.clear();
                            r2_buf.extend_from_slice(&routes[p2]);
                            r2_buf[idx2] = s1;
                            self.two_opt_fixed(p_cells[p2], &mut r2_buf, cap_f[p2], deadline);
                            let c2 = self.path_cost_fixed(p_cells[p2], &r2_buf);
                            if c2.0 > cap_steps || c2.1 > cap_f[p2] {
                                continue;
                            }
                            let mut nmk = c1.0.max(c2.0);
                            for p in 0..np {
                                if p != p_max && p != p2 && costs[p].0 > nmk {
                                    nmk = costs[p].0;
                                }
                            }
                            let ntot = tot - costs[p_max].0 - costs[p2].0 + c1.0 + c2.0;
                            if (nmk, ntot) < (mk, tot) {
                                routes[p_max].clear();
                                routes[p_max].extend_from_slice(&r1_buf);
                                routes[p2].clear();
                                routes[p2].extend_from_slice(&r2_buf);
                                improved = true;
                                break 'swap_outer;
                            }
                        }
                    }
                }
                if !improved {
                    break;
                }
            }

            let mut mk = 0i32;
            let mut min_fm = i32::MAX;
            for p in 0..np {
                let (d, f) = self.path_cost_fixed(p_cells[p], &routes[p]);
                if d > mk {
                    mk = d;
                }
                let fm = cap_f[p] - f;
                if fm < min_fm {
                    min_fm = fm;
                }
            }
            let ev = EodEval {
                brands: covered_cnt,
                step_slack: (cap_steps - mk).max(0),
                fuel_slack: if min_fm == i32::MAX { 0 } else { min_fm },
            };
            if (ev.brands, ev.step_slack, ev.fuel_slack)
                > (best.brands, best.step_slack, best.fuel_slack)
            {
                best = ev;
            }
        }
        Some(best)
    }

    fn free_start_partitions(
        &self,
        np: usize,
        n_restarts: usize,
        deadline: Instant,
    ) -> Vec<((i32, i32, i32), Vec<Vec<usize>>, Vec<i32>)> {
        let mut active_spots = Vec::new();
        for s in 0..self.num_spots {
            if self.spot_chain[s] < self.num_chains {
                active_spots.push(s);
            }
        }
        if np == 0 || active_spots.is_empty() || self.num_chains == 0 {
            return Vec::new();
        }
        let mut distinct: Vec<((i32, i32, i32), Vec<Vec<usize>>, Vec<i32>, Vec<Vec<usize>>)> =
            Vec::new();
        let mut cand_buf: Vec<usize> = Vec::with_capacity(self.num_chains + 2);
        let mut r1_buf: Vec<usize> = Vec::with_capacity(self.num_chains + 2);
        let mut r2_buf: Vec<usize> = Vec::with_capacity(self.num_chains + 2);

        for seed in 0..n_restarts {
            if Instant::now() >= deadline {
                break;
            }
            let s0 = active_spots[(seed * 7) % active_spots.len()];
            let mut seeds = vec![s0];
            let mut used_ch = [false; MAX_CHAINS];
            used_ch[self.spot_chain[s0]] = true;
            while seeds.len() < np {
                if Instant::now() >= deadline {
                    break;
                }
                let mut best_s = None;
                let mut best_d = -1i32;
                for &s in &active_spots {
                    if used_ch[self.spot_chain[s]] {
                        continue;
                    }
                    let md = seeds
                        .iter()
                        .map(|&x| self.s2s_step(s, x))
                        .min()
                        .unwrap_or(INF_DIST);
                    if md > best_d {
                        best_d = md;
                        best_s = Some(s);
                    }
                }
                let Some(bs) = best_s else { break };
                seeds.push(bs);
                used_ch[self.spot_chain[bs]] = true;
            }
            if seeds.len() < np {
                break;
            }

            let mut routes: Vec<Vec<usize>> = seeds.iter().map(|&s| vec![s]).collect();

            // Regret-balanced free-start insertion.
            let mut timed_out = false;
            loop {
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
                let mut pick: Option<((i32, i32, i32), usize, usize, usize, usize)> = None;
                for ch in 0..self.num_chains {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        break;
                    }
                    if used_ch[ch] || self.chain_spots[ch].is_empty() {
                        continue;
                    }
                    let mut best0: Option<((i32, i32, i32), usize, usize, usize)> = None;
                    let mut second_score = i32::MAX;
                    for &s in &self.chain_spots[ch] {
                        for p in 0..np {
                            let old_d = self.path_cost_free(&routes[p]).0;
                            for pos in 0..=routes[p].len() {
                                cand_buf.clear();
                                cand_buf.extend_from_slice(&routes[p][..pos]);
                                cand_buf.push(s);
                                cand_buf.extend_from_slice(&routes[p][pos..]);
                                let (nd, nf) = self.path_cost_free(&cand_buf);
                                if nd >= INF_DIST {
                                    continue;
                                }
                                let sc = nd * 3 + (nd - old_d) * 2;
                                let ord = (sc, nd, nf);
                                if best0.is_none_or(|b| ord < b.0) {
                                    if let Some(prev) = best0 {
                                        if prev.0 .0 < second_score {
                                            second_score = prev.0 .0;
                                        }
                                    }
                                    best0 = Some((ord, p, pos, s));
                                } else if sc < second_score {
                                    second_score = sc;
                                }
                            }
                        }
                    }
                    let Some(((sc0, nd0, _), p0, pos0, s0)) = best0 else {
                        continue;
                    };
                    let regret = if second_score == i32::MAX {
                        1_000
                    } else {
                        second_score - sc0
                    };
                    let key = (-regret, -nd0, sc0);
                    if pick.is_none_or(|cur_p| key < cur_p.0) {
                        pick = Some((key, ch, p0, pos0, s0));
                    }
                }
                if timed_out {
                    break;
                }
                let Some((_, ch, p, pos, s)) = pick else {
                    break;
                };
                routes[p].insert(pos, s);
                used_ch[ch] = true;
            }
            if timed_out {
                break;
            }

            for r in &mut routes {
                if Instant::now() >= deadline {
                    break;
                }
                self.two_opt_free(r, Some(deadline));
            }

            // Local search minimizing (makespan, sum_steps).
            for _ in 0..32 {
                if Instant::now() >= deadline {
                    break;
                }
                let mut costs = [(0i32, 0i32); MAX_AGENTS];
                let mut mk = 0i32;
                let mut tot = 0i32;
                let mut p_max = 0usize;
                for p in 0..np {
                    costs[p] = self.path_cost_free(&routes[p]);
                    tot = tot.saturating_add(costs[p].0);
                    if costs[p].0 > mk || (costs[p].0 == mk && costs[p].1 > costs[p_max].1) {
                        mk = costs[p].0;
                        p_max = p;
                    }
                }
                let mut improved = false;

                if routes[p_max].len() >= 2 {
                    'reloc: for idx in 0..routes[p_max].len() {
                        if Instant::now() >= deadline {
                            break 'reloc;
                        }
                        let sp = routes[p_max][idx];
                        let ch = self.spot_chain[sp];
                        if ch >= self.num_chains {
                            continue;
                        }
                        r1_buf.clear();
                        r1_buf.extend_from_slice(&routes[p_max][..idx]);
                        r1_buf.extend_from_slice(&routes[p_max][idx + 1..]);
                        self.two_opt_free(&mut r1_buf, Some(deadline));
                        let c1 = self.path_cost_free(&r1_buf);

                        for &alt_sp in &self.chain_spots[ch] {
                            if Instant::now() >= deadline {
                                break 'reloc;
                            }
                            for p2 in 0..np {
                                if p2 == p_max {
                                    if alt_sp == sp {
                                        continue;
                                    }
                                    cand_buf.clear();
                                    cand_buf.extend_from_slice(&routes[p_max]);
                                    cand_buf[idx] = alt_sp;
                                    self.two_opt_free(&mut cand_buf, Some(deadline));
                                    let cr = self.path_cost_free(&cand_buf);
                                    if cr.0 >= INF_DIST {
                                        continue;
                                    }
                                    let mut nmk = cr.0;
                                    for p in 0..np {
                                        if p != p_max && costs[p].0 > nmk {
                                            nmk = costs[p].0;
                                        }
                                    }
                                    let ntot = tot - costs[p_max].0 + cr.0;
                                    if (nmk, ntot) < (mk, tot) {
                                        routes[p_max].clear();
                                        routes[p_max].extend_from_slice(&cand_buf);
                                        improved = true;
                                        break 'reloc;
                                    }
                                } else {
                                    let mut best_pos: Option<((i32, i32), usize)> = None;
                                    for pos in 0..=routes[p2].len() {
                                        cand_buf.clear();
                                        cand_buf.extend_from_slice(&routes[p2][..pos]);
                                        cand_buf.push(alt_sp);
                                        cand_buf.extend_from_slice(&routes[p2][pos..]);
                                        let c2 = self.path_cost_free(&cand_buf);
                                        if c2.0 < INF_DIST && best_pos.is_none_or(|b| c2 < b.0) {
                                            best_pos = Some((c2, pos));
                                        }
                                    }
                                    if let Some((_, pos)) = best_pos {
                                        r2_buf.clear();
                                        r2_buf.extend_from_slice(&routes[p2][..pos]);
                                        r2_buf.push(alt_sp);
                                        r2_buf.extend_from_slice(&routes[p2][pos..]);
                                        self.two_opt_free(&mut r2_buf, Some(deadline));
                                        let c2 = self.path_cost_free(&r2_buf);
                                        if c1.0 >= INF_DIST || c2.0 >= INF_DIST {
                                            continue;
                                        }
                                        let mut nmk = c1.0.max(c2.0);
                                        for p in 0..np {
                                            if p != p_max && p != p2 && costs[p].0 > nmk {
                                                nmk = costs[p].0;
                                            }
                                        }
                                        let ntot = tot - costs[p_max].0 - costs[p2].0 + c1.0 + c2.0;
                                        if (nmk, ntot) < (mk, tot) {
                                            routes[p_max].clear();
                                            routes[p_max].extend_from_slice(&r1_buf);
                                            routes[p2].clear();
                                            routes[p2].extend_from_slice(&r2_buf);
                                            improved = true;
                                            break 'reloc;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if improved {
                    continue;
                }

                'swap: for idx1 in 0..routes[p_max].len() {
                    if Instant::now() >= deadline {
                        break 'swap;
                    }
                    let s1 = routes[p_max][idx1];
                    for p2 in 0..np {
                        if p2 == p_max {
                            continue;
                        }
                        if Instant::now() >= deadline {
                            break 'swap;
                        }
                        for idx2 in 0..routes[p2].len() {
                            let s2 = routes[p2][idx2];
                            r1_buf.clear();
                            r1_buf.extend_from_slice(&routes[p_max]);
                            r1_buf[idx1] = s2;
                            self.two_opt_free(&mut r1_buf, Some(deadline));
                            let c1 = self.path_cost_free(&r1_buf);
                            if c1.0 > mk {
                                continue;
                            }
                            r2_buf.clear();
                            r2_buf.extend_from_slice(&routes[p2]);
                            r2_buf[idx2] = s1;
                            self.two_opt_free(&mut r2_buf, Some(deadline));
                            let c2 = self.path_cost_free(&r2_buf);
                            if c1.0 >= INF_DIST || c2.0 >= INF_DIST {
                                continue;
                            }
                            let mut nmk = c1.0.max(c2.0);
                            for p in 0..np {
                                if p != p_max && p != p2 && costs[p].0 > nmk {
                                    nmk = costs[p].0;
                                }
                            }
                            let ntot = tot - costs[p_max].0 - costs[p2].0 + c1.0 + c2.0;
                            if (nmk, ntot) < (mk, tot) {
                                routes[p_max].clear();
                                routes[p_max].extend_from_slice(&r1_buf);
                                routes[p2].clear();
                                routes[p2].extend_from_slice(&r2_buf);
                                improved = true;
                                break 'swap;
                            }
                        }
                    }
                }
                if !improved {
                    break;
                }
            }

            let mut mk = 0i32;
            let mut max_f = 0i32;
            let mut tot = 0i32;
            let mut req_fuels = Vec::with_capacity(np);
            for r in &routes {
                let (d, f) = self.path_cost_free(r);
                mk = mk.max(d);
                max_f = max_f.max(f);
                tot = tot.saturating_add(d);
                req_fuels.push(f);
            }
            let mut sig: Vec<Vec<usize>> = routes
                .iter()
                .map(|r| {
                    let mut v = r.clone();
                    v.sort_unstable();
                    v
                })
                .collect();
            sig.sort();
            if !distinct.iter().any(|x| x.3 == sig) {
                distinct.push(((mk, max_f, tot), routes, req_fuels, sig));
            }
        }
        distinct.sort_by_key(|x| x.0);
        distinct
            .into_iter()
            .take(3)
            .map(|(k, r, f, _)| (k, r, f))
            .collect()
    }

    /// Discovers top congested-next-day EOD patrol spot tuples by solving free-start open-TSP
    /// brand cover on both `busy` and `worse`, then ranking endpoint combinations by worst-case
    /// jam survival and shrunk-budget `(next_ds - step_slack, fuel - fuel_slack)` slack.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn find_optimal_eod_targets(
        busy: &Self,
        worse: &Self,
        np: usize,
        next_ds: i32,
        step_slack: i32,
        fuel_limit: i32,
        fuel_slack: i32,
        max_targets: usize,
        deadline: Instant,
    ) -> Vec<TargetEod> {
        let np = np.min(MAX_AGENTS);
        if np == 0 || busy.num_spots == 0 || next_ds <= 0 || max_targets == 0 {
            return Vec::new();
        }
        let mut all_parts = busy.free_start_partitions(np, 6, deadline);
        if Instant::now() < deadline {
            all_parts.extend(worse.free_start_partitions(np, 4, deadline));
        }

        let eff_ds = (next_ds - step_slack).max(1);
        let full_fuels = [fuel_limit; MAX_AGENTS];
        let mut scored: Vec<(Vec<usize>, TargetEod)> = Vec::new();

        for (_, routes, req_f) in all_parts {
            if Instant::now() >= deadline {
                break;
            }
            if routes.len() != np || routes.iter().any(Vec::is_empty) {
                continue;
            }
            let mut ep_pairs = [(0usize, 0usize); MAX_AGENTS];
            for p in 0..np {
                ep_pairs[p] = (routes[p][0], routes[p][routes[p].len() - 1]);
            }
            let mut combos: Vec<[usize; MAX_AGENTS]> = Vec::new();
            if np <= 4 {
                for mask in 0..(1usize << np) {
                    let mut spots = [0usize; MAX_AGENTS];
                    for p in 0..np {
                        spots[p] = if ((mask >> p) & 1) == 0 {
                            ep_pairs[p].0
                        } else {
                            ep_pairs[p].1
                        };
                    }
                    combos.push(spots);
                }
            } else {
                for bit in [0usize, 1usize] {
                    let mut spots = [0usize; MAX_AGENTS];
                    for p in 0..np {
                        spots[p] = if bit == 0 { ep_pairs[p].0 } else { ep_pairs[p].1 };
                    }
                    combos.push(spots);
                }
                for flip in 0..np {
                    let mut spots = [0usize; MAX_AGENTS];
                    for p in 0..np {
                        spots[p] = if p == flip { ep_pairs[p].1 } else { ep_pairs[p].0 };
                    }
                    combos.push(spots);
                }
            }

            for spots in combos {
                if Instant::now() >= deadline {
                    break;
                }
                let mut key_sorted: Vec<usize> = spots[..np].to_vec();
                key_sorted.sort_unstable();
                key_sorted.dedup();
                if key_sorted.len() != np {
                    continue;
                }
                let mut cells = [0i32; MAX_AGENTS];
                let mut req_fuels = [0i32; MAX_AGENTS];
                for p in 0..np {
                    cells[p] = busy.spot_cell[spots[p]];
                    req_fuels[p] = req_f[p];
                }
                let Some(w_ev) = worse.eval_eod_state_until(
                    &cells[..np],
                    &full_fuels[..np],
                    next_ds,
                    fuel_slack,
                    Some(deadline),
                ) else {
                    break;
                };
                let Some(b_ev) = busy.eval_eod_state_until(
                    &cells[..np],
                    &full_fuels[..np],
                    eff_ds,
                    fuel_slack,
                    Some(deadline),
                ) else {
                    break;
                };
                let score = (
                    w_ev.brands,
                    b_ev.brands,
                    b_ev.step_slack + w_ev.step_slack,
                    w_ev.fuel_slack.min(b_ev.fuel_slack),
                );
                let tgt = TargetEod {
                    spots,
                    req_fuels,
                    len: np,
                    score,
                };
                if let Some(existing) = scored.iter_mut().find(|(k, _)| *k == key_sorted) {
                    if tgt.score > existing.1.score {
                        existing.1 = tgt;
                    }
                } else {
                    scored.push((key_sorted, tgt));
                }
            }
        }

        scored.sort_by(|a, b| b.1.score.cmp(&a.1.score));
        scored.into_iter().take(max_targets).map(|(_, t)| t).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_json;
    use crate::wire::parse_match_config;
    use std::time::Duration;

    #[test]
    fn robust_slack_config_defaults_and_overrides_on_critical_eves() {
        let raw = r#"{
          "daySeconds": [30.0, 30.0, 30.0, 30.0, 30.0, 30.0, 30.0],
          "daySteps": [117, 45, 157, 138, 76, 85, 41],
          "fuelLimits": 40,
          "players": 8,
          "busyThreshold": 3.0,
          "jammedThreshold": 6.0,
          "agents": [0, 1],
          "spots": [
            {"pos": 0, "brand": 0, "stocks": 2},
            {"pos": 2, "brand": 1, "stocks": 2}
          ],
          "map": {
            "width": 20,
            "height": 20,
            "cells": [
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
              [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]
            ]
          }
        }"#;
        let cfg = parse_match_config(&parse_json(raw).unwrap()).unwrap();
        // Day 1 (next=45 tight), Day 5 (total-2), Day 6 (total-1 & tight=41) are critical eves.
        assert!(is_robust_critical_eve(&cfg, 1));
        assert!(!is_robust_critical_eve(&cfg, 2));
        assert!(!is_robust_critical_eve(&cfg, 3));
        assert!(!is_robust_critical_eve(&cfg, 4));
        assert!(is_robust_critical_eve(&cfg, 5));
        assert!(is_robust_critical_eve(&cfg, 6));
        assert!(!is_robust_critical_eve(&cfg, 7));

        // Default step slack = 4 on critical eves, 0 on generous mid-match days.
        assert_eq!(effective_step_slack(&cfg, 6, 41), 4);
        assert_eq!(effective_step_slack(&cfg, 5, 85), 4);
        assert_eq!(effective_step_slack(&cfg, 2, 157), 0);

        // Fuel slack: K=1 (fl=40) defaults to 4 on critical eves.
        assert_eq!(effective_fuel_slack(&cfg, 6), 4);
    }

    #[test]
    fn congested_oracle_finds_endpoint_eod_over_interior_trap_and_enforces_fuel_slack() {
        // Two isolated 7-cell horizontal corridors on rows 0 and 2 (separated by row 1 ponds):
        // Row 0 spots at x=0 (b0), x=3 (b1), x=6 (b2) -> corridor length 12 steps, 10 fuel under all_busy.
        // Row 2 spots at x=0 (b3), x=3 (b4), x=6 (b5) -> corridor length 12 steps, 10 fuel under all_busy.
        // Starting at endpoints (0,0) and (0,2): each patrol sweeps its row in 12 steps (slack=4 on cap=16).
        // Starting at interior midpoints (3,0) and (3,2): backtracking takes 6 + 12 = 18 > 16 (loses brands!).
        let raw = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [40, 16],
          "fuelLimits": 20,
          "players": 8,
          "busyThreshold": 3.0,
          "jammedThreshold": 6.0,
          "agents": [0, 14],
          "spots": [
            {"pos": 0,  "brand": 0, "stocks": 2},
            {"pos": 3,  "brand": 1, "stocks": 2},
            {"pos": 6,  "brand": 2, "stocks": 2},
            {"pos": 14, "brand": 3, "stocks": 2},
            {"pos": 17, "brand": 4, "stocks": 2},
            {"pos": 20, "brand": 5, "stocks": 2}
          ],
          "map": {
            "width": 7,
            "height": 3,
            "cells": [
              [0, 1, 1, 0, 1, 1, 0],
              [3, 3, 3, 3, 3, 3, 3],
              [0, 1, 1, 0, 1, 1, 0]
            ]
          }
        }"#;
        let cfg = parse_match_config(&parse_json(raw).unwrap()).unwrap();
        let busy_roads = all_busy_roads(&cfg);
        let ora_busy = CongestedNextDayOracle::build(&cfg, &busy_roads);

        // Under all_busy (road=2s/2f, plain=2s/1f), sweeping a 6-step row costs 12 steps and 10 fuel.
        let ep_ok = ora_busy.eval_eod_state(&[0, 14], &[20, 20], 16, 4);
        assert_eq!(ep_ok.brands, 6);
        assert_eq!(ep_ok.step_slack, 4);

        // Interior midpoint trap (3, 17) needs 18 steps > 16 -> loses brands!
        let mid_bad = ora_busy.eval_eod_state(&[3, 17], &[20, 20], 16, 4);
        assert!(mid_bad.brands < 6);

        // Shrunk step budget (16 - 4 = 12) STILL passes for endpoints, fails for midpoints.
        let ep_shrunk = ora_busy.eval_eod_state(&[0, 14], &[20, 20], 12, 4);
        assert_eq!(ep_shrunk.brands, 6);

        // Fuel slack enforcement: patrol fuel 12 with fuel_slack=4 leaves cap 8 < 10 -> drops brands!
        let ep_low_fuel = ora_busy.eval_eod_state(&[0, 14], &[12, 20], 16, 4);
        assert!(ep_low_fuel.brands < 6);

        // Free-start target finder must automatically discover a corridor-endpoint pair {0|6} x {14|20}.
        let targets = CongestedNextDayOracle::find_optimal_eod_targets(
            &ora_busy,
            &ora_busy,
            2,
            16,
            4,
            20,
            4,
            4,
            Instant::now() + Duration::from_secs(2),
        );
        assert!(!targets.is_empty());
        let top = &targets[0];
        assert_eq!(top.len, 2);
        let mut cells = [cfg.spot_cell[top.spots[0]], cfg.spot_cell[top.spots[1]]];
        cells.sort_unstable();
        assert!(
            matches!(cells, [0, 14] | [0, 20] | [6, 14] | [6, 20]),
            "expected corridor endpoints, got {cells:?}"
        );

        // Expired deadline must return None / empty immediately without running full oracle loops.
        let expired = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap_or_else(Instant::now);
        assert!(CongestedNextDayOracle::build_until(&cfg, &busy_roads, Some(expired)).is_none());
        assert!(ora_busy.eval_eod_state_until(&[0, 14], &[20, 20], 16, 4, Some(expired)).is_none());
        assert!(
            CongestedNextDayOracle::find_optimal_eod_targets(
                &ora_busy, &ora_busy, 2, 16, 4, 20, 4, 4, expired
            )
            .is_empty()
        );
    }

    #[test]
    fn oracle_two_opt_fixed_and_relocation_enforce_fuel_cap() {
        // 1. 5x1 plain+road line: [P, P, P, R, R] with smooth roads (1s/2f) and plains (2s/1f).
        // Start cell 2; spots at cells 0, 3, 4:
        //   [0, 1, 2] (2->0->3->4) costs (11s, 7f) — fuel-feasible for cap_fuel=7.
        //   [2, 1, 0] (2->4->3->0) costs (9s, 9f) — shorter steps, but exceeds cap_fuel=7!
        let raw_line = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [20, 12],
          "fuelLimits": 20,
          "players": 4,
          "busyThreshold": 3.0,
          "jammedThreshold": 6.0,
          "agents": [2],
          "spots": [
            {"pos": 0, "brand": 0, "stocks": 2},
            {"pos": 3, "brand": 1, "stocks": 2},
            {"pos": 4, "brand": 2, "stocks": 2}
          ],
          "map": {
            "width": 5,
            "height": 1,
            "cells": [[0, 0, 0, 1, 1]]
          }
        }"#;
        let cfg_line = parse_match_config(&parse_json(raw_line).unwrap()).unwrap();
        let smooth_line = vec![0i32; cfg_line.num_cells];
        let ora_line = CongestedNextDayOracle::build(&cfg_line, &smooth_line);

        let mut seq_tight = vec![0usize, 1, 2];
        assert_eq!(ora_line.path_cost_fixed(2, &seq_tight), (11, 7));
        ora_line.two_opt_fixed(2, &mut seq_tight, 7, None);
        let (d_tight, f_tight) = ora_line.path_cost_fixed(2, &seq_tight);
        assert!(f_tight <= 7, "two_opt_fixed must not exceed fuel cap 7 (got {f_tight})");
        assert_eq!((d_tight, f_tight), (11, 7));

        let mut seq_loose = vec![0usize, 1, 2];
        ora_line.two_opt_fixed(2, &mut seq_loose, 9, None);
        assert_eq!(ora_line.path_cost_fixed(2, &seq_loose), (9, 9));

        let ev_ok = ora_line.eval_eod_state(&[2], &[7], 12, 0);
        assert_eq!(ev_ok.brands, 3);
        assert_eq!(ev_ok.step_slack, 1);
        assert!(ev_ok.fuel_slack >= 0, "oracle must never return negative fuel_slack");

        let ev_no_3 = ora_line.eval_eod_state(&[2], &[7], 10, 0);
        assert!(
            ev_no_3.brands < 3,
            "9-step route exceeds fuel 7 and 7-fuel route needs 11 > 10 steps"
        );
        assert!(ev_no_3.fuel_slack >= 0);

        // 2. 4x4 grid where relocating spot0 (cell 9) from P0 (cell 4, fuel 4) to P1 (cell 12, fuel 3)
        // shortens P0's direct path 4->7 via upper smooth roads (5s, 7f) vs plain detour 4->8->9->10->7 (8s, 4f),
        // which would blow P0's fuel cap (7 > 4) if r1_buf feasibility were not enforced!
        let raw_reloc = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [20, 8],
          "fuelLimits": 20,
          "players": 4,
          "busyThreshold": 3.0,
          "jammedThreshold": 6.0,
          "agents": [4, 12],
          "spots": [
            {"pos": 9, "brand": 0, "stocks": 2},
            {"pos": 7, "brand": 1, "stocks": 2}
          ],
          "map": {
            "width": 4,
            "height": 4,
            "cells": [
              [1, 1, 1, 3],
              [0, 3, 3, 0],
              [0, 0, 0, 3],
              [2, 3, 3, 3]
            ]
          }
        }"#;
        let cfg_reloc = parse_match_config(&parse_json(raw_reloc).unwrap()).unwrap();
        let smooth_reloc = vec![0i32; cfg_reloc.num_cells];
        let ora_reloc = CongestedNextDayOracle::build(&cfg_reloc, &smooth_reloc);
        assert_eq!(ora_reloc.path_cost_fixed(4, &[0, 1]), (8, 4));
        assert_eq!(ora_reloc.path_cost_fixed(4, &[1]), (5, 7));
        assert_eq!(ora_reloc.path_cost_fixed(12, &[0]), (5, 3));

        let ev_reloc = ora_reloc.eval_eod_state(&[4, 12], &[4, 3], 8, 0);
        assert_eq!(ev_reloc.brands, 2);
        assert_eq!(ev_reloc.step_slack, 0, "fuel-violating relocation must be rejected");
        assert!(ev_reloc.fuel_slack >= 0, "relocation must never leave negative fuel_slack");
    }
}
