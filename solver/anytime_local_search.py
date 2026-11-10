"""
Phase 2 Anytime Local Search Engine for HEXUDON.
Exploits remaining idle CPU budget to optimize fleet VRP tours in-memory
via precomputed distance cache, 2-Opt edge swaps, unvisited spot insertions,
and cross-patrol load rebalancing with strict lexicographical monotonicity.
"""

import heapq
import math
import random
import time
from dataclasses import dataclass
from typing import Dict, List, Tuple, Set, Optional, Any
from core.map import GameMap
from core.terrain import TerrainType
from solver.pathfinding import find_shortest_path_a_star


@dataclass(frozen=True)
class PathEntry:
    steps: int
    fuel: int
    path: List[int]


def precompute_distance_matrix(
    game_map: GameMap,
    nodes: List[int],
    fuel_weight: float = 0.0,
) -> Dict[Tuple[int, int], PathEntry]:
    """
    Precomputes all-pairs shortest paths and step/fuel costs between
    patrol starting cells and Udon spots (K <= 33 nodes).
    Uses Single-Source Shortest Path (SSSP Dijkstra) with Origin Cell Cost rule per NAPROCK specifications
    and secondary fuel tie-breaking to prefer PLAIN (1 fuel) over CONGESTED ROAD (2 fuel).
    """
    matrix: Dict[Tuple[int, int], PathEntry] = {}
    node_set = list(dict.fromkeys(nodes))  # preserve order, eliminate duplicates
    target_set = set(node_set)
    w, h = game_map.width, game_map.height
    num_cells = w * h
    terrain = game_map.terrain_grid

    # Pre-cache movement costs and passable neighbors
    step_costs = [game_map.get_movement_cost(i).steps for i in range(num_cells)]
    fuel_costs = [game_map.get_movement_cost(i).fuel for i in range(num_cells)]
    neighbors_list = [
        [v for v in game_map.get_neighbors(i) if terrain[v] != TerrainType.POND]
        for i in range(num_cells)
    ]

    for u in node_set:
        matrix[(u, u)] = PathEntry(steps=0, fuel=0, path=[u])
        best_w = [999999.0] * num_cells
        dist = [999999] * num_cells
        fuel_cost = [999999] * num_cells
        parent = [-1] * num_cells
        settled_targets: Set[int] = set()

        best_w[u] = 0.0
        dist[u] = 0
        fuel_cost[u] = 0
        pq = [(0.0, 0, 0, u)]
        rem = len(target_set)

        while pq and rem > 0:
            w_c, d, f, curr = heapq.heappop(pq)
            if w_c > best_w[curr] or (w_c == best_w[curr] and (d > dist[curr] or (d == dist[curr] and f > fuel_cost[curr]))):
                continue
            if curr in target_set and curr not in settled_targets:
                settled_targets.add(curr)
                rem -= 1
                if rem == 0:
                    break

            cost_s = step_costs[curr]
            cost_f = fuel_costs[curr]
            cost_w = cost_s + fuel_weight * cost_f
            for v in neighbors_list[curr]:
                nw = w_c + cost_w
                nd = d + cost_s
                nf = f + cost_f
                if nw < best_w[v] or (nw == best_w[v] and (nd < dist[v] or (nd == dist[v] and nf < fuel_cost[v]))):
                    best_w[v] = nw
                    dist[v] = nd
                    fuel_cost[v] = nf
                    parent[v] = curr
                    heapq.heappush(pq, (nw, nd, nf, v))

        for v in node_set:
            if u == v:
                continue
            if parent[v] != -1:
                curr_node = v
                path = []
                while curr_node != -1:
                    path.append(curr_node)
                    curr_node = parent[curr_node]
                path.reverse()
                matrix[(u, v)] = PathEntry(steps=dist[v], fuel=fuel_cost[v], path=path)
            else:
                matrix[(u, v)] = PathEntry(steps=999999, fuel=999999, path=[])

    return matrix


def evaluate_tour_cost(
    tour: List[int],
    dist_matrix: Dict[Tuple[int, int], PathEntry],
) -> Tuple[int, int]:
    """
    Calculates (total_steps, total_fuel) for a tour [S_0, S_1, ..., S_m]
    in O(len(tour)) via precomputed table lookups.
    """
    if len(tour) <= 1:
        return 0, 0
    total_steps = 0
    total_fuel = 0
    for i in range(len(tour) - 1):
        entry = dist_matrix.get((tour[i], tour[i + 1]))
        if entry is None or entry.steps >= 999999:
            return 999999, 999999
        total_steps += entry.steps
        total_fuel += entry.fuel
    return total_steps, total_fuel


def reconstruct_plan_from_tour(
    agent_id: int,
    tour: List[int],
    dist_matrix: Dict[Tuple[int, int], PathEntry],
    game_map: GameMap,
    max_steps: int,
) -> List[Any]:
    """
    Expands a tour [S_0, S_1, ..., S_m] into a concrete list of AgentActions (MOVE).
    Terminates when step budget max_steps is exhausted or tour ends.
    """
    from core.agent import AgentAction, AgentActionType

    actions: List[AgentAction] = []
    if len(tour) <= 1:
        return actions

    rem_steps = max_steps
    curr_cell = tour[0]

    for next_spot in tour[1:]:
        entry = dist_matrix.get((curr_cell, next_spot))
        if entry is None or not entry.path:
            break

        path = entry.path
        can_complete_leg = True
        leg_actions: List[AgentAction] = []
        temp_rem = rem_steps

        for i in range(len(path) - 1):
            c_from = path[i]
            c_to = path[i + 1]
            cost = game_map.get_movement_cost(c_from).steps
            if temp_rem < cost:
                can_complete_leg = False
                break
            temp_rem -= cost
            leg_actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c_to))

        if not can_complete_leg:
            break

        actions.extend(leg_actions)
        rem_steps = temp_rem
        curr_cell = next_spot

    return actions


def is_strictly_better_score(
    cand_score: Tuple[int, int, int, int],
    base_score: Tuple[int, int, int, int],
) -> bool:
    """
    Strict lexicographical comparison:
    (all_time_chains, daily_unique_chains_sum, total_udons, -total_steps).
    """
    return cand_score > base_score


def is_rank_improvement(cand: Tuple, base: Tuple) -> bool:
    """
    The only comparison used to decide whether Phase 2 may overwrite Phase 1:
    official ranking tiers (all_time_chains, daily_chain_sum, udons). Steps and
    any further fields are ignored: they are not ranking criteria.
    """
    return tuple(cand[:3]) > tuple(base[:3])


def evaluate_team_score(plans, patrols, game_map, all_collected_chains, max_steps, refuels=None):
    """(all_time_chains, daily_chains, udons, -steps) of the patrols' plans, canonical simulator."""
    from core.agent import AgentActionType
    from core.simulator import simulate_day
    patrol_agents = {p.agent_id: p for p in patrols}
    sim_agents = dict(patrol_agents)
    if refuels:
        for r in refuels:
            sim_agents[r.agent_id] = r
    r = simulate_day(game_map, sim_agents, {a: plans.get(a, []) for a in sim_agents}, max_steps, strict=False)
    steps = 0
    for aid, acts in plans.items():
        cur = patrol_agents[aid].cell_id if aid in patrol_agents else None
        for act in acts if cur is not None else []:
            if act.action_type == AgentActionType.WAIT:
                steps += act.wait_steps
            else:
                steps += game_map.get_movement_cost(cur).steps
                cur = act.target_cell_id
    return (len(set(all_collected_chains) | r.chains), len(r.chains), r.udons, -steps)


INF_COST = 999999
DEFAULT_T0_SCALE = 4.0  # T0 = S * scale; tuned in Task 7 with tools/bench_phase2.py


def walk_tour(
    tour: List[int],
    dist_matrix: Dict[Tuple[int, int], PathEntry],
    spot_chain: Dict[int, int],
    left: Dict[int, int],
    seen: Set[int],
    chains: Optional[Set[int]] = None,
) -> Tuple[int, int, int]:
    """
    Walks a tour along its precomputed shortest paths. Every spot cell on the way
    (including intermediate cells) is collected on this patrol's first visit while
    stock remains, exactly like the step simulation. Mutates `left`, `seen`, `chains`.
    Returns (steps, fuel, udons); steps = fuel = INF_COST if a leg is unreachable.
    """
    steps = fuel = udons = 0
    for a, b in zip(tour, tour[1:]):
        entry = dist_matrix.get((a, b))
        if entry is None or entry.steps >= INF_COST:
            return INF_COST, INF_COST, udons
        steps += entry.steps
        fuel += entry.fuel
        for c in entry.path[1:]:
            if c in spot_chain and c not in seen and left.get(c, 0) > 0:
                seen.add(c)
                left[c] -= 1
                udons += 1
                if chains is not None:
                    chains.add(spot_chain[c])
    return steps, fuel, udons


def fast_team_score(
    tours: Dict[int, List[int]],
    patrol_fuels: Dict[int, int],
    pre_collected: Dict[int, Set[int]],
    dist_matrix: Dict[Tuple[int, int], PathEntry],
    spot_chain: Dict[int, int],
    stock: Dict[int, int],
    base_chains: Set[int],
    base_udons: int,
    all_collected_chains: Set[int],
    max_steps: int,
) -> Optional[Tuple[int, int, int, int]]:
    """
    Deepcopy-free team score (all_time_chains, daily_chains, udons, -steps).
    `stock`, `base_chains`, `base_udons` already include frozen patrols.
    Returns None if any tour exceeds max_steps or its patrol's current fuel.
    ponytail: mid-day refueling is ignored (conservative: accepted tours run without a
    tanker); patrols are resolved in id order for shared stock, not by arrival time.
    Upgrade path: tank reset at refuel rendezvous cells; time-ordered stock resolution.
    """
    left = dict(stock)
    chains = set(base_chains)
    udons = base_udons
    total_steps = 0
    for pid in sorted(tours):
        seen = set(pre_collected.get(pid, ()))
        steps, fuel, got = walk_tour(tours[pid], dist_matrix, spot_chain, left, seen, chains)
        step_limit = max_steps[pid] if isinstance(max_steps, dict) else max_steps
        if steps > step_limit or fuel > patrol_fuels[pid]:
            return None
        udons += got
        total_steps += steps
    return len(set(all_collected_chains) | chains), len(chains), udons, -total_steps


def try_insert_spot(
    tour: List[int],
    spot_cell: int,
    dist_matrix: Dict[Tuple[int, int], PathEntry],
    max_steps: int,
    max_fuel: int = 12,
) -> Optional[List[int]]:
    """
    Operator 1: Tests inserting an unvisited spot into a tour at all possible positions k.
    Selects the insertion position that yields minimal total step cost <= max_steps and <= max_fuel.
    """
    if spot_cell in tour:
        return None
    n = len(tour)
    if n == 0:
        return None
    base_steps, base_fuel = evaluate_tour_cost(tour, dist_matrix)
    if base_steps >= 999999:
        return None

    best_k: Optional[int] = None
    best_steps = 999999

    for k in range(1, n + 1):
        u = tour[k - 1]
        e1 = dist_matrix.get((u, spot_cell))
        if e1 is None or e1.steps >= 999999:
            continue
        if k < n:
            v = tour[k]
            e2 = dist_matrix.get((spot_cell, v))
            if e2 is None or e2.steps >= 999999:
                continue
            e_old = dist_matrix[(u, v)]
            steps = base_steps - e_old.steps + e1.steps + e2.steps
            fuel = base_fuel - e_old.fuel + e1.fuel + e2.fuel
        else:
            steps = base_steps + e1.steps
            fuel = base_fuel + e1.fuel
        if steps <= max_steps and fuel <= max_fuel and steps < best_steps:
            best_steps = steps
            best_k = k

    if best_k is None:
        return None
    return tour[:best_k] + [spot_cell] + tour[best_k:]


class AnytimeLocalSearchOptimizer:
    """
    Phase 2 Simulated Annealing over patrol tours (spec Part 1).
    - Deepcopy-free scoring via fast_team_score.
    - Patrols whose base tour needs mid-day refuel are frozen (kept verbatim).
    - Moves: insert, remove, replace 1-1, 2-opt segment reversal, relocate, cross 2-swap.
    - Exact lexicographic energy; best-ever tracked by tuple comparison.
    - Returns a plan only if the exact patrol simulation strictly improves
      (all_time, daily, udons); steps alone never justify an overwrite.
    """

    def __init__(
        self,
        game_map: GameMap,
        all_collected_chains: Set[int],
        dist_matrix: Dict[Tuple[int, int], PathEntry],
        t0_scale: Optional[float] = None,
        seed: int = 42,
        current_day: int = 1,
        match_days: int = 1,
        refuels: Optional[List[Any]] = None,
    ):
        self.game_map = game_map
        self.all_collected_chains = set(all_collected_chains)
        self.dist_matrix = dist_matrix
        self.t0_scale = DEFAULT_T0_SCALE if t0_scale is None else t0_scale
        self.seed = seed
        self.current_day = current_day
        self.match_days = match_days
        self.refuels = list(refuels) if refuels else []
        self.last_iterations = 0
        self.last_frozen_ids: Set[int] = set()
        self.last_splits: Dict[int, Tuple[int, int]] = {}

    def _seed_legs_from_actions(self, start_cell: int, acts: List[Any], max_steps: int) -> None:
        from core.agent import AgentActionType
        gm = self.game_map
        dm = self.dist_matrix
        c = start_cell
        leg_u = start_cell
        leg_path = [start_cell]
        leg_s = 0
        leg_f = 0
        has_wait = False
        for act in acts:
            if act.action_type == AgentActionType.WAIT:
                has_wait = True
            elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                cost = gm.get_movement_cost(c)
                leg_s += cost.steps
                leg_f += cost.fuel
                c = act.target_cell_id
                leg_path.append(c)
                if c in gm.spots:
                    if not has_wait and leg_u != c:
                        existing = dm.get((leg_u, c))
                        if (
                            existing is None
                            or existing.steps >= INF_COST
                            or (leg_f < existing.fuel and leg_s <= max_steps)
                            or (leg_s < existing.steps and leg_f <= existing.fuel)
                        ):
                            dm[(leg_u, c)] = PathEntry(steps=leg_s, fuel=leg_f, path=list(leg_path))
                    leg_u = c
                    leg_path = [c]
                    leg_s = 0
                    leg_f = 0
                    has_wait = False

    def _extract_refuel_splits(
        self,
        patrols: List[Any],
        base_plans: Dict[int, List[Any]],
        max_steps: int,
        spot_chain: Dict[int, int],
    ) -> Dict[int, Tuple[int, int, int, int, List[int]]]:
        from core.agent import AgentActionType
        if not self.refuels:
            return {}
        gm = self.game_map
        tanker_at: List[Set[int]] = [set() for _ in range(max_steps + 1)]
        for r in self.refuels:
            rc = r.cell_id
            rs = 0
            tanker_at[0].add(rc)
            for act in base_plans.get(r.agent_id, []):
                if rs >= max_steps:
                    break
                if act.action_type == AgentActionType.WAIT:
                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                    nxt_s = min(max_steps, rs + w_st)
                    for st in range(rs + 1, nxt_s + 1):
                        tanker_at[st].add(rc)
                    rs = nxt_s
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cst = gm.get_movement_cost(rc).steps
                    nxt_s = min(max_steps, rs + cst)
                    for st in range(rs + 1, min(max_steps, rs + cst - 1) + 1):
                        tanker_at[st].add(rc)
                    rc = act.target_cell_id
                    rs = nxt_s
                    tanker_at[rs].add(rc)
            for st in range(rs + 1, max_steps + 1):
                tanker_at[st].add(rc)

        splits: Dict[int, Tuple[int, int, int, int, List[int]]] = {}
        for p in patrols:
            acts = base_plans.get(p.agent_id, [])
            c = p.cell_id
            s = 0
            raw_f = p.fuel
            vis_cells: List[int] = []
            events = []
            for idx, act in enumerate(acts):
                if s >= max_steps:
                    break
                if act.action_type == AgentActionType.WAIT:
                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                    nxt_s = min(max_steps, s + w_st)
                    for st in range(s + 1, nxt_s + 1):
                        if c in tanker_at[st]:
                            if st == nxt_s:
                                events.append((idx + 1, 0, c, st, list(vis_cells), raw_f, True))
                            else:
                                events.append((idx, st - s, c, st, list(vis_cells), raw_f, True))
                    s = nxt_s
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cst = gm.get_movement_cost(c)
                    if s + cst.steps > max_steps:
                        break
                    s += cst.steps
                    raw_f -= cst.fuel
                    c = act.target_cell_id
                    if c in spot_chain and c not in vis_cells:
                        vis_cells.append(c)
                    if c in tanker_at[s]:
                        events.append((idx + 1, 0, c, s, list(vis_cells), raw_f, c in gm.spots))
            if not events:
                for st in range(max(1, s), max_steps + 1):
                    if c in tanker_at[st]:
                        events.append((len(acts), st - s, c, st, list(vis_cells), raw_f, True))
                        break

            valid_evs = [
                ev for ev in events
                if ev[5] >= 0 and ev[3] + 4 <= max_steps and (ev[5] - raw_f) <= p.max_fuel
            ]
            if valid_evs and (
                raw_f < 0
                or (p.fuel <= max(5, int(p.max_fuel * 0.45)) and valid_evs[0][3] <= int(max_steps * 0.65))
            ):
                spot_evs = [ev for ev in valid_evs if ev[6]]
                chosen = spot_evs[-1] if spot_evs else valid_evs[-1]
                splits[p.agent_id] = chosen[:5]
        return splits

    def _extract_tours_from_base_plans(
        self,
        patrols: List[Any],
        base_plans: Dict[int, List[Any]],
    ) -> Dict[int, List[int]]:
        from core.agent import AgentActionType
        tours: Dict[int, List[int]] = {}
        for p in patrols:
            tour = [p.cell_id]
            if p.agent_id in base_plans:
                for act in base_plans[p.agent_id]:
                    if act.action_type == AgentActionType.MOVE and act.target_cell_id in self.game_map.spots:
                        if act.target_cell_id not in tour:
                            tour.append(act.target_cell_id)
            tours[p.agent_id] = tour
        return tours

    def optimize(
        self,
        patrols: List[Any],
        base_plans: Dict[int, List[Any]],
        max_steps: int,
        deadline: float,
        stop_event: Optional[Any] = None,
    ) -> Optional[Dict[int, List[Any]]]:
        self.last_iterations = 0
        self.last_frozen_ids = set()
        self.last_splits = {}
        try:
            return self._anneal(patrols, base_plans, max_steps, deadline, stop_event)
        except Exception:
            return None

    def _anneal(self, patrols, base_plans, max_steps, deadline, stop_event):
        from core.agent import AgentAction, AgentActionType
        gm = self.game_map
        dm = self.dist_matrix
        spot_chain = {c: s.chain_id for c, s in gm.spots.items() if s.current_stock > 0}
        stock0 = {c: gm.spots[c].current_stock for c in spot_chain}
        cell_of_spot = {s.spot_id: c for c, s in gm.spots.items()}
        patrol_by_id = {p.agent_id: p for p in patrols}
        fuels = {p.agent_id: p.fuel for p in patrols}
        step_budgets = {p.agent_id: max_steps for p in patrols}
        pre = {
            p.agent_id: {cell_of_spot[sid] for sid in p.daily_collected_spots if sid in cell_of_spot}
            for p in patrols
        }
        for p in patrols:
            self._seed_legs_from_actions(p.cell_id, base_plans.get(p.agent_id, []), max_steps)

        tours = self._extract_tours_from_base_plans(patrols, base_plans)
        splits = self._extract_refuel_splits(patrols, base_plans, max_steps, spot_chain)
        prefix_plans: Dict[int, List[Any]] = {}

        left = dict(stock0)
        base_chains: Set[int] = set()
        base_udons = 0

        for pid, (act_idx, extra_w, refuel_cell, meet_s, pre_v) in sorted(splits.items()):
            acts = base_plans.get(pid, [])
            if (refuel_cell, refuel_cell) not in dm:
                dm.update(precompute_distance_matrix(gm, [refuel_cell] + list(gm.spots.keys())))
            self._seed_legs_from_actions(refuel_cell, acts[act_idx:], max_steps - meet_s)
            prefix_plans[pid] = list(acts[:act_idx]) + (
                [AgentAction(AgentActionType.WAIT, wait_steps=extra_w)] if extra_w > 0 else []
            )
            step_budgets[pid] = max_steps - meet_s
            fuels[pid] = patrol_by_id[pid].max_fuel
            for sc in pre_v:
                if sc in spot_chain and sc not in pre[pid] and left.get(sc, 0) > 0:
                    pre[pid].add(sc)
                    left[sc] -= 1
                    base_udons += 1
                    base_chains.add(spot_chain[sc])
            post_tour = [refuel_cell]
            for act in acts[act_idx:]:
                if act.action_type == AgentActionType.MOVE and act.target_cell_id in gm.spots:
                    if act.target_cell_id not in post_tour and act.target_cell_id not in pre[pid]:
                        post_tour.append(act.target_cell_id)
            tours[pid] = post_tour

        # Seeding: a patrol whose tour is still infeasible is frozen.
        frozen: Set[int] = set()
        for pid, t in tours.items():
            steps, fuel, _ = walk_tour(t, dm, spot_chain, dict(left), set(pre[pid]))
            if steps > step_budgets[pid] or fuel > fuels[pid]:
                frozen.add(pid)
                prefix_plans.pop(pid, None)
        self.last_frozen_ids = frozen
        self.last_splits = {pid: (splits[pid][2], splits[pid][3]) for pid in prefix_plans}
        for pid in sorted(frozen):
            base_udons += walk_tour(tours[pid], dm, spot_chain, left, set(pre[pid]), base_chains)[2]
        cur = {pid: list(t) for pid, t in tours.items() if pid not in frozen}
        if not cur:
            return None

        conserve = self.current_day < self.match_days
        use_fuel_tier = conserve and any(p.max_fuel >= 20 for p in patrols)
        leg_spots = {
            pair: tuple(c for c in e.path[1:] if c in spot_chain)
            for pair, e in dm.items()
            if e.steps < INF_COST
        }
        sorted_pids = sorted(cur)
        all_coll = set(self.all_collected_chains)

        def score(ts):
            sim_left = dict(left)
            chains = set(base_chains)
            udons = base_udons
            total_steps = 0
            rem_fuel = 0
            for pid in sorted_pids:
                t = ts[pid]
                seen = set(pre[pid])
                steps = fuel = 0
                for i in range(len(t) - 1):
                    pair = (t[i], t[i + 1])
                    entry = dm.get(pair)
                    if entry is None or entry.steps >= INF_COST:
                        return None
                    steps += entry.steps
                    fuel += entry.fuel
                    for c in leg_spots[pair]:
                        if c not in seen and sim_left[c] > 0:
                            seen.add(c)
                            sim_left[c] -= 1
                            udons += 1
                            chains.add(spot_chain[c])
                if steps > step_budgets[pid] or fuel > fuels[pid]:
                    return None
                total_steps += steps
                if use_fuel_tier:
                    rem_fuel += fuels[pid] - fuel
            return (len(all_coll | chains), len(chains), rem_fuel, udons, -total_steps)

        cur_score = score(cur)
        if cur_score is None:
            return None
        start_score = cur_score

        def build_cheapest_insertion(seed_tours):
            ts = {pid: list(t) for pid, t in seed_tours.items()}
            sim_left = dict(left)
            covered = set(base_chains)
            for pid in sorted(ts):
                walk_tour(ts[pid], dm, spot_chain, sim_left, set(pre[pid]), covered)
            cur_costs = {pid: evaluate_tour_cost(ts[pid], dm) for pid in ts}
            while True:
                best_cand = None
                best_cost = INF_COST
                for c, cid in spot_chain.items():
                    if cid in covered or sim_left.get(c, 0) <= 0:
                        continue
                    for pid, t in ts.items():
                        if c in t or c in pre[pid]:
                            continue
                        new_t = try_insert_spot(t, c, dm, step_budgets[pid], fuels[pid])
                        if new_t is not None:
                            ns, nf = evaluate_tour_cost(new_t, dm)
                            os, of = cur_costs[pid]
                            df = nf - of
                            ds = ns - os
                            marginal = (df * 3 + ds) if use_fuel_tier else (ds * 2 + df)
                            if marginal < best_cost:
                                best_cost = marginal
                                best_cand = (pid, c, new_t, ns, nf)
                if best_cand is None:
                    break
                b_pid, b_c, b_tour, b_s, b_f = best_cand
                ts[b_pid] = b_tour
                cur_costs[b_pid] = (b_s, b_f)
                sim_left = dict(left)
                covered = set(base_chains)
                for qid in sorted(ts):
                    walk_tour(ts[qid], dm, spot_chain, sim_left, set(pre[qid]), covered)
            return ts

        if gm.width <= 16 and len({s.chain_id for s in gm.spots.values()}) <= 10:
            for seed_cand in (
                build_cheapest_insertion(cur),
                build_cheapest_insertion({pid: [t[0]] for pid, t in cur.items()}),
            ):
                sc_seed = score(seed_cand)
                if sc_seed is not None and sc_seed > cur_score:
                    cur, cur_score = seed_cand, sc_seed

        # Exact lexicographic energy: each lower tier < one unit of the tier above.
        C = len({s.chain_id for s in gm.spots.values()}) + 1
        H = (sum(fuels.values()) + 1) if use_fuel_tier else 1
        U = sum(stock0.values()) + 1
        S = len(cur) * max_steps + 1

        def energy(sc):
            a, d, h, u, neg_steps = sc
            if use_fuel_tier:
                return (a * C + d) * (4 * S) + h * 4 + u * 2 + neg_steps
            return (a * C + d) * (4 * S) + u * max(2, S // 8) + neg_steps

        cur_E = energy(cur_score)
        best, best_score = cur, cur_score
        t0 = max(1.0, S * self.t0_scale)
        t1 = 1.0
        rng = random.Random(self.seed)
        pool = list(spot_chain)
        pids = sorted(cur)
        n_c = C - 1
        if n_c <= 10:
            default_mi = 9100
        elif n_c <= 12:
            default_mi = 8200
        elif n_c <= 18:
            default_mi = 16000 if self.match_days <= 5 else 10700
        else:
            default_mi = 10800 if self.match_days <= 5 else 10300
        max_iters = getattr(self, "max_iters", default_mi)
        it = 0
        stag = 0
        while it < max_iters:
            if time.perf_counter() >= deadline or (stop_event is not None and stop_event.is_set()):
                break
            it += 1
            if it % 256 == 0:
                time.sleep(0)  # yield the GIL to the HTTP thread
            cand = self._neighbor(cur, pids, pool, rng, step_budgets, fuels)
            if cand is None:
                continue
            sc = score(cand)
            if sc is None:
                continue
            d_e = energy(sc) - cur_E
            temp = t0 * (t1 / t0) ** (it / max_iters)
            if d_e >= 0 or rng.random() < math.exp(d_e / temp):
                cur, cur_score, cur_E = cand, sc, cur_E + d_e
                if sc > best_score:
                    best, best_score = cand, sc
                    stag = 0
                else:
                    stag += 1
            else:
                stag += 1
            if stag >= 3500:
                cur = {pid: list(t) for pid, t in best.items()}
                cur_score = best_score
                cur_E = energy(best_score)
                stag = 0
        self.last_iterations = it

        if best_score[:4] <= start_score[:4]:
            return None
        if not is_rank_improvement((best_score[0], best_score[1], best_score[3]),
                                   (start_score[0], start_score[1], start_score[3])):
            return None
        cand_plans = {
            pid: prefix_plans.get(pid, []) + reconstruct_plan_from_tour(pid, t, dm, gm, step_budgets[pid])
            for pid, t in best.items()
        }
        merged = {pid: list(base_plans.get(pid, [])) for pid in frozen}
        for r in self.refuels:
            merged[r.agent_id] = list(base_plans.get(r.agent_id, []))
        merged.update(cand_plans)
        exact_cand = evaluate_team_score(merged, patrols, gm, self.all_collected_chains, max_steps, refuels=self.refuels)
        exact_base = evaluate_team_score(base_plans, patrols, gm, self.all_collected_chains, max_steps, refuels=self.refuels)
        if not is_rank_improvement(exact_cand, exact_base):
            return None
        return cand_plans

    def _neighbor(self, cur, pids, pool, rng, max_steps, fuels):
        dm = self.dist_matrix
        ts = {pid: list(t) for pid, t in cur.items()}
        pid = rng.choice(pids)
        t = ts[pid]
        sb_pid = max_steps[pid] if isinstance(max_steps, dict) else max_steps
        op = rng.randrange(6)
        if op == 0:  # insert
            free = [c for c in pool if c not in t]
            if not free:
                return None
            new = try_insert_spot(t, rng.choice(free), dm, sb_pid, fuels[pid])
            if new is None:
                return None
            ts[pid] = new
        elif op == 1:  # remove
            if len(t) < 2:
                return None
            del t[rng.randrange(1, len(t))]
        elif op == 2:  # replace 1-1
            free = [c for c in pool if c not in t]
            if len(t) < 2 or not free:
                return None
            t[rng.randrange(1, len(t))] = rng.choice(free)
        elif op == 3:  # 2-opt segment reversal
            if len(t) < 4:
                return None
            i, j = sorted(rng.sample(range(1, len(t)), 2))
            t[i:j + 1] = t[i:j + 1][::-1]
        elif op == 4:  # relocate one spot to another patrol
            if len(pids) < 2 or len(t) < 2:
                return None
            other = rng.choice([q for q in pids if q != pid])
            c = t.pop(rng.randrange(1, len(t)))
            if c in ts[other]:
                return None
            sb_other = max_steps[other] if isinstance(max_steps, dict) else max_steps
            new = try_insert_spot(ts[other], c, dm, sb_other, fuels[other])
            if new is None:
                return None
            ts[other] = new
        else:  # cross 2-swap
            if len(pids) < 2:
                return None
            other = rng.choice([q for q in pids if q != pid])
            u = ts[other]
            if len(t) < 2 or len(u) < 2:
                return None
            i, j = rng.randrange(1, len(t)), rng.randrange(1, len(u))
            if t[i] in u or u[j] in t:
                return None
            t[i], u[j] = u[j], t[i]
        return ts
