use super::*;

#[derive(Clone, Copy)]
pub(crate) struct UdonBeamOpts {
    pub seed: u64,
    pub deep: bool,
    pub lock_eod: bool,
    pub min_end_fuels: Option<[i32; MAX_AGENTS]>,
    pub lock_tanker_cell: bool,
    pub check_roads: bool,
}

pub(super) const LOCKED_END_SPOT: u8 = u8::MAX - 1;

#[inline(always)]
pub(super) fn udon_chain_bit(ch: i32) -> u64 {
    if (0..64).contains(&ch) {
        1u64 << (ch as u32)
    } else {
        0
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct UdonBeamLeg {
    pub(super) mode: u8,
    pub(super) steps: i32,
    pub(super) fuel: i32,
    pub(super) road_stays: i32,
    pub(super) pass_spots: u64,
}

pub(super) struct UdonBeamLegTable {
    pub(super) n_spots: usize,
    pub(super) offsets: Vec<u32>,
    pub(super) legs: Vec<UdonBeamLeg>,
    pub(super) min_steps: Vec<i32>,
}

impl UdonBeamLegTable {
    #[inline(always)]
    pub(super) fn legs(&self, src: usize, dst: usize) -> &[UdonBeamLeg] {
        let idx = src * self.n_spots + dst;
        let b = self.offsets[idx] as usize;
        let e = self.offsets[idx + 1] as usize;
        &self.legs[b..e]
    }

    #[inline(always)]
    pub(super) fn min_step(&self, src: usize, dst: usize) -> i32 {
        self.min_steps[src * self.n_spots + dst]
    }
}

pub(super) fn build_udon_beam_legs(prob: &SolverProblem, deadline: Instant) -> Option<UdonBeamLegTable> {
    if Instant::now() >= deadline {
        return None;
    }
    let n_spots = prob.num_spots;
    let n_patrols = prob.num_patrols;
    let n_src = n_spots + n_patrols;
    let num_modes: usize = if prob.compact_apsp { 2 } else { 4 };
    let max_hops = prob.grid.n.min(ACT_SAFE_CAP);
    let mut src_cells = Vec::with_capacity(n_src);
    src_cells.extend_from_slice(&prob.spot_cell[..n_spots]);
    for pi in 0..n_patrols {
        src_cells.push(prob.agent_cell[prob.patrol_ids[pi]]);
    }

    let pairs = n_src * n_spots;
    let mut offsets = vec![0u32; pairs + 1];
    let mut legs: Vec<UdonBeamLeg> = Vec::with_capacity(pairs * 2);
    let mut min_steps = vec![INF_DIST; pairs];

    for (src, &scell) in src_cells.iter().enumerate() {
        if Instant::now() >= deadline {
            return None;
        }
        for dst in 0..n_spots {
            let pair_idx = src * n_spots + dst;
            offsets[pair_idx] = legs.len() as u32;
            let dcell = prob.spot_cell[dst];
            if scell < 0
                || dcell < 0
                || (scell as usize) >= prob.grid.n
                || (dcell as usize) >= prob.grid.n
            {
                continue;
            }
            if scell == dcell {
                min_steps[pair_idx] = 0;
                continue;
            }
            let mut tmp = [UdonBeamLeg::default(); 4];
            let mut tmp_len = 0usize;
            for mode in 0..num_modes {
                if prob.p_steps(mode, scell, dcell) >= INF_DIST {
                    continue;
                }
                let mut cur = scell;
                let mut steps = 0i32;
                let mut fuel = 0i32;
                let mut road_stays = 0i32;
                let mut pass_spots = 0u64;
                let mut hops = 0usize;
                while cur != dcell && hops < max_hops {
                    let d = prob.p_dir(mode, cur, dcell);
                    if d < 0 {
                        break;
                    }
                    let cu = cur as usize;
                    let nb = prob.grid.neigh[cu][d as usize];
                    if nb < 0 {
                        break;
                    }
                    let sc = i32::from(prob.grid.step_cost[cu]);
                    let fc = i32::from(prob.grid.fuel_cost[cu]);
                    steps += sc;
                    fuel += fc;
                    if prob.grid.is_road[cu] != 0 {
                        road_stays += (sc - 1).max(0);
                    }
                    if prob.grid.is_road[nb as usize] != 0 {
                        road_stays += 1;
                    }
                    cur = nb;
                    let sp = prob.cell_spot[cur as usize];
                    if sp >= 0 && (sp as usize) < n_spots {
                        pass_spots |= 1u64 << (sp as u32);
                    }
                    hops += 1;
                    if steps > prob.day_steps {
                        break;
                    }
                }
                if cur == dcell && steps > 0 && steps <= prob.day_steps {
                    pass_spots |= 1u64 << (dst as u32);
                    tmp[tmp_len] = UdonBeamLeg {
                        mode: mode as u8,
                        steps,
                        fuel,
                        road_stays,
                        pass_spots,
                    };
                    tmp_len += 1;
                    if steps < min_steps[pair_idx] {
                        min_steps[pair_idx] = steps;
                    }
                }
            }
            tmp[..tmp_len].sort_unstable_by(|a, b| {
                a.steps
                    .cmp(&b.steps)
                    .then_with(|| a.fuel.cmp(&b.fuel))
                    .then_with(|| a.road_stays.cmp(&b.road_stays))
                    .then_with(|| a.mode.cmp(&b.mode))
            });
            let leg_start = legs.len();
            for cand in &tmp[..tmp_len] {
                let dom = legs[leg_start..].iter().any(|k| {
                    k.steps <= cand.steps
                        && k.fuel <= cand.fuel
                        && k.road_stays <= cand.road_stays
                        && (k.pass_spots & cand.pass_spots) == cand.pass_spots
                });
                if !dom {
                    legs.push(*cand);
                }
            }
        }
    }
    offsets[pairs] = legs.len() as u32;
    Some(UdonBeamLegTable {
        n_spots,
        offsets,
        legs,
        min_steps,
    })
}

#[derive(Clone, Copy)]
pub(super) struct UdonBeamStep {
    pub(super) prev: u32,
    pub(super) spot: u8,
    pub(super) mode: u8,
    pub(super) wait_after: u16,
}

#[derive(Clone, Copy)]
pub(super) struct UdonBeamNode {
    pub(super) spot_mask: u64,
    pub(super) chain_mask: u64,
    pub(super) node: u8,
    pub(super) refueled: u8,
    pub(super) t: i32,
    pub(super) fuel: i32,
    pub(super) road_stays: i32,
    pub(super) prev_arena: u32,
    pub(super) step_spot: u8,
    pub(super) step_mode: u8,
    pub(super) step_wait: u16,
    pub(super) arena_idx: u32,
    pub(super) rank_score: i64,
    pub(super) eff_score: i64,
}

#[inline]
pub(super) fn materialize_udon_step(arena: &mut Vec<UdonBeamStep>, node: &mut UdonBeamNode) -> u32 {
    if node.arena_idx == u32::MAX {
        let idx = arena.len() as u32;
        arena.push(UdonBeamStep {
            prev: node.prev_arena,
            spot: node.step_spot,
            mode: node.step_mode,
            wait_after: node.step_wait,
        });
        node.arena_idx = idx;
    }
    node.arena_idx
}

#[derive(Clone, Copy)]
pub(super) struct UdonSlot {
    pub(super) score: i64,
    pub(super) arena_idx: u32,
    pub(super) spot_mask: u64,
    pub(super) chain_mask: u64,
}

#[inline]
pub(super) fn update_udon_slot(
    slots: &mut [Option<UdonSlot>; 5],
    slot_idx: usize,
    score: i64,
    arena: &mut Vec<UdonBeamStep>,
    node: &mut UdonBeamNode,
) {
    if slots[slot_idx].is_none_or(|best| score > best.score) {
        let a_idx = materialize_udon_step(arena, node);
        slots[slot_idx] = Some(UdonSlot {
            score,
            arena_idx: a_idx,
            spot_mask: node.spot_mask,
            chain_mask: node.chain_mask,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_locked_end_slots(
    slots: &mut [Option<UdonSlot>; 5],
    core_score: i64,
    soft_bonus: Option<i64>,
    fuel_ok: bool,
    spot_mask: u64,
    chain_mask: u64,
    closing_step: Option<UdonBeamStep>,
    arena: &mut Vec<UdonBeamStep>,
    node: &mut UdonBeamNode,
) {
    let checks: [(usize, i64); 4] = [
        (0, core_score),
        (1, if fuel_ok { core_score } else { i64::MIN }),
        (2, soft_bonus.map_or(i64::MIN, |sb| core_score + sb)),
        (
            3,
            if fuel_ok {
                soft_bonus.map_or(i64::MIN, |sb| core_score + sb)
            } else {
                i64::MIN
            },
        ),
    ];
    let any_better = checks
        .iter()
        .any(|&(idx, sc)| sc > i64::MIN && slots[idx].is_none_or(|best| sc > best.score));
    if !any_better {
        return;
    }
    let a_idx = match closing_step {
        None => materialize_udon_step(arena, node),
        Some(step) => {
            let prev_idx = materialize_udon_step(arena, node);
            let fin_idx = arena.len() as u32;
            arena.push(UdonBeamStep { prev: prev_idx, ..step });
            fin_idx
        }
    };
    for (idx, sc) in checks {
        if sc > i64::MIN && slots[idx].is_none_or(|best| sc > best.score) {
            slots[idx] = Some(UdonSlot {
                score: sc,
                arena_idx: a_idx,
                spot_mask,
                chain_mask,
            });
        }
    }
}

#[inline]
pub(super) fn classify_road_flow(flow: f64, busy_th: f64, jam_th: f64) -> i32 {
    if flow < busy_th {
        0
    } else if flow < jam_th {
        1
    } else {
        2
    }
}

pub(crate) fn lock_eod_preserved(
    prob: &SolverProblem,
    orig: &SimTraceResult,
    cand: &SimTraceResult,
) -> bool {
    lock_eod_preserved_with_rivals(prob, orig, cand, None)
}

pub(crate) fn lock_eod_preserved_with_rivals(
    prob: &SolverProblem,
    orig: &SimTraceResult,
    cand: &SimTraceResult,
    rival_stays: Option<&[f32]>,
) -> bool {
    lock_eod_preserved_with_floors(prob, orig, cand, rival_stays, None, true, true)
}

pub(crate) fn lock_eod_preserved_with_floors(
    prob: &SolverProblem,
    orig: &SimTraceResult,
    cand: &SimTraceResult,
    rival_stays: Option<&[f32]>,
    min_end_fuels: Option<&[i32; MAX_AGENTS]>,
    lock_tanker_cell: bool,
    check_roads: bool,
) -> bool {
    if !cand.valid || !cand.daily_chain_mask.contains_all(&orig.daily_chain_mask) {
        return false;
    }
    if prob.is_last_day {
        return true;
    }
    for a in 0..prob.num_agents {
        if prob.agent_type[a] == 0 {
            let min_f = min_end_fuels.map_or(orig.end_fuels[a], |floors| floors[a]);
            if cand.end_cells[a] != orig.end_cells[a] || cand.end_fuels[a] < min_f {
                return false;
            }
        } else if (lock_tanker_cell && cand.end_cells[a] != orig.end_cells[a])
            || cand.end_fuels[a] < orig.end_fuels[a]
        {
            return false;
        }
    }
    if !check_roads {
        return true;
    }
    let eff_p = (prob.players.max(1)) as f64;
    let n = prob.grid.n.min(orig.stays.len()).min(cand.stays.len());
    let rivals_valid = rival_stays.filter(|rs| rs.len() >= n);
    let busy_stays = prob.busy_th * eff_p;
    for c in 0..n {
        if prob.grid.is_road[c] != 0 && cand.stays[c] > orig.stays[c] {
            let prev_c = if prob.current_day >= 2 {
                prob.prev_road_stays[c].max(0)
            } else {
                0
            };
            let orig_own = orig.stays[c].max(0) as f64;
            let cand_own = cand.stays[c].max(0) as f64;
            if prob.players <= 1 {
                let f_orig = (prev_c as f64 + orig_own) / eff_p;
                let f_cand = (prev_c as f64 + cand_own) / eff_p;
                if classify_road_flow(f_cand, prob.busy_th, prob.jam_th)
                    > classify_road_flow(f_orig, prob.busy_th, prob.jam_th)
                {
                    return false;
                }
                continue;
            }
            // Without an expected-rival stay vector on multiplayer maps, disallow any road-stay increase.
            let Some(rs) = rivals_valid else {
                return false;
            };
            // 1. Crowd forecast (classify_two_day_crowd_traffic): include expected rival stays.
            let opp = (rs[c].max(0.0)) as f64;
            let prev_total = if prob.current_day >= 2 {
                (prev_c as f64) + opp
            } else {
                0.0
            };
            let crowd_orig = (prev_total + orig_own + opp) / eff_p;
            let crowd_cand = (prev_total + cand_own + opp) / eff_p;
            if classify_road_flow(crowd_cand, prob.busy_th, prob.jam_th)
                > classify_road_flow(crowd_orig, prob.busy_th, prob.jam_th)
            {
                return false;
            }
            // 2. Calibrated forecast (road_forecast::calibrated / build_robust_next_day_roads).
            let obs = match prob.grid.step_cost[c] {
                1 => 0,
                2 => 1,
                _ => 2,
            };
            let cal_bg = 0.75 * busy_stays * (1.0 + obs as f64);
            let cal_orig = (prev_c as f64 + orig_own + cal_bg) / eff_p;
            let cal_cand = (prev_c as f64 + cand_own + cal_bg) / eff_p;
            if classify_road_flow(cal_cand, prob.busy_th, prob.jam_th)
                > classify_road_flow(cal_orig, prob.busy_th, prob.jam_th)
            {
                return false;
            }
            // 3. Robust pessimistic escalation: adding any own stay on an already busy/jammed road
            // escalates worse[c] to jammed.
            if obs >= 1 && orig.stays[c] <= 0 && cand.stays[c] > 0 {
                return false;
            }
        }
    }
    true
}

#[inline]
pub(super) fn udon_est_fuel_score(prob: &SolverProblem, end_f: i32, other_min_ef: i32) -> i64 {
    if prob.is_last_day {
        return 0;
    }
    let ef = i64::from(end_f.max(0));
    let stl = i64::from(prob.starve_fuel_line);
    let dl = i64::from(prob.danger_fuel_line);
    let sl = i64::from(prob.safe_fuel_line);
    let mid_f_w = if prob.fuel_limit < 85 {
        4_200i64
    } else if (prob.eve_of_bottleneck || prob.fragile_roads)
        && (prob.horizon_min_steps <= 76 || prob.next_day_steps <= 75)
    {
        3_800i64
    } else {
        1_800i64
    };
    let mut sc = if ef < stl {
        ef * 55_000
    } else if ef < dl {
        stl * 55_000 + (ef - stl) * 15_500
    } else if ef < sl {
        stl * 55_000 + (dl - stl) * 15_500 + (ef - dl) * mid_f_w
    } else {
        stl * 55_000 + (dl - stl) * 15_500 + (sl - dl) * mid_f_w + (ef - sl) * 120
    };
    if end_f < 6 {
        sc -= 650_000;
    }
    if end_f <= 1 {
        sc -= 1_800_000;
    }
    let eff_min = end_f.min(other_min_ef);
    sc += min_ef_bonus_capped_with_flags(
        false,
        prob.fuel_limit,
        prob.danger_fuel_line,
        prob.next_day_steps,
        eff_min,
        true,
        prob.num_tankers > 0,
        true,
    );
    sc
}

pub(super) fn reconstruct_udon_beam_actions(
    prob: &SolverProblem,
    aid: usize,
    arena: &[UdonBeamStep],
    end_idx: u32,
    locked_end_cell: Option<i32>,
) -> Option<Vec<(i32, i32)>> {
    let mut steps: Vec<UdonBeamStep> = Vec::new();
    let mut idx = end_idx;
    let mut guard = 0usize;
    while idx != u32::MAX {
        if (idx as usize) >= arena.len() || guard > prob.num_spots + 4 {
            return None;
        }
        let st = arena[idx as usize];
        steps.push(st);
        idx = st.prev;
        guard += 1;
    }
    steps.reverse();

    let max_hops = prob.grid.n.min(ACT_SAFE_CAP);
    let mut cur_c = prob.agent_cell[aid];
    let mut cur_t = 0i32;
    let mut acts: Vec<(i32, i32)> = Vec::new();
    for st in steps {
        if st.spot == u8::MAX {
            let w = i32::from(st.wait_after);
            if w > 0 {
                if cur_t + w > prob.day_steps || acts.len() + 2 >= ACT_SAFE_CAP {
                    return None;
                }
                push_coalesced_act(&mut acts, 1, w);
                cur_t += w;
            }
            continue;
        }
        let dst_c = if st.spot == LOCKED_END_SPOT {
            locked_end_cell?
        } else {
            prob.spot_cell[st.spot as usize]
        };
        let mode = st.mode as usize;
        let mut hops = 0usize;
        while cur_c != dst_c && hops < max_hops {
            let d = prob.p_dir(mode, cur_c, dst_c);
            if d < 0 {
                return None;
            }
            let cu = cur_c as usize;
            let sc = i32::from(prob.grid.step_cost[cu]);
            let nb = prob.grid.neigh[cu][d as usize];
            if nb < 0 || cur_t + sc > prob.day_steps || acts.len() + 2 >= ACT_SAFE_CAP {
                return None;
            }
            acts.push((0, i32::from(d)));
            cur_t += sc;
            cur_c = nb;
            hops += 1;
        }
        if cur_c != dst_c {
            return None;
        }
        let w = i32::from(st.wait_after);
        if w > 0 {
            if cur_t + w > prob.day_steps || acts.len() + 2 >= ACT_SAFE_CAP {
                return None;
            }
            push_coalesced_act(&mut acts, 1, w);
            cur_t += w;
        }
    }
    Some(acts)
}

#[inline]
pub(super) fn udon_beam_ready(prob: &SolverProblem) -> bool {
    prob.num_patrols > 0
        && prob.num_spots > 0
        && prob.num_spots <= 64
        && prob.num_chains <= 64
        && prob.day_steps > 0
        && !prob.apsp_steps.is_empty()
        && !prob.apsp_fuel.is_empty()
        && !prob.apsp_dir.is_empty()
}

pub(super) fn build_tk_times_and_end_cells(
    prob: &SolverProblem,
    cur_tr: &SimTraceResult,
) -> (Vec<Vec<i32>>, [i32; MAX_AGENTS]) {
    let n_cells = prob.grid.n;
    let mut tk_times: Vec<Vec<i32>> = if prob.num_tankers > 0 {
        vec![Vec::new(); n_cells]
    } else {
        Vec::new()
    };
    let mut tk_end_cells = [0i32; MAX_AGENTS];
    for ti in 0..prob.num_tankers {
        tk_end_cells[ti] = cur_tr.end_cells[prob.tanker_ids[ti]];
    }
    if prob.num_tankers > 0 {
        let max_t = cur_tr
            .trace_cells
            .len()
            .saturating_sub(1)
            .min(prob.day_steps as usize);
        for t in 1..=max_t {
            for ti in 0..prob.num_tankers {
                let tc = cur_tr.trace_cells[t][prob.tanker_ids[ti]];
                if tc >= 0 && (tc as usize) < n_cells {
                    let v = &mut tk_times[tc as usize];
                    if v.last().copied() != Some(t as i32) {
                        v.push(t as i32);
                    }
                }
            }
        }
    }
    (tk_times, tk_end_cells)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_single_patrol_udon_beam(
    prob: &SolverProblem,
    legs: &UdonBeamLegTable,
    spot_chain_bit: &[u64; 64],
    road_w: i64,
    beam_w: usize,
    profiles: &[(i64, i64)],
    pi: usize,
    aid: usize,
    avail_mask: u64,
    req_chains: u64,
    soft_req_chains: u64,
    missing_chains: u64,
    missing_new_chains: u64,
    single_other_chains: u64,
    other_parked_chains: u64,
    other_min_ef: i32,
    tk_times: &[Vec<i32>],
    tk_end_cells: &[i32; MAX_AGENTS],
    cur_end_cell: i32,
    cur_end_fuel: i32,
    locked_end_cell: Option<i32>,
    deadline: Instant,
    arena: &mut Vec<UdonBeamStep>,
    frontier: &mut Vec<UdonBeamNode>,
    next_raw: &mut Vec<UdonBeamNode>,
    undom: &mut Vec<UdonBeamNode>,
) -> Vec<UdonSlot> {
    let n_spots = prob.num_spots;
    let n_cells = prob.grid.n;
    let locked_end_spot: Option<usize> = locked_end_cell.and_then(|ec| {
        if ec >= 0 && (ec as usize) < n_cells {
            let sp = prob.cell_spot[ec as usize];
            (sp >= 0 && (sp as usize) < n_spots).then_some(sp as usize)
        } else {
            None
        }
    });

    let mut req_list = [0u8; 64];
    let mut req_len = 0usize;
    {
        let mut tmp = req_chains;
        while tmp != 0 {
            let c = tmp.trailing_zeros() as usize;
            tmp &= tmp - 1;
            req_list[req_len] = c as u8;
            req_len += 1;
        }
    }
    let mut chain_avail_spots = [0u64; 64];
    for s in 0..n_spots {
        if (avail_mask & (1u64 << (s as u32))) != 0 {
            let ch = prob.spot_chain[s];
            if (0..64).contains(&ch) {
                chain_avail_spots[ch as usize] |= 1u64 << (s as u32);
            }
        }
    }
    let stride = req_len.max(1);
    let mut node_req_lb = vec![INF_DIST; n_spots * stride];
    if req_len > 0 {
        for u in 0..n_spots {
            for ri in 0..req_len {
                let c = req_list[ri] as usize;
                let mut best_d = INF_DIST;
                let mut sm = chain_avail_spots[c];
                while sm != 0 {
                    let s = sm.trailing_zeros() as usize;
                    sm &= sm - 1;
                    let d = legs.min_step(u, s);
                    if d < best_d {
                        best_d = d;
                    }
                }
                node_req_lb[u * stride + ri] = best_d;
            }
        }
    }

    let mut node_end_lb = [0i32; 64];
    if let Some(end_c) = locked_end_cell {
        for u in 0..n_spots {
            let sc = prob.spot_cell[u];
            node_end_lb[u] = if sc == end_c {
                0
            } else {
                prob.p_steps(0, sc, end_c)
            };
        }
    }

    let safe_fuel_target = prob.danger_fuel_line.max(cur_end_fuel - 8);
    let refuel_trigger = (prob.fuel_limit * 3 / 4).max(prob.danger_fuel_line + 32);
    let mut spot_orig_dist = [0i32; 64];
    let mut spot_tk_dist = [0i32; 64];
    for s in 0..n_spots {
        let scell = prob.spot_cell[s];
        spot_orig_dist[s] = hex_cell_dist(prob.grid.w, scell, cur_end_cell);
        if prob.num_tankers > 0 {
            let mut best_td = i32::MAX;
            for ti in 0..prob.num_tankers {
                let td = hex_cell_dist(prob.grid.w, scell, tk_end_cells[ti]);
                if td < best_td {
                    best_td = td;
                }
            }
            spot_tk_dist[s] = best_td;
        }
    }

    arena.clear();
    let mut cand_slots: Vec<UdonSlot> = Vec::with_capacity(profiles.len() * 5);
    let start_c = prob.agent_cell[aid];
    let start_f = prob.agent_fuel[aid];
    let start_node = (n_spots + pi) as u8;
    let sp0 = if start_c >= 0 && (start_c as usize) < n_cells {
        prob.cell_spot[start_c as usize]
    } else {
        -1
    };
    let sp0_avail = sp0 >= 0
        && (sp0 as usize) < n_spots
        && (avail_mask & (1u64 << (sp0 as u32))) != 0;
    let sc0 = if start_c >= 0 && (start_c as usize) < n_cells {
        i32::from(prob.grid.step_cost[start_c as usize])
    } else {
        2
    };
    let root_end_ok = locked_end_cell.is_none_or(|ec| ec == start_c);
    let max_depth = avail_mask.count_ones() as usize;
    let slot_udon_w = if prob.is_last_day { 100_000i64 } else { 90_000i64 };

    for &(step_w, req_w) in profiles {
        if Instant::now() >= deadline {
            break;
        }
        let req_lb_w = step_w / 2;
        let mut slots: [Option<UdonSlot>; 5] = [None; 5];
        frontier.clear();

        if sp0_avail && sc0 >= 2 {
            let sm = 1u64 << (sp0 as u32);
            let cm = spot_chain_bit[sp0 as usize];
            let root = UdonBeamNode {
                spot_mask: sm,
                chain_mask: cm,
                node: start_node,
                refueled: 0,
                t: 0,
                fuel: start_f,
                road_stays: 0,
                prev_arena: u32::MAX,
                step_spot: u8::MAX,
                step_mode: 0,
                step_wait: 0,
                arena_idx: u32::MAX,
                rank_score: 0,
                eff_score: 0,
            };
            if root_end_ok && (cm & req_chains) == req_chains {
                slots[0] = Some(UdonSlot {
                    score: 100_000 + udon_est_fuel_score(prob, start_f, other_min_ef),
                    arena_idx: u32::MAX,
                    spot_mask: sm,
                    chain_mask: cm,
                });
            }
            frontier.push(root);
        } else {
            frontier.push(UdonBeamNode {
                spot_mask: 0,
                chain_mask: 0,
                node: start_node,
                refueled: 0,
                t: 0,
                fuel: start_f,
                road_stays: 0,
                prev_arena: u32::MAX,
                step_spot: u8::MAX,
                step_mode: 0,
                step_wait: 0,
                arena_idx: u32::MAX,
                rank_score: 0,
                eff_score: 0,
            });
            if sp0_avail && sc0 == 1 && prob.day_steps >= 1 {
                let r_idx = arena.len() as u32;
                arena.push(UdonBeamStep {
                    prev: u32::MAX,
                    spot: u8::MAX,
                    mode: 0,
                    wait_after: 1,
                });
                let tk_hit = !tk_times.is_empty()
                    && start_c >= 0
                    && (start_c as usize) < tk_times.len()
                    && tk_times[start_c as usize].binary_search(&1).is_ok();
                let rf = if tk_hit { prob.fuel_limit } else { start_f };
                let sm = 1u64 << (sp0 as u32);
                let cm = spot_chain_bit[sp0 as usize];
                let rs = i32::from(prob.grid.is_road[start_c as usize]);
                if root_end_ok && (cm & req_chains) == req_chains {
                    slots[0] = Some(UdonSlot {
                        score: 100_000 + udon_est_fuel_score(prob, rf, other_min_ef),
                        arena_idx: r_idx,
                        spot_mask: sm,
                        chain_mask: cm,
                    });
                }
                frontier.push(UdonBeamNode {
                    spot_mask: sm,
                    chain_mask: cm,
                    node: start_node,
                    refueled: u8::from(tk_hit),
                    t: 1,
                    fuel: rf,
                    road_stays: rs,
                    prev_arena: u32::MAX,
                    step_spot: u8::MAX,
                    step_mode: 0,
                    step_wait: 1,
                    arena_idx: r_idx,
                    rank_score: 0,
                    eff_score: 0,
                });
            }
        }
        if !tk_times.is_empty()
            && start_f < prob.fuel_limit - 10
            && start_c >= 0
            && (start_c as usize) < tk_times.len()
        {
            let tks = &tk_times[start_c as usize];
            if let Some(&t_tk) = tks.first() {
                if t_tk >= 1
                    && t_tk <= 10.min(prob.day_steps)
                    && !(sp0_avail && sc0 == 1 && t_tk == 1)
                {
                    let r_idx = arena.len() as u32;
                    arena.push(UdonBeamStep {
                        prev: u32::MAX,
                        spot: u8::MAX,
                        mode: 0,
                        wait_after: t_tk as u16,
                    });
                    let sm = if sp0_avail { 1u64 << (sp0 as u32) } else { 0 };
                    let cm = if sp0_avail { spot_chain_bit[sp0 as usize] } else { 0 };
                    let rs = if prob.grid.is_road[start_c as usize] != 0 {
                        t_tk
                    } else {
                        0
                    };
                    frontier.push(UdonBeamNode {
                        spot_mask: sm,
                        chain_mask: cm,
                        node: start_node,
                        refueled: 1,
                        t: t_tk,
                        fuel: prob.fuel_limit,
                        road_stays: rs,
                        prev_arena: u32::MAX,
                        step_spot: u8::MAX,
                        step_mode: 0,
                        step_wait: t_tk as u16,
                        arena_idx: r_idx,
                        rank_score: 0,
                        eff_score: 0,
                    });
                }
            }
        }

        for _depth in 0..max_depth {
            if frontier.is_empty() || Instant::now() >= deadline {
                break;
            }
            next_raw.clear();
            for (fi, st) in frontier.iter().enumerate() {
                if (fi & 63) == 63 && Instant::now() >= deadline {
                    break;
                }
                let src = st.node as usize;
                let mut rem = avail_mask & !st.spot_mask;
                while rem != 0 {
                    let dst = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    let dst_legs = legs.legs(src, dst);
                    if dst_legs.is_empty() {
                        continue;
                    }
                    let dst_cell = prob.spot_cell[dst];
                    let end_lb = if locked_end_cell.is_some() {
                        node_end_lb[dst]
                    } else {
                        0
                    };
                    if end_lb >= INF_DIST {
                        continue;
                    }
                    for leg in dst_legs {
                        let arr_t = st.t + leg.steps;
                        if arr_t > prob.day_steps {
                            break;
                        }
                        if arr_t.saturating_add(end_lb) > prob.day_steps {
                            continue;
                        }
                        let arr_f = st.fuel - leg.fuel;
                        if arr_f < 0 {
                            continue;
                        }
                        let newly = leg.pass_spots & avail_mask & !st.spot_mask;
                        let nxt_mask = st.spot_mask | newly;
                        let mut nxt_chains = st.chain_mask;
                        let mut tmp = newly;
                        while tmp != 0 {
                            let s = tmp.trailing_zeros() as usize;
                            tmp &= tmp - 1;
                            nxt_chains |= spot_chain_bit[s];
                        }
                        let mut req_lb = 0i32;
                        if req_len > 0 {
                            for ri in 0..req_len {
                                let c = u32::from(req_list[ri]);
                                if (nxt_chains & (1u64 << c)) == 0 {
                                    let d = node_req_lb[dst * stride + ri];
                                    if d > req_lb {
                                        req_lb = d;
                                    }
                                }
                            }
                            if arr_t.saturating_add(req_lb) > prob.day_steps {
                                continue;
                            }
                        }

                        let mut hit_tk = false;
                        let mut wait_tk: Option<i32> = None;
                        if !tk_times.is_empty()
                            && dst_cell >= 0
                            && (dst_cell as usize) < tk_times.len()
                        {
                            let tks = &tk_times[dst_cell as usize];
                            if !tks.is_empty() {
                                let pos = tks.partition_point(|&x| x < arr_t);
                                if pos < tks.len() {
                                    if tks[pos] == arr_t {
                                        hit_tk = true;
                                    } else if arr_f < refuel_trigger
                                        && tks[pos] <= prob.day_steps
                                        && tks[pos] - arr_t <= 14
                                        && tks[pos].saturating_add(req_lb.max(end_lb))
                                            <= prob.day_steps
                                    {
                                        wait_tk = Some(tks[pos]);
                                    }
                                }
                            }
                        }

                        let nxt_road = st.road_stays + leg.road_stays;
                        let udons = i64::from(nxt_mask.count_ones());
                        let miss_new = i64::from((nxt_chains & missing_new_chains).count_ones());
                        let miss_day = i64::from((nxt_chains & missing_chains).count_ones());
                        let req_cov = i64::from((nxt_chains & req_chains).count_ones());
                        let soft_cov = i64::from((nxt_chains & soft_req_chains).count_ones());
                        let single_cov = i64::from((nxt_chains & single_other_chains).count_ones());
                        let base_val = miss_new * 50_000_000
                            + miss_day * 10_000_000
                            + udons * 100_000
                            + single_cov * 12_000;

                        let f_now = if hit_tk { prob.fuel_limit } else { arr_f };
                        let f_pen = if prob.is_last_day {
                            0
                        } else {
                            i64::from((prob.danger_fuel_line - f_now).max(0)) * 3_000
                        };
                        let end_guide = if end_lb > 0 && prob.day_steps - arr_t <= end_lb * 2 + 12 {
                            i64::from(end_lb) * (step_w / 3)
                        } else {
                            0
                        };
                        let eff = base_val
                            - i64::from(arr_t) * step_w
                            - f_pen
                            - i64::from(nxt_road) * road_w;
                        let rank = eff
                            + req_cov * req_w
                            + soft_cov * (req_w / 4)
                            - i64::from(req_lb) * req_lb_w
                            - end_guide;
                        next_raw.push(UdonBeamNode {
                            spot_mask: nxt_mask,
                            chain_mask: nxt_chains,
                            node: dst as u8,
                            refueled: st.refueled | u8::from(hit_tk),
                            t: arr_t,
                            fuel: f_now,
                            road_stays: nxt_road,
                            prev_arena: st.arena_idx,
                            step_spot: dst as u8,
                            step_mode: leg.mode,
                            step_wait: 0,
                            arena_idx: u32::MAX,
                            rank_score: rank,
                            eff_score: eff,
                        });

                        if let Some(t_tk) = wait_tk {
                            let w = t_tk - arr_t;
                            let w_road = nxt_road
                                + if prob.grid.is_road[dst_cell as usize] != 0 {
                                    w
                                } else {
                                    0
                                };
                            let eff_w = base_val
                                - i64::from(t_tk) * step_w
                                - i64::from(w_road) * road_w;
                            let rank_w = eff_w
                                + req_cov * req_w
                                + soft_cov * (req_w / 4)
                                - i64::from(req_lb) * req_lb_w
                                - end_guide;
                            next_raw.push(UdonBeamNode {
                                spot_mask: nxt_mask,
                                chain_mask: nxt_chains,
                                node: dst as u8,
                                refueled: 1,
                                t: t_tk,
                                fuel: prob.fuel_limit,
                                road_stays: w_road,
                                prev_arena: st.arena_idx,
                                step_spot: dst as u8,
                                step_mode: leg.mode,
                                step_wait: w as u16,
                                arena_idx: u32::MAX,
                                rank_score: rank_w,
                                eff_score: eff_w,
                            });
                        }
                    }
                }
            }

            if next_raw.is_empty() {
                break;
            }
            next_raw.sort_unstable_by(|a, b| {
                a.spot_mask
                    .cmp(&b.spot_mask)
                    .then_with(|| a.node.cmp(&b.node))
                    .then_with(|| a.refueled.cmp(&b.refueled))
                    .then_with(|| a.t.cmp(&b.t))
                    .then_with(|| b.fuel.cmp(&a.fuel))
                    .then_with(|| a.road_stays.cmp(&b.road_stays))
                    .then_with(|| b.rank_score.cmp(&a.rank_score))
            });
            undom.clear();
            let mut g_start = 0usize;
            let mut prev_key = (u64::MAX, u8::MAX, u8::MAX);
            for cand in next_raw.drain(..) {
                let key = (cand.spot_mask, cand.node, cand.refueled);
                if key != prev_key {
                    prev_key = key;
                    g_start = undom.len();
                    undom.push(cand);
                    continue;
                }
                let dominated = undom[g_start..]
                    .iter()
                    .any(|k| k.fuel >= cand.fuel && k.road_stays <= cand.road_stays);
                if !dominated {
                    undom.push(cand);
                }
            }

            for st in &mut *undom {
                if let Some(end_c) = locked_end_cell {
                    let st_cell = prob.spot_cell[st.node as usize];
                    let catches_tk_at = |t_arr: i32| -> bool {
                        !tk_times.is_empty()
                            && end_c >= 0
                            && (end_c as usize) < tk_times.len()
                            && tk_times[end_c as usize]
                                .last()
                                .copied()
                                .is_some_and(|tl| tl >= t_arr)
                    };
                    let eval_locked = |fin_spots: u64,
                                       fin_chains: u64,
                                       fin_road: i32,
                                       end_t: i32,
                                       raw_f: i32|
                     -> (i64, Option<i64>, bool) {
                        let eff_f = if catches_tk_at(end_t) {
                            prob.fuel_limit
                        } else {
                            raw_f
                        };
                        let core = i64::from((fin_chains & missing_new_chains).count_ones())
                            * 50_000_000
                            + i64::from((fin_chains & missing_chains).count_ones()) * 10_000_000
                            + i64::from(fin_spots.count_ones()) * slot_udon_w
                            + i64::from((fin_chains & single_other_chains).count_ones()) * 12_000
                            - i64::from(fin_road) * road_w
                            + udon_est_fuel_score(prob, eff_f, other_min_ef);
                        let sb = (soft_req_chains != 0).then(|| {
                            i64::from((fin_chains & soft_req_chains).count_ones()) * 140_000
                        });
                        (core, sb, eff_f >= cur_end_fuel)
                    };
                    if st_cell == end_c {
                        if (st.chain_mask & req_chains) == req_chains {
                            let (sc, sb, f_ok) = eval_locked(
                                st.spot_mask,
                                st.chain_mask,
                                st.road_stays,
                                st.t,
                                st.fuel,
                            );
                            record_locked_end_slots(
                                &mut slots,
                                sc,
                                sb,
                                f_ok,
                                st.spot_mask,
                                st.chain_mask,
                                None,
                                arena,
                                st,
                            );
                        }
                    } else if let Some(es) = locked_end_spot {
                        for leg in legs.legs(st.node as usize, es) {
                            let end_t = st.t + leg.steps;
                            if end_t > prob.day_steps {
                                break;
                            }
                            let end_f = st.fuel - leg.fuel;
                            if end_f < 0 {
                                continue;
                            }
                            let newly = leg.pass_spots & avail_mask & !st.spot_mask;
                            let fin_spots = st.spot_mask | newly;
                            let mut fin_chains = st.chain_mask;
                            let mut tmp = newly;
                            while tmp != 0 {
                                let s = tmp.trailing_zeros() as usize;
                                tmp &= tmp - 1;
                                fin_chains |= spot_chain_bit[s];
                            }
                            if (fin_chains & req_chains) != req_chains {
                                continue;
                            }
                            let (sc, sb, f_ok) = eval_locked(
                                fin_spots,
                                fin_chains,
                                st.road_stays + leg.road_stays,
                                end_t,
                                end_f,
                            );
                            let step = UdonBeamStep {
                                prev: 0,
                                spot: es as u8,
                                mode: leg.mode,
                                wait_after: 0,
                            };
                            record_locked_end_slots(
                                &mut slots,
                                sc,
                                sb,
                                f_ok,
                                fin_spots,
                                fin_chains,
                                Some(step),
                                arena,
                                st,
                            );
                        }
                    } else if (st.chain_mask & req_chains) == req_chains {
                        let num_modes: usize = if prob.compact_apsp { 2 } else { 4 };
                        for mode in 0..num_modes {
                            let ds = prob.p_steps(mode, st_cell, end_c);
                            let df = prob.p_fuel(mode, st_cell, end_c);
                            if ds <= 0
                                || ds >= INF_DIST
                                || st.t + ds > prob.day_steps
                                || st.fuel - df < 0
                            {
                                continue;
                            }
                            let (sc, sb, f_ok) = eval_locked(
                                st.spot_mask,
                                st.chain_mask,
                                st.road_stays,
                                st.t + ds,
                                st.fuel - df,
                            );
                            let step = UdonBeamStep {
                                prev: 0,
                                spot: LOCKED_END_SPOT,
                                mode: mode as u8,
                                wait_after: 0,
                            };
                            record_locked_end_slots(
                                &mut slots,
                                sc,
                                sb,
                                f_ok,
                                st.spot_mask,
                                st.chain_mask,
                                Some(step),
                                arena,
                                st,
                            );
                        }
                    }
                    continue;
                }

                if (st.chain_mask & req_chains) != req_chains {
                    continue;
                }
                let end_sp = st.node as usize;
                let udons = i64::from(st.spot_mask.count_ones());
                let miss_new = i64::from((st.chain_mask & missing_new_chains).count_ones());
                let miss_day = i64::from((st.chain_mask & missing_chains).count_ones());
                let single_cov = i64::from((st.chain_mask & single_other_chains).count_ones());
                let f_sc = udon_est_fuel_score(prob, st.fuel, other_min_ef);
                let core = miss_new * 50_000_000
                    + miss_day * 10_000_000
                    + udons * slot_udon_w
                    + single_cov * 12_000
                    - i64::from(st.road_stays) * road_w;

                // Slot 0: pure udon + brand + estimated fuel score
                update_udon_slot(&mut slots, 0, core + f_sc, arena, st);
                if soft_req_chains != 0 {
                    let sb = i64::from((st.chain_mask & soft_req_chains).count_ones()) * 140_000;
                    update_udon_slot(&mut slots, 2, core + f_sc + sb, arena, st);
                }
                if !prob.is_last_day {
                    // Slot 1: fuel-safe survivor
                    if st.fuel >= safe_fuel_target {
                        update_udon_slot(&mut slots, 1, core + f_sc, arena, st);
                    }
                    // Slot 2: original EOD sector anchor (when not used for soft pair balance)
                    if soft_req_chains == 0 && spot_orig_dist[end_sp] <= 6 {
                        update_udon_slot(
                            &mut slots,
                            2,
                            core + f_sc - i64::from(spot_orig_dist[end_sp]) * 8_000,
                            arena,
                            st,
                        );
                    }
                    // Slot 3: tanker-proximate survivor (minimizes EOD terminal deficit)
                    if prob.num_tankers > 0 {
                        update_udon_slot(
                            &mut slots,
                            3,
                            core + f_sc - i64::from(spot_tk_dist[end_sp]) * 22_000,
                            arena,
                            st,
                        );
                    }
                    // Slot 4: parked-chain bonus survivor
                    let end_cb = spot_chain_bit[end_sp];
                    let park_b = if st.fuel >= 1 && (end_cb & other_parked_chains) == 0 {
                        145_000i64
                    } else if st.fuel >= 1 {
                        45_000i64
                    } else {
                        0i64
                    };
                    update_udon_slot(&mut slots, 4, core + f_sc + park_b, arena, st);
                } else if soft_req_chains != 0 {
                    // On the final day, slots 1 and 3 are otherwise unused; populate intermediate
                    // brand-handoff trade-offs for pairwise 2-patrol joint beam repacking.
                    let soft_cnt = i64::from((st.chain_mask & soft_req_chains).count_ones());
                    update_udon_slot(&mut slots, 1, core + soft_cnt * 65_000, arena, st);
                    update_udon_slot(
                        &mut slots,
                        3,
                        core + soft_cnt * 95_000 - i64::from(st.t) * 2_000,
                        arena,
                        st,
                    );
                }
            }

            frontier.clear();
            if undom.len() <= beam_w {
                for st in &mut *undom {
                    materialize_udon_step(arena, st);
                    frontier.push(*st);
                }
            } else {
                let n_rank = (beam_w * 3) / 4;
                let n_eff = beam_w - n_rank;
                let mut order: Vec<usize> = (0..undom.len()).collect();
                order.sort_unstable_by(|&a, &b| {
                    undom[b]
                        .rank_score
                        .cmp(&undom[a].rank_score)
                        .then_with(|| undom[b].eff_score.cmp(&undom[a].eff_score))
                        .then_with(|| undom[a].t.cmp(&undom[b].t))
                });
                let mut picked = vec![false; undom.len()];
                for &idx in order.iter().take(n_rank) {
                    picked[idx] = true;
                    materialize_udon_step(arena, &mut undom[idx]);
                    frontier.push(undom[idx]);
                }
                if n_eff > 0 {
                    order.sort_unstable_by(|&a, &b| {
                        undom[b]
                            .eff_score
                            .cmp(&undom[a].eff_score)
                            .then_with(|| undom[b].rank_score.cmp(&undom[a].rank_score))
                            .then_with(|| undom[a].t.cmp(&undom[b].t))
                    });
                    let mut added = 0usize;
                    for &idx in &order {
                        if picked[idx] {
                            continue;
                        }
                        materialize_udon_step(arena, &mut undom[idx]);
                        frontier.push(undom[idx]);
                        added += 1;
                        if added >= n_eff {
                            break;
                        }
                    }
                }
            }
        }

        for slot in slots.into_iter().flatten() {
            if !cand_slots.iter().any(|c| c.arena_idx == slot.arena_idx) {
                cand_slots.push(slot);
            }
        }
    }

    cand_slots.sort_unstable_by(|a, b| b.score.cmp(&a.score));
    cand_slots
}
