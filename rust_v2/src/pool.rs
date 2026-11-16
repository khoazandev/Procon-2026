use std::time::{Duration, Instant};

use crate::grid::{
    BitMask256, GridInfo, ACT_SAFE_CAP, INF_DIST, MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS,
};
use crate::polish::canonical_plan_score;
use crate::repr::DayRepresentation;
use crate::sim::{simulate_day_trace, FlatPlan, SimTraceResult};
use crate::solver::SolverProblem;

pub const MAX_POOL_PER_PATROL: usize = 160;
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
        f * 28_000
    } else if f < dl {
        stl * 28_000 + (f - stl) * 15_500
    } else if f < sl {
        stl * 28_000 + (dl - stl) * 15_500 + (f - dl) * mid_f_w
    } else {
        stl * 28_000 + (dl - stl) * 15_500 + (sl - dl) * mid_f_w + (f - sl) * 120
    };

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

    let stay_unit = if prob.fragile_roads && prob.next_day_steps <= 75 {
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
            if let Some(r) = repr {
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

    let (need_refuel_count, req_cell, req_earliest_t, req_latest_t, end_fuel) = if f0 >= total_burn {
        (0u8, -1i16, 0u16, 0u16, (f0 - total_burn) as i16)
    } else {
        if prob.num_tankers == 0 {
            return None;
        }
        let mut t_starve = ds + 1;
        for t in 1..=ds {
            if cum_burn[t] > f0 {
                t_starve = t;
                break;
            }
        }
        if t_starve <= 1 {
            return None;
        }
        let min_req_cum = total_burn - fl;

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

        let mut chosen: Option<(i32, usize, usize, i32)> = None;
        match refuel_src {
            RefuelSource::None => return None,
            RefuelSource::PlannedCell(rc) => {
                let mut t = 1usize;
                while t < t_starve {
                    if pos[t] == rc && cum_burn[t] >= min_req_cum {
                        let mut te = t;
                        while te > 1 && pos[te - 1] == rc && cum_burn[te - 1] >= min_req_cum {
                            te -= 1;
                        }
                        let mut tl = t;
                        while tl + 1 < t_starve && pos[tl + 1] == rc && cum_burn[tl + 1] >= min_req_cum {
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
            RefuelSource::TankerTrace(tk_cells) => {
                // Verify patrol survives against the source plan's tanker trace
                let mut cur_f = f0;
                for t in 1..=ds {
                    let bt = cum_burn[t] - cum_burn[t - 1];
                    if cur_f < bt {
                        return None;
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
                    while tl + 1 < t_starve && pos[tl + 1] == rc && cum_burn[tl + 1] >= min_req_cum {
                        tl += 1;
                    }
                    if min_tk_dist_to(rc) <= tl as i32 {
                        let ef = fl - (total_burn - cum_burn[t]);
                        let width = tl - te;
                        let better = match chosen {
                            None => true,
                            Some((_, old_e, old_l, old_ef)) => {
                                width > (old_l - old_e) || (width == (old_l - old_e) && ef > old_ef)
                            }
                        };
                        if better {
                            chosen = Some((rc, te, tl, ef));
                        }
                    }
                }
            }
        }

        let Some((rc, te, tl, ef)) = chosen else {
            return None;
        };
        last_active_t = last_active_t.max(te as u16);
        (1u8, rc as i16, te as u16, tl as u16, ef as i16)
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
        let shard = &mut self.shards[slot];
        for existing in shard.iter() {
            if existing.route_hash == col.route_hash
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
                kinds,
                vals,
                RefuelSource::TankerTrace(&tk_cells),
                source_tag,
            ) {
                if self.insert(col) {
                    inserted += 1;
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
    pub canonical_score: i64,
    pub daily_chains: i32,
    pub udons: i32,
    pub combos_evaluated: u64,
}

pub struct ExactSetPackingStitcher;

#[derive(Clone, Copy, Default)]
struct RefuelReqSpec {
    cell: i32,
    earliest_t: i32,
    latest_t: i32,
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
            for (rj, r2) in reqs.iter().enumerate() {
                if (used_mask & (1u16 << rj)) == 0
                    && rj != ri
                    && r2.cell == req.cell
                    && r2.earliest_t <= t_meet
                    && t_meet <= r2.latest_t
                {
                    step_mask |= 1u16 << rj;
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
) -> bool {
    *out_sched_len = [0usize; MAX_AGENTS];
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
    )
}

fn check_tankers_feasible(prob: &SolverProblem, reqs: &[RefuelReqSpec]) -> bool {
    let mut out_len = [0usize; MAX_AGENTS];
    let mut out_sched = [[(0i32, 0i32); MAX_AGENTS]; MAX_AGENTS];
    find_tanker_schedule(prob, reqs, &mut out_len, &mut out_sched)
}

fn append_tk_shortest_moves(
    prob: &SolverProblem,
    start_c: i32,
    target_c: i32,
    cur_t: &mut i32,
    kinds: &mut Vec<u8>,
    vals: &mut Vec<i16>,
) -> i32 {
    if prob.tk_dir.is_empty() {
        return start_c;
    }
    let mut cur = start_c;
    while cur != target_c && kinds.len() + 2 <= ACT_SAFE_CAP {
        let d = prob.t_dir(cur, target_c);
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
            reqs[req_cnt] = RefuelReqSpec {
                cell: col.req_cell as i32,
                earliest_t: col.req_earliest_t as i32,
                latest_t: col.req_latest_t as i32,
            };
            req_cnt += 1;
        }
    }

    let mut tk_sched_len = [0usize; MAX_AGENTS];
    let mut tk_sched = [[(0i32, 0i32); MAX_AGENTS]; MAX_AGENTS];
    if !find_tanker_schedule(prob, &reqs[..req_cnt], &mut tk_sched_len, &mut tk_sched) {
        return None;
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
                    let t_meet = 1.max(arr_tk.max(col.steps_used as i32));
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

            if !moved_any && req_cnt == 0 && prob.tanker_hub_cell >= 0 && !prob.fragile_roads {
                let hub = prob.tanker_hub_cell;
                let d_hub = prob.t_steps(cur_c, hub);
                if d_hub > 0 && d_hub < INF_DIST && cur_t + d_hub <= prob.day_steps {
                    cur_c = append_tk_shortest_moves(prob, cur_c, hub, &mut cur_t, &mut kinds, &mut vals);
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
            let col = &cands[p][sel[p] as usize];
            (&col.acts_kind, &col.acts_val)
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

struct StitchDfsCtx<'a> {
    prob: &'a SolverProblem,
    cands: &'a [Vec<PatrolColumn>],
    suffix_chain_union: &'a [BitMask256],
    suffix_max_sum_chains: &'a [i32],
    suffix_max_udons: &'a [i32],
    single_stock_mask: BitMask256,
    two_stock_mask: BitMask256,
    oracle_tbl: &'a [i64; MAX_CELLS],
    deadline: Instant,
    branch_cap: usize,
    combos_evaluated: u64,
    timed_out: bool,
    best_new_chains: i32,
    best_daily_chains: i32,
    top_k: Vec<TopCombo>,
}

impl<'a> StitchDfsCtx<'a> {
    fn push_leaf(&mut self, combo: TopCombo) {
        if combo.new_chains > self.best_new_chains
            || (combo.new_chains == self.best_new_chains
                && combo.daily_chains > self.best_daily_chains)
        {
            self.best_new_chains = combo.new_chains;
            self.best_daily_chains = combo.daily_chains;
        }

        let cmp_combo = |a: &TopCombo, b: &TopCombo| {
            a.new_chains
                .cmp(&b.new_chains)
                .then_with(|| a.daily_chains.cmp(&b.daily_chains))
                .then_with(|| a.udons.cmp(&b.udons))
                .then_with(|| a.tie_val.cmp(&b.tie_val))
        };

        if self.top_k.len() < 8 {
            self.top_k.push(combo);
            self.top_k.sort_unstable_by(|a, b| cmp_combo(b, a));
        } else if cmp_combo(&combo, &self.top_k[7]).is_gt() {
            self.top_k[7] = combo;
            self.top_k.sort_unstable_by(|a, b| cmp_combo(b, a));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dfs(
        &mut self,
        p: usize,
        sel: &mut [u16; MAX_AGENTS],
        curr_chains: BitMask256,
        spots_1: BitMask256,
        spots_2: BitMask256,
        curr_udons: i32,
        curr_tie: i64,
        reqs: &mut [RefuelReqSpec; MAX_AGENTS],
        req_cnt: usize,
    ) {
        if self.timed_out {
            return;
        }
        if p == self.prob.num_patrols {
            self.combos_evaluated += 1;
            if (self.combos_evaluated & 127) == 0 && Instant::now() >= self.deadline {
                self.timed_out = true;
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
        if self.top_k.len() == 8
            && self.top_k[7].new_chains == self.best_new_chains
            && self.top_k[7].daily_chains == self.best_daily_chains
            && max_new == self.best_new_chains
            && max_daily == self.best_daily_chains
            && curr_udons + self.suffix_max_udons[p] < self.top_k[7].udons
        {
            return;
        }

        let shard = &self.cands[p];
        let mut curr_or_match = curr_chains;
        curr_or_match.bitor_assign(&self.prob.match_chain_mask);
        let mut ord = [(0i64, 0u16); 64];
        let mut ord_len = 0usize;
        for (ci, col) in shard.iter().enumerate().take(64) {
            let mn = col.chain_mask.popcount_andnot(&curr_or_match) as i64;
            let md = col.chain_mask.popcount_andnot(&curr_chains) as i64;
            let key = mn * 1_000_000 + md * 10_000 + (col.udon_count as i64) * 16 - (ci as i64);
            ord[ord_len] = (key, ci as u16);
            ord_len += 1;
        }
        ord[..ord_len].sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let lim = ord_len.min(self.branch_cap);

        for &(_, ci_u16) in &ord[..lim] {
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

            let mut next_req_cnt = req_cnt;
            if col.need_refuel_count > 0 {
                reqs[req_cnt] = RefuelReqSpec {
                    cell: col.req_cell as i32,
                    earliest_t: col.req_earliest_t as i32,
                    latest_t: col.req_latest_t as i32,
                };
                next_req_cnt += 1;
                if !check_tankers_feasible(self.prob, &reqs[..next_req_cnt]) {
                    continue;
                }
            }

            let (next_chains, _) = bitor_and_popcount_256(&curr_chains, &col.chain_mask);

            // Multi-stock exact udon accounting up to stock 2 + >=3 pass-through
            let mut over_1 = BitMask256::default();
            let mut over_2 = BitMask256::default();
            let mut next_spots_1 = spots_1;
            let mut next_spots_2 = spots_2;
            for w in 0..4 {
                let m = col.spot_mask.w[w];
                let hit_1 = spots_1.w[w] & m;
                let hit_2 = spots_2.w[w] & m;
                over_1.w[w] = hit_1 & self.single_stock_mask.w[w];
                over_2.w[w] = hit_2 & self.two_stock_mask.w[w];
                next_spots_2.w[w] |= hit_1;
                next_spots_1.w[w] |= m;
            }
            let dup_udons = over_1.popcount() + over_2.popcount();
            let next_udons = curr_udons + (col.udon_count as i32) - dup_udons;

            let ec = col.end_cell as usize;
            let ob = if ec < MAX_CELLS { self.oracle_tbl[ec] } else { 0 };
            let next_tie = curr_tie + (col.continuation_val - col.road_risk_cost) + ob;

            sel[p] = ci as u16;
            self.dfs(
                p + 1,
                sel,
                next_chains,
                next_spots_1,
                next_spots_2,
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

            if list.len() > 63 {
                let mut kept_idx: Vec<usize> = Vec::with_capacity(63);
                let mut used = vec![false; list.len()];
                for req_refuel in [false, true] {
                    if req_refuel && prob.num_tankers == 0 {
                        continue;
                    }
                    for ch in 0..prob.num_chains {
                        if kept_idx.len() >= 63 {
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
                    if kept_idx.len() >= 63 {
                        break;
                    }
                    if !used[i] {
                        kept_idx.push(i);
                    }
                }
                kept_idx.sort_unstable();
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

        let mut single_stock_mask = BitMask256::default();
        let mut two_stock_mask = BitMask256::default();
        for s in 0..prob.num_spots {
            if prob.spot_stock[s] == 1 {
                single_stock_mask.set(s as i32);
            } else if prob.spot_stock[s] == 2 {
                two_stock_mask.set(s as i32);
            }
        }

        let mut ctx = StitchDfsCtx {
            prob,
            cands: &cands,
            suffix_chain_union: &suffix_chain_union,
            suffix_max_sum_chains: &suffix_max_sum_chains,
            suffix_max_udons: &suffix_max_udons,
            single_stock_mask,
            two_stock_mask,
            oracle_tbl: &oracle_tbl,
            deadline,
            branch_cap: 64,
            combos_evaluated: 0,
            timed_out: false,
            best_new_chains: -1,
            best_daily_chains: -1,
            top_k: Vec::with_capacity(8),
        };

        // Greedy zero-refuel warm-start leaf so branch-and-bound has an instant tight floor
        {
            let mut g_sel = [0u16; MAX_AGENTS];
            let mut g_chains = BitMask256::default();
            let mut g_spots_1 = BitMask256::default();
            let mut g_spots_2 = BitMask256::default();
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
                    let mut dup = 0i32;
                    for w in 0..4 {
                        let m = col.spot_mask.w[w];
                        dup += ((g_spots_1.w[w] & m) & single_stock_mask.w[w]).count_ones() as i32;
                        dup += ((g_spots_2.w[w] & m) & two_stock_mask.w[w]).count_ones() as i32;
                    }
                    let marg_u = (col.udon_count as i32) - dup;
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
                    let mut dup = 0i32;
                    for w in 0..4 {
                        let m = col.spot_mask.w[w];
                        let hit_1 = g_spots_1.w[w] & m;
                        dup += (hit_1 & single_stock_mask.w[w]).count_ones() as i32;
                        dup += ((g_spots_2.w[w] & m) & two_stock_mask.w[w]).count_ones() as i32;
                        g_spots_2.w[w] |= hit_1;
                        g_spots_1.w[w] |= m;
                    }
                    g_udons += (col.udon_count as i32) - dup;
                    let ec = (col.end_cell as usize).min(MAX_CELLS - 1);
                    g_tie += (col.continuation_val - col.road_risk_cost) + oracle_tbl[ec];
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                ctx.combos_evaluated += 1;
                ctx.push_leaf(TopCombo {
                    sel: g_sel,
                    new_chains: g_chains.popcount_andnot(&prob.match_chain_mask),
                    daily_chains: g_chains.popcount(),
                    udons: g_udons,
                    tie_val: g_tie,
                });
            }
        }

        let mut sel_buf = [0u16; MAX_AGENTS];
        let mut req_buf = [RefuelReqSpec::default(); MAX_AGENTS];
        for cap in [5usize, 14, 64] {
            if ctx.timed_out {
                break;
            }
            ctx.branch_cap = cap;
            ctx.dfs(
                0,
                &mut sel_buf,
                BitMask256::default(),
                BitMask256::default(),
                BitMask256::default(),
                0,
                0,
                &mut req_buf,
                0,
            );
        }

        let combos_evaluated = ctx.combos_evaluated;
        let mut best_res: Option<StitchResult> = None;

        for combo in &ctx.top_k {
            for &eod_topup in &[true, false] {
                let Some(plan) = synthesize_stitched_flat_plan(prob, &cands, &combo.sel, eod_topup) else {
                    continue;
                };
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
                    continue;
                }
                let score = canonical_plan_score(prob, &tr)
                    .saturating_add(compute_trace_oracle_bonus(prob, &tr, &oracle_tbl, has_oracle));
                let better = match &best_res {
                    None => true,
                    Some(prev) => score > prev.canonical_score,
                };
                if better {
                    best_res = Some(StitchResult {
                        plan,
                        canonical_score: score,
                        daily_chains: tr.daily_chains,
                        udons: tr.udons,
                        combos_evaluated,
                    });
                }
                if prob.is_last_day || prob.num_tankers == 0 {
                    break;
                }
            }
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
}
