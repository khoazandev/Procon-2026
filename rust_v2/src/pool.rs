use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering as AtomicOrd};
use std::thread;
use std::time::{Duration, Instant};

use crate::grid::{
    BitMask256, GridInfo, ACT_SAFE_CAP, INF_DIST, MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS,
};
use crate::polish::canonical_plan_score;
use crate::repr::DayRepresentation;
use crate::sim::{simulate_day_trace, FlatPlan, SimTraceResult};
use crate::solver::{pick_eod_tanker_stage_target, SolverProblem};

pub const MAX_POOL_PER_PATROL: usize = 256;
pub const SOURCE_SEEDER: u8 = 0;
pub const SOURCE_ALNS: u8 = 1;
pub const SOURCE_BEAM_LOCAL: u8 = 2;
pub const SOURCE_BEAM_REMOTE_PC2: u8 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatrolColumn {
    pub patrol_slot: u8,
    pub spot_mask: BitMask256,
    pub chain_mask: BitMask256,
    pub udon_count: u16,
    pub steps_used: u16,
    pub end_cell: u16,
    pub end_fuel: i16,
    pub need_refuel_count: u8,
    pub req_cell: i16,
    pub req_earliest_t: u16,
    pub req_latest_t: u16,
    pub road_risk_cost: i64,
    pub continuation_val: i64,
    pub acts_kind: Vec<u8>,
    pub acts_val: Vec<i16>,
    pub route_hash: u64,
    pub source_tag: u8,
}

#[inline]
pub(crate) fn compute_route_hash(patrol_slot: u8, acts_kind: &[u8], acts_val: &[i16]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    h ^= patrol_slot as u64;
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    for b in (acts_kind.len() as u32).to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for &k in acts_kind {
        h ^= k as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for &v in acts_val {
        for b in v.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

#[inline]
pub(crate) fn push_col_act(kinds: &mut Vec<u8>, vals: &mut Vec<i16>, kind: u8, val: i32) {
    if kind == 1 {
        let mut rem = val;
        if rem <= 0 {
            return;
        }
        if let Some(&1) = kinds.last() {
            if let Some(last_v) = vals.last_mut() {
                let room = (16_000 - *last_v as i32).max(0);
                let add = rem.min(room);
                *last_v += add as i16;
                rem -= add;
            }
        }
        while rem > 0 {
            let chunk = rem.min(16_000);
            kinds.push(1);
            vals.push(chunk as i16);
            rem -= chunk;
        }
    } else if kind == 0 {
        kinds.push(0);
        vals.push(val as i16);
    }
}

fn make_emergency_wait_column(patrol_slot: u8) -> PatrolColumn {
    PatrolColumn {
        patrol_slot,
        spot_mask: BitMask256::default(),
        chain_mask: BitMask256::default(),
        udon_count: 0,
        steps_used: 0,
        end_cell: u16::MAX,
        end_fuel: 0,
        need_refuel_count: 0,
        req_cell: -1,
        req_earliest_t: 0,
        req_latest_t: 0,
        road_risk_cost: 0,
        continuation_val: 0,
        acts_kind: Vec::new(),
        acts_val: Vec::new(),
        route_hash: compute_route_hash(patrol_slot, &[], &[]),
        source_tag: SOURCE_SEEDER,
    }
}

pub(crate) enum RefuelSource<'a> {
    None,
    PlannedCell(i32),
    TankerTrace(&'a [[i32; MAX_AGENTS]]),
}

pub(crate) fn compute_column_potentials(
    prob: &SolverProblem,
    repr: Option<&DayRepresentation>,
    end_cell: usize,
    end_fuel: i32,
    pos_trace: &[i32],
    chain_mask: &BitMask256,
) -> (i64, i64) {
    if prob.is_last_day {
        return (0, 0);
    }

    let stl = prob.starve_fuel_line as i64;
    let dl = prob.danger_fuel_line as i64;
    let sl = prob.safe_fuel_line as i64;
    let mid_f_w = if prob.fuel_limit < 85 { 4_200i64 } else { 1_800i64 };
    let f = end_fuel as i64;

    let mut cont = if f < stl {
        f * 55_000
    } else if f < dl {
        stl * 55_000 + (f - stl) * 15_500
    } else if f < sl {
        stl * 55_000 + (dl - stl) * 15_500 + (f - dl) * mid_f_w
    } else {
        stl * 55_000 + (dl - stl) * 15_500 + (sl - dl) * mid_f_w + (f - sl) * 120
    };

    if end_fuel < 6 {
        cont -= 650_000;
    }
    if end_fuel == 0 {
        cont -= 180_000;
    }
    if end_cell < prob.grid.n {
        if prob.grid.is_road[end_cell] != 0 {
            cont -= 120_000;
        }
        let sp = prob.cell_spot[end_cell];
        if sp >= 0 && (sp as usize) < prob.num_spots && end_fuel >= 1 {
            let ch = prob.spot_chain[sp as usize];
            cont += 145_000;
            if !prob.match_chain_mask.get(ch) && !chain_mask.get(ch) {
                cont += 220_000;
            }
            if let Some(r) = repr {
                cont += (r.potential.spot_bridge_potential[sp as usize] as f64
                    * r.potential.w_tom
                    * 12.0) as i64;
            }
        } else if let Some(r) = repr {
            let isl = r.potential.cell_island[end_cell];
            if isl >= 0 && (isl as usize) < 32 {
                let isl_chains = r.potential.island_chain_mask[isl as usize]
                    .popcount_andnot(&prob.match_chain_mask) as i64;
                cont += (isl_chains as f64 * r.potential.w_tom * 6_000.0) as i64;
            }
        }
    }

    let eff_players = (prob.players.max(1)) as f64;
    let hyper_jam_setup = prob.current_day >= 2
        && prob.eve_of_bottleneck
        && (prob.jam_th * eff_players <= 2.5);
    let stay_unit = if hyper_jam_setup {
        800i64
    } else if prob.fragile_roads && prob.next_day_steps <= 75 {
        360i64
    } else if prob.fragile_roads {
        240i64
    } else if prob.eve_of_bottleneck {
        220i64
    } else {
        90i64
    };

    let mut road_risk = 0i64;
    for &c_i32 in pos_trace {
        let cu = c_i32 as usize;
        if cu < prob.grid.n && prob.grid.is_road[cu] != 0 {
            road_risk += stay_unit;
            if hyper_jam_setup {
                if let Some(r) = repr {
                    road_risk += (r.crowd.marginal_road_risk[cu] / 2) as i64;
                } else {
                    road_risk += (prob.road_pen[cu] * 2) as i64;
                }
            } else if let Some(r) = repr {
                road_risk += (r.crowd.marginal_road_risk[cu] / 60) as i64;
            } else {
                road_risk += (prob.road_pen[cu] * 2) as i64;
            }
        }
    }

    (road_risk, cont)
}

pub(crate) fn build_column_from_actions(
    prob: &SolverProblem,
    repr: Option<&DayRepresentation>,
    patrol_slot: usize,
    acts_kind: Vec<u8>,
    acts_val: Vec<i16>,
    refuel_src: RefuelSource<'_>,
    source_tag: u8,
) -> Option<PatrolColumn> {
    if patrol_slot >= prob.num_patrols || prob.day_steps < 0 {
        return None;
    }
    let aid = prob.patrol_ids[patrol_slot];
    let start_c = prob.agent_cell[aid];
    if start_c < 0 || (start_c as usize) >= prob.grid.n || prob.grid.is_pond[start_c as usize] != 0 {
        return None;
    }

    let ds = prob.day_steps as usize;
    if ds == 0 {
        if !acts_kind.is_empty() || !acts_val.is_empty() {
            return None;
        }
        let (road_risk_cost, continuation_val) = compute_column_potentials(
            prob,
            repr,
            start_c as usize,
            prob.agent_fuel[aid],
            &[],
            &BitMask256::default(),
        );
        let route_hash = compute_route_hash(patrol_slot as u8, &[], &[]);
        return Some(PatrolColumn {
            patrol_slot: patrol_slot as u8,
            spot_mask: BitMask256::default(),
            chain_mask: BitMask256::default(),
            udon_count: 0,
            steps_used: 0,
            end_cell: start_c as u16,
            end_fuel: prob.agent_fuel[aid] as i16,
            need_refuel_count: 0,
            req_cell: -1,
            req_earliest_t: 0,
            req_latest_t: 0,
            road_risk_cost,
            continuation_val,
            acts_kind,
            acts_val,
            route_hash,
            source_tag,
        });
    }

    if acts_kind.len() != acts_val.len() || acts_kind.len() > MAX_ACT_PER_AGENT {
        return None;
    }

    let mut pos = vec![start_c; ds + 1];
    let mut cum_burn = vec![0i32; ds + 1];
    let mut cur_cell = start_c;
    let mut free_at = 0i32;
    let mut act_i = 0usize;
    let mut moving = false;
    let mut target = -1i32;
    let mut pend_fuel = 0i32;
    let mut last_active_t = 0u16;

    let mut spot_mask = BitMask256::default();
    let mut chain_mask = BitMask256::default();
    let mut already_coll = prob.agent_daily_coll[aid];
    let mut udon_count = 0u16;

    for t in 1..=ds {
        let tau = (t - 1) as i32;
        if free_at == tau {
            if act_i >= acts_kind.len() {
                return None;
            }
            let k = acts_kind[act_i];
            let v = acts_val[act_i] as i32;
            act_i += 1;
            if k == 1 {
                if v <= 0 || tau + v > prob.day_steps {
                    return None;
                }
                free_at = tau + v;
            } else if k == 0 {
                if !(0..6).contains(&v) {
                    return None;
                }
                let cu = cur_cell as usize;
                if cu >= prob.grid.n || prob.grid.is_pond[cu] != 0 {
                    return None;
                }
                let nb = prob.grid.neigh[cu][v as usize];
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                if nb < 0 || sc <= 0 || tau + sc > prob.day_steps {
                    return None;
                }
                moving = true;
                target = nb;
                pend_fuel = fc;
                free_at = tau + sc;
            } else {
                return None;
            }
        }

        let mut b_t = 0i32;
        if moving && free_at == t as i32 {
            moving = false;
            cur_cell = target;
            b_t = pend_fuel;
            last_active_t = t as u16;
        }
        pos[t] = cur_cell;
        cum_burn[t] = cum_burn[t - 1] + b_t;

        let cu = cur_cell as usize;
        if cu < prob.grid.n {
            let sp = prob.cell_spot[cu];
            if sp >= 0 && (sp as usize) < prob.num_spots {
                let spu = sp as usize;
                if !already_coll.get(sp) && prob.spot_stock[spu] > 0 {
                    already_coll.set(sp);
                    spot_mask.set(sp);
                    chain_mask.set(prob.spot_chain[spu]);
                    udon_count += 1;
                    if last_active_t == 0 {
                        last_active_t = 1;
                    }
                }
            }
        }
    }

    if act_i != acts_kind.len() || moving || free_at != prob.day_steps {
        return None;
    }

    let f0 = prob.agent_fuel[aid];
    let fl = prob.fuel_limit;
    let total_burn = cum_burn[ds];

    let (need_refuel_count, req_cell, req_earliest_t, req_latest_t, end_fuel) = match refuel_src {
        RefuelSource::None => {
            if f0 < total_burn {
                return None;
            }
            (0u8, -1i16, 0u16, 0u16, (f0 - total_burn) as i16)
        }
        RefuelSource::PlannedCell(rc) => {
            let mut chosen: Option<(i32, usize, usize, i32)> = None;
            if prob.num_tankers > 0 {
                let mut t_starve = ds + 1;
                for t in 1..=ds {
                    if cum_burn[t] > f0 {
                        t_starve = t;
                        break;
                    }
                }
                if t_starve > 1 {
                    let min_req_cum = (total_burn - fl).max(0);
                    let min_tk_dist_to = |cell: i32| -> i32 {
                        if prob.tk_steps.is_empty() {
                            return 0;
                        }
                        let mut best = INF_DIST;
                        for ti in 0..prob.num_tankers {
                            let d = prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], cell);
                            if d < best {
                                best = d;
                            }
                        }
                        best
                    };
                    let mut t = 1usize;
                    while t < t_starve {
                        if pos[t] == rc && cum_burn[t] >= min_req_cum {
                            let mut te = t;
                            while te > 1 && pos[te - 1] == rc && cum_burn[te - 1] >= min_req_cum {
                                te -= 1;
                            }
                            let mut tl = t;
                            while tl + 1 < t_starve
                                && pos[tl + 1] == rc
                                && cum_burn[tl + 1] >= min_req_cum
                            {
                                tl += 1;
                            }
                            if min_tk_dist_to(rc) <= tl as i32 {
                                let ef = fl - (total_burn - cum_burn[t]);
                                let width = tl - te;
                                let better = match chosen {
                                    None => true,
                                    Some((_, old_e, old_l, old_ef)) => {
                                        width > (old_l - old_e)
                                            || (width == (old_l - old_e) && ef > old_ef)
                                    }
                                };
                                if better {
                                    chosen = Some((rc, te, tl, ef));
                                }
                            }
                            t = tl + 1;
                        } else {
                            t += 1;
                        }
                    }
                }
            }
            if let Some((rc_ok, te, tl, ef)) = chosen {
                if f0 < total_burn || ef >= (f0 - total_burn) + 10 {
                    last_active_t = last_active_t.max(te as u16);
                    (1u8, rc_ok as i16, te as u16, tl as u16, ef as i16)
                } else {
                    (0u8, -1i16, 0u16, 0u16, (f0 - total_burn) as i16)
                }
            } else if f0 >= total_burn {
                (0u8, -1i16, 0u16, 0u16, (f0 - total_burn) as i16)
            } else {
                return None;
            }
        }
        RefuelSource::TankerTrace(tk_cells) => {
            let mut chosen: Option<(i32, usize, usize, i32)> = None;
            if prob.num_tankers > 0 {
                let mut survived_trace = true;
                let mut cur_f = f0;
                for t in 1..=ds {
                    let bt = cum_burn[t] - cum_burn[t - 1];
                    if cur_f < bt {
                        survived_trace = false;
                        break;
                    }
                    cur_f -= bt;
                    if t < tk_cells.len() {
                        for ti in 0..prob.num_tankers {
                            if tk_cells[t][ti] == pos[t] {
                                cur_f = fl;
                                break;
                            }
                        }
                    }
                }
                if !survived_trace {
                    return None;
                }
                let mut t_starve = ds + 1;
                for t in 1..=ds {
                    if cum_burn[t] > f0 {
                        t_starve = t;
                        break;
                    }
                }
                if t_starve > 1 {
                    let min_req_cum = (total_burn - fl).max(0);
                    let min_tk_dist_to = |cell: i32| -> i32 {
                        if prob.tk_steps.is_empty() {
                            return 0;
                        }
                        let mut best = INF_DIST;
                        for ti in 0..prob.num_tankers {
                            let d = prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], cell);
                            if d < best {
                                best = d;
                            }
                        }
                        best
                    };
                    for t in 1..t_starve {
                        if cum_burn[t] < min_req_cum || t >= tk_cells.len() {
                            continue;
                        }
                        let rc = pos[t];
                        let mut coloc = false;
                        for ti in 0..prob.num_tankers {
                            if tk_cells[t][ti] == rc {
                                coloc = true;
                                break;
                            }
                        }
                        if !coloc {
                            continue;
                        }
                        let mut te = t;
                        while te > 1 && pos[te - 1] == rc && cum_burn[te - 1] >= min_req_cum {
                            te -= 1;
                        }
                        let mut tl = t;
                        while tl + 1 < t_starve
                            && pos[tl + 1] == rc
                            && cum_burn[tl + 1] >= min_req_cum
                        {
                            tl += 1;
                        }
                        if min_tk_dist_to(rc) <= tl as i32 {
                            let ef = fl - (total_burn - cum_burn[t]);
                            let width = tl - te;
                            let better = match chosen {
                                None => true,
                                Some((_, old_e, old_l, old_ef)) => {
                                    width > (old_l - old_e)
                                        || (width == (old_l - old_e) && ef > old_ef)
                                }
                            };
                            if better {
                                chosen = Some((rc, te, tl, ef));
                            }
                        }
                    }
                }
            }
            if let Some((rc_ok, te, tl, ef)) = chosen {
                if f0 < total_burn || ef >= (f0 - total_burn) + 10 {
                    last_active_t = last_active_t.max(te as u16);
                    (1u8, rc_ok as i16, te as u16, tl as u16, ef as i16)
                } else {
                    (0u8, -1i16, 0u16, 0u16, (f0 - total_burn) as i16)
                }
            } else if f0 >= total_burn {
                (0u8, -1i16, 0u16, 0u16, (f0 - total_burn) as i16)
            } else {
                return None;
            }
        }
    };

    let (road_risk_cost, continuation_val) = compute_column_potentials(
        prob,
        repr,
        cur_cell as usize,
        end_fuel as i32,
        &pos[1..=ds],
        &chain_mask,
    );
    let route_hash = compute_route_hash(patrol_slot as u8, &acts_kind, &acts_val);

    Some(PatrolColumn {
        patrol_slot: patrol_slot as u8,
        spot_mask,
        chain_mask,
        udon_count,
        steps_used: last_active_t,
        end_cell: cur_cell as u16,
        end_fuel,
        need_refuel_count,
        req_cell,
        req_earliest_t,
        req_latest_t,
        road_risk_cost,
        continuation_val,
        acts_kind,
        acts_val,
        route_hash,
        source_tag,
    })
}

fn simulate_tanker_cells_from_plan(
    prob: &SolverProblem,
    plan: &FlatPlan,
) -> Vec<[i32; MAX_AGENTS]> {
    let ds = prob.day_steps.max(0) as usize;
    let mut out = vec![[-1i32; MAX_AGENTS]; ds + 1];
    if prob.num_tankers == 0 {
        return out;
    }

    let max_len = plan.kinds.len().min(plan.vals.len());
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        let mut cur_c = prob.agent_cell[tid];
        out[0][ti] = cur_c;
        let beg = plan.offsets[tid].max(0) as usize;
        let end = (plan.offsets[tid + 1].max(0) as usize).min(max_len);
        let mut act_i = beg;
        let mut free_at = 0i32;
        let mut moving = false;
        let mut target = cur_c;

        for t in 1..=ds {
            let tau = (t - 1) as i32;
            if free_at == tau {
                if act_i < end {
                    let k = plan.kinds[act_i];
                    let v = plan.vals[act_i];
                    act_i += 1;
                    if k == 1 {
                        let w = 1.max(v.min(prob.day_steps - tau));
                        free_at = tau + w;
                    } else if k == 0 && (0..6).contains(&v) {
                        let cu = cur_c as usize;
                        if cu < prob.grid.n && prob.grid.is_pond[cu] == 0 {
                            let nb = prob.grid.neigh[cu][v as usize];
                            let sc = prob.grid.step_cost[cu] as i32;
                            if nb >= 0 && tau + sc <= prob.day_steps {
                                moving = true;
                                target = nb;
                                free_at = tau + sc;
                            } else {
                                free_at = prob.day_steps;
                            }
                        } else {
                            free_at = tau + 1;
                        }
                    } else {
                        free_at = tau + 1;
                    }
                } else {
                    free_at = tau + 1;
                }
            }
            if moving && free_at == t as i32 {
                moving = false;
                cur_c = target;
            }
            out[t][ti] = cur_c;
        }
    }
    out
}

fn normalize_agent_acts_from_flat_plan(
    grid: &GridInfo,
    start_cell: i32,
    day_steps: i32,
    plan: &FlatPlan,
    aid: usize,
) -> Option<(Vec<u8>, Vec<i16>)> {
    if day_steps < 0 || start_cell < 0 || (start_cell as usize) >= grid.n {
        return None;
    }
    if grid.is_pond[start_cell as usize] != 0 {
        return None;
    }
    if day_steps == 0 {
        return Some((Vec::new(), Vec::new()));
    }

    let max_len = plan.kinds.len().min(plan.vals.len());
    let beg = plan.offsets[aid].max(0) as usize;
    let end = (plan.offsets[aid + 1].max(0) as usize).min(max_len);

    let mut kinds = Vec::with_capacity((end.saturating_sub(beg)) + 2);
    let mut vals = Vec::with_capacity((end.saturating_sub(beg)) + 2);
    let mut cur_c = start_cell;
    let mut cur_t = 0i32;

    for idx in beg..end {
        if cur_t >= day_steps {
            break;
        }
        let k = plan.kinds[idx];
        let v = plan.vals[idx];
        if k == 1 {
            if v <= 0 {
                continue;
            }
            let w = v.min(day_steps - cur_t);
            push_col_act(&mut kinds, &mut vals, 1, w);
            cur_t += w;
        } else if k == 0 {
            if !(0..6).contains(&v) {
                break;
            }
            let cu = cur_c as usize;
            if cu >= grid.n || grid.is_pond[cu] != 0 {
                break;
            }
            let nb = grid.neigh[cu][v as usize];
            let sc = grid.step_cost[cu] as i32;
            if nb < 0 || sc <= 0 || cur_t + sc > day_steps || kinds.len() + 2 > ACT_SAFE_CAP {
                break;
            }
            push_col_act(&mut kinds, &mut vals, 0, v);
            cur_t += sc;
            cur_c = nb;
        } else {
            break;
        }
    }

    if cur_t < day_steps {
        push_col_act(&mut kinds, &mut vals, 1, day_steps - cur_t);
    }
    Some((kinds, vals))
}

fn col_strictly_dominates(b: &PatrolColumn, a: &PatrolColumn) -> bool {
    if a.acts_kind.is_empty() && a.end_cell == u16::MAX {
        return false;
    }
    if b.spot_mask != a.spot_mask {
        return false;
    }
    let refuel_ok = if b.need_refuel_count == 0 {
        true
    } else if a.need_refuel_count == 1 && b.need_refuel_count == 1 {
        b.req_cell == a.req_cell
            && b.req_earliest_t <= a.req_earliest_t
            && b.req_latest_t >= a.req_latest_t
    } else {
        false
    };
    if !refuel_ok {
        return false;
    }
    if a.chain_mask.popcount_andnot(&b.chain_mask) != 0 {
        return false;
    }
    if b.udon_count < a.udon_count || b.end_cell != a.end_cell || b.end_fuel < a.end_fuel {
        return false;
    }
    let b_net = b.continuation_val - b.road_risk_cost;
    let a_net = a.continuation_val - a.road_risk_cost;
    if b_net < a_net {
        return false;
    }
    let wider_refuel_win = b.need_refuel_count == 1
        && a.need_refuel_count == 1
        && (b.req_latest_t - b.req_earliest_t) > (a.req_latest_t - a.req_earliest_t);
    b.chain_mask.popcount() > a.chain_mask.popcount()
        || b.udon_count > a.udon_count
        || b.need_refuel_count < a.need_refuel_count
        || wider_refuel_win
        || b.end_fuel > a.end_fuel
        || b_net > a_net
        || b.steps_used < a.steps_used
}

pub struct RoutePool {
    shards: Vec<Vec<PatrolColumn>>,
}

impl RoutePool {
    pub fn new(num_patrols: usize) -> Self {
        let mut shards = Vec::with_capacity(num_patrols);
        for p in 0..num_patrols {
            shards.push(vec![make_emergency_wait_column(p as u8)]);
        }
        Self { shards }
    }

    pub fn num_patrols(&self) -> usize {
        self.shards.len()
    }

    pub fn total_columns(&self) -> usize {
        self.shards.iter().map(|s| s.len()).sum()
    }

    pub fn columns_for(&self, patrol_slot: usize) -> &[PatrolColumn] {
        self.shards.get(patrol_slot).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn insert(&mut self, mut col: PatrolColumn) -> bool {
        let slot = col.patrol_slot as usize;
        if slot >= self.shards.len() {
            return false;
        }
        if col.route_hash == 0 {
            col.route_hash = compute_route_hash(col.patrol_slot, &col.acts_kind, &col.acts_val);
        }
        col.route_hash ^= ((col.need_refuel_count as u64) << 56)
            ^ (((col.req_cell as u16) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let shard = &mut self.shards[slot];
        for existing in shard.iter() {
            if existing.route_hash == col.route_hash
                && existing.need_refuel_count == col.need_refuel_count
                && existing.req_cell == col.req_cell
                && existing.acts_kind == col.acts_kind
                && existing.acts_val == col.acts_val
            {
                return false;
            }
        }
        let inserted_hash = col.route_hash;
        shard.push(col);
        if shard.len() > MAX_POOL_PER_PATROL {
            Self::prune_shard_vec(shard, MAX_POOL_PER_PATROL);
            return shard.iter().any(|c| c.route_hash == inserted_hash);
        }
        true
    }

    pub fn insert_from_flat_plan(
        &mut self,
        prob: &SolverProblem,
        repr: Option<&DayRepresentation>,
        plan: &FlatPlan,
        source_tag: u8,
    ) -> usize {
        if prob.num_patrols == 0 || prob.day_steps < 0 {
            return 0;
        }
        let tk_cells = simulate_tanker_cells_from_plan(prob, plan);
        let mut inserted = 0usize;
        let np = prob.num_patrols.min(self.shards.len());
        for p_slot in 0..np {
            let aid = prob.patrol_ids[p_slot];
            let Some((kinds, vals)) = normalize_agent_acts_from_flat_plan(
                &prob.grid,
                prob.agent_cell[aid],
                prob.day_steps,
                plan,
                aid,
            ) else {
                continue;
            };
            if let Some(col) = build_column_from_actions(
                prob,
                repr,
                p_slot,
                kinds.clone(),
                vals.clone(),
                RefuelSource::TankerTrace(&tk_cells),
                source_tag,
            ) {
                let had_refuel = col.need_refuel_count > 0;
                if self.insert(col) {
                    inserted += 1;
                }
                if had_refuel {
                    if let Some(solo_col) = build_column_from_actions(
                        prob,
                        repr,
                        p_slot,
                        kinds,
                        vals,
                        RefuelSource::None,
                        source_tag,
                    ) {
                        if self.insert(solo_col) {
                            inserted += 1;
                        }
                    }
                }
            }
        }
        inserted
    }

    pub fn prune_dominated(&mut self, cap_per_patrol: usize) {
        let cap = cap_per_patrol.max(1);
        for shard in &mut self.shards {
            Self::prune_shard_vec(shard, cap);
        }
    }

    fn prune_shard_vec(shard: &mut Vec<PatrolColumn>, cap: usize) {
        let len = shard.len();
        if len <= 1 {
            return;
        }
        let mut drop_flags = vec![false; len];
        for i in 0..len {
            if shard[i].acts_kind.is_empty() && shard[i].end_cell == u16::MAX {
                continue;
            }
            for j in 0..len {
                if i == j || drop_flags[j] {
                    continue;
                }
                if col_strictly_dominates(&shard[j], &shard[i]) {
                    drop_flags[i] = true;
                    break;
                }
            }
        }

        let mut kept = Vec::with_capacity(len);
        for (i, col) in shard.drain(..).enumerate() {
            if !drop_flags[i] {
                kept.push(col);
            }
        }

        if kept.len() > cap {
            let mut em_idx = None;
            for (i, c) in kept.iter().enumerate() {
                if c.acts_kind.is_empty() && c.end_cell == u16::MAX {
                    em_idx = Some(i);
                    break;
                }
            }
            let mut selected = Vec::with_capacity(cap);
            let mut used = vec![false; kept.len()];
            if let Some(ei) = em_idx {
                used[ei] = true;
                selected.push(kept[ei].clone());
            }

            // Rank remaining with marginal chain & spot coverage diversity
            let mut covered_chains = BitMask256::default();
            let mut covered_spots = BitMask256::default();
            while selected.len() < cap {
                let mut best_i = None;
                let mut best_key = (i32::MIN, i32::MIN, i32::MIN, i32::MIN, i32::MIN, i64::MIN);
                for (i, c) in kept.iter().enumerate() {
                    if used[i] {
                        continue;
                    }
                    let marg = c.chain_mask.popcount_andnot(&covered_chains);
                    let marg_sp = c.spot_mask.popcount_andnot(&covered_spots);
                    let tot_c = c.chain_mask.popcount();
                    let no_ref = if c.need_refuel_count == 0 { 1 } else { 0 };
                    let net = c.continuation_val - c.road_risk_cost;
                    let key = (
                        if marg > 0 { 1 } else { 0 },
                        if marg_sp > 0 { 1 } else { 0 },
                        tot_c * 4 + marg * 3 + marg_sp,
                        c.udon_count as i32,
                        no_ref,
                        net,
                    );
                    if key > best_key {
                        best_key = key;
                        best_i = Some(i);
                    }
                }
                let Some(bi) = best_i else {
                    break;
                };
                used[bi] = true;
                covered_chains.bitor_assign(&kept[bi].chain_mask);
                covered_spots.bitor_assign(&kept[bi].spot_mask);
                selected.push(kept[bi].clone());
            }
            *shard = selected;
        } else {
            *shard = kept;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,popcnt")]
unsafe fn bitor_and_popcount_256_avx2(a: &BitMask256, b: &BitMask256) -> (BitMask256, i32) {
    use core::arch::x86_64::{
        __m256i, _mm256_loadu_si256, _mm256_or_si256, _mm256_storeu_si256, _popcnt64,
    };
    let va = _mm256_loadu_si256(a.w.as_ptr() as *const __m256i);
    let vb = _mm256_loadu_si256(b.w.as_ptr() as *const __m256i);
    let vor = _mm256_or_si256(va, vb);
    let mut out = BitMask256::default();
    _mm256_storeu_si256(out.w.as_mut_ptr() as *mut __m256i, vor);
    let cnt = _popcnt64(out.w[0] as i64)
        + _popcnt64(out.w[1] as i64)
        + _popcnt64(out.w[2] as i64)
        + _popcnt64(out.w[3] as i64);
    (out, cnt as i32)
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "avx2", target_feature = "popcnt")))]
#[inline(always)]
fn bitor_and_popcount_256_portable(a: &BitMask256, b: &BitMask256) -> (BitMask256, i32) {
    let w0 = a.w[0] | b.w[0];
    let w1 = a.w[1] | b.w[1];
    let w2 = a.w[2] | b.w[2];
    let w3 = a.w[3] | b.w[3];
    let cnt = (w0.count_ones() + w1.count_ones() + w2.count_ones() + w3.count_ones()) as i32;
    (BitMask256 { w: [w0, w1, w2, w3] }, cnt)
}

#[inline]
pub fn bitor_and_popcount_256(a: &BitMask256, b: &BitMask256) -> (BitMask256, i32) {
    #[cfg(all(target_arch = "x86_64", target_feature = "avx2", target_feature = "popcnt"))]
    {
        unsafe { bitor_and_popcount_256_avx2(a, b) }
    }
    #[cfg(all(
        target_arch = "x86_64",
        not(all(target_feature = "avx2", target_feature = "popcnt"))
    ))]
    {
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("popcnt") {
            unsafe { bitor_and_popcount_256_avx2(a, b) }
        } else {
            bitor_and_popcount_256_portable(a, b)
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        bitor_and_popcount_256_portable(a, b)
    }
}

pub struct StitchResult {
    pub plan: FlatPlan,
    pub alt_plans: Vec<FlatPlan>,
    pub canonical_score: i64,
    pub daily_chains: i32,
    pub udons: i32,
    pub combos_evaluated: u64,
}

pub struct ExactSetPackingStitcher;

mod tanker_schedule;
use tanker_schedule::*;

mod stitcher;
#[cfg(test)]
use stitcher::*;

#[cfg(test)]
mod tests;
