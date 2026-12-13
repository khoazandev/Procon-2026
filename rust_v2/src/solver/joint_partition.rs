use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::grid::{sssp_edge_weights, SsspScratch, INF_DIST, MAX_AGENTS, MAX_CELLS};
use crate::polish::{canonical_plan_score, simulate_prob_trace};
use crate::sim::{FlatPlan, SimTraceResult};

use super::{SolverProblem, SplitMix64};

const UNREACHABLE: i16 = i16::MAX / 2;
const FAST: usize = 0;
const ECO: usize = 1;
const BALANCED: usize = 2;

pub(super) fn budget(prob: &SolverProblem, day_budget: Duration) -> Duration {
    if prob.grid.w == 16
        && prob.grid.h == 16
        && prob.num_tankers == 1
        && prob.num_patrols >= 2
        && prob.num_spots <= 64
        && (1..=96).contains(&prob.day_steps)
        && (1..=255).contains(&prob.fuel_limit)
        && day_budget >= Duration::from_millis(300)
    {
        day_budget.mul_f64(0.075).min(Duration::from_millis(180))
    } else {
        Duration::ZERO
    }
}

#[derive(Clone, Copy)]
struct Leg {
    steps: i16,
    fuel: i16,
    direction: i8,
    shops: u64,
}

struct Paths {
    n: usize,
    legs: [Vec<Leg>; 3],
    shop_at: Vec<u64>,
    slow_origin: Vec<bool>,
}

impl Paths {
    fn new(prob: &SolverProblem, deadline: Instant) -> Option<Self> {
        let grid = &prob.grid;
        let n = grid.n;
        let shop_at: Vec<_> = prob.cell_spot[..n]
            .iter()
            .map(|&s| {
                if s >= 0 && prob.spot_stock[s as usize] > 0 {
                    1u64 << s
                } else {
                    0
                }
            })
            .collect();
        let mut scratch = SsspScratch::new(n);
        let (mut steps, mut fuel, mut direction) = (vec![0; n], vec![0; n], vec![0; n]);
        let mut legs = std::array::from_fn(|_| Vec::with_capacity(n * n));
        for (table, mode) in legs.iter_mut().zip([0, 1, 3]) {
            let weights = sssp_edge_weights(grid, mode, &[0; MAX_CELLS], &[0; MAX_CELLS]);
            for src in 0..n {
                if Instant::now() >= deadline {
                    return None;
                }
                scratch.compute_weighted(
                    grid,
                    src,
                    &weights,
                    &mut steps,
                    &mut fuel,
                    &mut direction,
                );
                table.extend((0..n).map(|dst| {
                    if steps[dst] >= INF_DIST {
                        Leg {
                            steps: UNREACHABLE,
                            fuel: UNREACHABLE,
                            direction: -1,
                            shops: 0,
                        }
                    } else {
                        Leg {
                            steps: steps[dst] as i16,
                            fuel: fuel[dst] as i16,
                            direction: direction[dst],
                            shops: 0,
                        }
                    }
                }));
            }
            for dst in 0..n {
                // Resolve paths in order of distance towards this destination.
                // Every suffix has strictly fewer ticks than its parent path.
                let mut by_steps: Vec<_> = (0..n)
                    .filter(|&src| {
                        (0..=prob.day_steps).contains(&i32::from(table[src * n + dst].steps))
                    })
                    .collect();
                by_steps.sort_unstable_by_key(|&src| table[src * n + dst].steps);
                for src in by_steps {
                    let idx = src * n + dst;
                    let dir = table[idx].direction;
                    if dir >= 0 {
                        let next = grid.neigh[src][dir as usize] as usize;
                        table[idx].shops = shop_at[next] | table[next * n + dst].shops;
                    }
                }
            }
        }
        let slow_origin = grid.step_cost[..n].iter().map(|&steps| steps > 1).collect();
        Some(Self {
            n,
            legs,
            shop_at,
            slow_origin,
        })
    }

    fn leg(&self, mode: usize, from: u16, to: u16) -> Leg {
        self.legs[mode][from as usize * self.n + to as usize]
    }

    fn feasible_leg(&self, from: Tail, to: u16) -> (usize, Leg) {
        for mode in [FAST, BALANCED] {
            let leg = self.leg(mode, from.cell, to);
            if leg.fuel <= from.fuel {
                return (mode, leg);
            }
        }
        (ECO, self.leg(ECO, from.cell, to))
    }

    fn start_shop(&self, from: Tail, leg: Leg) -> u64 {
        // At tick zero, a one-tick departure arrives before collection.
        if from.tick > 0 || leg.steps == 0 || self.slow_origin[from.cell as usize] {
            return self.shop_at[from.cell as usize];
        }
        0
    }

    fn emit(
        &self,
        prob: &SolverProblem,
        mode: usize,
        mut from: u16,
        to: u16,
        actions: &mut Actions,
    ) {
        while from != to {
            let dir = self.leg(mode, from, to).direction as usize;
            actions.push((0, dir as i32));
            from = prob.grid.neigh[from as usize][dir] as u16;
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Tail {
    cell: u16,
    tick: i16,
    fuel: i16,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct State {
    tails: [Tail; MAX_AGENTS],
    shops: u64,
    chains: u64,
}

#[derive(Clone, Copy)]
struct Meeting {
    cell: u16,
    tick: i16,
    mode: usize,
    shops: u64,
    patrol_steps: i16,
    tanker_steps: i16,
}

#[derive(Clone, Copy)]
struct Visit {
    patrol: usize,
    shop: u16,
    mode: usize,
    meeting: Option<Meeting>,
}

struct Node {
    state: State,
    history: usize,
}

struct Child {
    state: State,
    parent: usize,
    visit: Visit,
    merit: i32,
}

#[derive(Clone, Copy)]
struct Style {
    time_bias: i32,
    target: u64,
}

type Actions = Vec<(i32, i32)>;

struct Search<'a> {
    prob: &'a SolverProblem,
    paths: &'a Paths,
    tanker: usize,
    shops: &'a [(usize, u16)],
    deadline: Instant,
}

impl Search<'_> {
    fn patrols(&self) -> &[usize] {
        &self.prob.patrol_ids[..self.prob.num_patrols]
    }

    fn chain_mask(&self, mut shops: u64) -> u64 {
        let mut chains = 0;
        while shops != 0 {
            chains |= 1u64 << self.prob.spot_chain[shops.trailing_zeros() as usize];
            shops &= shops - 1;
        }
        chains
    }

    fn prefix(
        &self,
        plan: &FlatPlan,
        trace: &SimTraceResult,
        cut: i16,
    ) -> (State, [Actions; MAX_AGENTS]) {
        let mut state = State::default();
        let mut actions = std::array::from_fn(|_| Vec::new());
        for (agent, route) in actions.iter_mut().enumerate().take(self.prob.num_agents) {
            let mut tick = 0;
            let mut cell = self.prob.agent_cell[agent] as usize;
            for idx in plan.offsets[agent] as usize..plan.offsets[agent + 1] as usize {
                if tick >= cut {
                    break;
                }
                let value = plan.vals[idx];
                let moving = plan.kinds[idx] == 0;
                let duration = if moving {
                    i16::from(self.prob.grid.step_cost[cell])
                } else {
                    value as i16
                };
                if tick + duration > cut {
                    // A vehicle remains on the origin until its move completes.
                    route.push((1, i32::from(cut - tick)));
                    break;
                }
                route.push((plan.kinds[idx], value));
                tick += duration;
                if moving {
                    cell = self.prob.grid.neigh[cell][value as usize] as usize;
                }
            }
            state.tails[agent] = Tail {
                cell: trace.trace_cells[cut as usize][agent] as u16,
                fuel: trace.trace_fuels[cut as usize][agent] as i16,
                tick: cut,
            };
        }
        for cells in &trace.trace_cells[1..1 + cut as usize] {
            for &agent in self.patrols() {
                state.shops |= self.paths.shop_at[cells[agent] as usize];
            }
        }
        state.chains = self.chain_mask(state.shops);
        (state, actions)
    }

    fn meetings(&self, from: Tail, tanker: Tail, out: &mut Vec<Meeting>) {
        out.clear();
        for cell in 0..self.paths.n as u16 {
            let tk = self.paths.leg(FAST, tanker.cell, cell);
            if i32::from(tanker.tick + tk.steps) >= self.prob.day_steps {
                continue;
            }
            let (mode, leg) = self.paths.feasible_leg(from, cell);
            if leg.fuel > from.fuel {
                continue;
            }
            let tick = (tanker.tick + tk.steps).max(from.tick + leg.steps).max(1);
            if i32::from(tick) >= self.prob.day_steps {
                continue;
            }
            out.push(Meeting {
                cell,
                tick,
                mode,
                shops: leg.shops | self.paths.start_shop(from, leg),
                patrol_steps: leg.steps,
                tanker_steps: tk.steps,
            });
        }
    }

    fn extend(
        &self,
        parent: &Node,
        patrol: usize,
        to: u16,
        mode: usize,
        leg: Leg,
        meeting: Option<Meeting>,
        style: Style,
        children: &mut Vec<Child>,
    ) {
        let mut state = parent.state;
        let mut from = state.tails[patrol];
        let mut shops = leg.shops;
        if let Some(stop) = meeting {
            state.tails[self.tanker].cell = stop.cell;
            state.tails[self.tanker].tick = stop.tick;
            from = Tail {
                cell: stop.cell,
                tick: stop.tick,
                fuel: self.prob.fuel_limit as i16,
            };
            shops |= stop.shops;
        }
        if leg.fuel > from.fuel || i32::from(from.tick + leg.steps) > self.prob.day_steps {
            return;
        }
        shops |= self.paths.start_shop(from, leg);
        if shops & !state.shops == 0 {
            return;
        }
        let tick = (from.tick + leg.steps).max(1);
        state.tails[patrol] = Tail {
            cell: to,
            tick,
            fuel: from.fuel - leg.fuel,
        };
        state.chains |= self.chain_mask(shops & !state.shops);
        state.shops |= shops;
        let merit = self.merit(&state, style);
        children.push(Child {
            state,
            parent: parent.history,
            visit: Visit {
                patrol,
                shop: to,
                mode,
                meeting,
            },
            merit,
        });
    }

    fn merit(&self, state: &State, style: Style) -> i32 {
        let new = (state.chains & !self.prob.match_chain_mask.w[0]).count_ones() as i32;
        let daily = state.chains.count_ones() as i32;
        let mut sum = 0;
        let mut max = 0;
        let mut scarcity = 0;
        for &patrol in self.patrols() {
            let tail = state.tails[patrol];
            sum += i32::from(tail.tick);
            max = max.max(i32::from(tail.tick));
            scarcity += (i32::from(tail.tick).min(self.prob.day_steps)
                + (self.prob.fuel_limit / 2 - i32::from(tail.fuel)).max(0)
                - self.prob.day_steps)
                .max(0);
        }
        let targets = (state.chains & style.target).count_ones() as i32;
        new * 3800 + daily * 870 + targets * 760 + state.shops.count_ones() as i32 * 20
            - (20 - style.time_bias) * sum
            - (11 + style.time_bias) * max
            - 30 * scarcity
            - (7 + style.time_bias) * i32::from(state.tails[self.tanker].tick)
    }

    fn expand(
        &self,
        parent: &Node,
        style: Style,
        children: &mut Vec<Child>,
        meetings: &mut Vec<Meeting>,
    ) {
        let tank = parent.state.tails[self.tanker];
        for &patrol in self.patrols() {
            let from = parent.state.tails[patrol];
            if i32::from(from.tick) >= self.prob.day_steps {
                continue;
            }
            let can_refuel = from.fuel < self.prob.fuel_limit as i16
                || (self.prob.day_steps - i32::from(from.tick)) * 2 >= i32::from(from.fuel);
            if can_refuel {
                self.meetings(from, tank, meetings);
            } else {
                meetings.clear();
            }
            for &(spot, to) in self.shops {
                if parent.state.shops & (1 << spot) != 0 {
                    continue;
                }
                let (mode, direct) = self.paths.feasible_leg(from, to);
                self.extend(parent, patrol, to, mode, direct, None, style, children);
                let eco = self.paths.leg(ECO, from.cell, to);
                if mode != ECO && direct.fuel >= eco.fuel + 2 && direct.steps < eco.steps {
                    self.extend(parent, patrol, to, ECO, eco, None, style, children);
                }
                if direct.fuel <= from.fuel
                    && from.fuel - direct.fuel >= self.prob.fuel_limit as i16 * 2 / 3
                {
                    continue;
                }
                let mut best = [None; 3];
                let mut scores = [i32::MAX; 3];
                for &stop in meetings.iter() {
                    let refilled = Tail {
                        cell: stop.cell,
                        tick: stop.tick,
                        fuel: self.prob.fuel_limit as i16,
                    };
                    let (route, leg) = self.paths.feasible_leg(refilled, to);
                    let finish = i32::from(stop.tick + leg.steps);
                    if leg.fuel > refilled.fuel || finish > self.prob.day_steps {
                        continue;
                    }
                    let refill = refilled.fuel - leg.fuel - (from.fuel - direct.fuel);
                    if direct.fuel <= from.fuel && refill < 2 {
                        continue;
                    }
                    let time = i32::from(stop.tick);
                    let fuel = i32::from(leg.fuel);
                    let keys = [
                        12 * finish + 4 * time + fuel,
                        8 * finish + 11 * time + i32::from(stop.tanker_steps),
                        10 * finish + 3 * fuel - i32::from(stop.patrol_steps),
                    ];
                    for (i, key) in keys.into_iter().enumerate() {
                        if key < scores[i] {
                            scores[i] = key;
                            best[i] = Some((stop, route, leg));
                        }
                    }
                }
                let mut used = [u16::MAX; 3];
                for (i, (stop, route, leg)) in best.into_iter().flatten().enumerate() {
                    if !used.contains(&stop.cell) {
                        used[i] = stop.cell;
                        self.extend(parent, patrol, to, route, leg, Some(stop), style, children);
                    }
                }
            }
        }
    }

    fn emit(
        &self,
        prefix: &[Actions; MAX_AGENTS],
        root: &State,
        history: &[(usize, Visit)],
        mut index: usize,
    ) -> FlatPlan {
        let mut visits = Vec::new();
        while index != usize::MAX {
            let (parent, visit) = history[index];
            visits.push(visit);
            index = parent;
        }
        let mut actions = prefix.clone();
        let mut tails = root.tails;
        for Visit {
            patrol,
            shop,
            mode,
            meeting,
        } in visits.into_iter().rev()
        {
            if let Some(stop) = meeting {
                for (agent, mode) in [(self.tanker, FAST), (patrol, stop.mode)] {
                    let from = &mut tails[agent];
                    self.paths
                        .emit(self.prob, mode, from.cell, stop.cell, &mut actions[agent]);
                    let wait =
                        stop.tick - from.tick - self.paths.leg(mode, from.cell, stop.cell).steps;
                    if wait > 0 {
                        actions[agent].push((1, i32::from(wait)));
                    }
                    from.cell = stop.cell;
                    from.tick = stop.tick;
                }
            }
            let from = &mut tails[patrol];
            self.paths
                .emit(self.prob, mode, from.cell, shop, &mut actions[patrol]);
            let arrival = from.tick + self.paths.leg(mode, from.cell, shop).steps;
            if arrival == 0 {
                actions[patrol].push((1, 1));
            }
            from.tick = arrival.max(1);
            from.cell = shop;
        }
        let mut plan = FlatPlan::default();
        for (agent, route) in actions.iter_mut().enumerate().take(self.prob.num_agents) {
            let wait = self.prob.day_steps - i32::from(tails[agent].tick);
            if wait > 0 {
                route.push((1, wait));
            }
            for &(kind, val) in route.iter() {
                plan.kinds[plan.total_len] = kind;
                plan.vals[plan.total_len] = val;
                plan.total_len += 1;
            }
            plan.offsets[agent + 1] = plan.total_len as i32;
        }
        plan
    }

    fn beam(
        &self,
        incumbent: &FlatPlan,
        trace: &SimTraceResult,
        cut: i16,
        style: Style,
        width: usize,
    ) -> Option<(i64, FlatPlan)> {
        let (root, actions) = self.prefix(incumbent, trace, cut);
        let mut current = vec![Node {
            state: root,
            history: usize::MAX,
        }];
        let mut children = Vec::new();
        let mut history = Vec::with_capacity(width * self.shops.len());
        let mut meetings = Vec::with_capacity(self.paths.n);
        let mut seen = HashSet::new();
        let mut per_mask = HashMap::<u64, usize>::new();
        let incumbent_new = trace
            .daily_chain_mask
            .popcount_andnot(&self.prob.match_chain_mask);
        let mut best_score = canonical_plan_score(self.prob, trace);
        let mut best = None;
        for _ in 0..self.shops.len() {
            for node in &current {
                if Instant::now() >= self.deadline {
                    return best;
                }
                self.expand(node, style, &mut children, &mut meetings);
            }
            if children.is_empty() {
                break;
            }
            current.clear();
            seen.clear();
            per_mask.clear();
            children.sort_unstable_by_key(|c| -c.merit);
            for child in children.drain(..) {
                if Instant::now() >= self.deadline {
                    return best;
                }
                let count = per_mask.entry(child.state.chains).or_default();
                if style.target != 0 && *count >= width / 4 {
                    continue;
                }
                if !seen.insert(child.state) {
                    continue;
                }
                *count += 1;
                let index = history.len();
                history.push((child.parent, child.visit));
                let new =
                    (child.state.chains & !self.prob.match_chain_mask.w[0]).count_ones() as i32;
                let daily = child.state.chains.count_ones() as i32;
                if new >= incumbent_new
                    && daily >= trace.daily_chains
                    && (current.len() < 8 || current.len() % 6 == 0)
                {
                    let plan = self.emit(&actions, &root, &history, index);
                    let replay = simulate_prob_trace(self.prob, &plan);
                    let replay_new = replay
                        .daily_chain_mask
                        .popcount_andnot(&self.prob.match_chain_mask);
                    if replay.valid
                        && replay.daily_chains >= trace.daily_chains
                        && (replay_new, replay.daily_chains) > (incumbent_new, trace.daily_chains)
                    {
                        let score = canonical_plan_score(self.prob, &replay);
                        if score > best_score {
                            best_score = score;
                            best = Some((score, plan));
                        }
                    }
                }
                current.push(Node {
                    state: child.state,
                    history: index,
                });
                if current.len() >= width {
                    break;
                }
            }
        }
        best
    }
}

/// Rebuild incumbent suffixes with a beam of joint shop assignments and tanker
/// visits. Inspired by the late onward-leg service observed in Akashi C013
/// (Kyopronitac/procon37-public). Route construction here uses HEXUDON's grid.
pub(super) fn improve(
    prob: &SolverProblem,
    incumbent: &FlatPlan,
    trace: &SimTraceResult,
    deadline: Instant,
    threads: usize,
    seed: u64,
) -> Option<FlatPlan> {
    let paths = Paths::new(prob, deadline)?;
    let shops: Vec<_> = prob.spot_cell[..prob.num_spots]
        .iter()
        .enumerate()
        .filter(|&(s, &c)| c >= 0 && prob.grid.is_pond[c as usize] == 0 && prob.spot_stock[s] > 0)
        .map(|(s, &c)| (s, c as u16))
        .collect();
    let search = Search {
        prob,
        paths: &paths,
        tanker: prob.tanker_ids[0],
        shops: &shops,
        deadline,
    };
    let jobs = threads.clamp(1, 8);
    let missing = shops
        .iter()
        .fold(0u64, |mask, &(s, _)| mask | (1u64 << prob.spot_chain[s]))
        & !trace.daily_chain_mask.w[0];
    let mut targets: Vec<_> = (0..prob.num_chains)
        .map(|chain| 1u64 << chain)
        .filter(|target| target & missing != 0)
        .collect();
    if targets.is_empty() {
        targets.push(0);
    }
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        let mut rng = SplitMix64::new(seed);
        for job in 0..jobs {
            let search = &search;
            let cut = match job {
                0 | 3 | 4 => 0,
                1 | 5 => prob.day_steps / 5,
                2 | 6 => prob.day_steps / 3,
                _ => prob.day_steps / 2,
            } as i16;
            let time_bias = if job == 0 {
                0
            } else {
                rng.rand_int(15) as i32 - 6
            };
            let target = if job < 3 {
                0
            } else {
                targets[(job - 3) % targets.len()]
            };
            let style = Style { time_bias, target };
            workers.push(scope.spawn(move || {
                search.beam(incumbent, trace, cut, style, 72).or_else(|| {
                    if search.deadline.saturating_duration_since(Instant::now())
                        < Duration::from_millis(25)
                    {
                        return None;
                    }
                    search.beam(incumbent, trace, cut, style, 220)
                })
            }));
        }
        workers
            .into_iter()
            .filter_map(|worker| worker.join().unwrap())
            .max_by_key(|(score, _)| *score)
            .map(|(_, plan)| plan)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corridor(steps: i32) -> Box<SolverProblem> {
        let cells = (0..256)
            .map(|c| {
                let terrain = match c {
                    11 => 1,
                    0..=15 => 0,
                    _ => 3,
                };
                terrain.to_string()
            })
            .collect::<Vec<_>>()
            .join(",");
        let cfg = crate::json::parse_json(&format!(
            r#"{{
            "map": {{"width":16,"height":16,"cells":[{cells}]}},
            "agents":[5,3,10],"daySteps":[{steps}],"fuelLimits":5,
            "players":10,"busyThreshold":1,"jammedThreshold":2,
            "spots":[{{"pos":0,"brand":0,"stocks":1}},{{"pos":15,"brand":1,"stocks":1}}]
        }}"#
        ))
        .and_then(|doc| crate::wire::parse_match_config(&doc))
        .unwrap();
        let mut roads = [0; 256];
        roads[11] = 2;
        SolverProblem::from_config(
            &cfg,
            &roads,
            None,
            &cfg.spot_stock,
            &Default::default(),
            &[1, 0, 0],
            &[5, 3, 10],
            &[5, 2, 1],
            1,
            0,
        )
    }

    fn solve_corridor(prob: &SolverProblem) -> SimTraceResult {
        let wait = crate::wire::make_emergency_wait_plan(3, prob.day_steps);
        let plan = improve(
            prob,
            &wait,
            &simulate_prob_trace(prob, &wait),
            Instant::now() + Duration::from_secs(3),
            1,
            2026,
        )
        .expect("joint route");
        simulate_prob_trace(prob, &plan)
    }

    #[test]
    fn covers_both_ends_with_two_services_in_one_tanker_tour() {
        let trace = solve_corridor(&corridor(28));
        assert!(trace.valid);
        assert_eq!(trace.daily_chains, 2);
        assert!(trace.agent_collected_spots[1].get(0));
        assert!(trace.agent_collected_spots[2].get(1));
        let refill = |patrol: usize| {
            (1..trace.trace_fuels.len())
                .find(|&tick| {
                    trace.trace_fuels[tick][patrol] > trace.trace_fuels[tick - 1][patrol]
                        && trace.trace_cells[tick][patrol] == trace.trace_cells[tick][0]
                })
                .expect("patrol was refueled")
        };
        assert!(refill(1) < refill(2));
        assert_eq!(trace.trace_cells[refill(2)][2], 11);
    }

    #[test]
    fn jammed_origin_travel_time_prevents_a_late_collection() {
        let trace = solve_corridor(&corridor(24));
        assert!(trace.valid);
        assert_eq!(trace.daily_chains, 1);
    }
}
