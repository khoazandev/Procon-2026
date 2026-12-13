use super::*;

#[derive(Clone)]
pub struct CandidateState {
    pub len: [u8; MAX_AGENTS],
    pub route: [[i16; MAX_SPOTS]; MAX_AGENTS],
    pub mid_refuel: [[i16; 2]; MAX_AGENTS],
}

impl Default for CandidateState {
    fn default() -> Self {
        Self {
            len: [0; MAX_AGENTS],
            route: [[0; MAX_SPOTS]; MAX_AGENTS],
            mid_refuel: [[-1; 2]; MAX_AGENTS],
        }
    }
}

impl CandidateState {
    #[inline(always)]
    pub fn copy_active_from(&mut self, src: &Self, num_agents: usize) {
        self.len = src.len;
        self.mid_refuel = src.mid_refuel;
        let na = num_agents.min(MAX_AGENTS);
        for a in 0..na {
            let l = src.len[a] as usize;
            if l > 0 {
                self.route[a][..l].copy_from_slice(&src.route[a][..l]);
            }
        }
    }

    #[inline]
    pub fn route_signature(&self, num_agents: usize) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let na = num_agents.min(MAX_AGENTS);
        for a in 0..na {
            let l = self.len[a] as usize;
            h ^= (l as u64).wrapping_add(0x9e37_79b9);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
            for &sp in &self.route[a][..l] {
                h ^= (sp as u16) as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        h
    }

    #[inline]
    pub fn basin_signature(&self, num_agents: usize) -> u64 {
        let mut h: u64 = 0x517c_c1b7_2722_0a95;
        let na = num_agents.min(MAX_AGENTS);
        for a in 0..na {
            let l = self.len[a] as usize;
            let mut set_xor: u64 = 0;
            for &sp in &self.route[a][..l] {
                let mut x = ((sp as u16 as u64) + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                x ^= x >> 30;
                set_xor ^= x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
            }
            let rf = ((self.mid_refuel[a][0] >= 0) as u64)
                | (((self.mid_refuel[a][1] >= 0) as u64) << 1);
            h = h
                .rotate_left(7)
                .wrapping_add(set_xor ^ (rf.wrapping_mul(0x94d0_49bb_1331_11eb)));
        }
        h
    }
}

#[inline(always)]
pub(crate) fn normalize_refuels(st: &mut CandidateState, aid: usize) {
    let len = st.len[aid] as i16;
    let mut r0 = st.mid_refuel[aid][0];
    let mut r1 = st.mid_refuel[aid][1];
    if r0 < 0 || r0 > len {
        r0 = -1;
    }
    if r1 < 0 || r1 > len {
        r1 = -1;
    }
    if r0 == -1 && r1 >= 0 {
        r0 = r1;
        r1 = -1;
    }
    if r0 >= 0 && r1 >= 0 {
        if r0 > r1 {
            std::mem::swap(&mut r0, &mut r1);
        }
        if r0 == r1 {
            r1 = -1;
        }
    }
    st.mid_refuel[aid][0] = r0;
    st.mid_refuel[aid][1] = r1;
}

impl CandidateState {
    pub(super) fn remap_anchors(&mut self, aid: usize, mut map: impl FnMut(usize) -> Option<usize>) {
        for marker in &mut self.mid_refuel[aid] {
            if *marker > 0 {
                *marker = map(*marker as usize - 1).map_or(-1, |index| (index + 1) as i16);
            }
        }
        normalize_refuels(self, aid);
    }

    pub(super) fn insert_visit(&mut self, aid: usize, index: usize, spot: i16) {
        let len = self.len[aid] as usize;
        self.route[aid].copy_within(index..len, index + 1);
        self.route[aid][index] = spot;
        self.len[aid] += 1;
        self.remap_anchors(aid, |i| Some(i + usize::from(i >= index)));
    }

    pub(super) fn remove_visit(&mut self, aid: usize, index: usize) {
        self.route[aid].copy_within(index + 1..self.len[aid] as usize, index);
        self.len[aid] -= 1;
        self.remap_anchors(aid, |i| (i != index).then(|| i - usize::from(i > index)));
    }

    pub(super) fn replace_visit(&mut self, aid: usize, index: usize, spot: i16) {
        self.route[aid][index] = spot;
        self.remap_anchors(aid, |i| (i != index).then_some(i));
    }

    pub(super) fn reverse_visits(&mut self, aid: usize, first: usize, last: usize) {
        self.route[aid][first..=last].reverse();
        self.remap_anchors(aid, |i| Some(if (first..=last).contains(&i) { first + last - i } else { i }));
    }

    pub(super) fn rotate_visits(&mut self, aid: usize, first: usize, last: usize) {
        self.route[aid][first..=last].rotate_left(1);
        self.remap_anchors(aid, |i| Some(if i == first { last } else if (first..=last).contains(&i) { i - 1 } else { i }));
    }
}

#[derive(Clone, Copy)]
pub struct DecodedMetrics {
    pub objective: i64,
    pub new_match_chains: i32,
    pub daily_chains: i32,
    pub udons: i32,
    pub park_bonus: i32,
    pub end_fuel_sum: i32,
    pub valid: bool,
    pub reached_len: [u8; MAX_AGENTS],
    pub actual_refuel: [[i16; 2]; MAX_AGENTS],
    pub(super) tail_start: [i32; MAX_AGENTS],
}

impl Default for DecodedMetrics {
    fn default() -> Self {
        Self {
            objective: i64::MIN / 2,
            new_match_chains: 0,
            daily_chains: 0,
            udons: 0,
            park_bonus: 0,
            end_fuel_sum: 0,
            valid: false,
            reached_len: [0; MAX_AGENTS],
            actual_refuel: [[-1; 2]; MAX_AGENTS],
            tail_start: [0; MAX_AGENTS],
        }
    }
}

#[inline(always)]
pub(crate) fn canonicalize_state(st: &mut CandidateState, m: &DecodedMetrics, prob: &SolverProblem) {
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        st.len[aid] = m.reached_len[aid];
        st.mid_refuel[aid][0] = m.actual_refuel[aid][0];
        st.mid_refuel[aid][1] = m.actual_refuel[aid][1];
        normalize_refuels(st, aid);
    }
}

#[inline(always)]
pub(crate) fn approx_route_steps(prob: &SolverProblem, st: &CandidateState, aid: usize) -> i32 {
    let mut t = (if st.mid_refuel[aid][0] >= 0 { 6 } else { 0 })
        + (if st.mid_refuel[aid][1] >= 0 { 6 } else { 0 });
    let mut prev_c = prob.agent_cell[aid];
    let len = st.len[aid] as usize;
    for i in 0..len {
        let sc = prob.spot_cell[st.route[aid][i] as usize];
        let d = prob.p_steps(0, prev_c, sc);
        t += if d >= INF_DIST { 100 } else { d };
        prev_c = sc;
    }
    t
}

#[derive(Clone, Copy, Default)]
pub struct LegPoint {
    pub t: i16,
    pub fuel: i16,
    pub mode: i8,
    pub prev_idx: i8,
    pub clean_legs: u8,
}

pub struct DecodeWorkspace {
    pub p_kind: Vec<[i32; MAX_ACT_PER_AGENT]>,
    pub p_val: Vec<[i32; MAX_ACT_PER_AGENT]>,
    pub tk_kind: Vec<[i32; MAX_ACT_PER_AGENT]>,
    pub tk_val: Vec<[i32; MAX_ACT_PER_AGENT]>,
    pub pareto_front: Vec<[LegPoint; MAX_FRONT]>,
    pub pareto_fcount: Vec<usize>,
    pub road_stays_cell: Box<[u16; MAX_CELLS]>,
    pub touched_roads: Box<[u16; MAX_CELLS]>,
    pub touched_road_cnt: usize,
    pub(super) archive_tail_visits: bool,
    pub preserve_route_endpoints: bool,
    pub lock_exact_endpoints: bool,
}

impl DecodeWorkspace {
    pub fn new() -> Self {
        let road_stays: Box<[u16; MAX_CELLS]> = vec![0u16; MAX_CELLS]
            .into_boxed_slice()
            .try_into()
            .unwrap();
        let touched: Box<[u16; MAX_CELLS]> = vec![0u16; MAX_CELLS]
            .into_boxed_slice()
            .try_into()
            .unwrap();
        Self {
            p_kind: vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            p_val: vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            tk_kind: vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            tk_val: vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS],
            pareto_front: vec![[LegPoint::default(); MAX_FRONT]; MAX_SPOTS + 1],
            pareto_fcount: vec![0; MAX_SPOTS + 1],
            road_stays_cell: road_stays,
            touched_roads: touched,
            touched_road_cnt: 0,
            archive_tail_visits: false,
            preserve_route_endpoints: false,
            lock_exact_endpoints: false,
        }
    }
}

impl Default for DecodeWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_pareto_chain_inner(
    prob: &SolverProblem,
    ws: &mut DecodeWorkspace,
    start_cell: i32,
    start_t: i32,
    start_fuel: i32,
    stops: &[i16],
    out_modes: &mut [i8],
    before_refuel: bool,
    earliest_tk_arr_t: i32,
    detour_tier: u8,
) -> (i32, i32, usize) {
    let stop_count = stops.len();
    if stop_count == 0 {
        return (start_t, start_fuel, 0);
    }
    ws.pareto_front[0][0] = LegPoint {
        t: start_t as i16,
        fuel: start_fuel as i16,
        mode: -1,
        prev_idx: -1,
        clean_legs: 0,
    };
    ws.pareto_fcount[0] = 1;

    let mut prev_cell = start_cell;
    let mut max_reached = 0usize;

    for seg in 0..stop_count {
        let dst_cell = prob.spot_cell[stops[seg] as usize];
        let mut modes = [0i32; 4];
        let mut dss = [0i32; 4];
        let mut dfs = [0i32; 4];
        let mut mc = 0usize;

        let use_clean_3d = detour_tier == 1 && prob.matheuristic_mode && !prob.compact_apsp;
        let mode_order: &[usize] = match detour_tier {
            2 => &[3],
            1 if use_clean_3d => &[3, 2, 1, 0],
            1 => &[3, 2, 1],
            _ => &[0, 1, 2, 3],
        };
        for &m in mode_order {
            let (ds, df) = if seg == 0
                && start_t == 0
                && prev_cell == dst_cell
                && prev_cell >= 0
                && (prev_cell as usize) < prob.grid.n
                && prob.grid.step_cost[prev_cell as usize] == 1
                && prob.spot_stock[stops[0] as usize] > 0
            {
                (1, 0)
            } else {
                (prob.p_steps(m, prev_cell, dst_cell), prob.p_fuel(m, prev_cell, dst_cell))
            };
            if ds >= INF_DIST || df >= INF_DIST {
                continue;
            }
            let m_clean = use_clean_3d && m == 3;
            let mut dom = false;
            for k in 0..mc {
                let k_clean = use_clean_3d && modes[k] == 3;
                if dss[k] <= ds && dfs[k] <= df && (k_clean || !m_clean) {
                    dom = true;
                    break;
                }
            }
            if !dom {
                let mut nw = 0usize;
                for k in 0..mc {
                    let k_clean = use_clean_3d && modes[k] == 3;
                    if !(ds <= dss[k] && df <= dfs[k] && (m_clean || !k_clean)) {
                        modes[nw] = modes[k];
                        dss[nw] = dss[k];
                        dfs[nw] = dfs[k];
                        nw += 1;
                    }
                }
                mc = nw;
                modes[mc] = m as i32;
                dss[mc] = ds;
                dfs[mc] = df;
                mc += 1;
            }
        }

        let mut raw = [LegPoint::default(); MAX_FRONT * 4];
        let mut rcount = 0usize;
        for i in 0..ws.pareto_fcount[seg] {
            let pt = ws.pareto_front[seg][i];
            for k in 0..mc {
                let nt = pt.t as i32 + dss[k];
                let nf = pt.fuel as i32 - dfs[k];
                if nt <= prob.day_steps && nf >= 0 {
                    raw[rcount] = LegPoint {
                        t: nt as i16,
                        fuel: nf as i16,
                        mode: modes[k] as i8,
                        prev_idx: i as i8,
                        clean_legs: pt.clean_legs.saturating_add(u8::from(use_clean_3d && modes[k] == 3)),
                    };
                    rcount += 1;
                }
            }
        }
        if rcount == 0 {
            break;
        }

        let mut undom = [LegPoint::default(); MAX_FRONT * 4];
        let mut un_cnt = 0usize;
        if use_clean_3d {
            raw[..rcount].sort_unstable_by(|a, b| match a.t.cmp(&b.t) {
                Ordering::Equal => match b.clean_legs.cmp(&a.clean_legs) {
                    Ordering::Equal => b.fuel.cmp(&a.fuel),
                    ord => ord,
                },
                ord => ord,
            });
            let mut best_f_ge = [-1i32; MAX_SPOTS + 2];
            for i in 0..rcount {
                let cl = (raw[i].clean_legs as usize).min(MAX_SPOTS + 1);
                let rf = raw[i].fuel as i32;
                if rf > best_f_ge[cl] {
                    for slot in &mut best_f_ge[..=cl] {
                        if rf > *slot {
                            *slot = rf;
                        }
                    }
                    undom[un_cnt] = raw[i];
                    un_cnt += 1;
                }
            }
        } else {
            raw[..rcount].sort_unstable_by(|a, b| match a.t.cmp(&b.t) {
                Ordering::Equal => b.fuel.cmp(&a.fuel),
                ord => ord,
            });
            let mut best_f = -1i32;
            for i in 0..rcount {
                if raw[i].fuel as i32 > best_f {
                    best_f = raw[i].fuel as i32;
                    undom[un_cnt] = raw[i];
                    un_cnt += 1;
                }
            }
        }
        let out_n = if un_cnt <= MAX_FRONT {
            ws.pareto_front[seg + 1][..un_cnt].copy_from_slice(&undom[..un_cnt]);
            un_cnt
        } else if prob.current_day >= 2 && MAX_FRONT >= 2 {
            // Preserve both fastest (0) and highest-fuel off-road (un_cnt - 1) Pareto endpoints!
            for k in 0..MAX_FRONT {
                let idx = (k * (un_cnt - 1)) / (MAX_FRONT - 1);
                ws.pareto_front[seg + 1][k] = undom[idx];
            }
            MAX_FRONT
        } else {
            ws.pareto_front[seg + 1][..MAX_FRONT].copy_from_slice(&undom[..MAX_FRONT]);
            MAX_FRONT
        };
        ws.pareto_fcount[seg + 1] = out_n;
        max_reached = seg + 1;
        prev_cell = dst_cell;
    }

    if max_reached == 0 {
        return (start_t, start_fuel, 0);
    }

    let mut best_idx = 0usize;
    let mut best_val = i64::MIN;
    let stl = prob.starve_fuel_line as i64;
    let dl = prob.danger_fuel_line as i64;
    let sl = prob.safe_fuel_line as i64;

    for i in 0..ws.pareto_fcount[max_reached] {
        let pt = ws.pareto_front[max_reached][i];
        let v = if before_refuel {
            let eff_t = (pt.t as i32).max(earliest_tk_arr_t) as i64;
            let hyper_road_save_pre = !prob.is_last_day
                && prob.current_day >= 2
                && prob.day_steps >= 74
                && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
                && prob.horizon_min_steps <= 76;
            if hyper_road_save_pre {
                let clean_pre_w = if !prob.matheuristic_mode {
                    0i64
                } else if prob.day_steps >= 88 {
                    4_800i64
                } else {
                    1_800i64
                };
                -eff_t * 420
                    - (pt.t as i64) * 5
                    + (pt.fuel as i64) * 3_200
                    + (pt.clean_legs as i64) * clean_pre_w
            } else {
                -eff_t * 1_000 - (pt.t as i64) * 5 + (pt.fuel as i64) * 2
            }
        } else if prob.is_last_day {
            // Leave step slack on last day so Stage 4 greedy scavenger can grab extra Udons!
            let rem_s = (prob.day_steps - pt.t as i32) as i64;
            rem_s * 2_500 + (pt.fuel as i64) * 400
        } else {
            let ef = pt.fuel as i64;
            let high_p_ratio = prob.num_tankers == 1 && prob.num_patrols >= 5;
            let (stl_w, dl_w, mid_f_w) = if high_p_ratio {
                (34_000i64, 13_500i64, 3_600i64)
            } else {
                (
                    16_000i64,
                    5_500i64,
                    if prob.fuel_limit < 85 { 2_200i64 } else { 1_100i64 },
                )
            };
            let fv = if ef < stl {
                ef * stl_w
            } else if ef < dl {
                stl * stl_w + (ef - stl) * dl_w
            } else if ef < sl {
                stl * stl_w + (dl - stl) * dl_w + (ef - dl) * mid_f_w
            } else {
                stl * stl_w + (dl - stl) * dl_w + (sl - dl) * mid_f_w + (ef - sl) * 120
            };
            let rem_s = (prob.day_steps - pt.t as i32) as i64;
            let hyper_road_save = (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
                && prob.horizon_min_steps <= 76
                && prob.day_steps >= 72;
            if hyper_road_save {
                // On hyper-fragile setup days, prefer higher remaining fuel + off-road mode-3 legs
                // among already-feasible max_reached tours, while leaving EOD slack (< 48k = 1 clean leg)
                // so the single Tanker can top up the patrol AND stage back to the central hub!
                let (clean_w, slack_cap, slack_w) = if prob.matheuristic_mode {
                    (48_000i64, 18i64, 2_400i64)
                } else {
                    (0i64, 4i64, 2_000i64)
                };
                fv + ef * 16_000 + (pt.clean_legs as i64) * clean_w + rem_s.min(slack_cap) * slack_w
            } else {
                let park_slack = rem_s.min(13);
                let extra_slack = (rem_s - 13).max(0);
                fv + park_slack * 9_500 + extra_slack * 1_400
            }
        };
        if v > best_val {
            best_val = v;
            best_idx = i;
        }
    }

    let mut cur_i = best_idx;
    let end_t = ws.pareto_front[max_reached][cur_i].t as i32;
    let end_f = ws.pareto_front[max_reached][cur_i].fuel as i32;
    for seg in (1..=max_reached).rev() {
        out_modes[seg - 1] = ws.pareto_front[seg][cur_i].mode;
        cur_i = ws.pareto_front[seg][cur_i].prev_idx as usize;
    }
    (end_t, end_f, max_reached)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_pareto_chain(
    prob: &SolverProblem,
    ws: &mut DecodeWorkspace,
    start_cell: i32,
    start_t: i32,
    start_fuel: i32,
    stops: &[i16],
    out_modes: &mut [i8],
    before_refuel: bool,
    earliest_tk_arr_t: i32,
) -> (i32, i32, usize) {
    let hyper_road_save = !prob.is_last_day
        && prob.current_day >= 2
        && (prob.jam_th * (prob.players.max(1) as f64) <= 2.5)
        && prob.horizon_min_steps <= 76
        && prob.day_steps >= 72
        && !stops.is_empty();
    if hyper_road_save {
        if !prob.compact_apsp && prob.matheuristic_mode && prob.day_steps >= 74 {
            let (dt3, df3, dr3) = run_pareto_chain_inner(
                prob,
                ws,
                start_cell,
                start_t,
                start_fuel,
                stops,
                out_modes,
                before_refuel,
                earliest_tk_arr_t,
                2,
            );
            if dr3 == stops.len() && (before_refuel || df3 >= prob.danger_fuel_line) {
                return (dt3, df3, dr3);
            }
        }
        let (dt, df, dreached) = run_pareto_chain_inner(
            prob,
            ws,
            start_cell,
            start_t,
            start_fuel,
            stops,
            out_modes,
            before_refuel,
            earliest_tk_arr_t,
            1,
        );
        if dreached == stops.len() {
            return (dt, df, dreached);
        }
    }
    run_pareto_chain_inner(
        prob,
        ws,
        start_cell,
        start_t,
        start_fuel,
        stops,
        out_modes,
        before_refuel,
        earliest_tk_arr_t,
        0,
    )
}

#[inline(always)]
pub(crate) fn record_spot_visit(
    prob: &SolverProblem,
    cell: i32,
    aid: usize,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
) {
    let sp = prob.cell_spot[cell as usize];
    if sp >= 0 {
        let spu = sp as usize;
        if !agent_vis[aid].get(sp) && rem_stock[spu] > 0 {
            rem_stock[spu] -= 1;
            agent_vis[aid].set(sp);
            cov_chains.set(prob.spot_chain[spu]);
        }
    }
}

pub(crate) fn append_tanker_moves_until(
    prob: &SolverProblem,
    start_cell: i32,
    target_cell: i32,
    deadline_t: i32,
    cur_t: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
) -> i32 {
    let mut cur = start_cell;
    let lim_t = deadline_t.min(prob.day_steps);
    let try_offroad = prob.has_tanker_detour_paths()
        && !prob.is_last_day
        && (prob.fragile_roads || prob.eve_of_bottleneck);
    while cur != target_cell && *count < max_len {
        let d = if try_offroad && *cur_t + prob.p_steps(3, cur, target_cell) <= lim_t {
            prob.p_dir(3, cur, target_cell)
        } else {
            prob.t_dir(cur, target_cell)
        };
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps {
            break;
        }
        kinds[*count] = 0;
        vals[*count] = d as i32;
        *count += 1;
        *cur_t += sc;
        cur = nb;
    }
    cur
}

pub(crate) fn append_tanker_moves(
    prob: &SolverProblem,
    start_cell: i32,
    target_cell: i32,
    cur_t: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
) -> i32 {
    append_tanker_moves_until(
        prob,
        start_cell,
        target_cell,
        prob.day_steps,
        cur_t,
        kinds,
        vals,
        count,
        max_len,
    )
}

pub(crate) fn append_patrol_moves_tracked(
    prob: &SolverProblem,
    aid: usize,
    start_cell: i32,
    target_cell: i32,
    mode: usize,
    cur_t: &mut i32,
    cur_fuel: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
) -> i32 {
    append_patrol_moves_with_meeting(
        prob, aid, start_cell, target_cell, mode, cur_t, cur_fuel, kinds, vals,
        count, max_len, rem_stock, agent_vis, cov_chains, None, &mut false,
    )
}

pub(super) fn append_patrol_moves_with_meeting(
    prob: &SolverProblem,
    aid: usize,
    start_cell: i32,
    target_cell: i32,
    mode: usize,
    cur_t: &mut i32,
    cur_fuel: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
    meeting: Option<(i32, i32)>,
    met: &mut bool,
) -> i32 {
    let mut cur = start_cell;
    if cur == target_cell && *count == 0 && *cur_t == 0 && cur >= 0 {
        let cu = cur as usize;
        if cu < prob.grid.n {
            let sp = prob.cell_spot[cu];
            if sp >= 0 && rem_stock[sp as usize] > 0 && !agent_vis[aid].get(sp) {
                if prob.grid.step_cost[cu] == 1 {
                    if *cur_t + 1 <= prob.day_steps && *count < max_len {
                        kinds[*count] = 1;
                        vals[*count] = 1;
                        *count += 1;
                        *cur_t += 1;
                        record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
                    }
                } else {
                    record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
                }
            }
        }
    }
    while cur != target_cell && *count < max_len {
        let d = prob.p_dir(mode, cur, target_cell);
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let fc = prob.grid.fuel_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps || *cur_fuel < fc {
            break;
        }
        if *count == 0 && *cur_t == 0 && sc >= 2 {
            // First action at t=0 takes >=2 steps, so agent still stands on start_cell at t=1 Reflect!
            record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
        }
        kinds[*count] = 0;
        vals[*count] = d as i32;
        *count += 1;
        *cur_t += sc;
        *cur_fuel -= fc;
        cur = nb;
        record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
        if let Some((mc, mt)) = meeting {
            if !*met && cur == mc && *cur_t <= mt && mt <= prob.day_steps {
                if *cur_t < mt && *count < max_len {
                    kinds[*count] = 1;
                    vals[*count] = mt - *cur_t;
                    *count += 1;
                    *cur_t = mt;
                }
                if *cur_t == mt {
                    *cur_fuel = prob.fuel_limit;
                    *met = true;
                }
            }
        }
    }
    cur
}

#[derive(Clone, Copy)]
pub(super) struct RefuelReq {
    pub(super) orig_id: usize,
    pub(super) target_idx: usize,
    pub(super) requested_idx: usize,
    pub(super) seg_len: usize,
    pub(super) meet_cell: i32,
    pub(super) patrol_arr_t: i32,
    pub(super) rem_fuel: i32,
    pub(super) seg_modes: [i8; MAX_SPOTS],
}

impl Default for RefuelReq {
    fn default() -> Self {
        Self {
            orig_id: 0,
            target_idx: 0,
            requested_idx: 0,
            seg_len: 0,
            meet_cell: 0,
            patrol_arr_t: 0,
            rem_fuel: 0,
            seg_modes: [0; MAX_SPOTS],
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct PatrolIntercept {
    pub(super) tanker: usize,
    pub(super) cell: i32,
    pub(super) time: i32,
    pub(super) score: i32,
    pub(super) extra_mode: Option<usize>,
}

pub(super) fn skip_long_refuel(
    prob: &SolverProblem,
    req: &RefuelReq,
    suffix: &[i16],
    meet_cell: i32,
    meet_time: i32,
    patrol_arrival: i32,
) -> bool {
    if req.seg_len == 0 || req.rem_fuel < 18 || req.requested_idx > req.target_idx {
        return false;
    }
    let max_wait = ((prob.day_steps - patrol_arrival) / 2).max(12);
    let wait = meet_time - patrol_arrival;
    if wait <= max_wait {
        return false;
    }
    // If we skip the refuel, the patrol goes straight from the shop to its suffix.
    let mut from_without = req.meet_cell;
    let mut from_with = meet_cell;
    let mut fuel_without = 0i32;
    let mut steps_with = 0i32;
    for &spot in suffix {
        let dst = prob.spot_cell[spot as usize];
        let fuel = prob.p_fuel(1, from_without, dst);
        let steps = prob.p_steps(0, from_with, dst);
        fuel_without = if fuel >= INF_DIST { 500 } else { fuel_without.saturating_add(fuel) };
        steps_with = if steps >= INF_DIST { 500 } else { steps_with.saturating_add(steps) };
        from_without = dst;
        from_with = dst;
    }
    fuel_without <= req.rem_fuel
        && (meet_time.saturating_add(steps_with) > prob.day_steps || wait > max_wait + 6)
}

pub(super) fn find_patrol_intercept(
    prob: &SolverProblem,
    request: &RefuelReq,
    route: &[i16],
    start_cell: i32,
    start_time: i32,
    fuel: i32,
    tanker_cells: &[i32],
    tanker_times: &[i32],
    extra_mode: Option<usize>,
    score_limit: i32,
) -> Option<PatrolIntercept> {
    let legs = request.seg_len + usize::from(extra_mode.is_some());
    let mode_at = |i| if i == request.seg_len { extra_mode.unwrap() } else { request.seg_modes[i] as usize };
    let mut cell = start_cell;
    let mut duration = 0;
    let mut total_burn = 0;
    for (i, &spot) in route[..legs].iter().enumerate() {
        let dst = prob.spot_cell[spot as usize];
        let mode = mode_at(i);
        let steps = prob.p_steps(mode, cell, dst);
        let burn = prob.p_fuel(mode, cell, dst);
        if steps >= INF_DIST || burn >= INF_DIST {
            return None;
        }
        duration += steps;
        total_burn += burn;
        cell = dst;
    }
    let arrival = start_time + duration;
    if arrival > prob.day_steps || total_burn > fuel + prob.fuel_limit {
        return None;
    }

    let mut best = None;
    let mut best_score = score_limit;
    let mut cell = start_cell;
    let mut time = start_time;
    let mut burned = 0;
    let mut moves = 0;
    for (i, &spot) in route[..legs].iter().enumerate() {
        let dst = prob.spot_cell[spot as usize];
        let mode = mode_at(i);
        while cell != dst {
            let dir = prob.p_dir(mode, cell, dst);
            if dir < 0 || moves == ACT_SAFE_CAP {
                return best;
            }
            let from = cell as usize;
            cell = prob.grid.neigh[from][dir as usize];
            time += prob.grid.step_cost[from] as i32;
            burned += prob.grid.fuel_cost[from] as i32;
            moves += 1;
            if cell < 0 || time > prob.day_steps || burned > fuel {
                return best;
            }
            let post_burn = total_burn - burned;
            if time < 1 || post_burn <= 0 || post_burn > prob.fuel_limit {
                continue;
            }
            let path_score = arrival * 8 + post_burn * 3;
            if path_score >= best_score {
                continue;
            }
            for (tanker, (&from, &ready)) in tanker_cells.iter().zip(tanker_times).enumerate() {
                let travel = prob.t_steps(from, cell);
                if travel >= INF_DIST {
                    continue;
                }
                let tk_arr = ready + travel;
                let wait = (tk_arr - time).max(0);
                let t_meet = time + wait;
                let adj_arrival = arrival + wait;
                let is_rd = !prob.is_last_day && prob.grid.is_road[cell as usize] != 0;
                let gap = (tk_arr - time).abs();
                let allow_rd_mismatch = prob.next_day_steps >= 90 || (prob.day_steps <= 68 && gap <= 6);
                if adj_arrival > prob.day_steps || (is_rd && tk_arr != time && !allow_rd_mismatch) {
                    continue;
                }
                let rd_pen = if is_rd && tk_arr != time { gap * 8 + 16 } else { 0 };
                let score = adj_arrival * 8
                    + post_burn * 3
                    + wait * 4
                    + rd_pen
                    + if extra_mode.is_some() { travel * 8 } else { 0 };
                if score < best_score {
                    best = Some(PatrolIntercept { tanker, cell, time: t_meet, score, extra_mode });
                    best_score = score;
                }
            }
        }
    }
    best
}
