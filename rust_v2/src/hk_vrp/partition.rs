use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct PatrolEval {
    pub(super) steps: i32,
    pub(super) fuel: i32,
    pub(super) eff_steps: i32,
    pub(super) f_over: i32,
    pub(super) min_tk_d: i32,
    pub(super) alt_no_rf_steps: i32,
    pub(super) alt_no_rf_fuel: i32,
    pub(super) low_fuel_pen: i32,
    pub(super) end_cell: i16,
    pub(super) alt_no_rf_end: i16,
    pub(super) rf_cell: i16,
    pub(super) rf_patrol_t: i16,
    pub(super) rf_rem_s: i16,
    pub(super) rf_tk_d: i16,
    pub(super) rf2_cell: i16,
    pub(super) rf2_patrol_t: i16,
    pub(super) rf2_rem_s: i16,
    pub(super) need_rf: u8,
    pub(super) best_mode: u8,
    pub(super) alt_no_rf_mode: u8,
}

#[derive(Clone)]
pub(super) struct PartitionSnap {
    pub(super) key: (u8, i32, i32, i32, i64, i32, i32), // (strict_feas, cov, new_m, -s_over, -lf_pen, -makespan, -sum_s)
    pub(super) hash: u64,
    pub(super) p_spots: Vec<Vec<u16>>,
    pub(super) p_modes: Vec<u8>,
    pub(super) p_need_rf: Vec<u8>,
}

pub(super) struct ActiveProblemView {
    pub(super) nc: usize,
    pub(super) chain_id: Vec<i32>,
    pub(super) is_new_match: Vec<bool>,
    pub(super) chain_spots: Vec<Vec<u16>>,
    pub(super) spot_to_cidx: [i16; MAX_SPOTS],
    pub(super) cell_rf_node: [u8; MAX_CELLS],
    pub(super) rf_node_cnt: usize,
    pub(super) tk_node_dist: Vec<u16>,
}

impl ActiveProblemView {
    pub(super) fn build(prob: &SolverProblem) -> Self {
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
    pub(super) fn tk_steps(&self, c1: i16, c2: i16) -> i32 {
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
pub(super) fn min_steps_mixed_modes(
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
    matheuristic_mode && !is_test_build && players == 1
}

#[inline]
pub(super) fn single_ov_split_enabled(prob: &SolverProblem) -> bool {
    resolve_single_ov_split_enabled(prob.matheuristic_mode, prob.players, cfg!(test))
}

#[inline]
pub(super) fn eval_patrol_hk(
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
pub(super) fn best_spot_for_patrol(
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
pub(super) fn compute_partition_hash(p_spots: &[Vec<u16>]) -> u64 {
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

pub(super) struct PartitionState {
    pub(super) assign_p: Vec<i8>,
    pub(super) assign_s: Vec<u16>,
    pub(super) p_chains: Vec<Vec<usize>>,
    pub(super) p_spots: Vec<Vec<u16>>,
    pub(super) p_eval: Vec<PatrolEval>,
    pub(super) cov_cnt: i32,
    pub(super) new_match_cnt: i32,
    pub(super) single_tk_w: i32,
    pub(super) eod_disp_w: i32,
    pub(super) eod_disp_h: i32,
    pub(super) eod_quad_mask: u8,
    pub(super) starve_tom_line: i32,
    pub(super) starve_patrol_fuel: [i32; MAX_AGENTS],
}

impl PartitionState {
    pub(super) fn new(np: usize, nc: usize) -> Self {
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
    pub(super) fn add_chain(&mut self, view: &ActiveProblemView, p: usize, cidx: usize, sp: u16) {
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
    pub(super) fn remove_chain_at(&mut self, view: &ActiveProblemView, p: usize, pos: usize) -> (usize, u16) {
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
    pub(super) fn resolve_rf_plan(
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
    pub(super) fn score(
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

pub(super) fn push_archive(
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

pub(super) fn push_cov_archive(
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

pub(super) fn init_partition_worker(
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
