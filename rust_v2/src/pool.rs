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

#[derive(Clone, Copy, Default)]
struct RefuelReqSpec {
    p_slot: u8,
    cell: i32,
    earliest_t: i32,
    orig_latest_t: i32,
    latest_t: i32,
}

#[inline]
fn make_refuel_req_spec(prob: &SolverProblem, p_slot: usize, col: &PatrolColumn) -> RefuelReqSpec {
    let orig_lt = col.req_latest_t as i32;
    let eod_slack = (prob.day_steps - col.steps_used as i32).max(0);
    RefuelReqSpec {
        p_slot: p_slot as u8,
        cell: col.req_cell as i32,
        earliest_t: col.req_earliest_t as i32,
        orig_latest_t: orig_lt,
        latest_t: (orig_lt + eod_slack).min(prob.day_steps),
    }
}

#[derive(Clone, Copy)]
struct TopCombo {
    sel: [u16; MAX_AGENTS],
    new_chains: i32,
    daily_chains: i32,
    udons: i32,
    tie_val: i64,
}

#[allow(clippy::too_many_arguments)]
fn search_tanker_assignment_dfs(
    prob: &SolverProblem,
    reqs: &[RefuelReqSpec],
    ti: usize,
    cur_c: i32,
    cur_t: i32,
    used_mask: u16,
    full_mask: u16,
    tk_sched_len: &mut [usize; MAX_AGENTS],
    tk_sched: &mut [[(i32, i32); MAX_AGENTS]; MAX_AGENTS],
    req_meet_t: &mut [i32; MAX_AGENTS],
) -> bool {
    if used_mask == full_mask {
        return true;
    }
    if ti >= prob.num_tankers {
        return false;
    }

    let sl = tk_sched_len[ti];
    if sl < MAX_AGENTS {
        let mut cands = [(0usize, 0i32, 0i32); MAX_AGENTS];
        let mut n_cands = 0usize;
        for (ri, req) in reqs.iter().enumerate() {
            if (used_mask & (1u16 << ri)) != 0 {
                continue;
            }
            let d = if prob.tk_steps.is_empty() {
                if cur_c == req.cell { 0 } else { INF_DIST }
            } else {
                prob.t_steps(cur_c, req.cell)
            };
            if d >= INF_DIST {
                continue;
            }
            let arr_tk = cur_t + d;
            let t_meet = 1.max(arr_tk.max(req.earliest_t));
            if t_meet <= req.latest_t && t_meet <= prob.day_steps {
                cands[n_cands] = (ri, t_meet, req.latest_t);
                n_cands += 1;
            }
        }
        for i in 1..n_cands {
            let key = cands[i];
            let mut j = i;
            while j > 0 && (key.1, key.2) < (cands[j - 1].1, cands[j - 1].2) {
                cands[j] = cands[j - 1];
                j -= 1;
            }
            cands[j] = key;
        }

        for &(ri, t_meet, _) in &cands[..n_cands] {
            let req = reqs[ri];
            let mut step_mask = 1u16 << ri;
            req_meet_t[ri] = t_meet;
            for (rj, r2) in reqs.iter().enumerate() {
                if (used_mask & (1u16 << rj)) == 0
                    && rj != ri
                    && r2.cell == req.cell
                    && r2.earliest_t <= t_meet
                    && t_meet <= r2.latest_t
                {
                    step_mask |= 1u16 << rj;
                    req_meet_t[rj] = t_meet;
                }
            }

            tk_sched[ti][sl] = (req.cell, t_meet);
            tk_sched_len[ti] = sl + 1;
            if search_tanker_assignment_dfs(
                prob,
                reqs,
                ti,
                req.cell,
                t_meet,
                used_mask | step_mask,
                full_mask,
                tk_sched_len,
                tk_sched,
                req_meet_t,
            ) {
                return true;
            }
            tk_sched_len[ti] = sl;
        }
    }

    let mut next_ti = ti + 1;
    if sl == 0 {
        while next_ti < prob.num_tankers
            && prob.agent_cell[prob.tanker_ids[next_ti]] == cur_c
        {
            next_ti += 1;
        }
    }
    if next_ti < prob.num_tankers {
        let next_start = prob.agent_cell[prob.tanker_ids[next_ti]];
        if search_tanker_assignment_dfs(
            prob,
            reqs,
            next_ti,
            next_start,
            0,
            used_mask,
            full_mask,
            tk_sched_len,
            tk_sched,
            req_meet_t,
        ) {
            return true;
        }
    }

    false
}

fn find_tanker_schedule(
    prob: &SolverProblem,
    reqs: &[RefuelReqSpec],
    out_sched_len: &mut [usize; MAX_AGENTS],
    out_sched: &mut [[(i32, i32); MAX_AGENTS]; MAX_AGENTS],
    out_req_meet_t: &mut [i32; MAX_AGENTS],
) -> bool {
    *out_sched_len = [0usize; MAX_AGENTS];
    *out_req_meet_t = [0i32; MAX_AGENTS];
    if reqs.is_empty() {
        return true;
    }
    if prob.num_tankers == 0 || prob.day_steps <= 0 || reqs.len() > MAX_AGENTS {
        return false;
    }
    let full_mask = (1u16 << reqs.len()) - 1;
    let start_c = prob.agent_cell[prob.tanker_ids[0]];
    search_tanker_assignment_dfs(
        prob,
        reqs,
        0,
        start_c,
        0,
        0,
        full_mask,
        out_sched_len,
        out_sched,
        out_req_meet_t,
    )
}

fn check_tankers_feasible(prob: &SolverProblem, reqs: &[RefuelReqSpec]) -> bool {
    let mut out_len = [0usize; MAX_AGENTS];
    let mut out_sched = [[(0i32, 0i32); MAX_AGENTS]; MAX_AGENTS];
    let mut out_meet = [0i32; MAX_AGENTS];
    find_tanker_schedule(prob, reqs, &mut out_len, &mut out_sched, &mut out_meet)
}

fn append_tk_shortest_moves_until(
    prob: &SolverProblem,
    start_c: i32,
    target_c: i32,
    deadline_t: i32,
    cur_t: &mut i32,
    kinds: &mut Vec<u8>,
    vals: &mut Vec<i16>,
) -> i32 {
    if prob.tk_dir.is_empty() {
        return start_c;
    }
    let mut cur = start_c;
    let lim_t = deadline_t.min(prob.day_steps);
    let try_offroad = prob.has_tanker_detour_paths()
        && !prob.is_last_day
        && (prob.fragile_roads || prob.eve_of_bottleneck);
    while cur != target_c && kinds.len() + 2 <= ACT_SAFE_CAP {
        let d = if try_offroad && *cur_t + prob.p_steps(3, cur, target_c) <= lim_t {
            prob.p_dir(3, cur, target_c)
        } else {
            prob.t_dir(cur, target_c)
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
        push_col_act(kinds, vals, 0, d as i32);
        *cur_t += sc;
        cur = nb;
    }
    cur
}

fn append_tk_shortest_moves(
    prob: &SolverProblem,
    start_c: i32,
    target_c: i32,
    cur_t: &mut i32,
    kinds: &mut Vec<u8>,
    vals: &mut Vec<i16>,
) -> i32 {
    append_tk_shortest_moves_until(prob, start_c, target_c, prob.day_steps, cur_t, kinds, vals)
}

fn shift_patrol_column_for_delayed_refuel(
    prob: &SolverProblem,
    p_slot: usize,
    col: &PatrolColumn,
    req: &RefuelReqSpec,
    delta_w: i32,
) -> Option<(Vec<u8>, Vec<i16>)> {
    let su = col.steps_used as i32;
    if delta_w <= 0 || su + delta_w > prob.day_steps {
        return None;
    }
    let aid = prob.patrol_ids[p_slot];
    let mut cur_c = prob.agent_cell[aid];
    let mut t = 0i32;
    let mut inserted = false;
    let mut out_k = Vec::with_capacity(col.acts_kind.len() + 2);
    let mut out_v = Vec::with_capacity(col.acts_val.len() + 2);

    for (&k, &v) in col.acts_kind.iter().zip(col.acts_val.iter()) {
        if !inserted && cur_c == req.cell && t >= req.earliest_t && t <= req.orig_latest_t {
            push_col_act(&mut out_k, &mut out_v, 1, delta_w);
            inserted = true;
        }
        if t >= su {
            break;
        }
        if k == 1 {
            let w = (v as i32).max(1);
            if !inserted
                && cur_c == req.cell
                && t < req.orig_latest_t
                && req.earliest_t <= t + w
            {
                let active_w = w.min((su - t).max(0));
                push_col_act(&mut out_k, &mut out_v, 1, active_w + delta_w);
                inserted = true;
                t += active_w;
            } else {
                let active_w = w.min((su - t).max(0));
                if active_w > 0 {
                    push_col_act(&mut out_k, &mut out_v, 1, active_w);
                    t += active_w;
                }
            }
        } else if k == 0 {
            let cu = cur_c as usize;
            let sc = prob.grid.step_cost[cu] as i32;
            let nb = prob.grid.neigh[cu][v as usize];
            if nb < 0 {
                return None;
            }
            push_col_act(&mut out_k, &mut out_v, 0, v as i32);
            t += sc;
            cur_c = nb;
        }
    }
    if !inserted && cur_c == req.cell && t >= req.earliest_t && t <= req.orig_latest_t {
        push_col_act(&mut out_k, &mut out_v, 1, delta_w);
        inserted = true;
    }
    if !inserted || out_k.len() > ACT_SAFE_CAP {
        return None;
    }
    let rem_tail = prob.day_steps - t - delta_w;
    if rem_tail < 0 {
        return None;
    }
    if rem_tail > 0 {
        push_col_act(&mut out_k, &mut out_v, 1, rem_tail);
    }
    Some((out_k, out_v))
}

fn synthesize_stitched_flat_plan(
    prob: &SolverProblem,
    cands: &[Vec<PatrolColumn>],
    sel: &[u16; MAX_AGENTS],
    enable_eod_topup: bool,
) -> Option<FlatPlan> {
    if prob.day_steps == 0 {
        return Some(crate::wire::make_emergency_wait_plan(prob.num_agents, 0));
    }

    let mut reqs = [RefuelReqSpec::default(); MAX_AGENTS];
    let mut req_cnt = 0usize;
    for p in 0..prob.num_patrols {
        let col = &cands[p][sel[p] as usize];
        if col.need_refuel_count > 0 {
            reqs[req_cnt] = make_refuel_req_spec(prob, p, col);
            req_cnt += 1;
        }
    }

    let mut tk_sched_len = [0usize; MAX_AGENTS];
    let mut tk_sched = [[(0i32, 0i32); MAX_AGENTS]; MAX_AGENTS];
    let mut req_meet_t = [0i32; MAX_AGENTS];
    if !find_tanker_schedule(prob, &reqs[..req_cnt], &mut tk_sched_len, &mut tk_sched, &mut req_meet_t) {
        return None;
    }

    let mut shifted_p_acts: Vec<Option<(Vec<u8>, Vec<i16>)>> = vec![None; prob.num_patrols];
    let mut eff_steps_used = [0i32; MAX_AGENTS];
    for p in 0..prob.num_patrols {
        eff_steps_used[p] = cands[p][sel[p] as usize].steps_used as i32;
    }
    for ri in 0..req_cnt {
        let req = &reqs[ri];
        let p = req.p_slot as usize;
        if req_meet_t[ri] > req.orig_latest_t {
            let delta_w = req_meet_t[ri] - req.orig_latest_t;
            let col = &cands[p][sel[p] as usize];
            shifted_p_acts[p] = Some(shift_patrol_column_for_delayed_refuel(prob, p, col, req, delta_w)?);
            eff_steps_used[p] += delta_w;
        }
    }

    let mut tk_acts: Vec<(Vec<u8>, Vec<i16>)> = Vec::with_capacity(prob.num_tankers);
    let mut topped_up = [false; MAX_AGENTS];

    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        let mut cur_c = prob.agent_cell[tid];
        let mut cur_t = 0i32;
        let mut kinds = Vec::with_capacity(64);
        let mut vals = Vec::with_capacity(64);

        for s_idx in 0..tk_sched_len[ti] {
            let (rc, t_meet) = tk_sched[ti][s_idx];
            cur_c = append_tk_shortest_moves(prob, cur_c, rc, &mut cur_t, &mut kinds, &mut vals);
            if cur_c != rc || cur_t > t_meet {
                return None;
            }
            if cur_t < t_meet {
                push_col_act(&mut kinds, &mut vals, 1, t_meet - cur_t);
                cur_t = t_meet;
            }
        }

        if enable_eod_topup && !prob.is_last_day && cur_t < prob.day_steps && !prob.tk_steps.is_empty() {
            // Greedy EOD top-up of hungry parked patrols, or step toward tanker_hub_cell / off-road
            let mut moved_any = false;
            loop {
                let mut best_p = None;
                let mut best_gain = 0i64;
                let mut best_meet = 0i32;
                for p in 0..prob.num_patrols {
                    if topped_up[p] {
                        continue;
                    }
                    let col = &cands[p][sel[p] as usize];
                    let deficit = prob.fuel_limit - col.end_fuel as i32;
                    if deficit <= 4 {
                        continue;
                    }
                    let ec = col.end_cell as i32;
                    let d = prob.t_steps(cur_c, ec);
                    if d >= INF_DIST {
                        continue;
                    }
                    let arr_tk = cur_t + d;
                    let t_meet = 1.max(arr_tk.max(eff_steps_used[p]));
                    if t_meet > prob.day_steps {
                        continue;
                    }
                    let ef = col.end_fuel as i32;
                    let starve_bonus = if !prob.is_last_day && ef < prob.starve_fuel_line {
                        let g = (prob.starve_fuel_line - ef) as i64;
                        g * g * 1_200 + 80_000
                    } else {
                        0
                    };
                    let gain = (deficit as i64) * 1_000 + starve_bonus - (d as i64) * 80;
                    if gain > best_gain {
                        best_gain = gain;
                        best_p = Some((p, ec));
                        best_meet = t_meet;
                    }
                }
                let Some((p_win, ec)) = best_p else {
                    break;
                };
                cur_c = append_tk_shortest_moves(prob, cur_c, ec, &mut cur_t, &mut kinds, &mut vals);
                if cur_c == ec && cur_t <= best_meet {
                    if cur_t < best_meet {
                        push_col_act(&mut kinds, &mut vals, 1, best_meet - cur_t);
                        cur_t = best_meet;
                    }
                    topped_up[p_win] = true;
                    moved_any = true;
                } else {
                    break;
                }
            }

            if !prob.is_last_day && cur_t < prob.day_steps {
                let mut pc_arr = [0i32; MAX_AGENTS];
                let mut pf_arr = [0i32; MAX_AGENTS];
                for p in 0..prob.num_patrols {
                    let col = &cands[p][sel[p] as usize];
                    pc_arr[p] = col.end_cell as i32;
                    pf_arr[p] = if topped_up[p] {
                        prob.fuel_limit
                    } else {
                        col.end_fuel as i32
                    };
                }
                let stg = pick_eod_tanker_stage_target(
                    prob,
                    cur_c,
                    &pc_arr[..prob.num_patrols],
                    &pf_arr[..prob.num_patrols],
                );
                let is_hungry_stg = stg >= 0 && stg != prob.tanker_hub_cell;
                if stg >= 0
                    && stg != cur_c
                    && (is_hungry_stg
                        || (!moved_any
                            && req_cnt == 0
                            && !prob.fragile_roads
                            && !prob.eve_of_bottleneck))
                {
                    let mut c_cur = cur_c;
                    let avoid_roads =
                        !prob.is_last_day && (prob.fragile_roads || prob.eve_of_bottleneck);
                    while c_cur != stg && kinds.len() + 2 <= ACT_SAFE_CAP {
                        let d = if prob.has_tanker_detour_paths()
                            && (avoid_roads || prob.p_steps(3, c_cur, stg) <= prob.t_steps(c_cur, stg))
                        {
                            prob.p_dir(3, c_cur, stg)
                        } else {
                            prob.t_dir(c_cur, stg)
                        };
                        if d < 0 {
                            break;
                        }
                        let cu = c_cur as usize;
                        let sc = prob.grid.step_cost[cu] as i32;
                        let nb = prob.grid.neigh[cu][d as usize];
                        if nb < 0 || cur_t + sc > prob.day_steps {
                            break;
                        }
                        if prob.grid.is_road[nb as usize] != 0 && cur_t + sc + 4 > prob.day_steps {
                            break;
                        }
                        push_col_act(&mut kinds, &mut vals, 0, d as i32);
                        cur_t += sc;
                        c_cur = nb;
                    }
                    cur_c = c_cur;
                }
            }

            // Step off road at EOD if standing on road
            let cu = cur_c as usize;
            if cu < prob.grid.n && prob.grid.is_road[cu] != 0 && kinds.len() + 2 <= ACT_SAFE_CAP {
                let sc = prob.grid.step_cost[cu] as i32;
                if cur_t + sc <= prob.day_steps {
                    for dir in 0..6 {
                        let nb = prob.grid.neigh[cu][dir];
                        if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                            push_col_act(&mut kinds, &mut vals, 0, dir as i32);
                            cur_t += sc;
                            break;
                        }
                    }
                }
            }
        }

        if cur_t < prob.day_steps {
            push_col_act(&mut kinds, &mut vals, 1, prob.day_steps - cur_t);
        }
        tk_acts.push((kinds, vals));
    }

    // Pack all agents into FlatPlan
    let mut plan = FlatPlan::default();
    let mut p_slot_of = [usize::MAX; MAX_AGENTS];
    for p in 0..prob.num_patrols {
        p_slot_of[prob.patrol_ids[p]] = p;
    }
    let mut tk_slot_of = [usize::MAX; MAX_AGENTS];
    for ti in 0..prob.num_tankers {
        tk_slot_of[prob.tanker_ids[ti]] = ti;
    }

    let mut cursor = 0usize;
    let cap = plan.kinds.len().min(plan.vals.len());
    for a in 0..prob.num_agents {
        plan.offsets[a] = cursor as i32;
        let (ks, vs): (&[u8], &[i16]) = if p_slot_of[a] != usize::MAX {
            let p = p_slot_of[a];
            if let Some((ref sk, ref sv)) = shifted_p_acts[p] {
                (sk.as_slice(), sv.as_slice())
            } else {
                let col = &cands[p][sel[p] as usize];
                (&col.acts_kind, &col.acts_val)
            }
        } else if tk_slot_of[a] != usize::MAX {
            let ti = tk_slot_of[a];
            (&tk_acts[ti].0, &tk_acts[ti].1)
        } else {
            (&[], &[])
        };
        if cursor + ks.len() > cap {
            return None;
        }
        for i in 0..ks.len() {
            plan.kinds[cursor] = ks[i] as i32;
            plan.vals[cursor] = vs[i] as i32;
            cursor += 1;
        }
    }
    plan.offsets[prob.num_agents] = cursor as i32;
    plan.total_len = cursor;
    Some(plan)
}

fn build_cell_oracle_table(oracle_bonus: Option<&[(u16, i64)]>) -> [i64; MAX_CELLS] {
    let mut tbl = [0i64; MAX_CELLS];
    let Some(ob) = oracle_bonus else {
        return tbl;
    };
    if ob.is_empty() {
        return tbl;
    }
    let max_abs = ob
        .iter()
        .map(|&(_, v)| v.saturating_abs())
        .max()
        .unwrap_or(0);
    let scale_large = max_abs > 50_000_000;
    let min_v = ob.iter().map(|&(_, v)| v).min().unwrap_or(0);

    for &(cell, raw_v) in ob {
        let cu = cell as usize;
        if cu < MAX_CELLS {
            let adj = if scale_large {
                if ob.len() > 1 {
                    ((raw_v.saturating_sub(min_v)) / 2_000).clamp(0, 40_000_000)
                } else {
                    (raw_v / 2_000).clamp(-40_000_000, 40_000_000)
                }
            } else {
                raw_v
            };
            if adj > tbl[cu] {
                tbl[cu] = adj;
            }
        }
    }
    tbl
}

fn compute_trace_oracle_bonus(
    prob: &SolverProblem,
    trace: &SimTraceResult,
    oracle_tbl: &[i64; MAX_CELLS],
    has_oracle: bool,
) -> i64 {
    if !has_oracle || prob.is_last_day {
        return 0;
    }
    let mut seen_cell = [false; MAX_CELLS];
    let mut sum = 0i64;
    for p in 0..prob.num_patrols {
        let aid = prob.patrol_ids[p];
        let c = trace.end_cells[aid];
        if c >= 0 && (c as usize) < MAX_CELLS {
            let cu = c as usize;
            if !seen_cell[cu] {
                seen_cell[cu] = true;
                sum = sum.saturating_add(oracle_tbl[cu]);
            }
        }
    }
    sum
}

const STITCH_POOL_CAP: usize = 128;

#[inline]
fn pack_chain_bound(new_c: i32, daily_c: i32) -> i64 {
    if new_c < 0 || daily_c < 0 {
        -1
    } else {
        ((new_c as i64) << 32) | (daily_c as i64)
    }
}

#[inline]
fn unpack_chain_bound(packed: i64) -> (i32, i32) {
    if packed < 0 {
        (-1, -1)
    } else {
        ((packed >> 32) as i32, (packed & 0xFFFF_FFFF) as i32)
    }
}

fn cmp_top_combo(a: &TopCombo, b: &TopCombo) -> std::cmp::Ordering {
    a.new_chains
        .cmp(&b.new_chains)
        .then_with(|| a.daily_chains.cmp(&b.daily_chains))
        .then_with(|| a.udons.cmp(&b.udons))
        .then_with(|| a.tie_val.cmp(&b.tie_val))
}

fn merge_top_combo(top_k: &mut Vec<TopCombo>, combo: TopCombo, cap: usize) {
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

type VisitLayers = [BitMask256; MAX_AGENTS - 1];

#[derive(Clone, Copy, Default)]
struct StockLimits {
    by_capacity: VisitLayers,
    max_binding_capacity: usize,
}

impl StockLimits {
    fn new(stocks: &[i32], patrols: usize) -> Self {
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
    fn exhausted_mask(&self, visits: &VisitLayers, prior_patrols: usize) -> BitMask256 {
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
    fn duplicates_with_mask(exhausted: &BitMask256, spots: &BitMask256) -> i32 {
        ((exhausted.w[0] & spots.w[0]).count_ones()
            + (exhausted.w[1] & spots.w[1]).count_ones()
            + (exhausted.w[2] & spots.w[2]).count_ones()
            + (exhausted.w[3] & spots.w[3]).count_ones()) as i32
    }

    #[inline]
    fn duplicates(&self, visits: &VisitLayers, spots: &BitMask256, prior_patrols: usize) -> i32 {
        let mut count = 0;
        for capacity in 0..self.max_binding_capacity.min(prior_patrols) {
            for (word, &seen) in visits[capacity].w.iter().enumerate() {
                count += (seen & self.by_capacity[capacity].w[word] & spots.w[word]).count_ones() as i32;
            }
        }
        count
    }

    #[inline]
    fn record(&self, visits: &mut VisitLayers, spots: &BitMask256, prior_patrols: usize) {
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
fn select_and_sort_top_ord(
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
    static TEST_USE_REF_DFS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct StitchDfsCtx<'a> {
    prob: &'a SolverProblem,
    cands: &'a [Vec<PatrolColumn>],
    suffix_chain_union: &'a [BitMask256],
    suffix_max_sum_chains: &'a [i32],
    suffix_max_udons: &'a [i32],
    stock_limits: StockLimits,
    oracle_tbl: &'a [i64; MAX_CELLS],
    shared_bound: &'a AtomicI64,
    deadline: Instant,
    branch_cap: usize,
    combos_evaluated: u64,
    timed_out: bool,
    best_new_chains: i32,
    best_daily_chains: i32,
    top_k: Vec<TopCombo>,
}

impl<'a> StitchDfsCtx<'a> {
    fn sync_global_bound(&mut self) {
        let g = self.shared_bound.load(AtomicOrd::Relaxed);
        let (gn, gd) = unpack_chain_bound(g);
        if gn > self.best_new_chains || (gn == self.best_new_chains && gd > self.best_daily_chains)
        {
            self.best_new_chains = gn;
            self.best_daily_chains = gd;
        }
    }

    fn push_leaf(&mut self, combo: TopCombo) {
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
    fn dfs(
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
        };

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regression_stitcher_prefers_stock_available_after_three_visits() {
        let cfg = crate::wire::parse_match_config(&crate::json::parse_json(r#"{
            "map":{"width":7,"height":1,"cells":[[0,0,0,0,0,0,0]]},
            "agents":[0,1,2,3],"daySteps":[10],"fuelLimits":20,
            "players":1,"busyThreshold":2,"jammedThreshold":4,
            "spots":[{"brand":0,"pos":4,"stocks":3},{"brand":0,"pos":5,"stocks":3},{"brand":0,"pos":6,"stocks":1}]
        }"#).unwrap()).unwrap();
        let mask = BitMask256::default();
        let prob = SolverProblem::from_config(
            &cfg, &[0; 7], None, &cfg.spot_stock, &mask, &[0; 4],
            &cfg.agent_starts, &[20; 4], 1, 0,
        );
        let mut chain = mask;
        chain.set(0);
        let mut visited = mask;
        visited.set(0);
        visited.set(1);
        let mut cands: Vec<_> = (0..4)
            .map(|slot| {
                let mut col = make_emergency_wait_column(slot);
                col.spot_mask = visited;
                col.chain_mask = chain;
                col.udon_count = 2;
                vec![col]
            })
            .collect();
        let mut alternate = make_emergency_wait_column(3);
        alternate.spot_mask.set(2);
        alternate.chain_mask = chain;
        alternate.udon_count = 1;
        let exhausted = cands[3][0].clone();
        cands[3].resize(24, exhausted);
        cands[3].push(alternate);

        let mut ctx = StitchDfsCtx {
            prob: &prob,
            cands: &cands,
            suffix_chain_union: &[chain, chain, chain, chain, mask],
            suffix_max_sum_chains: &[4, 3, 2, 1, 0],
            suffix_max_udons: &[8, 6, 4, 2, 0],
            stock_limits: StockLimits::new(&cfg.spot_stock, 4),
            oracle_tbl: &[0; MAX_CELLS],
            shared_bound: &AtomicI64::new(-1),
            deadline: Instant::now() + Duration::from_secs(1),
            branch_cap: 1,
            combos_evaluated: 0,
            timed_out: false,
            best_new_chains: 0,
            best_daily_chains: 0,
            top_k: Vec::new(),
        };
        ctx.dfs(0, &mut [0; MAX_AGENTS], mask, &VisitLayers::default(), 0, 0,
            &mut [RefuelReqSpec::default(); MAX_AGENTS], 0);
        assert_eq!(ctx.top_k[0].udons, 7);
    }

    #[test]
    fn test_exact_set_packing_stitcher_recombines_two_suboptimal_plans_into_4_chains() {
        use crate::grid::BitMask256;
        use crate::json::parse_json;
        use crate::sim::simulate_day_trace;
        use crate::solver::SolverProblem;
        use crate::wire::{decode_wire_plan, parse_match_config};

        // 6x3 plain grid, 2 patrols at (0,1)=6 and (5,1)=11, 4 chains:
        // West spots: (0,0)=0 [brand 0], (1,0)=1 [brand 1]
        // East spots: (5,0)=5 [brand 2], (4,0)=4 [brand 3]
        let cfg_json = parse_json(r#"{
          "map": {
            "width": 6,
            "height": 3,
            "cells": [
              [0, 0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0, 0],
              [0, 0, 0, 0, 0, 0]
            ]
          },
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 1, "y": 0, "brand": 1, "stocks": 1},
            {"id": 2, "x": 5, "y": 0, "brand": 2, "stocks": 1},
            {"id": 3, "x": 4, "y": 0, "brand": 3, "stocks": 1}
          ],
          "agents": [6, 11],
          "daySteps": [8],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let prob = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &[0, 0], &cfg.agent_starts, &[20, 20], 1, 1,
        );

        // Plan A: Patrol 0 from (0,1) odd row -> dir 1 to (0,0), dir 2 to (1,0), wait 4s; Patrol 1 waits [-8] -> 2 chains
        let plan_a = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![1, 2, -4], vec![-8]]).unwrap();
        // Plan B: Patrol 0 waits [-8]; Patrol 1 from (5,1) odd row -> dir 1 to (5,0), dir 5 to (4,0), wait 4s -> 2 chains
        let plan_b = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![-8], vec![1, 5, -4]]).unwrap();

        let mut pool = RoutePool::new(prob.num_patrols);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_a, SOURCE_ALNS) >= 1);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_b, SOURCE_BEAM_LOCAL) >= 1);

        let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 15.0)
            .expect("stitcher must find combined solution");
        assert_eq!(stitched.daily_chains, 4, "stitched plan must combine Patrol 0 (Plan A) + Patrol 1 (Plan B) = 4 chains");

        let tr = simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &[0, 0], &cfg.agent_starts, &[20, 20], None, &stitched.plan, true,
        );
        assert!(tr.valid && tr.daily_chains == 4);
    }

    #[test]
    fn test_bitor_and_popcount_256_matches_portable_across_words() {
        use crate::grid::SplitMix64;

        let mut a = BitMask256::default();
        let mut b = BitMask256::default();
        assert_eq!(bitor_and_popcount_256(&a, &b), (BitMask256::default(), 0));

        a.set(0);
        a.set(63);
        a.set(128);
        b.set(63);
        b.set(64);
        b.set(255);
        let (u, cnt) = bitor_and_popcount_256(&a, &b);
        assert_eq!(cnt, 5);
        assert!(u.get(0) && u.get(63) && u.get(64) && u.get(128) && u.get(255));

        let mut rng = SplitMix64::new(0x1234_5678);
        for _ in 0..64 {
            let m1 = BitMask256 {
                w: [rng.next_u64(), rng.next_u64(), rng.next_u64(), rng.next_u64()],
            };
            let m2 = BitMask256 {
                w: [rng.next_u64(), rng.next_u64(), rng.next_u64(), rng.next_u64()],
            };
            let mut exp = m1;
            exp.bitor_assign(&m2);
            let (got_m, got_c) = bitor_and_popcount_256(&m1, &m2);
            assert_eq!(got_m, exp);
            assert_eq!(got_c, exp.popcount());
        }
    }

    #[test]
    fn test_single_refuel_window_extraction_and_tanker_synthesis_recombination() {
        use crate::json::parse_json;
        use crate::sim::simulate_day_trace;
        use crate::wire::{decode_wire_plan, parse_match_config};

        let cfg_json = parse_json(r#"{
          "map": {
            "width": 6,
            "height": 1,
            "cells": [[0, 0, 0, 0, 0, 0]]
          },
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 5, "y": 0, "brand": 1, "stocks": 1}
          ],
          "agents": [2, 3, 2],
          "daySteps": [10],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let roles = [0, 0, 1];
        let fuels = [1, 1, 20];
        let prob = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &roles, &cfg.agent_starts, &fuels, 1, 1,
        );

        let plan_a = decode_wire_plan(
            &prob.grid,
            &cfg.agent_starts,
            &[vec![-1, 5, 5, -5], vec![-10], vec![-10]],
        ).unwrap();
        let plan_b = decode_wire_plan(
            &prob.grid,
            &cfg.agent_starts,
            &[vec![-10], vec![-4, 2, 2, -2], vec![2, -8]],
        ).unwrap();

        let mut pool = RoutePool::new(prob.num_patrols);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_a, SOURCE_ALNS) >= 1);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_b, SOURCE_ALNS) >= 1);

        assert!(pool.columns_for(0).iter().any(|c| c.need_refuel_count == 1 && c.req_cell == 2));
        assert!(pool.columns_for(1).iter().any(|c| c.need_refuel_count == 1 && c.req_cell == 3));

        let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 15.0).unwrap();
        assert_eq!(stitched.daily_chains, 2);

        let tr = simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
        );
        assert!(tr.valid, "stitched tanker plan invalid: err={}", tr.error_code);
        assert_eq!(tr.daily_chains, 2);
    }

    #[test]
    fn test_multi_stock_spot_oracle_bonus_and_zero_step_guards() {
        use crate::json::parse_json;
        use crate::sim::simulate_day_trace;
        use crate::wire::{decode_wire_plan, parse_match_config};

        let cfg_json = parse_json(r#"{
          "map": {
            "width": 4,
            "height": 1,
            "cells": [[0, 0, 0, 0]]
          },
          "spots": [
            {"id": 0, "x": 1, "y": 0, "brand": 0, "stocks": 2}
          ],
          "agents": [0, 2],
          "daySteps": [6, 10],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let prob = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &[0, 0], &cfg.agent_starts, &[20, 20], 1, 1,
        );

        let plan_end1 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, -4], vec![5, -4]]).unwrap();
        let plan_end3 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, -4], vec![5, 2, 2]]).unwrap();

        let mut pool = RoutePool::new(prob.num_patrols);
        pool.insert_from_flat_plan(&prob, None, &plan_end1, SOURCE_SEEDER);
        pool.insert_from_flat_plan(&prob, None, &plan_end3, SOURCE_SEEDER);
        pool.prune_dominated(8);

        let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, Some(&[(3, 2_000_000)]), 15.0).unwrap();
        assert_eq!(stitched.udons, 2, "both patrols must harvest multi-stock spot (stocks=2)");
        let tr = simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &[0, 0], &cfg.agent_starts, &[20, 20], None, &stitched.plan, true,
        );
        assert!(tr.valid && tr.end_cells[1] == 3);

        // Guard 1: day_steps == 0
        let mut cfg_zero = cfg.clone();
        cfg_zero.day_steps[0] = 0;
        let prob_zero = SolverProblem::from_config(
            &cfg_zero, &rs, None, &cfg_zero.spot_stock, &BitMask256::default(),
            &[0, 0], &cfg_zero.agent_starts, &[20, 20], 1, 1,
        );
        let pool_zero = RoutePool::new(prob_zero.num_patrols);
        let st_zero = ExactSetPackingStitcher::stitch_best(&prob_zero, None, &pool_zero, None, 5.0).unwrap();
        let tr_zero = simulate_day_trace(
            &prob_zero.grid, 0, 20, prob_zero.num_spots, prob_zero.num_agents,
            &prob_zero.cell_spot[..prob_zero.grid.n], &prob_zero.spot_chain[..prob_zero.num_spots],
            &prob_zero.spot_stock[..prob_zero.num_spots], &[0, 0], &cfg_zero.agent_starts, &[20, 20],
            None, &st_zero.plan, true,
        );
        assert!(tr_zero.valid);

        // Guard 2: num_patrols == 0 (all tankers)
        let prob_all_tk = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &[1, 1], &cfg.agent_starts, &[20, 20], 1, 1,
        );
        let pool_tk = RoutePool::new(prob_all_tk.num_patrols);
        let st_tk = ExactSetPackingStitcher::stitch_best(&prob_all_tk, None, &pool_tk, None, 5.0).unwrap();
        let tr_tk = simulate_day_trace(
            &prob_all_tk.grid, prob_all_tk.day_steps, 20, prob_all_tk.num_spots, prob_all_tk.num_agents,
            &prob_all_tk.cell_spot[..prob_all_tk.grid.n], &prob_all_tk.spot_chain[..prob_all_tk.num_spots],
            &prob_all_tk.spot_stock[..prob_all_tk.num_spots], &[1, 1], &cfg.agent_starts, &[20, 20],
            None, &st_tk.plan, true,
        );
        assert!(tr_tk.valid);
    }

    #[test]
    fn test_out_of_latest_t_order_single_tanker_multi_refuel_stitching() {
        use crate::json::parse_json;
        use crate::sim::simulate_day_trace;
        use crate::wire::{decode_wire_plan, parse_match_config};

        // 1D plain grid (width=7, height=1, each move = 2 steps, 1 fuel):
        // Cell A = 2, Cell B = 4 -> t_steps(B, A) = t_steps(A, B) = 4.
        // Tanker (agent 2) starts at B = 4 at t = 0.
        // Patrol 0 (agent 0) starts at cell 1 (fuel = 1), harvests Spot 0 at cell 0, needs refuel at A = 2 in [10, 12] (latest_t = 12).
        // Patrol 1 (agent 1) starts at cell 5 (fuel = 1), harvests Spot 1 at cell 6, needs refuel at B = 4 in [5, 13] (latest_t = 13).
        // Visiting B at t = 5 then A at t = 10 satisfies both windows (5 + 4 = 9 <= 10),
        // whereas visiting tightest latest_t (A at t = 10) first fails A -> B (10 + 4 = 14 > 13).
        let cfg_json = parse_json(r#"{
          "map": {
            "width": 7,
            "height": 1,
            "cells": [[0, 0, 0, 0, 0, 0, 0]]
          },
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 6, "y": 0, "brand": 1, "stocks": 1}
          ],
          "agents": [1, 5, 4],
          "daySteps": [16],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let roles = [0, 0, 1];
        let fuels = [1, 1, 20];
        let prob = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &roles, &cfg.agent_starts, &fuels, 1, 1,
        );
        assert_eq!(prob.t_steps(4, 2), 4);
        assert_eq!(prob.t_steps(2, 4), 4);

        let plan_a = decode_wire_plan(
            &prob.grid,
            &cfg.agent_starts,
            &[vec![-8, 2, -1, 5, 5, -1], vec![-16], vec![5, 5, -12]],
        ).unwrap();
        let plan_b = decode_wire_plan(
            &prob.grid,
            &cfg.agent_starts,
            &[vec![-16], vec![-3, 5, -7, 2, 2], vec![-16]],
        ).unwrap();

        let mut pool = RoutePool::new(prob.num_patrols);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_a, SOURCE_ALNS) >= 1);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_b, SOURCE_ALNS) >= 1);

        let col_p0 = pool.columns_for(0).iter().find(|c| c.udon_count == 1).expect("Patrol 0 refuel column");
        assert_eq!((col_p0.req_cell, col_p0.req_earliest_t, col_p0.req_latest_t), (2, 10, 12));
        let col_p1 = pool.columns_for(1).iter().find(|c| c.udon_count == 1).expect("Patrol 1 refuel column");
        assert_eq!((col_p1.req_cell, col_p1.req_earliest_t, col_p1.req_latest_t), (4, 5, 13));

        let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 20.0).unwrap();
        assert_eq!(
            stitched.daily_chains, 2,
            "1 tanker at B=4 must visit B at t=5 (latest_t=13) BEFORE A=2 at t=10 (latest_t=12)"
        );

        let tr = simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
        );
        assert!(tr.valid, "stitched out-of-latest_t-order tanker plan invalid: err={}", tr.error_code);
        assert_eq!(tr.daily_chains, 2);
    }

    #[test]
    fn test_prune_dominated_preserves_distinct_spot_mask_branches_for_same_chain() {
        use crate::json::parse_json;
        use crate::sim::simulate_day_trace;
        use crate::wire::{decode_wire_plan, parse_match_config};

        let cfg_json = parse_json(r#"{
          "map": {
            "width": 5,
            "height": 1,
            "cells": [[0, 0, 0, 0, 0]]
          },
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 3, "y": 0, "brand": 0, "stocks": 1}
          ],
          "agents": [2, 4],
          "daySteps": [10],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let prob = SolverProblem::from_config(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &[0, 0], &cfg.agent_starts, &[20, 20], 1, 1,
        );

        let plan_p0_s2 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, 5, -6], vec![-10]]).unwrap();
        let plan_p0_s1 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![5, 5, 2, 2, -2], vec![-10]]).unwrap();
        let plan_p1_s2 = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![-10], vec![5, -8]]).unwrap();

        let mut pool = RoutePool::new(prob.num_patrols);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_p0_s2, SOURCE_SEEDER) >= 1);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_p0_s1, SOURCE_ALNS) >= 1);
        assert!(pool.insert_from_flat_plan(&prob, None, &plan_p1_s2, SOURCE_BEAM_LOCAL) >= 1);

        pool.prune_dominated(16);

        assert!(
            pool.columns_for(0).iter().any(|c| c.spot_mask.get(0)),
            "prune_dominated must preserve slower branch spot s1 (spot_mask={{0}})"
        );
        assert!(
            pool.columns_for(0).iter().any(|c| c.spot_mask.get(1)),
            "prune_dominated must preserve faster branch spot s2 (spot_mask={{1}})"
        );

        let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 15.0).unwrap();
        assert_eq!(stitched.udons, 2, "stitcher must assign P0->s1 and P1->s2 for 2 udons");

        let tr = simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &[0, 0], &cfg.agent_starts, &[20, 20], None, &stitched.plan, true,
        );
        assert!(tr.valid && tr.udons == 2);
    }

    #[test]
    fn test_stitch_best_matches_exhaustive_oracle_with_stock_and_tanker() {
        use crate::json::parse_json;
        use crate::sim::simulate_day_trace;
        use crate::wire::{decode_wire_plan, parse_match_config};

        // 9x1 grid, 3 patrols (cells 1, 4, 7) + 1 tanker (cell 4):
        // Spots: s0@0(brand 0, stock 1), s1@2(brand 1, stock 2), s2@6(brand 2, stock 1), s3@8(brand 3, stock 1).
        // P0(fuel=2) and P1(fuel=2) have west refuel routes around cell 2 (early window),
        // while P2(fuel=1) has a tight east refuel route at cell 8 (t=8) requiring direct tanker dispatch.
        // Exhaustive brute-force over all combinations verifies stock contention + tanker feasibility + strict replay.
        let cfg_json = parse_json(r#"{
          "map": {
            "width": 9,
            "height": 1,
            "cells": [[0, 0, 0, 0, 0, 0, 0, 0, 0]]
          },
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 2, "y": 0, "brand": 1, "stocks": 2},
            {"id": 2, "x": 6, "y": 0, "brand": 2, "stocks": 1},
            {"id": 3, "x": 8, "y": 0, "brand": 3, "stocks": 1}
          ],
          "agents": [1, 4, 7, 4],
          "daySteps": [14],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let roles = [0, 0, 0, 1];
        let fuels = [2, 2, 1, 20];

        let mut match_already_done = BitMask256::default();
        match_already_done.set(1);

        for (case_idx, match_mask) in [BitMask256::default(), match_already_done].into_iter().enumerate() {
            let prob = SolverProblem::from_config(
                &cfg, &rs, None, &cfg.spot_stock, &match_mask,
                &roles, &cfg.agent_starts, &fuels, 1, 1,
            );

            let plans = vec![
                // P0->s0 (no refuel), P1->s1 (no refuel), P2->s3 (no refuel)
                decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![5, -12], vec![5, 5, -10], vec![2, -12], vec![-14]]).unwrap(),
                // P0->s1 (no refuel), P1->s2 (no refuel), P2->s2 (no refuel)
                decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, -12], vec![2, 2, -10], vec![5, -12], vec![-14]]).unwrap(),
                // P0->s1->s0 (refuel @2, tanker visits cell 2), P1->wait, P2->wait
                decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![2, -2, 5, 5, -6], vec![-14], vec![-14], vec![5, 5, -10]]).unwrap(),
                // P0->wait, P1->s1->s0 (refuel @2, tanker visits cell 2), P2->s3->s2 (refuel @8, tanker visits cell 8)
                decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![-14], vec![5, 5, 5, 5, -6], vec![-4, 2, -2, 5, 5, -2], vec![2, 2, 2, 2, -6]]).unwrap(),
            ];

            let mut raw_pool = RoutePool::new(prob.num_patrols);
            for pl in &plans {
                raw_pool.insert_from_flat_plan(&prob, None, pl, SOURCE_ALNS);
            }
            let mut pool = RoutePool::new(prob.num_patrols);
            for p in 0..prob.num_patrols {
                let mut cols: Vec<PatrolColumn> = raw_pool
                    .columns_for(p)
                    .iter()
                    .filter(|c| c.udon_count > 0)
                    .cloned()
                    .collect();
                cols.sort_unstable_by(|a, b| {
                    b.chain_mask
                        .popcount()
                        .cmp(&a.chain_mask.popcount())
                        .then_with(|| b.udon_count.cmp(&a.udon_count))
                        .then_with(|| b.need_refuel_count.cmp(&a.need_refuel_count))
                });
                for col in cols.into_iter().take(3) {
                    pool.insert(col);
                }
            }
            let cands: Vec<Vec<PatrolColumn>> = (0..prob.num_patrols)
                .map(|p| pool.columns_for(p).to_vec())
                .collect();
            let total_cols: usize = cands.iter().map(|v| v.len()).sum();
            assert!(total_cols <= 14, "case {}: total_cols={} must stay <= 14", case_idx, total_cols);
            assert!(cands.iter().all(|v| v.len() >= 3));

            let stock_limits = StockLimits::new(&prob.spot_stock[..prob.num_spots], prob.num_patrols);
            let mut oracle_bb_best: Option<(i32, i32, i32)> = None;
            let mut oracle_strict_best: Option<(i32, i32, i32, i64)> = None;

            for (i0, c0) in cands[0].iter().enumerate() {
                for (i1, c1) in cands[1].iter().enumerate() {
                    for (i2, c2) in cands[2].iter().enumerate() {
                        let mut reqs = [RefuelReqSpec::default(); MAX_AGENTS];
                        let mut rc = 0usize;
                        for (p_slot, col) in [(0usize, c0), (1usize, c1), (2usize, c2)] {
                            if col.need_refuel_count > 0 {
                                reqs[rc] = make_refuel_req_spec(&prob, p_slot, col);
                                rc += 1;
                            }
                        }
                        if rc > 0 && !check_tankers_feasible(&prob, &reqs[..rc]) {
                            continue;
                        }
                        let mut ch = c0.chain_mask;
                        ch.bitor_assign(&c1.chain_mask);
                        ch.bitor_assign(&c2.chain_mask);
                        let new_c = ch.popcount_andnot(&prob.match_chain_mask);
                        let daily_c = ch.popcount();
                        let mut visits = VisitLayers::default();
                        let mut udons = i32::from(c0.udon_count);
                        stock_limits.record(&mut visits, &c0.spot_mask, 0);
                        udons += i32::from(c1.udon_count) - stock_limits.duplicates(&visits, &c1.spot_mask, 1);
                        stock_limits.record(&mut visits, &c1.spot_mask, 1);
                        udons += i32::from(c2.udon_count) - stock_limits.duplicates(&visits, &c2.spot_mask, 2);
                        let bb_key = (new_c, daily_c, udons);
                        if oracle_bb_best.map_or(true, |b| bb_key > b) {
                            oracle_bb_best = Some(bb_key);
                        }

                        let mut sel = [0u16; MAX_AGENTS];
                        sel[0] = i0 as u16;
                        sel[1] = i1 as u16;
                        sel[2] = i2 as u16;
                        for eod in [false, true] {
                            if let Some(plan) = synthesize_stitched_flat_plan(&prob, &cands, &sel, eod) {
                                let tr = simulate_day_trace(
                                    &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
                                    &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
                                    &roles, &cfg.agent_starts, &fuels, None, &plan, true,
                                );
                                if tr.valid && tr.error_code == 0 {
                                    let sc = canonical_plan_score(&prob, &tr);
                                    let mut tr_chains = prob.match_chain_mask;
                                    // strictly verify daily/new chains & udons + canonical_score
                                    let _ = &mut tr_chains;
                                    let key = (
                                        tr.daily_chains, // daily_chains covers match + new consistently
                                        tr.udons,
                                        new_c.min(tr.daily_chains), // proxy tie-free check via sc below
                                        sc,
                                    );
                                    if oracle_strict_best.map_or(true, |b| (tr.daily_chains, tr.udons, sc) > (b.0, b.1, b.3)) {
                                        oracle_strict_best = Some(key);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let oracle_bb = oracle_bb_best.expect("at least one feasible combo");
            let oracle_strict = oracle_strict_best.expect("at least one strictly valid plan");
            assert_eq!(oracle_bb.1, 4, "case {}: oracle must cover all 4 daily chains", case_idx);

            let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 100.0).unwrap();
            let tr = simulate_day_trace(
                &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
                &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
                &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
            );
            assert!(tr.valid && tr.error_code == 0, "case {}: strict replay failed err={}", case_idx, tr.error_code);
            assert_eq!(stitched.daily_chains, oracle_strict.0, "case {} daily_chains", case_idx);
            assert_eq!(stitched.udons, oracle_strict.1, "case {} udons", case_idx);
            assert_eq!(stitched.canonical_score, oracle_strict.3, "case {} canonical_score", case_idx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn reference_stitch_dfs_3043e14(
        ctx: &mut StitchDfsCtx<'_>,
        p: usize,
        sel: &mut [u16; MAX_AGENTS],
        curr_chains: BitMask256,
        visits: &VisitLayers,
        curr_udons: i32,
        curr_tie: i64,
        reqs: &mut [RefuelReqSpec; MAX_AGENTS],
        req_cnt: usize,
    ) {
        if ctx.timed_out {
            return;
        }
        if p == ctx.prob.num_patrols {
            ctx.combos_evaluated += 1;
            if (ctx.combos_evaluated & 127) == 0 {
                ctx.sync_global_bound();
                if Instant::now() >= ctx.deadline {
                    ctx.timed_out = true;
                }
            }
            let daily_c = curr_chains.popcount();
            let new_c = curr_chains.popcount_andnot(&ctx.prob.match_chain_mask);
            ctx.push_leaf(TopCombo {
                sel: *sel,
                new_chains: new_c,
                daily_chains: daily_c,
                udons: curr_udons,
                tie_val: curr_tie,
            });
            return;
        }

        ctx.sync_global_bound();
        let cur_daily = curr_chains.popcount();
        let (max_union, union_daily) =
            bitor_and_popcount_256(&curr_chains, &ctx.suffix_chain_union[p]);
        let max_daily = union_daily.min(cur_daily + ctx.suffix_max_sum_chains[p]);
        let max_new = max_union.popcount_andnot(&ctx.prob.match_chain_mask);
        if max_new < ctx.best_new_chains
            || (max_new == ctx.best_new_chains && max_daily < ctx.best_daily_chains)
        {
            return;
        }
        if ctx.top_k.len() == 12
            && ctx.top_k[11].new_chains == ctx.best_new_chains
            && ctx.top_k[11].daily_chains == ctx.best_daily_chains
            && max_new == ctx.best_new_chains
            && max_daily == ctx.best_daily_chains
            && curr_udons + ctx.suffix_max_udons[p] < ctx.top_k[11].udons
        {
            return;
        }

        let shard = &ctx.cands[p];
        let mut curr_or_match = curr_chains;
        curr_or_match.bitor_assign(&ctx.prob.match_chain_mask);
        let mut ord = [((0, 0, 0), 0u16); STITCH_POOL_CAP];
        let mut ord_len = 0usize;
        for (ci, col) in shard.iter().enumerate().take(STITCH_POOL_CAP) {
            let mn = col.chain_mask.popcount_andnot(&curr_or_match);
            let md = col.chain_mask.popcount_andnot(&curr_chains);
            let marginal_udons =
                i32::from(col.udon_count) - ctx.stock_limits.duplicates(visits, &col.spot_mask, p);
            ord[ord_len] = ((mn, md, marginal_udons), ci as u16);
            ord_len += 1;
        }
        ord[..ord_len].sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let lim = ord_len.min(ctx.branch_cap);

        for &((_, _, marginal_udons), ci_u16) in &ord[..lim] {
            let ci = ci_u16 as usize;
            let col = &shard[ci];
            if ctx.timed_out {
                break;
            }
            ctx.combos_evaluated += 1;
            if (ctx.combos_evaluated & 255) == 0 && Instant::now() >= ctx.deadline {
                ctx.timed_out = true;
                break;
            }
            let mut next_req_cnt = req_cnt;
            if col.need_refuel_count > 0 {
                reqs[req_cnt] = make_refuel_req_spec(ctx.prob, p, col);
                next_req_cnt += 1;
                if !check_tankers_feasible(ctx.prob, &reqs[..next_req_cnt]) {
                    continue;
                }
            }
            let (next_chains, _) = bitor_and_popcount_256(&curr_chains, &col.chain_mask);
            let next_udons = curr_udons + marginal_udons;
            let mut next_visits;
            let next_visits =
                if ctx.stock_limits.max_binding_capacity > 0 && p + 1 < ctx.prob.num_patrols {
                    next_visits = *visits;
                    ctx.stock_limits.record(&mut next_visits, &col.spot_mask, p);
                    &next_visits
                } else {
                    visits
                };
            let ec = col.end_cell as usize;
            let ob = if ec < MAX_CELLS { ctx.oracle_tbl[ec] } else { 0 };
            let next_tie = curr_tie + (col.continuation_val - col.road_risk_cost) + ob;
            sel[p] = ci as u16;
            reference_stitch_dfs_3043e14(
                ctx,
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

    #[test]
    fn test_stitch_dfs_optimized_matches_reference_exact_parity() {
        use crate::json::parse_json;
        use crate::wire::parse_match_config;

        // Deterministic parity suite covering:
        // - np = 3 and np = 4 patrols + 1 tanker with conflicting time windows (~50% failure rate)
        // - binding stock = 1, 2, 3 across patrols
        // - > 24 candidates per patrol so branch_cap = 8, 24, 64, 128 triggers partial selection & cutoffs
        // - identical (mn, md, marginal_udons) columns with distinct tie_val (stresses == w_key tie-break)
        let cfg_json = parse_json(r#"{
          "map": {"width": 12, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0,0,0,0]]},
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 1, "y": 0, "brand": 1, "stocks": 2},
            {"id": 2, "x": 2, "y": 0, "brand": 2, "stocks": 3},
            {"id": 3, "x": 3, "y": 0, "brand": 3, "stocks": 1},
            {"id": 4, "x": 4, "y": 0, "brand": 4, "stocks": 2},
            {"id": 5, "x": 5, "y": 0, "brand": 5, "stocks": 4},
            {"id": 6, "x": 6, "y": 0, "brand": 6, "stocks": 1},
            {"id": 7, "x": 7, "y": 0, "brand": 7, "stocks": 2}
          ],
          "agents": [0, 3, 6, 9, 5],
          "daySteps": [30],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let mut match_mask = BitMask256::default();
        match_mask.set(0);
        match_mask.set(4);

        let mut oracle_tbl = [0i64; MAX_CELLS];
        for c in 0..cfg.num_cells {
            oracle_tbl[c] = ((c as i64) * 37) % 111;
        }

        for (np, col_counts, cap_schedules) in [
            (3usize, vec![12usize, 14, 30], vec![vec![8], vec![24], vec![8, 24, 64, 128]]),
            (4usize, vec![6usize, 8, 12, 28], vec![vec![8], vec![24], vec![8, 24]]),
        ] {
            let mut cfg_np = cfg.clone();
            cfg_np.num_agents = np + 1;
            cfg_np.agent_starts.truncate(np + 1);
            let mut roles = vec![0i32; np];
            roles.push(1);
            let fuels = vec![20i32; np + 1];
            let prob = SolverProblem::from_config(
                &cfg_np, &rs, None, &cfg_np.spot_stock, &match_mask,
                &roles, &cfg_np.agent_starts, &fuels, 1, 0,
            );

            let mut seed: u64 = 0x9e37_79b9_7f4a_7c15 ^ (np as u64);
            let mut next_u64 = || -> u64 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };

            let mut cands: Vec<Vec<PatrolColumn>> = Vec::with_capacity(np);
            for (p, &cnt) in col_counts.iter().enumerate() {
                let mut v = Vec::with_capacity(cnt);
                for ci in 0..cnt {
                    let mut col = make_emergency_wait_column(p as u8);
                    // Force frequent duplicate (spot_mask, chain_mask) on penultimate slot to exercise == w_key tie-breaking
                    let pat_idx = if p + 1 == np && (ci % 3) != 0 { ci / 3 } else { ci };
                    let s_a = (pat_idx + p * 2 + (next_u64() as usize % 3)) % cfg.num_spots;
                    let s_b = (s_a + 1 + (pat_idx % 4)) % cfg.num_spots;
                    col.spot_mask.set(s_a as i32);
                    col.spot_mask.set(s_b as i32);
                    col.chain_mask.set(prob.spot_chain[s_a]);
                    col.chain_mask.set(prob.spot_chain[s_b]);
                    col.udon_count = 2 + ((pat_idx % 3) as u16);
                    col.end_cell = ((ci * 5 + p) % cfg.num_cells) as u16;
                    col.continuation_val = 1000 + (p as i64) * 50 + (ci as i64) * 19;
                    col.road_risk_cost = ((ci * 7) % 13) as i64;
                    col.steps_used = 24;
                    // ~50% refuel columns, some overlapping/tight windows to trigger tanker rejections
                    if (ci & 1) == 1 {
                        col.need_refuel_count = 1;
                        col.req_cell = if (ci % 4) == 1 { 0 } else { 11 };
                        col.req_earliest_t = 4 + ((ci as u16 * 3) % 12);
                        col.req_latest_t = col.req_earliest_t + ((ci as u16) % 5);
                    }
                    v.push(col);
                }
                cands.push(v);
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
                    max_c = max_c.max(c.chain_mask.popcount());
                    max_u = max_u.max(i32::from(c.udon_count));
                }
                suffix_chain_union[p] = u;
                suffix_max_sum_chains[p] = suffix_max_sum_chains[p + 1] + max_c;
                suffix_max_udons[p] = suffix_max_udons[p + 1] + max_u;
            }
            let stock_limits = StockLimits::new(&prob.spot_stock[..prob.num_spots], np);

            for caps in cap_schedules {
                let sb_ref = AtomicI64::new(-1);
                let sb_opt = AtomicI64::new(-1);
                let mut ctx_ref = StitchDfsCtx {
                    prob: &prob,
                    cands: &cands,
                    suffix_chain_union: &suffix_chain_union,
                    suffix_max_sum_chains: &suffix_max_sum_chains,
                    suffix_max_udons: &suffix_max_udons,
                    stock_limits,
                    oracle_tbl: &oracle_tbl,
                    shared_bound: &sb_ref,
                    deadline: Instant::now() + Duration::from_secs(60),
                    branch_cap: STITCH_POOL_CAP,
                    combos_evaluated: 0,
                    timed_out: false,
                    best_new_chains: -1,
                    best_daily_chains: -1,
                    top_k: Vec::with_capacity(12),
                };
                let mut ctx_opt = StitchDfsCtx {
                    prob: &prob,
                    cands: &cands,
                    suffix_chain_union: &suffix_chain_union,
                    suffix_max_sum_chains: &suffix_max_sum_chains,
                    suffix_max_udons: &suffix_max_udons,
                    stock_limits,
                    oracle_tbl: &oracle_tbl,
                    shared_bound: &sb_opt,
                    deadline: Instant::now() + Duration::from_secs(60),
                    branch_cap: STITCH_POOL_CAP,
                    combos_evaluated: 0,
                    timed_out: false,
                    best_new_chains: -1,
                    best_daily_chains: -1,
                    top_k: Vec::with_capacity(12),
                };

                for &cap in &caps {
                    ctx_ref.branch_cap = cap;
                    reference_stitch_dfs_3043e14(
                        &mut ctx_ref,
                        0,
                        &mut [0u16; MAX_AGENTS],
                        BitMask256::default(),
                        &VisitLayers::default(),
                        0,
                        0,
                        &mut [RefuelReqSpec::default(); MAX_AGENTS],
                        0,
                    );
                    ctx_opt.branch_cap = cap;
                    ctx_opt.dfs(
                        0,
                        &mut [0u16; MAX_AGENTS],
                        BitMask256::default(),
                        &VisitLayers::default(),
                        0,
                        0,
                        &mut [RefuelReqSpec::default(); MAX_AGENTS],
                        0,
                    );
                }

                assert_eq!(ctx_opt.best_new_chains, ctx_ref.best_new_chains, "np={} caps={:?}", np, caps);
                assert_eq!(ctx_opt.best_daily_chains, ctx_ref.best_daily_chains, "np={} caps={:?}", np, caps);
                let ref_keyed: Vec<_> = ctx_ref.top_k.iter()
                    .map(|c| (c.sel[..np].to_vec(), c.new_chains, c.daily_chains, c.udons, c.tie_val))
                    .collect();
                let opt_keyed: Vec<_> = ctx_opt.top_k.iter()
                    .map(|c| (c.sel[..np].to_vec(), c.new_chains, c.daily_chains, c.udons, c.tie_val))
                    .collect();
                assert_eq!(opt_keyed, ref_keyed, "np={} caps={:?} top_k parity mismatch", np, caps);
            }
        }
    }

    struct RefDfsGuard(bool);
    impl RefDfsGuard {
        fn set(val: bool) -> Self {
            let prev = TEST_USE_REF_DFS.with(|c| {
                let p = c.get();
                c.set(val);
                p
            });
            Self(prev)
        }
    }
    impl Drop for RefDfsGuard {
        fn drop(&mut self) {
            TEST_USE_REF_DFS.with(|c| c.set(self.0));
        }
    }

    fn write_w5_counterexample_json(seed: u64, np: usize, nt: usize, caps: &[usize], ref_top_k: &[TopCombo], opt_top_k: &[TopCombo]) {
        let dir = std::path::Path::new(r"C:\Users\Lenovo\Desktop\Procon-2026\.bench\agy-research\20261201-six-cli\packing\results");
        let _ = std::fs::create_dir_all(dir);
        let fmt_tk = |v: &[TopCombo]| -> String {
            let items: Vec<String> = v.iter().map(|c| {
                format!(
                    "{{\"sel\":{:?},\"nc\":{},\"dc\":{},\"udons\":{},\"tie_val\":{}}}",
                    &c.sel[..np], c.new_chains, c.daily_chains, c.udons, c.tie_val
                )
            }).collect();
            format!("[{}]", items.join(","))
        };
        let body = format!(
            "{{\"seed\":{},\"np\":{},\"nt\":{},\"caps\":{:?},\"ref_top_k\":{},\"opt_top_k\":{}}}\n",
            seed, np, nt, caps, fmt_tk(ref_top_k), fmt_tk(opt_top_k)
        );
        let _ = std::fs::write(dir.join(format!("w5_counterexample_{}.json", seed)), body);
    }

    fn assert_flat_plan_eq(a: &FlatPlan, b: &FlatPlan, na: usize, ctx_msg: &str) {
        assert_eq!(&a.offsets[..=na], &b.offsets[..=na], "{}: offsets mismatch", ctx_msg);
        assert_eq!(a.total_len, b.total_len, "{}: total_len mismatch", ctx_msg);
        let tl = a.total_len;
        assert_eq!(&a.kinds[..tl], &b.kinds[..tl], "{}: kinds mismatch", ctx_msg);
        assert_eq!(&a.vals[..tl], &b.vals[..tl], "{}: vals mismatch", ctx_msg);
    }

    fn assert_stitch_best_end_to_end_parity(
        prob: &SolverProblem,
        pool: &RoutePool,
        oracle: Option<&[(u16, i64)]>,
        label: &str,
    ) -> StitchResult {
        let ref_res = {
            let _g = RefDfsGuard::set(true);
            ExactSetPackingStitcher::stitch_best(prob, None, pool, oracle, 60_000.0)
                .unwrap_or_else(|| panic!("{}: ref stitch_best returned None", label))
        };
        let opt_res = {
            let _g = RefDfsGuard::set(false);
            ExactSetPackingStitcher::stitch_best(prob, None, pool, oracle, 60_000.0)
                .unwrap_or_else(|| panic!("{}: opt stitch_best returned None", label))
        };

        assert_eq!(opt_res.daily_chains, ref_res.daily_chains, "{}: daily_chains", label);
        assert_eq!(opt_res.udons, ref_res.udons, "{}: udons", label);
        assert_eq!(opt_res.canonical_score, ref_res.canonical_score, "{}: canonical_score", label);
        assert_flat_plan_eq(&opt_res.plan, &ref_res.plan, prob.num_agents, &format!("{}: plan", label));
        assert_eq!(opt_res.alt_plans.len(), ref_res.alt_plans.len(), "{}: alt_plans len", label);
        for (idx, (oa, ra)) in opt_res.alt_plans.iter().zip(ref_res.alt_plans.iter()).enumerate() {
            assert_flat_plan_eq(oa, ra, prob.num_agents, &format!("{}: alt[{}]", label, idx));
        }

        let wire_ref = crate::wire::encode_wire_plan(prob.num_agents, &ref_res.plan);
        let wire_opt = crate::wire::encode_wire_plan(prob.num_agents, &opt_res.plan);
        assert_eq!(wire_opt, wire_ref, "{}: wire actions mismatch", label);

        let tr = crate::sim::simulate_day_trace(
            &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
            &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
            &prob.agent_type[..prob.num_agents], &prob.agent_cell[..prob.num_agents], &prob.agent_fuel[..prob.num_agents],
            Some(&prob.agent_daily_coll[..prob.num_agents]), &opt_res.plan, true,
        );
        assert!(tr.valid && tr.error_code == 0, "{}: strict replay invalid err={}", label, tr.error_code);
        assert_eq!(tr.daily_chains, opt_res.daily_chains, "{}: trace daily_chains", label);
        assert_eq!(tr.udons, opt_res.udons, "{}: trace udons", label);
        opt_res
    }

    #[test]
    fn test_w5_parity_fuzz_topk_exact_same_cap_no_deadline() {
        use crate::json::parse_json;
        use crate::wire::parse_match_config;

        let cfg_json = parse_json(r#"{
          "map": {"width": 16, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]]},
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 1, "y": 0, "brand": 1, "stocks": 2},
            {"id": 2, "x": 2, "y": 0, "brand": 2, "stocks": 3},
            {"id": 3, "x": 3, "y": 0, "brand": 3, "stocks": 0},
            {"id": 4, "x": 4, "y": 0, "brand": 4, "stocks": 5},
            {"id": 5, "x": 5, "y": 0, "brand": 5, "stocks": 1},
            {"id": 6, "x": 6, "y": 0, "brand": 6, "stocks": 2},
            {"id": 7, "x": 7, "y": 0, "brand": 7, "stocks": 4},
            {"id": 8, "x": 8, "y": 0, "brand": 8, "stocks": 1},
            {"id": 9, "x": 9, "y": 0, "brand": 9, "stocks": 2},
            {"id": 10, "x": 10, "y": 0, "brand": 10, "stocks": 3},
            {"id": 11, "x": 11, "y": 0, "brand": 11, "stocks": 2}
          ],
          "agents": [0, 3, 6, 9, 12, 5, 10],
          "daySteps": [32],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap();
        let cfg = parse_match_config(&cfg_json).unwrap();
        let rs = vec![0i32; cfg.num_cells];

        for seed_idx in 0u64..300 {
            let np = 2 + (seed_idx as usize % 4);
            let nt = 1 + ((seed_idx as usize / 4) % 2);
            let mut cfg_s = cfg.clone();
            cfg_s.num_agents = np + nt;
            cfg_s.agent_starts = (0..np).map(|p| ((p * 3) % cfg.num_cells) as i32)
                .chain((0..nt).map(|t| if t == 0 { 4 } else { 11 }))
                .collect();
            let mut roles = vec![0i32; np];
            roles.extend(std::iter::repeat(1i32).take(nt));
            let fuels = vec![20i32; np + nt];

            let mut state = 0x517cc1b7_2722_0a95u64 ^ seed_idx.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut next_u64 = || -> u64 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state
            };

            let mut match_mask = BitMask256::default();
            if (seed_idx % 3) != 0 {
                let m0 = (next_u64() as usize) % cfg.num_spots;
                let m1 = (m0 + 3) % cfg.num_spots;
                match_mask.set(prob_chain_idx(&cfg, m0));
                match_mask.set(prob_chain_idx(&cfg, m1));
            }

            let prob = SolverProblem::from_config(
                &cfg_s, &rs, None, &cfg_s.spot_stock, &match_mask,
                &roles, &cfg_s.agent_starts, &fuels, 1, 0,
            );

            let mut oracle_tbl = [0i64; MAX_CELLS];
            if (seed_idx & 1) == 1 {
                for c in 0..cfg.num_cells {
                    oracle_tbl[c] = ((next_u64() % 200) as i64) - 50;
                }
            }

            let counts: Vec<usize> = match np {
                2 => vec![28, 30],
                3 => vec![10, 12, 26],
                4 => vec![6, 9, 9, 26],
                _ => vec![4, 4, 5, 6, 26],
            };
            let mut cands: Vec<Vec<PatrolColumn>> = Vec::with_capacity(np);
            for (p, &cnt) in counts.iter().enumerate() {
                let mut v = Vec::with_capacity(cnt);
                for ci in 0..cnt {
                    let mut col = make_emergency_wait_column(p as u8);
                    // Force frequent duplicate (spot_mask, chain_mask, udon_count) keys across columns
                    let base_pat = if ci % 3 != 0 { ci / 3 } else { ci };
                    let s_a = (base_pat + p * 3 + (next_u64() as usize % 2)) % cfg.num_spots;
                    let s_b = (s_a + 1 + (base_pat % 5)) % cfg.num_spots;
                    let s_c = (s_b + 2 + ((seed_idx as usize + base_pat) % 4)) % cfg.num_spots;
                    col.spot_mask.set(s_a as i32);
                    col.spot_mask.set(s_b as i32);
                    col.chain_mask.set(prob.spot_chain[s_a]);
                    col.chain_mask.set(prob.spot_chain[s_b]);
                    if (base_pat & 1) == 1 {
                        col.spot_mask.set(s_c as i32);
                        col.chain_mask.set(prob.spot_chain[s_c]);
                        col.udon_count = 3 + ((base_pat % 2) as u16);
                    } else {
                        col.udon_count = 2;
                    }
                    // Half of duplicate groups also share identical tie_val, half differ
                    if ci % 6 < 3 {
                        col.end_cell = ((base_pat * 3 + p) % cfg.num_cells) as u16;
                        col.continuation_val = 1000 + (base_pat as i64) * 31;
                        col.road_risk_cost = ((base_pat * 5) % 11) as i64;
                    } else {
                        col.end_cell = ((ci * 5 + p) % cfg.num_cells) as u16;
                        col.continuation_val = 1000 + (ci as i64) * 19;
                        col.road_risk_cost = ((ci * 7) % 13) as i64;
                    }
                    col.steps_used = 24;
                    if (next_u64() % 2) == 1 {
                        col.need_refuel_count = 1;
                        col.req_cell = match (ci + p + seed_idx as usize) % 4 {
                            0 => 0,
                            1 => 15,
                            2 => 4,
                            _ => 11,
                        };
                        let et = 4 + (((next_u64() as u16) % 12));
                        col.req_earliest_t = et;
                        col.req_latest_t = et + ((next_u64() as u16) % 6);
                    }
                    v.push(col);
                }
                cands.push(v);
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
                    max_c = max_c.max(c.chain_mask.popcount());
                    max_u = max_u.max(i32::from(c.udon_count));
                }
                suffix_chain_union[p] = u;
                suffix_max_sum_chains[p] = suffix_max_sum_chains[p + 1] + max_c;
                suffix_max_udons[p] = suffix_max_udons[p + 1] + max_u;
            }
            let stock_limits = StockLimits::new(&prob.spot_stock[..prob.num_spots], np);
            let far_deadline = Instant::now() + Duration::from_secs(3600);

            for caps in [vec![8usize], vec![24usize], vec![8usize, 24, 64, 128]] {
                let sb_ref = AtomicI64::new(-1);
                let sb_opt = AtomicI64::new(-1);
                let mut ctx_ref = StitchDfsCtx {
                    prob: &prob, cands: &cands,
                    suffix_chain_union: &suffix_chain_union,
                    suffix_max_sum_chains: &suffix_max_sum_chains,
                    suffix_max_udons: &suffix_max_udons,
                    stock_limits, oracle_tbl: &oracle_tbl,
                    shared_bound: &sb_ref, deadline: far_deadline,
                    branch_cap: STITCH_POOL_CAP, combos_evaluated: 0, timed_out: false,
                    best_new_chains: -1, best_daily_chains: -1,
                    top_k: Vec::with_capacity(12),
                };
                let mut ctx_opt = StitchDfsCtx {
                    prob: &prob, cands: &cands,
                    suffix_chain_union: &suffix_chain_union,
                    suffix_max_sum_chains: &suffix_max_sum_chains,
                    suffix_max_udons: &suffix_max_udons,
                    stock_limits, oracle_tbl: &oracle_tbl,
                    shared_bound: &sb_opt, deadline: far_deadline,
                    branch_cap: STITCH_POOL_CAP, combos_evaluated: 0, timed_out: false,
                    best_new_chains: -1, best_daily_chains: -1,
                    top_k: Vec::with_capacity(12),
                };

                for &cap in &caps {
                    ctx_ref.branch_cap = cap;
                    reference_stitch_dfs_3043e14(
                        &mut ctx_ref, 0, &mut [0u16; MAX_AGENTS], BitMask256::default(),
                        &VisitLayers::default(), 0, 0, &mut [RefuelReqSpec::default(); MAX_AGENTS], 0,
                    );
                    ctx_opt.branch_cap = cap;
                    ctx_opt.dfs(
                        0, &mut [0u16; MAX_AGENTS], BitMask256::default(),
                        &VisitLayers::default(), 0, 0, &mut [RefuelReqSpec::default(); MAX_AGENTS], 0,
                    );
                }

                let ref_keyed: Vec<_> = ctx_ref.top_k.iter()
                    .map(|c| (c.sel[..np].to_vec(), c.new_chains, c.daily_chains, c.udons, c.tie_val))
                    .collect();
                let opt_keyed: Vec<_> = ctx_opt.top_k.iter()
                    .map(|c| (c.sel[..np].to_vec(), c.new_chains, c.daily_chains, c.udons, c.tie_val))
                    .collect();
                if ctx_opt.best_new_chains != ctx_ref.best_new_chains
                    || ctx_opt.best_daily_chains != ctx_ref.best_daily_chains
                    || opt_keyed != ref_keyed
                {
                    write_w5_counterexample_json(seed_idx, np, nt, &caps, &ctx_ref.top_k, &ctx_opt.top_k);
                    panic!(
                        "W5 parity mismatch at seed={} np={} nt={} caps={:?}: best ref=({},{}) opt=({},{}), ref_k={:?} opt_k={:?}",
                        seed_idx, np, nt, caps,
                        ctx_ref.best_new_chains, ctx_ref.best_daily_chains,
                        ctx_opt.best_new_chains, ctx_opt.best_daily_chains,
                        ref_keyed, opt_keyed
                    );
                }
            }
        }
    }

    fn prob_chain_idx(cfg: &crate::wire::MatchConfig, spot_id: usize) -> i32 {
        cfg.spot_chain[spot_id]
    }

    #[test]
    fn test_w5_stitch_best_end_to_end_parity_multi_tanker_and_ties() {
        use crate::json::parse_json;
        use crate::wire::{decode_wire_plan, parse_match_config};

        // Fixture 1: 9x1, 3 patrols + 1 tanker with binding stocks and crossing tanker windows
        let cfg1 = parse_match_config(&parse_json(r#"{
          "map": {"width": 9, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0]]},
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 2, "y": 0, "brand": 1, "stocks": 2},
            {"id": 2, "x": 6, "y": 0, "brand": 2, "stocks": 1},
            {"id": 3, "x": 8, "y": 0, "brand": 3, "stocks": 1}
          ],
          "agents": [1, 4, 7, 4],
          "daySteps": [14],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap()).unwrap();
        let rs1 = vec![0i32; cfg1.num_cells];
        let roles1 = [0, 0, 0, 1];
        let fuels1 = [2, 2, 1, 20];
        let mut match_mask1 = BitMask256::default();
        match_mask1.set(1);
        for (idx, mm) in [BitMask256::default(), match_mask1].into_iter().enumerate() {
            let prob = SolverProblem::from_config(
                &cfg1, &rs1, None, &cfg1.spot_stock, &mm,
                &roles1, &cfg1.agent_starts, &fuels1, 1, 1,
            );
            let plans = vec![
                decode_wire_plan(&prob.grid, &cfg1.agent_starts, &[vec![5, -12], vec![5, 5, -10], vec![2, -12], vec![-14]]).unwrap(),
                decode_wire_plan(&prob.grid, &cfg1.agent_starts, &[vec![2, -12], vec![2, 2, -10], vec![5, -12], vec![-14]]).unwrap(),
                decode_wire_plan(&prob.grid, &cfg1.agent_starts, &[vec![2, -2, 5, 5, -6], vec![-14], vec![-14], vec![5, 5, -10]]).unwrap(),
                decode_wire_plan(&prob.grid, &cfg1.agent_starts, &[vec![-14], vec![5, 5, 5, 5, -6], vec![-4, 2, -2, 5, 5, -2], vec![2, 2, 2, 2, -6]]).unwrap(),
            ];
            let mut pool = RoutePool::new(prob.num_patrols);
            for pl in &plans {
                pool.insert_from_flat_plan(&prob, None, pl, SOURCE_ALNS);
            }
            let ob = [(0u16, 40_000i64), (2u16, 15_000i64)];
            let res = assert_stitch_best_end_to_end_parity(&prob, &pool, Some(&ob), &format!("fx1_mm{}", idx));
            assert_eq!(res.daily_chains, 4);
        }

        // Fixture 2: Tie-heavy symmetric 7x1 fixture (identical chain/spot/udon/tie across multiple schedules)
        let cfg2 = parse_match_config(&parse_json(r#"{
          "map": {"width": 7, "height": 1, "cells": [[0,0,0,0,0,0,0]]},
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 3, "y": 0, "brand": 1, "stocks": 2},
            {"id": 2, "x": 6, "y": 0, "brand": 2, "stocks": 1}
          ],
          "agents": [1, 3, 5],
          "daySteps": [12],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap()).unwrap();
        let rs2 = vec![0i32; cfg2.num_cells];
        let prob2 = SolverProblem::from_config(
            &cfg2, &rs2, None, &cfg2.spot_stock, &BitMask256::default(),
            &[0, 0, 0], &cfg2.agent_starts, &[20, 20, 20], 1, 1,
        );
        let plans2 = vec![
            decode_wire_plan(&prob2.grid, &cfg2.agent_starts, &[vec![5, 2, -8], vec![-12], vec![2, 5, -8]]).unwrap(),
            decode_wire_plan(&prob2.grid, &cfg2.agent_starts, &[vec![-2, 5, 2, -6], vec![-4, -8], vec![-2, 2, 5, -6]]).unwrap(),
            decode_wire_plan(&prob2.grid, &cfg2.agent_starts, &[vec![-4, 5, 2, -4], vec![-2, -10], vec![-4, 2, 5, -4]]).unwrap(),
        ];
        let mut pool2 = RoutePool::new(prob2.num_patrols);
        for pl in &plans2 {
            pool2.insert_from_flat_plan(&prob2, None, pl, SOURCE_ALNS);
        }
        // Also insert tie copies ending at same cell
        let base_c0 = pool2.columns_for(0).iter().find(|c| c.udon_count >= 1).unwrap().clone();
        for extra_wait in [1i16, 2, 3, 4] {
            let mut tc = base_c0.clone();
            tc.acts_kind = vec![1, 0, 0, 1];
            tc.acts_val = vec![extra_wait, 5, 2, (8 - extra_wait).max(0)];
            tc.route_hash = compute_route_hash(0, &tc.acts_kind, &tc.acts_val);
            pool2.insert(tc);
        }
        let res2 = assert_stitch_best_end_to_end_parity(&prob2, &pool2, None, "fx2_ties");
        assert_eq!(res2.daily_chains, 3);

        // Fixture 3: 2-tanker crossing-window fixture (3 patrols + 2 tankers on 11x1 grid)
        let cfg3 = parse_match_config(&parse_json(r#"{
          "map": {"width": 11, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0,0,0]]},
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 2, "y": 0, "brand": 1, "stocks": 2},
            {"id": 2, "x": 4, "y": 0, "brand": 2, "stocks": 1},
            {"id": 3, "x": 6, "y": 0, "brand": 3, "stocks": 1},
            {"id": 4, "x": 10, "y": 0, "brand": 4, "stocks": 1}
          ],
          "agents": [1, 5, 9, 3, 7],
          "daySteps": [14],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap()).unwrap();
        let rs3 = vec![0i32; cfg3.num_cells];
        let roles3 = [0, 0, 0, 1, 1];
        let fuels3 = [2, 2, 1, 20, 20];
        let prob3 = SolverProblem::from_config(
            &cfg3, &rs3, None, &cfg3.spot_stock, &BitMask256::default(),
            &roles3, &cfg3.agent_starts, &fuels3, 1, 1,
        );
        let plans3 = vec![
            // P0: s1@2 -> refuel@2 -> s0@0 (T0@3 -> cell 2 in 2 steps); P1: s2@4 -> s3@6; P2: s4@10
            decode_wire_plan(&prob3.grid, &cfg3.agent_starts, &[vec![2, -2, 5, 5, -6], vec![5, -2, 2, 2, -6], vec![2, -12], vec![5, -12], vec![-14]]).unwrap(),
            // P2 needs tight refuel at cell 10 (t=6..8) served by T1@7 -> 10 (6 steps), while P1/P0 also refuel
            decode_wire_plan(&prob3.grid, &cfg3.agent_starts, &[vec![5, -12], vec![5, -2, 2, 2, -6], vec![-4, 2, -2, 5, 5, -2], vec![2, -12], vec![2, 2, 2, -8]]).unwrap(),
            // Alternative zero-refuel single-spot columns
            decode_wire_plan(&prob3.grid, &cfg3.agent_starts, &[vec![5, -12], vec![2, -12], vec![2, -12], vec![-14], vec![-14]]).unwrap(),
        ];
        let mut pool3 = RoutePool::new(prob3.num_patrols);
        for pl in &plans3 {
            pool3.insert_from_flat_plan(&prob3, None, pl, SOURCE_ALNS);
        }
        let res3 = assert_stitch_best_end_to_end_parity(&prob3, &pool3, None, "fx3_2tankers");
        assert!(res3.daily_chains >= 4);
    }

    #[test]
    fn test_w5_stitch_best_parity_when_high_estimate_strict_rejected() {
        use crate::json::parse_json;
        use crate::wire::{decode_wire_plan, parse_match_config};

        // Subcase A: No-tanker high-B&B bait column fails strict replay (fuel exhausted during moves)
        let cfg_a = parse_match_config(&parse_json(r#"{
          "map": {"width": 7, "height": 1, "cells": [[0,0,0,0,0,0,0]]},
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 3, "y": 0, "brand": 1, "stocks": 1},
            {"id": 2, "x": 6, "y": 0, "brand": 2, "stocks": 1}
          ],
          "agents": [1, 5],
          "daySteps": [10],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap()).unwrap();
        let rs_a = vec![0i32; cfg_a.num_cells];
        let prob_a = SolverProblem::from_config(
            &cfg_a, &rs_a, None, &cfg_a.spot_stock, &BitMask256::default(),
            &[0, 0], &cfg_a.agent_starts, &[2, 2], 1, 1,
        );
        let valid_a = decode_wire_plan(&prob_a.grid, &cfg_a.agent_starts, &[vec![5, -8], vec![2, -8]]).unwrap();
        let mut pool_a = RoutePool::new(prob_a.num_patrols);
        pool_a.insert_from_flat_plan(&prob_a, None, &valid_a, SOURCE_ALNS);

        let mut bait_a = make_emergency_wait_column(0);
        bait_a.spot_mask.set(0);
        bait_a.spot_mask.set(1);
        bait_a.chain_mask.set(prob_a.spot_chain[0]);
        bait_a.chain_mask.set(prob_a.spot_chain[1]);
        bait_a.udon_count = 10;
        bait_a.steps_used = 8;
        bait_a.end_cell = 5;
        bait_a.continuation_val = 9_999_999;
        bait_a.acts_kind = vec![0, 0, 0, 0, 1];
        bait_a.acts_val = vec![2, 2, 2, 2, 2]; // 4 East moves on fuel=2 -> strict reject
        bait_a.route_hash = compute_route_hash(0, &bait_a.acts_kind, &bait_a.acts_val);
        pool_a.insert(bait_a);

        // Bait (c=2+1? no {0,1}+{2}=3 would raise shared_bound; use {0}+{2}=2, udons=10+1=11) vs valid (c=2, u=2)
        // Wait: {0,1} + valid_p1({2}) = 3 chains! Instead set bait chain_mask = {0} + {2}? Or valid_p1={2}, bait={0,2}:
        // If bait_a has {0,2} (2 chains, 10 udons) + valid_p1({2}) => (2c, 11u) > valid (2c, 2u), so valid survives in top_k!
        let mut pool_a2 = RoutePool::new(prob_a.num_patrols);
        pool_a2.insert_from_flat_plan(&prob_a, None, &valid_a, SOURCE_ALNS);
        let mut bait_a2 = make_emergency_wait_column(0);
        bait_a2.spot_mask.set(0);
        bait_a2.chain_mask.set(prob_a.spot_chain[0]);
        bait_a2.udon_count = 10;
        bait_a2.steps_used = 8;
        bait_a2.end_cell = 5;
        bait_a2.continuation_val = 9_999_999;
        bait_a2.acts_kind = vec![0, 0, 0, 0, 1];
        bait_a2.acts_val = vec![2, 2, 2, 2, 2];
        bait_a2.route_hash = compute_route_hash(0, &bait_a2.acts_kind, &bait_a2.acts_val);
        pool_a2.insert(bait_a2);

        let res_a2 = assert_stitch_best_end_to_end_parity(&prob_a, &pool_a2, None, "strict_reject_no_tanker_incumbent");
        assert_eq!(res_a2.daily_chains, 2, "must reject 11-udon invalid bait and return 2-chain valid incumbent");
        assert_eq!(res_a2.udons, 2);

        // Higher-chain bait (3 > 2) also raises B&B bound identically in REF and OPT (0 valid combos survive)
        let res_a_hi = assert_stitch_best_end_to_end_parity(&prob_a, &pool_a, None, "strict_reject_no_tanker_hi_chain");
        assert_eq!(res_a_hi.daily_chains, 0);

        // Subcase B: 1-tanker bait passes check_tankers_feasible (req_cell=0 in [2..4]) but exhausts fuel moving East without refuel
        let cfg_b = parse_match_config(&parse_json(r#"{
          "map": {"width": 9, "height": 1, "cells": [[0,0,0,0,0,0,0,0,0]]},
          "spots": [
            {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 5, "y": 0, "brand": 1, "stocks": 1},
            {"id": 2, "x": 8, "y": 0, "brand": 2, "stocks": 1}
          ],
          "agents": [1, 7, 1],
          "daySteps": [12],
          "fuelLimits": 20,
          "busyThreshold": 4.0,
          "jammedThreshold": 8.0,
          "players": 2
        }"#).unwrap()).unwrap();
        let rs_b = vec![0i32; cfg_b.num_cells];
        let prob_b = SolverProblem::from_config(
            &cfg_b, &rs_b, None, &cfg_b.spot_stock, &BitMask256::default(),
            &[0, 0, 1], &cfg_b.agent_starts, &[2, 2, 20], 1, 1,
        );
        let valid_b = decode_wire_plan(&prob_b.grid, &cfg_b.agent_starts, &[vec![5, -10], vec![2, -10], vec![-12]]).unwrap();
        let mut pool_b = RoutePool::new(prob_b.num_patrols);
        pool_b.insert_from_flat_plan(&prob_b, None, &valid_b, SOURCE_ALNS);

        let mut bait_b = make_emergency_wait_column(0);
        bait_b.spot_mask.set(0);
        bait_b.chain_mask.set(prob_b.spot_chain[0]);
        bait_b.udon_count = 9;
        bait_b.steps_used = 10;
        bait_b.end_cell = 4;
        bait_b.need_refuel_count = 1;
        bait_b.req_cell = 0; // T0@1 arrives at cell 0 at t=2 (feasible!)
        bait_b.req_earliest_t = 2;
        bait_b.req_latest_t = 4;
        bait_b.continuation_val = 9_999_999;
        bait_b.acts_kind = vec![0, 0, 0, 1];
        bait_b.acts_val = vec![2, 2, 2, 6]; // moves 1->2->3->4 (0 spots visited, fuel exhausted on 3rd move!)
        bait_b.route_hash = compute_route_hash(0, &bait_b.acts_kind, &bait_b.acts_val);
        pool_b.insert(bait_b);

        let res_b = assert_stitch_best_end_to_end_parity(&prob_b, &pool_b, None, "strict_reject_with_tanker");
        assert_eq!(res_b.daily_chains, 2, "must reject invalid tanker bait and keep 2-chain valid incumbent");
        assert_eq!(res_b.udons, 2);
    }
}
