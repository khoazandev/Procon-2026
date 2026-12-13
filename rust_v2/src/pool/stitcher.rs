use super::*;

#[derive(Clone, Copy)]
pub(super) struct TopCombo {
    pub(super) sel: [u16; MAX_AGENTS],
    pub(super) new_chains: i32,
    pub(super) daily_chains: i32,
    pub(super) udons: i32,
    pub(super) tie_val: i64,
}

pub(super) const STITCH_POOL_CAP: usize = 128;

#[inline]
pub(super) fn pack_chain_bound(new_c: i32, daily_c: i32) -> i64 {
    if new_c < 0 || daily_c < 0 {
        -1
    } else {
        ((new_c as i64) << 32) | (daily_c as i64)
    }
}

#[inline]
pub(super) fn unpack_chain_bound(packed: i64) -> (i32, i32) {
    if packed < 0 {
        (-1, -1)
    } else {
        ((packed >> 32) as i32, (packed & 0xFFFF_FFFF) as i32)
    }
}

pub(super) fn cmp_top_combo(a: &TopCombo, b: &TopCombo) -> std::cmp::Ordering {
    a.new_chains
        .cmp(&b.new_chains)
        .then_with(|| a.daily_chains.cmp(&b.daily_chains))
        .then_with(|| a.udons.cmp(&b.udons))
        .then_with(|| a.tie_val.cmp(&b.tie_val))
}

pub(super) fn merge_top_combo(top_k: &mut Vec<TopCombo>, combo: TopCombo, cap: usize) {
    if top_k.iter().any(|x| x.sel == combo.sel) {
        return;
    }
    if top_k.len() < cap {
        top_k.push(combo);
        top_k.sort_unstable_by(|a, b| cmp_top_combo(b, a));
    } else if cmp_top_combo(&combo, &top_k[cap - 1]).is_gt() {
        top_k[cap - 1] = combo;
        top_k.sort_unstable_by(|a, b| cmp_top_combo(b, a));
    }
}

pub(super) type VisitLayers = [BitMask256; MAX_AGENTS - 1];

#[derive(Clone, Copy, Default)]
pub(super) struct StockLimits {
    pub(super) by_capacity: VisitLayers,
    pub(super) max_binding_capacity: usize,
}

impl StockLimits {
    pub(super) fn new(stocks: &[i32], patrols: usize) -> Self {
        let mut limits = Self::default();
        for (spot, &stock) in stocks.iter().enumerate() {
            if stock > 0 && (stock as usize) < patrols {
                let capacity = stock as usize;
                limits.by_capacity[capacity - 1].set(spot as i32);
                limits.max_binding_capacity = limits.max_binding_capacity.max(capacity);
            }
        }
        limits
    }

    #[inline]
    pub(super) fn exhausted_mask(&self, visits: &VisitLayers, prior_patrols: usize) -> BitMask256 {
        let mut mask = BitMask256::default();
        let active = self.max_binding_capacity.min(prior_patrols);
        for capacity in 0..active {
            for word in 0..4 {
                mask.w[word] |= visits[capacity].w[word] & self.by_capacity[capacity].w[word];
            }
        }
        mask
    }

    #[inline]
    pub(super) fn duplicates_with_mask(exhausted: &BitMask256, spots: &BitMask256) -> i32 {
        ((exhausted.w[0] & spots.w[0]).count_ones()
            + (exhausted.w[1] & spots.w[1]).count_ones()
            + (exhausted.w[2] & spots.w[2]).count_ones()
            + (exhausted.w[3] & spots.w[3]).count_ones()) as i32
    }

    #[inline]
    pub(super) fn duplicates(&self, visits: &VisitLayers, spots: &BitMask256, prior_patrols: usize) -> i32 {
        let mut count = 0;
        for capacity in 0..self.max_binding_capacity.min(prior_patrols) {
            for (word, &seen) in visits[capacity].w.iter().enumerate() {
                count += (seen & self.by_capacity[capacity].w[word] & spots.w[word]).count_ones() as i32;
            }
        }
        count
    }

    #[inline]
    pub(super) fn record(&self, visits: &mut VisitLayers, spots: &BitMask256, prior_patrols: usize) {
        let active = self.max_binding_capacity.min(prior_patrols + 1);
        if active == 0 {
            return;
        }
        // Layer k records spots visited by at least k + 1 patrols.
        for k in (1..active).rev() {
            for word in 0..4 {
                visits[k].w[word] |= visits[k - 1].w[word] & spots.w[word];
            }
        }
        visits[0].bitor_assign(spots);
    }
}

#[inline]
pub(super) fn select_and_sort_top_ord(
    ord: &mut [((i32, i32, i32), u16); STITCH_POOL_CAP],
    ord_len: usize,
    cap: usize,
) -> usize {
    let lim = ord_len.min(cap);
    if lim == 0 {
        return 0;
    }
    let cmp = |a: &((i32, i32, i32), u16), b: &((i32, i32, i32), u16)| {
        b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1))
    };
    if lim < ord_len {
        ord[..ord_len].select_nth_unstable_by(lim - 1, cmp);
    }
    if lim > 1 {
        ord[..lim].sort_unstable_by(cmp);
    }
    lim
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_USE_REF_DFS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) struct StitchDfsCtx<'a> {
    pub(super) prob: &'a SolverProblem,
    pub(super) cands: &'a [Vec<PatrolColumn>],
    pub(super) suffix_chain_union: &'a [BitMask256],
    pub(super) suffix_max_sum_chains: &'a [i32],
    pub(super) suffix_max_udons: &'a [i32],
    pub(super) stock_limits: StockLimits,
    pub(super) oracle_tbl: &'a [i64; MAX_CELLS],
    pub(super) shared_bound: &'a AtomicI64,
    pub(super) deadline: Instant,
    pub(super) branch_cap: usize,
    pub(super) combos_evaluated: u64,
    pub(super) timed_out: bool,
    pub(super) best_new_chains: i32,
    pub(super) best_daily_chains: i32,
    pub(super) top_k: Vec<TopCombo>,
}

impl<'a> StitchDfsCtx<'a> {
    pub(super) fn sync_global_bound(&mut self) {
        let g = self.shared_bound.load(AtomicOrd::Relaxed);
        let (gn, gd) = unpack_chain_bound(g);
        if gn > self.best_new_chains || (gn == self.best_new_chains && gd > self.best_daily_chains)
        {
            self.best_new_chains = gn;
            self.best_daily_chains = gd;
        }
    }

    pub(super) fn push_leaf(&mut self, combo: TopCombo) {
        if combo.new_chains > self.best_new_chains
            || (combo.new_chains == self.best_new_chains
                && combo.daily_chains > self.best_daily_chains)
        {
            self.best_new_chains = combo.new_chains;
            self.best_daily_chains = combo.daily_chains;
            self.shared_bound.fetch_max(
                pack_chain_bound(combo.new_chains, combo.daily_chains),
                AtomicOrd::Relaxed,
            );
        }
        merge_top_combo(&mut self.top_k, combo, 12);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn dfs(
        &mut self,
        p: usize,
        sel: &mut [u16; MAX_AGENTS],
        curr_chains: BitMask256,
        visits: &VisitLayers,
        curr_udons: i32,
        curr_tie: i64,
        reqs: &mut [RefuelReqSpec; MAX_AGENTS],
        req_cnt: usize,
    ) {
        #[cfg(test)]
        if TEST_USE_REF_DFS.with(|c| c.get()) {
            tests::reference_stitch_dfs_3043e14(
                self,
                p,
                sel,
                curr_chains,
                visits,
                curr_udons,
                curr_tie,
                reqs,
                req_cnt,
            );
            return;
        }
        if self.timed_out {
            return;
        }
        if p == self.prob.num_patrols {
            self.combos_evaluated += 1;
            if (self.combos_evaluated & 127) == 0 {
                self.sync_global_bound();
                if Instant::now() >= self.deadline {
                    self.timed_out = true;
                }
            }
            let daily_c = curr_chains.popcount();
            let new_c = curr_chains.popcount_andnot(&self.prob.match_chain_mask);
            self.push_leaf(TopCombo {
                sel: *sel,
                new_chains: new_c,
                daily_chains: daily_c,
                udons: curr_udons,
                tie_val: curr_tie,
            });
            return;
        }

        self.sync_global_bound();
        let cur_daily = curr_chains.popcount();
        let (max_union, union_daily) =
            bitor_and_popcount_256(&curr_chains, &self.suffix_chain_union[p]);
        let max_daily = union_daily.min(cur_daily + self.suffix_max_sum_chains[p]);
        let max_new = max_union.popcount_andnot(&self.prob.match_chain_mask);
        if max_new < self.best_new_chains
            || (max_new == self.best_new_chains && max_daily < self.best_daily_chains)
        {
            return;
        }
        if self.top_k.len() == 12
            && self.top_k[11].new_chains == self.best_new_chains
            && self.top_k[11].daily_chains == self.best_daily_chains
            && max_new == self.best_new_chains
            && max_daily == self.best_daily_chains
            && curr_udons + self.suffix_max_udons[p] < self.top_k[11].udons
        {
            return;
        }

        let shard = &self.cands[p];
        let mut curr_or_match = curr_chains;
        curr_or_match.bitor_assign(&self.prob.match_chain_mask);
        let has_stock_check = self.stock_limits.max_binding_capacity > 0 && p > 0;
        let exhausted = if has_stock_check {
            self.stock_limits.exhausted_mask(visits, p)
        } else {
            BitMask256::default()
        };
        let mut ord = [((0, 0, 0), 0u16); STITCH_POOL_CAP];
        let mut ord_len = 0usize;

        if p + 1 == self.prob.num_patrols {
            let cur_new = curr_chains.popcount_andnot(&self.prob.match_chain_mask);
            let full_top_k = self.top_k.len() == 12;
            let cutoff = if full_top_k {
                let w = &self.top_k[11];
                (w.new_chains, w.daily_chains, w.udons)
            } else {
                (i32::MIN, i32::MIN, i32::MIN)
            };
            for (ci, col) in shard.iter().enumerate().take(STITCH_POOL_CAP) {
                let mn = col.chain_mask.popcount_andnot(&curr_or_match);
                let md = col.chain_mask.popcount_andnot(&curr_chains);
                let leaf_new = cur_new + mn;
                let leaf_daily = cur_daily + md;
                if full_top_k {
                    if (leaf_new, leaf_daily) < (cutoff.0, cutoff.1) {
                        continue;
                    }
                    if (leaf_new, leaf_daily) == (cutoff.0, cutoff.1)
                        && curr_udons + i32::from(col.udon_count) < cutoff.2
                    {
                        continue;
                    }
                }
                let dup = if has_stock_check {
                    StockLimits::duplicates_with_mask(&exhausted, &col.spot_mask)
                } else {
                    0
                };
                let marginal_udons = i32::from(col.udon_count) - dup;
                if full_top_k && (leaf_new, leaf_daily, curr_udons + marginal_udons) < cutoff {
                    continue;
                }
                ord[ord_len] = ((mn, md, marginal_udons), ci as u16);
                ord_len += 1;
            }
            let lim = select_and_sort_top_ord(&mut ord, ord_len, self.branch_cap);
            for &((mn, md, marginal_udons), ci_u16) in &ord[..lim] {
                if self.timed_out {
                    break;
                }
                self.combos_evaluated += 1;
                if (self.combos_evaluated & 127) == 0 {
                    self.sync_global_bound();
                    if Instant::now() >= self.deadline {
                        self.timed_out = true;
                        break;
                    }
                }
                let leaf_new = cur_new + mn;
                let leaf_daily = cur_daily + md;
                let next_udons = curr_udons + marginal_udons;
                let ci = ci_u16 as usize;
                let col = &shard[ci];
                let ec = col.end_cell as usize;
                let ob = if ec < MAX_CELLS { self.oracle_tbl[ec] } else { 0 };
                let next_tie = curr_tie + (col.continuation_val - col.road_risk_cost) + ob;
                if self.top_k.len() == 12 {
                    let w = &self.top_k[11];
                    let leaf_key = (leaf_new, leaf_daily, next_udons);
                    let w_key = (w.new_chains, w.daily_chains, w.udons);
                    if leaf_key < w_key {
                        break;
                    }
                    if leaf_key == w_key && next_tie <= w.tie_val {
                        continue;
                    }
                }
                if col.need_refuel_count > 0 {
                    reqs[req_cnt] = make_refuel_req_spec(self.prob, p, col);
                    if !check_tankers_feasible(self.prob, &reqs[..req_cnt + 1]) {
                        continue;
                    }
                }
                sel[p] = ci_u16;
                self.push_leaf(TopCombo {
                    sel: *sel,
                    new_chains: leaf_new,
                    daily_chains: leaf_daily,
                    udons: next_udons,
                    tie_val: next_tie,
                });
            }
            return;
        }

        for (ci, col) in shard.iter().enumerate().take(STITCH_POOL_CAP) {
            let mn = col.chain_mask.popcount_andnot(&curr_or_match);
            let md = col.chain_mask.popcount_andnot(&curr_chains);
            let dup = if has_stock_check {
                StockLimits::duplicates_with_mask(&exhausted, &col.spot_mask)
            } else {
                0
            };
            let marginal_udons = i32::from(col.udon_count) - dup;
            ord[ord_len] = ((mn, md, marginal_udons), ci as u16);
            ord_len += 1;
        }
        let lim = select_and_sort_top_ord(&mut ord, ord_len, self.branch_cap);
        let need_visits = self.stock_limits.max_binding_capacity > 0;

        for &((_, _, marginal_udons), ci_u16) in &ord[..lim] {
            let ci = ci_u16 as usize;
            let col = &shard[ci];
            if self.timed_out {
                break;
            }
            self.combos_evaluated += 1;
            if (self.combos_evaluated & 255) == 0 && Instant::now() >= self.deadline {
                self.timed_out = true;
                break;
            }

            let (next_chains, next_daily) = bitor_and_popcount_256(&curr_chains, &col.chain_mask);
            let (child_max_union, child_union_daily) =
                bitor_and_popcount_256(&next_chains, &self.suffix_chain_union[p + 1]);
            let child_max_daily =
                child_union_daily.min(next_daily + self.suffix_max_sum_chains[p + 1]);
            let child_max_new = child_max_union.popcount_andnot(&self.prob.match_chain_mask);
            if child_max_new < self.best_new_chains
                || (child_max_new == self.best_new_chains
                    && child_max_daily < self.best_daily_chains)
            {
                continue;
            }
            let next_udons = curr_udons + marginal_udons;
            if self.top_k.len() == 12
                && self.top_k[11].new_chains == self.best_new_chains
                && self.top_k[11].daily_chains == self.best_daily_chains
                && child_max_new == self.best_new_chains
                && child_max_daily == self.best_daily_chains
                && next_udons + self.suffix_max_udons[p + 1] < self.top_k[11].udons
            {
                continue;
            }

            let mut next_req_cnt = req_cnt;
            if col.need_refuel_count > 0 {
                reqs[req_cnt] = make_refuel_req_spec(self.prob, p, col);
                next_req_cnt += 1;
                if !check_tankers_feasible(self.prob, &reqs[..next_req_cnt]) {
                    continue;
                }
            }

            let mut next_visits_buf;
            let next_visits = if need_visits {
                next_visits_buf = *visits;
                self.stock_limits.record(&mut next_visits_buf, &col.spot_mask, p);
                &next_visits_buf
            } else {
                visits
            };

            let ec = col.end_cell as usize;
            let ob = if ec < MAX_CELLS { self.oracle_tbl[ec] } else { 0 };
            let next_tie = curr_tie + (col.continuation_val - col.road_risk_cost) + ob;

            sel[p] = ci_u16;
            self.dfs(
                p + 1,
                sel,
                next_chains,
                next_visits,
                next_udons,
                next_tie,
                reqs,
                next_req_cnt,
            );
        }
    }
}

impl ExactSetPackingStitcher {
    pub fn stitch_best(
        prob: &SolverProblem,
        repr: Option<&DayRepresentation>,
        pool: &RoutePool,
        oracle_bonus: Option<&[(u16, i64)]>,
        budget_ms: f64,
    ) -> Option<StitchResult> {
        Self::stitch_with_thread_limit(prob, repr, pool, oracle_bonus, budget_ms, usize::MAX)
    }

    pub(crate) fn stitch_with_thread_limit(
        prob: &SolverProblem,
        repr: Option<&DayRepresentation>,
        pool: &RoutePool,
        oracle_bonus: Option<&[(u16, i64)]>,
        budget_ms: f64,
        worker_limit: usize,
    ) -> Option<StitchResult> {
        if prob.num_agents == 0 || prob.num_agents > MAX_AGENTS || prob.day_steps < 0 {
            return None;
        }

        let has_oracle = oracle_bonus.map(|s| !s.is_empty()).unwrap_or(false);
        let oracle_tbl = build_cell_oracle_table(oracle_bonus);

        if prob.num_patrols == 0 || prob.day_steps == 0 {
            let plan = crate::wire::make_emergency_wait_plan(prob.num_agents, prob.day_steps);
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
            if !tr.valid {
                return None;
            }
            let score = canonical_plan_score(prob, &tr)
                .saturating_add(compute_trace_oracle_bonus(prob, &tr, &oracle_tbl, has_oracle));
            return Some(StitchResult {
                plan,
                alt_plans: Vec::new(),
                canonical_score: score,
                daily_chains: tr.daily_chains,
                udons: tr.udons,
                combos_evaluated: 1,
            });
        }

        let start_time = Instant::now();
        let deadline = start_time + Duration::from_secs_f64((budget_ms.max(1.0)) * 0.001 * 0.82);

        // Prepare up to 64 materialized, sorted candidate columns per patrol slot
        let np = prob.num_patrols;
        let mut cands: Vec<Vec<PatrolColumn>> = Vec::with_capacity(np);
        for p in 0..np {
            let mut wait_kinds = Vec::new();
            let mut wait_vals = Vec::new();
            if prob.day_steps > 0 {
                push_col_act(&mut wait_kinds, &mut wait_vals, 1, prob.day_steps);
            }
            let fallback_col = build_column_from_actions(
                prob,
                repr,
                p,
                wait_kinds,
                wait_vals,
                RefuelSource::None,
                SOURCE_SEEDER,
            )?;

            let raw_cols = pool.columns_for(p);
            let mut list: Vec<PatrolColumn> = Vec::with_capacity(raw_cols.len() + 1);
            for rc in raw_cols {
                if rc.acts_kind.is_empty() && rc.end_cell == u16::MAX {
                    continue;
                }
                if rc.need_refuel_count > 0 && prob.num_tankers == 0 {
                    continue;
                }
                list.push(rc.clone());
            }

            list.sort_unstable_by(|a, b| {
                let an = a.chain_mask.popcount_andnot(&prob.match_chain_mask);
                let bn = b.chain_mask.popcount_andnot(&prob.match_chain_mask);
                let ac = a.chain_mask.popcount();
                let bc = b.chain_mask.popcount();
                let a_ec = (a.end_cell as usize).min(MAX_CELLS - 1);
                let b_ec = (b.end_cell as usize).min(MAX_CELLS - 1);
                let a_net = (a.continuation_val - a.road_risk_cost) + oracle_tbl[a_ec];
                let b_net = (b.continuation_val - b.road_risk_cost) + oracle_tbl[b_ec];
                bn.cmp(&an)
                    .then_with(|| bc.cmp(&ac))
                    .then_with(|| b.udon_count.cmp(&a.udon_count))
                    .then_with(|| b_net.cmp(&a_net))
            });

            let keep_cap = STITCH_POOL_CAP - 1;
            if !list.is_empty() {
                let mut ch_freq = vec![0usize; prob.num_chains];
                for c in &list {
                    for (ch, f) in ch_freq.iter_mut().enumerate() {
                        if c.chain_mask.get(ch as i32) {
                            *f += 1;
                        }
                    }
                }
                let mut ch_order: Vec<usize> = (0..prob.num_chains)
                    .filter(|&ch| ch_freq[ch] > 0)
                    .collect();
                ch_order.sort_unstable_by_key(|&ch| ch_freq[ch]);

                let target_len = list.len().min(keep_cap);
                let mut kept_idx: Vec<usize> = Vec::with_capacity(target_len);
                let mut used = vec![false; list.len()];
                // Always seed top-4 raw objective columns first so cap=8 keeps elite backbones
                for i in 0..list.len().min(4) {
                    if kept_idx.len() < target_len {
                        used[i] = true;
                        kept_idx.push(i);
                    }
                }
                // Promote best column covering each rare/uncovered chain directly to the front (NO index resort!)
                for req_refuel in [false, true] {
                    if req_refuel && prob.num_tankers == 0 {
                        continue;
                    }
                    for &ch in &ch_order {
                        if kept_idx.len() >= target_len {
                            break;
                        }
                        if let Some(i) = list.iter().position(|c| {
                            (c.need_refuel_count > 0) == req_refuel && c.chain_mask.get(ch as i32)
                        }) {
                            if !used[i] {
                                used[i] = true;
                                kept_idx.push(i);
                            }
                        }
                    }
                }
                for i in 0..list.len() {
                    if kept_idx.len() >= target_len {
                        break;
                    }
                    if !used[i] {
                        kept_idx.push(i);
                    }
                }
                list = kept_idx.into_iter().map(|i| list[i].clone()).collect();
            }
            if !list.iter().any(|c| {
                c.route_hash == fallback_col.route_hash && c.acts_kind == fallback_col.acts_kind
            }) {
                list.push(fallback_col);
            }
            cands.push(list);
        }

        let mut suffix_chain_union = vec![BitMask256::default(); np + 1];
        let mut suffix_max_sum_chains = vec![0i32; np + 1];
        let mut suffix_max_udons = vec![0i32; np + 1];
        for p in (0..np).rev() {
            let mut u = suffix_chain_union[p + 1];
            let mut max_c = 0i32;
            let mut max_u = 0i32;
            for c in &cands[p] {
                u.bitor_assign(&c.chain_mask);
                let cc = c.chain_mask.popcount();
                if cc > max_c {
                    max_c = cc;
                }
                if (c.udon_count as i32) > max_u {
                    max_u = c.udon_count as i32;
                }
            }
            suffix_chain_union[p] = u;
            suffix_max_sum_chains[p] = suffix_max_sum_chains[p + 1] + max_c;
            suffix_max_udons[p] = suffix_max_udons[p + 1] + max_u;
        }

        let stock_limits = StockLimits::new(&prob.spot_stock[..prob.num_spots], np);

        let shared_bound = AtomicI64::new(-1);
        let mut global_top_k: Vec<TopCombo> = Vec::with_capacity(16);
        let mut combos_evaluated = 0u64;

        // Greedy zero-refuel warm-start leaf so branch-and-bound has an instant tight floor across all 16 threads
        {
            let mut g_sel = [0u16; MAX_AGENTS];
            let mut g_chains = BitMask256::default();
            let mut g_visits = VisitLayers::default();
            let mut g_udons = 0i32;
            let mut g_tie = 0i64;
            let mut ok = true;
            for p in 0..np {
                let mut best_ci = None;
                let mut best_key = (i32::MIN, i32::MIN, i32::MIN, i64::MIN);
                for (ci, col) in cands[p].iter().enumerate() {
                    if col.need_refuel_count > 0 {
                        continue;
                    }
                    let (uc, dc) = bitor_and_popcount_256(&g_chains, &col.chain_mask);
                    let nc = uc.popcount_andnot(&prob.match_chain_mask);
                    let dup = stock_limits.duplicates(&g_visits, &col.spot_mask, p);
                    let marg_u = i32::from(col.udon_count) - dup;
                    let ec = (col.end_cell as usize).min(MAX_CELLS - 1);
                    let tie = (col.continuation_val - col.road_risk_cost) + oracle_tbl[ec];
                    let key = (nc, dc, marg_u, tie);
                    if key > best_key {
                        best_key = key;
                        best_ci = Some(ci);
                    }
                }
                if let Some(ci) = best_ci {
                    let col = &cands[p][ci];
                    g_sel[p] = ci as u16;
                    g_chains.bitor_assign(&col.chain_mask);
                    let dup = stock_limits.duplicates(&g_visits, &col.spot_mask, p);
                    stock_limits.record(&mut g_visits, &col.spot_mask, p);
                    g_udons += i32::from(col.udon_count) - dup;
                    let ec = (col.end_cell as usize).min(MAX_CELLS - 1);
                    g_tie += (col.continuation_val - col.road_risk_cost) + oracle_tbl[ec];
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                combos_evaluated += 1;
                let nc = g_chains.popcount_andnot(&prob.match_chain_mask);
                let dc = g_chains.popcount();
                shared_bound.fetch_max(pack_chain_bound(nc, dc), AtomicOrd::Relaxed);
                merge_top_combo(
                    &mut global_top_k,
                    TopCombo {
                        sel: g_sel,
                        new_chains: nc,
                        daily_chains: dc,
                        udons: g_udons,
                        tie_val: g_tie,
                    },
                    16,
                );
            }
        }

        let hw_t = thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
        let n_workers = if cfg!(test) || np < 2 || cands[0].len() < 2 {
            1usize
        } else {
            hw_t.clamp(2, 16)
        }.min(worker_limit);

        if n_workers <= 1 {
            let (bn, bd) = unpack_chain_bound(shared_bound.load(AtomicOrd::Relaxed));
            let mut ctx = StitchDfsCtx {
                prob,
                cands: &cands,
                suffix_chain_union: &suffix_chain_union,
                suffix_max_sum_chains: &suffix_max_sum_chains,
                suffix_max_udons: &suffix_max_udons,
                stock_limits,
                oracle_tbl: &oracle_tbl,
                shared_bound: &shared_bound,
                deadline,
                branch_cap: STITCH_POOL_CAP,
                combos_evaluated: 0,
                timed_out: false,
                best_new_chains: bn,
                best_daily_chains: bd,
                top_k: global_top_k.clone(),
            };
            let mut sel_buf = [0u16; MAX_AGENTS];
            let mut req_buf = [RefuelReqSpec::default(); MAX_AGENTS];
            for cap in [8usize, 24, 64, STITCH_POOL_CAP] {
                if ctx.timed_out {
                    break;
                }
                ctx.branch_cap = cap;
                ctx.dfs(
                    0,
                    &mut sel_buf,
                    BitMask256::default(),
                    &VisitLayers::default(),
                    0,
                    0,
                    &mut req_buf,
                    0,
                );
            }
            combos_evaluated += ctx.combos_evaluated;
            for tc in ctx.top_k {
                merge_top_combo(&mut global_top_k, tc, 16);
            }
        } else {
            // 16-Thread Lock-Free Depth-2 / Root Work-Stealing B&B
            for cap in [8usize, 24, 64, STITCH_POOL_CAP] {
                if Instant::now() >= deadline {
                    break;
                }
                let lim0 = cands[0].len().min(cap);
                let lim1 = cands[1].len().min(cap);
                let mut pairs = Vec::with_capacity(lim0 * lim1);
                for c0 in 0..lim0 {
                    let col0 = &cands[0][c0];
                    if col0.need_refuel_count > 0 {
                        let r0 = [make_refuel_req_spec(prob, 0, col0)];
                        if !check_tankers_feasible(prob, &r0) {
                            continue;
                        }
                    }
                    let mut first_visits = VisitLayers::default();
                    stock_limits.record(&mut first_visits, &col0.spot_mask, 0);
                    for c1 in 0..lim1 {
                        let col1 = &cands[1][c1];
                        let (u01, d01) = bitor_and_popcount_256(&col0.chain_mask, &col1.chain_mask);
                        let n01 = u01.popcount_andnot(&prob.match_chain_mask);
                        let pair_udons = i32::from(col0.udon_count) + i32::from(col1.udon_count)
                            - stock_limits.duplicates(&first_visits, &col1.spot_mask, 1);
                        let key = (n01, d01, pair_udons, std::cmp::Reverse(c0 + c1));
                        pairs.push((key, c0 as u16, c1 as u16));
                    }
                }
                pairs.sort_unstable_by(|a, b| b.0.cmp(&a.0));

                let next_pair = AtomicUsize::new(0);
                let worker_outs: Vec<std::sync::Mutex<(u64, Vec<TopCombo>)>> = (0..n_workers)
                    .map(|_| std::sync::Mutex::new((0u64, Vec::new())))
                    .collect();
                let cands_ref = &cands;
                let su_ref = &suffix_chain_union;
                let ss_ref = &suffix_max_sum_chains;
                let smu_ref = &suffix_max_udons;
                let ot_ref = &oracle_tbl;
                let sb_ref = &shared_bound;
                let pairs_ref = &pairs;

                thread::scope(|scope| {
                    for wo in &worker_outs {
                        let np_ref = &next_pair;
                        scope.spawn(move || {
                            let (bn, bd) = unpack_chain_bound(sb_ref.load(AtomicOrd::Relaxed));
                            let mut ctx = StitchDfsCtx {
                                prob,
                                cands: cands_ref,
                                suffix_chain_union: su_ref,
                                suffix_max_sum_chains: ss_ref,
                                suffix_max_udons: smu_ref,
                                stock_limits,
                                oracle_tbl: ot_ref,
                                shared_bound: sb_ref,
                                deadline,
                                branch_cap: cap,
                                combos_evaluated: 0,
                                timed_out: false,
                                best_new_chains: bn,
                                best_daily_chains: bd,
                                top_k: Vec::with_capacity(12),
                            };
                            let mut sel_buf = [0u16; MAX_AGENTS];
                            let mut req_buf = [RefuelReqSpec::default(); MAX_AGENTS];
                            loop {
                                if ctx.timed_out || Instant::now() >= deadline {
                                    break;
                                }
                                let pi = np_ref.fetch_add(1, AtomicOrd::Relaxed);
                                if pi >= pairs_ref.len() {
                                    break;
                                }
                                let (_, c0_u16, c1_u16) = pairs_ref[pi];
                                let col0 = &cands_ref[0][c0_u16 as usize];
                                let col1 = &cands_ref[1][c1_u16 as usize];
                                let mut r_cnt = 0usize;
                                if col0.need_refuel_count > 0 {
                                    req_buf[r_cnt] = make_refuel_req_spec(prob, 0, col0);
                                    r_cnt += 1;
                                }
                                if col1.need_refuel_count > 0 {
                                    req_buf[r_cnt] = make_refuel_req_spec(prob, 1, col1);
                                    r_cnt += 1;
                                }
                                if r_cnt > 0 && !check_tankers_feasible(prob, &req_buf[..r_cnt]) {
                                    continue;
                                }
                                let (ch01, _) =
                                    bitor_and_popcount_256(&col0.chain_mask, &col1.chain_mask);
                                let mut visits = VisitLayers::default();
                                stock_limits.record(&mut visits, &col0.spot_mask, 0);
                                let dup = stock_limits.duplicates(&visits, &col1.spot_mask, 1);
                                stock_limits.record(&mut visits, &col1.spot_mask, 1);
                                let ud01 = i32::from(col0.udon_count) + i32::from(col1.udon_count) - dup;
                                let ec0 = (col0.end_cell as usize).min(MAX_CELLS - 1);
                                let ec1 = (col1.end_cell as usize).min(MAX_CELLS - 1);
                                let tie01 = (col0.continuation_val - col0.road_risk_cost)
                                    + ot_ref[ec0]
                                    + (col1.continuation_val - col1.road_risk_cost)
                                    + ot_ref[ec1];
                                sel_buf[0] = c0_u16;
                                sel_buf[1] = c1_u16;
                                ctx.dfs(2, &mut sel_buf, ch01, &visits, ud01, tie01, &mut req_buf, r_cnt);
                            }
                            *wo.lock().unwrap() = (ctx.combos_evaluated, ctx.top_k);
                        });
                    }
                });

                for wo in worker_outs {
                    let (ce, tk) = wo.into_inner().unwrap();
                    combos_evaluated += ce;
                    for tc in tk {
                        merge_top_combo(&mut global_top_k, tc, 16);
                    }
                }
            }
        }

        // Evaluate top_k synthesized plans in parallel across threads
        let mut eval_jobs: Vec<([u16; MAX_AGENTS], bool)> =
            Vec::with_capacity(global_top_k.len() * 2);
        for combo in &global_top_k {
            eval_jobs.push((combo.sel, true));
            if !prob.is_last_day && prob.num_tankers > 0 {
                eval_jobs.push((combo.sel, false));
            }
        }

        let eval_one = |sel: &[u16; MAX_AGENTS], eod_topup: bool| -> Option<StitchResult> {
            let mut plan_opt = synthesize_stitched_flat_plan(prob, &cands, sel, eod_topup);
            let mut tr_opt = plan_opt.as_ref().map(|plan| {
                simulate_day_trace(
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
                    plan,
                    true,
                )
            });
            // Blueprint C3.1: If pre-baked column refuel windows conflicted, re-sync Tanker via decode_and_score!
            if tr_opt.as_ref().is_none_or(|t| !t.valid) && prob.num_tankers > 0 {
                let mut st = crate::solver::CandidateState::default();
                for p in 0..prob.num_patrols {
                    let aid = prob.patrol_ids[p];
                    let col = &cands[p][sel[p] as usize];
                    let mut cur = prob.agent_cell[aid];
                    let mut seen = BitMask256::default();
                    if cur >= 0 && (cur as usize) < prob.grid.n {
                        let sp0 = prob.cell_spot[cur as usize];
                        if sp0 >= 0 && col.spot_mask.get(sp0) && !seen.get(sp0) {
                            seen.set(sp0);
                            st.route[aid][st.len[aid] as usize] = sp0 as i16;
                            st.len[aid] += 1;
                        }
                    }
                    let mut rf_idx = -1i16;
                    let mut elapsed = 0i32;
                    for (&k, &v) in col.acts_kind.iter().zip(col.acts_val.iter()) {
                        if k == 0 && cur >= 0 && (cur as usize) < prob.grid.n && (0..6).contains(&v) {
                            let sc = prob.grid.step_cost[cur as usize] as i32;
                            let nb = prob.grid.neigh[cur as usize][v as usize];
                            if nb >= 0 {
                                elapsed += sc;
                                cur = nb;
                                let sp = prob.cell_spot[cur as usize];
                                if sp >= 0
                                    && col.spot_mask.get(sp)
                                    && !seen.get(sp)
                                    && (st.len[aid] as usize) < crate::grid::MAX_SPOTS
                                {
                                    seen.set(sp);
                                    st.route[aid][st.len[aid] as usize] = sp as i16;
                                    st.len[aid] += 1;
                                }
                            }
                        } else if k == 1 {
                            elapsed += v.max(0) as i32;
                        }
                        if col.need_refuel_count > 0
                            && rf_idx < 0
                            && elapsed >= col.req_earliest_t as i32
                        {
                            rf_idx = st.len[aid] as i16;
                        }
                    }
                    if col.need_refuel_count > 0 {
                        st.mid_refuel[aid][0] = if rf_idx >= 0 {
                            rf_idx
                        } else {
                            (st.len[aid] / 2) as i16
                        };
                    } else if eod_topup
                        && !prob.is_last_day
                        && (col.end_fuel as i32) < prob.danger_fuel_line
                    {
                        st.mid_refuel[aid][0] = st.len[aid] as i16;
                    }
                }
                let mut ws = crate::solver::DecodeWorkspace::new();
                let mut r_plan = FlatPlan::default();
                let mut r_metrics = crate::solver::DecodedMetrics::default();
                crate::solver::decode_and_score(prob, &st, &mut ws, &mut r_plan, &mut r_metrics);
                if r_metrics.valid {
                    let r_tr = simulate_day_trace(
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
                        &r_plan,
                        true,
                    );
                    if r_tr.valid {
                        plan_opt = Some(r_plan);
                        tr_opt = Some(r_tr);
                    }
                }
            }
            let (plan, tr) = plan_opt.zip(tr_opt)?;
            if !tr.valid {
                return None;
            }
            let score = canonical_plan_score(prob, &tr)
                .saturating_add(compute_trace_oracle_bonus(prob, &tr, &oracle_tbl, has_oracle));
            Some(StitchResult {
                plan,
                alt_plans: Vec::new(),
                canonical_score: score,
                daily_chains: tr.daily_chains,
                udons: tr.udons,
                combos_evaluated,
            })
        };

        let mut all_res: Vec<StitchResult> = Vec::with_capacity(eval_jobs.len());
        if n_workers <= 1 || eval_jobs.len() <= 2 {
            for (sel, eod_topup) in &eval_jobs {
                if let Some(res) = eval_one(sel, *eod_topup) {
                    all_res.push(res);
                }
            }
        } else {
            let next_ej = AtomicUsize::new(0);
            let ej_workers = n_workers.min(eval_jobs.len());
            let ej_outs: Vec<std::sync::Mutex<Vec<(usize, StitchResult)>>> = (0..ej_workers)
                .map(|_| std::sync::Mutex::new(Vec::new()))
                .collect();
            let jobs_ref = &eval_jobs;
            thread::scope(|scope| {
                for eo in &ej_outs {
                    let nej_ref = &next_ej;
                    scope.spawn(move || {
                        let mut loc = Vec::new();
                        loop {
                            let ji = nej_ref.fetch_add(1, AtomicOrd::Relaxed);
                            if ji >= jobs_ref.len() {
                                break;
                            }
                            let (ref sel, eod_topup) = jobs_ref[ji];
                            if let Some(res) = eval_one(sel, eod_topup) {
                                loc.push((ji, res));
                            }
                        }
                        *eo.lock().unwrap() = loc;
                    });
                }
            });
            let mut ordered: Vec<Option<StitchResult>> = (0..eval_jobs.len()).map(|_| None).collect();
            for eo in ej_outs {
                for (ji, res) in eo.into_inner().unwrap() {
                    ordered[ji] = Some(res);
                }
            }
            all_res.extend(ordered.into_iter().flatten());
        }

        let mut best_res: Option<StitchResult> = None;
        if !all_res.is_empty() {
            all_res.sort_unstable_by(|a, b| b.canonical_score.cmp(&a.canonical_score));
            let mut top = all_res.remove(0);
            let min_keep_ch = top.daily_chains - 1;
            let mut alts = Vec::with_capacity(3);
            for cand in all_res {
                if cand.daily_chains < min_keep_ch {
                    continue;
                }
                let is_dup = (cand.plan.total_len == top.plan.total_len
                    && cand.plan.vals[..cand.plan.total_len] == top.plan.vals[..top.plan.total_len])
                    || alts.iter().any(|ap: &FlatPlan| {
                        cand.plan.total_len == ap.total_len
                            && cand.plan.vals[..cand.plan.total_len] == ap.vals[..ap.total_len]
                    });
                if !is_dup {
                    alts.push(cand.plan);
                    if alts.len() >= 3 {
                        break;
                    }
                }
            }
            top.alt_plans = alts;
            best_res = Some(top);
        }

        if best_res.is_none() {
            let plan = crate::wire::make_emergency_wait_plan(prob.num_agents, prob.day_steps);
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
                let score = canonical_plan_score(prob, &tr)
                    .saturating_add(compute_trace_oracle_bonus(prob, &tr, &oracle_tbl, has_oracle));
                best_res = Some(StitchResult {
                    plan,
                    alt_plans: Vec::new(),
                    canonical_score: score,
                    daily_chains: tr.daily_chains,
                    udons: tr.udons,
                    combos_evaluated,
                });
            }
        }

        best_res
    }
}
