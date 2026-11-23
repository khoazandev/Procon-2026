use crate::grid::{BitMask256, GridInfo, MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS, MAX_SPOTS};

#[derive(Clone, Debug)]
pub struct FlatPlan {
    pub offsets: [i32; MAX_AGENTS + 1],
    pub kinds: Vec<i32>,
    pub vals: Vec<i32>,
    pub total_len: usize,
}

impl Default for FlatPlan {
    fn default() -> Self {
        Self {
            offsets: [0; MAX_AGENTS + 1],
            kinds: vec![0; MAX_AGENTS * MAX_ACT_PER_AGENT],
            vals: vec![0; MAX_AGENTS * MAX_ACT_PER_AGENT],
            total_len: 0,
        }
    }
}

impl FlatPlan {
    #[inline]
    pub fn copy_active_from(&mut self, src: &Self) {
        self.offsets = src.offsets;
        let tl = src.total_len.min(self.kinds.len()).min(src.kinds.len());
        self.total_len = tl;
        self.kinds[..tl].copy_from_slice(&src.kinds[..tl]);
        self.vals[..tl].copy_from_slice(&src.vals[..tl]);
    }
}

#[derive(Clone)]
pub struct SimEvalOut {
    pub valid: i32,
    pub error_code: i32,
    pub udons: i32,
    pub daily_chains: i32,
    pub new_match_chains: i32,
    pub road_stays: i32,
    pub daily_chain_mask: BitMask256,
    pub cells: [i32; MAX_AGENTS],
    pub fuels: [i32; MAX_AGENTS],
}

impl Default for SimEvalOut {
    fn default() -> Self {
        Self {
            valid: 1,
            error_code: 0,
            udons: 0,
            daily_chains: 0,
            new_match_chains: 0,
            road_stays: 0,
            daily_chain_mask: BitMask256::default(),
            cells: [0; MAX_AGENTS],
            fuels: [0; MAX_AGENTS],
        }
    }
}

pub fn simulate_internal_fast(
    g: &GridInfo,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: usize,
    num_agents: usize,
    strict: bool,
    cell_spot: &[i32],
    spot_chain: &[i32],
    spot_stock_in: &[i32],
    match_chain_mask: &BitMask256,
    agent_type: &[i32],
    agent_cell_in: &[i32],
    agent_fuel_in: &[i32],
    agent_daily_coll_in: &[BitMask256],
    act_offsets: &[i32],
    act_kind: &[i32],
    act_val: &[i32],
    road_stays_cell: &mut [u16; MAX_CELLS],
    touched_roads: &mut [u16; MAX_CELLS],
    touched_road_cnt: &mut usize,
    out: &mut SimEvalOut,
) {
    for i in 0..*touched_road_cnt {
        road_stays_cell[touched_roads[i] as usize] = 0;
    }
    *touched_road_cnt = 0;

    let mut cell = [0i32; MAX_AGENTS];
    let mut fuel = [0i32; MAX_AGENTS];
    let mut free_at = [0i32; MAX_AGENTS];
    let mut act_idx = [0usize; MAX_AGENTS];
    let mut act_end = [0usize; MAX_AGENTS];
    let mut target = [-1i32; MAX_AGENTS];
    let mut pend_fuel = [0i32; MAX_AGENTS];
    let mut moving = [false; MAX_AGENTS];
    let mut agent_coll = [BitMask256::default(); MAX_AGENTS];
    let mut stock = [0i32; MAX_SPOTS];

    for a in 0..num_agents {
        cell[a] = agent_cell_in[a];
        fuel[a] = agent_fuel_in[a];
        act_idx[a] = act_offsets[a] as usize;
        act_end[a] = act_offsets[a + 1] as usize;
        agent_coll[a] = agent_daily_coll_in[a];
    }
    stock[..num_spots].copy_from_slice(&spot_stock_in[..num_spots]);

    let mut daily_chain_mask = BitMask256::default();
    out.valid = 1;
    out.error_code = 0;
    out.udons = 0;
    out.road_stays = 0;

    for t in 0..=day_steps {
        if t > 0 {
            for a in 0..num_agents {
                if moving[a] && free_at[a] == t {
                    moving[a] = false;
                    if agent_type[a] == 0 {
                        if fuel[a] < pend_fuel[a] {
                            if strict {
                                out.valid = 0;
                                out.error_code = 2;
                                return;
                            }
                            continue;
                        }
                        fuel[a] -= pend_fuel[a];
                    }
                    cell[a] = target[a];
                }
            }
            for a in 0..num_agents {
                if agent_type[a] != 0 {
                    continue;
                }
                let sp = cell_spot[cell[a] as usize];
                if sp >= 0 {
                    let spu = sp as usize;
                    if !agent_coll[a].get(sp) && stock[spu] > 0 {
                        stock[spu] -= 1;
                        agent_coll[a].set(sp);
                        out.udons += 1;
                        daily_chain_mask.set(spot_chain[spu]);
                    }
                }
            }
            for r in 0..num_agents {
                if agent_type[r] != 1 {
                    continue;
                }
                let rc = cell[r];
                for a in 0..num_agents {
                    if agent_type[a] == 0 && cell[a] == rc {
                        fuel[a] = fuel_limit;
                    }
                }
            }
            for a in 0..num_agents {
                let cu = cell[a] as usize;
                if g.is_road[cu] != 0 {
                    if road_stays_cell[cu] == 0 {
                        touched_roads[*touched_road_cnt] = cu as u16;
                        *touched_road_cnt += 1;
                    }
                    road_stays_cell[cu] = road_stays_cell[cu].saturating_add(1);
                    out.road_stays += 1;
                }
            }
        }
        if t == day_steps {
            break;
        }

        for a in 0..num_agents {
            if free_at[a] != t {
                continue;
            }
            if act_idx[a] >= act_end[a] {
                if strict {
                    out.valid = 0;
                    out.error_code = 5;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            let p = act_idx[a];
            act_idx[a] += 1;
            let kind = act_kind[p];
            let mut val = act_val[p];
            if kind == 1 {
                if val <= 0 || t + val > day_steps {
                    if strict {
                        out.valid = 0;
                        out.error_code = 4;
                        return;
                    }
                    val = 1.max(val.min(day_steps - t));
                }
                free_at[a] = t + val;
                continue;
            }
            if kind != 0 {
                if strict {
                    out.valid = 0;
                    out.error_code = 6;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            if val < 0 || val >= 6 {
                if strict {
                    out.valid = 0;
                    out.error_code = 1;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            let cu = cell[a] as usize;
            if g.is_pond[cu] != 0 {
                if strict {
                    out.valid = 0;
                    out.error_code = 1;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            let nb = g.neigh[cu][val as usize];
            if nb < 0 {
                if strict {
                    out.valid = 0;
                    out.error_code = 1;
                    return;
                }
                free_at[a] = t + 1;
                continue;
            }
            let sc = g.step_cost[cu] as i32;
            let fc = if agent_type[a] == 1 { 0 } else { g.fuel_cost[cu] as i32 };
            if t + sc > day_steps {
                if strict {
                    out.valid = 0;
                    out.error_code = 3;
                    return;
                }
                free_at[a] = day_steps;
                continue;
            }
            moving[a] = true;
            target[a] = nb;
            pend_fuel[a] = fc;
            free_at[a] = t + sc;
        }
    }
    if strict {
        for a in 0..num_agents {
            if act_idx[a] < act_end[a] {
                out.valid = 0;
                out.error_code = 3;
                return;
            }
        }
    }

    out.cells[..num_agents].copy_from_slice(&cell[..num_agents]);
    out.fuels[..num_agents].copy_from_slice(&fuel[..num_agents]);
    out.daily_chain_mask = daily_chain_mask;
    out.daily_chains = daily_chain_mask.popcount();
    out.new_match_chains = daily_chain_mask.popcount_andnot(match_chain_mask);
}

#[derive(Clone, Debug)]
pub struct SimTraceResult {
    pub valid: bool,
    pub error_code: i32,
    pub end_cells: [i32; MAX_AGENTS],
    pub end_fuels: [i32; MAX_AGENTS],
    pub udons: i32,
    pub daily_chains: i32,
    pub daily_chain_mask: BitMask256,
    pub agent_collected_spots: [BitMask256; MAX_AGENTS],
    pub end_spot_stocks: Vec<i32>,
    pub stays: Vec<i32>,
    pub trace_cells: Vec<[i32; MAX_AGENTS]>,
    pub trace_fuels: Vec<[i32; MAX_AGENTS]>,
}

impl Default for SimTraceResult {
    fn default() -> Self {
        Self {
            valid: false,
            error_code: 0,
            end_cells: [0; MAX_AGENTS],
            end_fuels: [0; MAX_AGENTS],
            udons: 0,
            daily_chains: 0,
            daily_chain_mask: BitMask256::default(),
            agent_collected_spots: [BitMask256::default(); MAX_AGENTS],
            end_spot_stocks: Vec::new(),
            stays: Vec::new(),
            trace_cells: Vec::new(),
            trace_fuels: Vec::new(),
        }
    }
}

pub fn simulate_day_trace(
    grid: &GridInfo,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: usize,
    num_agents: usize,
    cell_spot: &[i32],
    spot_chain: &[i32],
    spot_stock_in: &[i32],
    agent_type: &[i32],
    agent_cell_in: &[i32],
    agent_fuel_in: &[i32],
    agent_daily_coll_in: Option<&[BitMask256]>,
    plan: &FlatPlan,
    strict: bool,
) -> SimTraceResult {
    let mut out = SimTraceResult::default();
    if day_steps < 0
        || num_agents == 0
        || num_agents > MAX_AGENTS
        || grid.n > MAX_CELLS
        || num_spots > MAX_SPOTS
    {
        out.error_code = -1;
        return out;
    }

    let mut cell = [0i32; MAX_AGENTS];
    let mut fuel = [0i32; MAX_AGENTS];
    let mut free_at = [0i32; MAX_AGENTS];
    let mut act_idx = [0usize; MAX_AGENTS];
    let mut act_end = [0usize; MAX_AGENTS];
    let mut target = [-1i32; MAX_AGENTS];
    let mut pend_fuel = [0i32; MAX_AGENTS];
    let mut moving = [false; MAX_AGENTS];
    let mut agent_coll = [BitMask256::default(); MAX_AGENTS];

    for a in 0..num_agents {
        cell[a] = agent_cell_in[a];
        fuel[a] = agent_fuel_in[a];
        let b = plan.offsets[a];
        let e = plan.offsets[a + 1];
        if b < 0
            || e < b
            || (e as usize) > plan.kinds.len()
            || (e as usize) > plan.vals.len()
        {
            if strict {
                out.error_code = 5;
                return out;
            }
            act_idx[a] = 0;
            act_end[a] = 0;
        } else {
            act_idx[a] = b as usize;
            act_end[a] = e as usize;
        }
        if let Some(coll_in) = agent_daily_coll_in {
            if a < coll_in.len() {
                agent_coll[a] = coll_in[a];
            }
        }
    }

    let mut stock = vec![0i32; num_spots];
    if num_spots > 0 {
        stock[..num_spots].copy_from_slice(&spot_stock_in[..num_spots]);
    }

    let mut stays = vec![0i32; grid.n];
    let cap = (day_steps as usize) + 1;
    let mut trace_cells = Vec::with_capacity(cap);
    let mut trace_fuels = Vec::with_capacity(cap);
    trace_cells.push(cell);
    trace_fuels.push(fuel);

    let mut daily_chain_mask = BitMask256::default();
    let mut udons = 0i32;

    for t in 0..=day_steps {
        if t > 0 {
            for a in 0..num_agents {
                if moving[a] && free_at[a] == t {
                    moving[a] = false;
                    if agent_type[a] == 0 {
                        if fuel[a] < pend_fuel[a] {
                            if strict {
                                out.error_code = 2;
                                out.end_cells = cell;
                                out.end_fuels = fuel;
                                out.end_spot_stocks = stock;
                                out.stays = stays;
                                out.trace_cells = trace_cells;
                                out.trace_fuels = trace_fuels;
                                return out;
                            }
                            continue;
                        }
                        fuel[a] -= pend_fuel[a];
                    }
                    cell[a] = target[a];
                }
            }
            for a in 0..num_agents {
                if agent_type[a] != 0 {
                    continue;
                }
                let cu = cell[a] as usize;
                if cu < cell_spot.len() {
                    let sp = cell_spot[cu];
                    if sp >= 0 && (sp as usize) < num_spots {
                        let spu = sp as usize;
                        if !agent_coll[a].get(sp) && stock[spu] > 0 {
                            stock[spu] -= 1;
                            agent_coll[a].set(sp);
                            udons += 1;
                            daily_chain_mask.set(spot_chain[spu]);
                        }
                    }
                }
            }
            for r in 0..num_agents {
                if agent_type[r] != 1 {
                    continue;
                }
                let rc = cell[r];
                for a in 0..num_agents {
                    if agent_type[a] == 0 && cell[a] == rc {
                        fuel[a] = fuel_limit;
                    }
                }
            }
            for a in 0..num_agents {
                let cu = cell[a] as usize;
                if cu < stays.len() {
                    stays[cu] += 1;
                }
            }
            trace_cells.push(cell);
            trace_fuels.push(fuel);
        }
        if t == day_steps {
            break;
        }

        for a in 0..num_agents {
            if free_at[a] != t {
                continue;
            }
            if act_idx[a] >= act_end[a] {
                if strict {
                    out.error_code = 5;
                    out.end_cells = cell;
                    out.end_fuels = fuel;
                    out.end_spot_stocks = stock;
                    out.stays = stays;
                    out.trace_cells = trace_cells;
                    out.trace_fuels = trace_fuels;
                    return out;
                }
                free_at[a] = t + 1;
                continue;
            }
            let p = act_idx[a];
            act_idx[a] += 1;
            let kind = plan.kinds[p];
            let mut val = plan.vals[p];
            if kind == 1 {
                if val <= 0 || t + val > day_steps {
                    if strict {
                        out.error_code = 4;
                        out.end_cells = cell;
                        out.end_fuels = fuel;
                        out.end_spot_stocks = stock;
                        out.stays = stays;
                        out.trace_cells = trace_cells;
                        out.trace_fuels = trace_fuels;
                        return out;
                    }
                    val = 1.max(val.min(day_steps - t));
                }
                free_at[a] = t + val;
                continue;
            }
            if kind != 0 {
                if strict {
                    out.error_code = 6;
                    return out;
                }
                free_at[a] = t + 1;
                continue;
            }
            if !(0..6).contains(&val) {
                if strict {
                    out.error_code = 1;
                    return out;
                }
                free_at[a] = t + 1;
                continue;
            }
            let cu = cell[a] as usize;
            if cu >= grid.n || grid.is_pond[cu] != 0 {
                if strict {
                    out.error_code = 1;
                    return out;
                }
                free_at[a] = t + 1;
                continue;
            }
            let nb = grid.neigh[cu][val as usize];
            if nb < 0 {
                if strict {
                    out.error_code = 1;
                    return out;
                }
                free_at[a] = t + 1;
                continue;
            }
            let sc = grid.step_cost[cu] as i32;
            let fc = if agent_type[a] == 1 { 0 } else { grid.fuel_cost[cu] as i32 };
            if t + sc > day_steps {
                if strict {
                    out.error_code = 3;
                    return out;
                }
                free_at[a] = day_steps;
                continue;
            }
            moving[a] = true;
            target[a] = nb;
            pend_fuel[a] = fc;
            free_at[a] = t + sc;
        }
    }

    if strict {
        for a in 0..num_agents {
            if act_idx[a] < act_end[a] {
                out.error_code = 3;
                return out;
            }
        }
    }

    out.valid = true;
    out.error_code = 0;
    out.end_cells = cell;
    out.end_fuels = fuel;
    out.udons = udons;
    out.daily_chains = daily_chain_mask.popcount();
    out.daily_chain_mask = daily_chain_mask;
    out.agent_collected_spots = agent_coll;
    out.end_spot_stocks = stock;
    out.stays = stays;
    out.trace_cells = trace_cells;
    out.trace_fuels = trace_fuels;
    out
}

#[derive(Clone, Debug)]
pub struct TrafficTracker {
    pub busy: f64,
    pub jammed: f64,
    pub daily_stops: Vec<Vec<i32>>,
}

impl TrafficTracker {
    pub fn new(busy: f64, jammed: f64) -> Self {
        Self {
            busy,
            jammed,
            daily_stops: Vec::new(),
        }
    }

    pub fn record_stays(&mut self, day_1idx: usize, stays: &[i32], is_road: &[u8]) {
        if self.daily_stops.len() <= day_1idx {
            self.daily_stops.resize_with(day_1idx + 1, Vec::new);
        }
        let row = &mut self.daily_stops[day_1idx];
        if row.len() < stays.len() {
            row.resize(stays.len(), 0);
        }
        for (c, &s) in stays.iter().enumerate() {
            if s != 0 && (is_road.is_empty() || (c < is_road.len() && is_road[c] != 0)) {
                row[c] += s;
            }
        }
    }

    pub fn compute_road_state(
        &self,
        day_1idx: usize,
        n_cells: usize,
        is_road: &[u8],
        num_teams: i32,
    ) -> Vec<i32> {
        let mut out = vec![0i32; n_cells];
        if day_1idx <= 1 {
            return out;
        }
        let teams = (num_teams.max(1)) as f64;
        let stops_at = |d: usize, c: usize| -> i32 {
            self.daily_stops
                .get(d)
                .and_then(|v| v.get(c))
                .copied()
                .unwrap_or(0)
        };
        for c in 0..n_cells {
            if c < is_road.len() && is_road[c] != 0 {
                let raw_stops = if day_1idx == 2 {
                    stops_at(1, c)
                } else {
                    stops_at(day_1idx - 1, c) + stops_at(day_1idx - 2, c)
                };
                let flow = (raw_stops as f64) / teams;
                out[c] = if flow < self.busy {
                    0
                } else if flow < self.jammed {
                    1
                } else {
                    2
                };
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simulate_day_trace_standing_harvest_coloc_refuel_and_strict_errors() {
        let terrain = [0, 3, 0, 2];
        let road_state = [0, 0, 0, 0];
        let g = GridInfo::new(4, 1, &terrain, &road_state);
        let cell_spot = [0, -1, 1, -1];
        let spot_chain = [0, 1];
        let spot_stock = [1, 1];
        let mut plan = FlatPlan::default();
        plan.offsets[0] = 0;
        plan.kinds[0] = 0;
        plan.vals[0] = 2; // 2 steps -> t=2
        plan.kinds[1] = 0;
        plan.vals[1] = 2; // 1 step  -> t=3
        plan.kinds[2] = 1;
        plan.vals[2] = 1; // 1 step  -> t=4
        plan.offsets[1] = 3;
        plan.kinds[3] = 1;
        plan.vals[3] = 4; // 4 steps -> t=4
        plan.offsets[2] = 4;
        plan.total_len = 4;

        let res = simulate_day_trace(
            &g,
            4,
            10,
            2,
            2,
            &cell_spot,
            &spot_chain,
            &spot_stock,
            &[0, 1],
            &[0, 1],
            &[3, 10],
            None,
            &plan,
            true,
        );
        assert!(res.valid, "expected valid trace, err={}", res.error_code);
        assert_eq!(res.udons, 2);
        assert_eq!(res.daily_chains, 2);
        assert_eq!(res.end_cells[0], 2);
        assert_eq!(res.end_fuels[0], 8);
        assert_eq!(res.trace_cells.len(), 5);
        assert_eq!(res.trace_fuels[2][0], 10);
        assert_eq!(res.stays, vec![1, 5, 2, 0]);

        let mut bad = plan.clone();
        bad.kinds[3] = 1;
        bad.vals[3] = 5;
        let bad_res = simulate_day_trace(
            &g,
            4,
            10,
            2,
            2,
            &cell_spot,
            &spot_chain,
            &spot_stock,
            &[0, 1],
            &[0, 1],
            &[3, 10],
            None,
            &bad,
            true,
        );
        assert!(!bad_res.valid);
    }

    #[test]
    fn test_traffic_tracker_two_day_sliding_window() {
        let mut tr = TrafficTracker::new(2.0, 4.0);
        let is_road = [0u8, 1, 1, 0];
        assert_eq!(tr.compute_road_state(1, 4, &is_road, 2), vec![0, 0, 0, 0]);

        tr.record_stays(1, &[5, 3, 6, 0], &is_road);
        tr.record_stays(1, &[2, 1, 3, 0], &is_road);
        assert_eq!(tr.compute_road_state(2, 4, &is_road, 2), vec![0, 1, 2, 0]);

        tr.record_stays(2, &[0, 0, 0, 0], &is_road);
        assert_eq!(tr.compute_road_state(3, 4, &is_road, 2), vec![0, 1, 2, 0]);

        tr.record_stays(3, &[0, 0, 0, 0], &is_road);
        assert_eq!(tr.compute_road_state(4, 4, &is_road, 2), vec![0, 0, 0, 0]);
    }
}
