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
    spots_set = set(game_map.spots.keys())

    for u in node_set:
        matrix[(u, u)] = PathEntry(steps=0, fuel=0, path=[u])
        best_key = [(999999.0, 999999, 999999, 0)] * num_cells
        dist = [999999] * num_cells
        fuel_cost = [999999] * num_cells
        parent = [-1] * num_cells
        settled_targets: Set[int] = set()

        best_key[u] = (0.0, 0, 0, 0)
        dist[u] = 0
        fuel_cost[u] = 0
        pq = [(0.0, 0, 0, 0, u)]
        rem = len(target_set)

        while pq and rem > 0:
            w_c, d, f, neg_p, curr = heapq.heappop(pq)
            if (w_c, d, f, neg_p) > best_key[curr]:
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
                cand_p = -neg_p + (1 if curr in spots_set and curr != u else 0)
                cand = (nw, nd, nf, -cand_p)
                if cand < best_key[v]:
                    best_key[v] = cand
                    dist[v] = nd
                    fuel_cost[v] = nf
                    parent[v] = curr
                    heapq.heappush(pq, (nw, nd, nf, -cand_p, v))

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
    alt_matrix: Optional[Dict[Tuple[int, int], PathEntry]] = None,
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
        elif alt_matrix is not None and steps <= max_steps and fuel > max_fuel:
            cand_t = tour[:k] + [spot_cell] + tour[k:]
            alt_s = alt_f = 0
            ok = True
            for a, b in zip(cand_t, cand_t[1:]):
                ea = alt_matrix.get((a, b)) or dist_matrix.get((a, b))
                if ea is None or ea.steps >= 999999:
                    ok = False
                    break
                alt_s += ea.steps
                alt_f += ea.fuel
            if ok and alt_s <= max_steps and alt_f <= max_fuel and alt_s < best_steps:
                best_steps = alt_s
                best_k = k

    if best_k is None:
        return None
    return tour[:best_k] + [spot_cell] + tour[best_k:]


def build_refuel_locked_prefixes(
    game_map: GameMap,
    refuels: List[Any],
    base_plans: Dict[int, List[Any]],
    last_splits: Dict[int, Tuple[int, int]],
    max_steps: int,
    split_checkpoints: Optional[Dict[int, List[Tuple[int, int]]]] = None,
) -> Dict[int, Tuple[List[Any], int, int, Set[int]]]:
    """
    Reconstructs locked prefix trajectories for refuel tankers up to the latest
    rendezvous step needed by split patrols (preserving all earlier refuels along
    each tanker's trajectory up to target_step).
    """
    from core.agent import AgentAction, AgentActionType

    if not refuels or not last_splits:
        return {}

    locked_prefixes: Dict[int, Tuple[List[Any], int, int, Set[int]]] = {}
    for r in refuels:
        rc = r.cell_id
        rs = 0
        r_acts = base_plans.get(r.agent_id, [])
        matched_pids: Set[int] = set()
        target_cell = r.cell_id
        target_step = 0
        step_cell = {0: rc}
        for act in r_acts:
            if rs >= max_steps:
                break
            if act.action_type == AgentActionType.WAIT:
                w_st = act.wait_steps if act.wait_steps > 0 else 1
                nxt_s = min(max_steps, rs + w_st)
                for st in range(rs + 1, nxt_s + 1):
                    step_cell[st] = rc
                rs = nxt_s
            elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                cst = game_map.get_movement_cost(rc).steps
                nxt_s = min(max_steps, rs + cst)
                for st in range(rs + 1, min(max_steps, rs + cst - 1) + 1):
                    step_cell[st] = rc
                rc = act.target_cell_id
                rs = nxt_s
                step_cell[rs] = rc
        for st in range(rs + 1, max_steps + 1):
            step_cell[st] = rc

        for pid, (ref_c, meet_s) in last_splits.items():
            checkpoints = (
                split_checkpoints.get(pid, [(ref_c, meet_s)])
                if split_checkpoints
                else [(ref_c, meet_s)]
            )
            for chk_c, chk_s in checkpoints:
                if step_cell.get(chk_s) == chk_c:
                    matched_pids.add(pid)
                    if chk_s >= target_step:
                        target_step = chk_s
                        target_cell = chk_c

        if matched_pids:
            pref_acts = []
            cur_c = r.cell_id
            cur_s = 0
            for act in r_acts:
                if cur_s >= target_step:
                    break
                if act.action_type == AgentActionType.WAIT:
                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                    take = min(w_st, target_step - cur_s)
                    pref_acts.append(AgentAction(AgentActionType.WAIT, wait_steps=take))
                    cur_s += take
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cst = game_map.get_movement_cost(cur_c).steps
                    if cur_s + cst <= target_step:
                        pref_acts.append(act)
                        cur_s += cst
                        cur_c = act.target_cell_id
                    else:
                        break
            if cur_s < target_step:
                pref_acts.append(AgentAction(AgentActionType.WAIT, wait_steps=target_step - cur_s))
                cur_s = target_step
            locked_prefixes[r.agent_id] = (pref_acts, target_cell, target_step, matched_pids)

    return locked_prefixes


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
        self.last_locked_prefixes: Dict[int, Tuple[List[Any], int, int, Set[int]]] = {}
        self._last_split_checkpoints: Dict[int, List[Tuple[int, int]]] = {}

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
        split_checkpoints: Dict[int, List[Tuple[int, int]]] = {}
        for p in patrols:
            acts = base_plans.get(p.agent_id, [])
            c = p.cell_id
            s = 0
            unassisted_f = p.fuel
            sim_f = p.fuel
            cum_fuel = 0
            vis_cells: List[int] = []
            events = []
            all_refs: List[Tuple[int, int]] = []
            for idx, act in enumerate(acts):
                if s >= max_steps:
                    break
                if act.action_type == AgentActionType.WAIT:
                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                    nxt_s = min(max_steps, s + w_st)
                    for st in range(s + 1, nxt_s + 1):
                        if c in tanker_at[st]:
                            if st == nxt_s:
                                events.append((idx + 1, 0, c, st, list(vis_cells), sim_f, True, cum_fuel))
                            else:
                                events.append((idx, st - s, c, st, list(vis_cells), sim_f, True, cum_fuel))
                            all_refs.append((c, st))
                            sim_f = p.max_fuel
                    s = nxt_s
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cst = gm.get_movement_cost(c)
                    if s + cst.steps > max_steps:
                        break
                    unassisted_f -= cst.fuel
                    sim_f -= cst.fuel
                    cum_fuel += cst.fuel
                    if sim_f < 0:
                        break
                    for st in range(s + 1, s + cst.steps):
                        if c in tanker_at[st]:
                            all_refs.append((c, st))
                            sim_f = p.max_fuel
                    s += cst.steps
                    c = act.target_cell_id
                    if c in spot_chain and c not in vis_cells:
                        vis_cells.append(c)
                    if c in tanker_at[s]:
                        events.append((idx + 1, 0, c, s, list(vis_cells), sim_f, c in gm.spots, cum_fuel))
                        all_refs.append((c, s))
                        sim_f = p.max_fuel
            if not events and sim_f >= 0:
                for st in range(max(1, s), max_steps + 1):
                    if c in tanker_at[st]:
                        events.append((len(acts), st - s, c, st, list(vis_cells), sim_f, True, cum_fuel))
                        all_refs.append((c, st))
                        sim_f = p.max_fuel
                        break

            valid_evs = [
                ev for ev in events
                if ev[5] >= 0 and ev[3] + 4 <= max_steps
            ]
            if valid_evs and (
                unassisted_f < max(4, int(p.max_fuel * 0.12))
                or (
                    p.fuel <= max(5, int(p.max_fuel * 0.45))
                    and valid_evs[0][3] <= int(max_steps * 0.55)
                    and min(max_steps - valid_evs[0][3], p.max_fuel) > p.fuel
                )
            ):
                within_tank = [ev for ev in valid_evs if (cum_fuel - ev[7]) <= p.max_fuel]
                if within_tank:
                    early_wt = [ev for ev in within_tank if ev[3] <= int(max_steps * 0.65)]
                    cand_evs = early_wt if early_wt else within_tank
                    spot_evs = [ev for ev in cand_evs if ev[6]]
                    chosen = spot_evs[0] if spot_evs else cand_evs[0]
                else:
                    spot_evs = [ev for ev in valid_evs if ev[6]]
                    chosen = spot_evs[-1] if spot_evs else valid_evs[-1]
                splits[p.agent_id] = chosen[:5]
                split_checkpoints[p.agent_id] = [rc_st for rc_st in all_refs if rc_st[1] <= chosen[3]]
        self._last_split_checkpoints = split_checkpoints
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
        self.last_locked_prefixes = {}
        self._last_split_checkpoints = {}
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

        # Account for t=1 collection when a patrol starts the day standing on an Udon spot
        for p in sorted(patrols, key=lambda x: x.agent_id):
            pid = p.agent_id
            c0 = p.cell_id
            if c0 in spot_chain and c0 not in pre[pid] and left.get(c0, 0) > 0:
                c0_steps = gm.get_movement_cost(c0).steps
                if pid in splits:
                    acts0 = base_plans.get(pid, [])
                    if c0_steps >= 2 or (acts0 and acts0[0].action_type == AgentActionType.WAIT):
                        pre[pid].add(c0)
                        left[c0] -= 1
                        base_udons += 1
                        base_chains.add(spot_chain[c0])
                elif c0_steps >= 2 and max_steps >= 1:
                    pre[pid].add(c0)
                    left[c0] -= 1
                    base_udons += 1
                    base_chains.add(spot_chain[c0])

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

        conserve = self.current_day < self.match_days
        tight_fuel = conserve and max_steps <= 64
        has_hetero = TerrainType.ROAD in gm.terrain_grid or TerrainType.MOUNTAIN in gm.terrain_grid
        fuel_dm: Optional[Dict[Tuple[int, int], PathEntry]] = None
        if has_hetero:
            all_dm_nodes = list({u for u, v in dm if u == v} | set(gm.spots.keys()))
            fuel_dm = precompute_distance_matrix(gm, all_dm_nodes, fuel_weight=2.5)

        def _tour_feasible_with_alt(t_seq: List[int], sb: int, fb: int) -> bool:
            sd, fd = evaluate_tour_cost(t_seq, dm)
            if sd < INF_COST and sd <= sb and fd <= fb:
                return True
            if fuel_dm is None or sd >= INF_COST or sd > sb:
                return False
            swaps_t = []
            for idx_l in range(len(t_seq) - 1):
                u, v = t_seq[idx_l], t_seq[idx_l + 1]
                e = dm[(u, v)]
                ef = fuel_dm.get((u, v))
                if ef is not None and ef.steps < INF_COST and ef.fuel < e.fuel and sd + (ef.steps - e.steps) <= sb:
                    swaps_t.append(((ef.steps - e.steps) / (e.fuel - ef.fuel), e.fuel - ef.fuel, ef.steps - e.steps))
            swaps_t.sort(key=lambda x: x[0])
            cs, cf = sd, fd
            for _, df_s, ds_s in swaps_t:
                if cf <= fb:
                    break
                if cs + ds_s <= sb:
                    cs += ds_s
                    cf -= df_s
            return cf <= fb

        # Seeding: a patrol whose tour is infeasible even with fuel_dm leg swaps is frozen.
        frozen: Set[int] = set()
        need_init_alt = False
        for pid, t in tours.items():
            steps, fuel, _ = walk_tour(t, dm, spot_chain, dict(left), set(pre[pid]))
            if steps > step_budgets[pid] or fuel > fuels[pid]:
                if (max_steps > 64 or self.current_day >= self.match_days - 1) and _tour_feasible_with_alt(t, step_budgets[pid], fuels[pid]):
                    need_init_alt = True
                    continue
                frozen.add(pid)
                prefix_plans.pop(pid, None)
        self.last_frozen_ids = frozen
        self.last_splits = {pid: (splits[pid][2], splits[pid][3]) for pid in prefix_plans if pid in splits}
        for pid in sorted(frozen):
            base_udons += walk_tour(tours[pid], dm, spot_chain, left, set(pre[pid]), base_chains)[2]
        cur = {pid: list(t) for pid, t in tours.items() if pid not in frozen}
        if not cur:
            return None
        chain_spots: Dict[int, List[int]] = {}
        for c, cid in spot_chain.items():
            chain_spots.setdefault(cid, []).append(c)

        leg_spots = {
            pair: tuple(c for c in e.path[1:] if c in spot_chain)
            for pair, e in dm.items()
            if e.steps < INF_COST
        }
        leg_spots_f = (
            {
                pair: tuple(c for c in e.path[1:] if c in spot_chain)
                for pair, e in fuel_dm.items()
                if e.steps < INF_COST
            }
            if fuel_dm is not None
            else {}
        )
        sorted_pids = sorted(cur)
        all_coll = set(self.all_collected_chains)
        rem_days = max(1, self.match_days - self.current_day)
        strict_conserve_all = (
            conserve
            and max_steps <= 64
            and self.current_day < self.match_days - 1
            and all(patrol_by_id[pid].max_fuel <= 120 for pid in sorted_pids)
        )
        floor_f: Dict[int, int] = {}
        for pid in sorted_pids:
            if not conserve:
                floor_f[pid] = 0
            elif max_steps <= 64 and self.current_day < self.match_days - 1 and patrol_by_id[pid].max_fuel <= 120:
                floor_f[pid] = fuels[pid]
            elif self.refuels:
                floor_f[pid] = (
                    min(fuels[pid] // 4, max(6, min(18, int(patrol_by_id[pid].max_fuel * 0.10))))
                    if patrol_by_id[pid].max_fuel <= 120
                    else max(12, int(patrol_by_id[pid].max_fuel * 0.15))
                )
            else:
                floor_f[pid] = max(0, fuels[pid] - max(6, fuels[pid] // (rem_days + 1)))

        def score(ts, allow_alt: bool = False):
            sim_left = dict(left)
            chains = set(base_chains)
            udons = base_udons
            total_steps = 0
            safe_fuel = 0
            excess_fuel = 0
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
                if steps > step_budgets[pid]:
                    return None
                target_f = fuels[pid] - floor_f[pid] if (allow_alt and fuel_dm is not None) else fuels[pid]
                if fuel <= target_f:
                    for i in range(len(t) - 1):
                        for c in leg_spots[(t[i], t[i + 1])]:
                            if c not in seen and sim_left[c] > 0:
                                seen.add(c)
                                sim_left[c] -= 1
                                udons += 1
                                chains.add(spot_chain[c])
                elif allow_alt and fuel_dm is not None:
                    entries = [(t[i], t[i + 1], dm[(t[i], t[i + 1])], False) for i in range(len(t) - 1)]
                    swaps = []
                    for idx_l, (u, v, e, _) in enumerate(entries):
                        ef = fuel_dm.get((u, v))
                        if ef is not None and ef.steps < INF_COST and ef.fuel < e.fuel and steps + (ef.steps - e.steps) <= step_budgets[pid]:
                            swaps.append(((ef.steps - e.steps) / (e.fuel - ef.fuel), idx_l, u, v, e, ef))
                    swaps.sort(key=lambda x: x[0])
                    for _, idx_l, u, v, e, ef in swaps:
                        if fuel <= target_f:
                            break
                        ds = ef.steps - e.steps
                        if steps + ds <= step_budgets[pid]:
                            entries[idx_l] = (u, v, ef, True)
                            steps += ds
                            fuel -= (e.fuel - ef.fuel)
                    if fuel > fuels[pid]:
                        return None
                    for u, v, _, is_f in entries:
                        for c in (leg_spots_f[(u, v)] if is_f else leg_spots[(u, v)]):
                            if c not in seen and sim_left[c] > 0:
                                seen.add(c)
                                sim_left[c] -= 1
                                udons += 1
                                chains.add(spot_chain[c])
                else:
                    return None
                total_steps += steps
                rem_pid = fuels[pid] - fuel
                fl_p = floor_f[pid]
                if rem_pid <= fl_p:
                    safe_fuel += rem_pid
                else:
                    safe_fuel += fl_p
                    excess_fuel += rem_pid - fl_p
            return (len(all_coll | chains), len(chains), safe_fuel, udons, excess_fuel, -total_steps)

        cur_score = score(cur, allow_alt=need_init_alt)
        if cur_score is None and fuel_dm is not None and (max_steps > 64 or self.current_day >= self.match_days - 1):
            cur_score = score(cur, allow_alt=True)
            need_init_alt = True
        if cur_score is None:
            return None
        start_score = cur_score

        def build_cheapest_insertion(seed_tours, allow_alt: bool = False, rng_tie: Optional[random.Random] = None):
            ts = {pid: list(t) for pid, t in seed_tours.items()}
            sim_left = dict(left)
            covered = set(base_chains)
            for pid in sorted(ts):
                walk_tour(ts[pid], dm, spot_chain, sim_left, set(pre[pid]), covered)
            cur_costs = {pid: evaluate_tour_cost(ts[pid], dm) for pid in ts}
            alt_m = fuel_dm if allow_alt else None
            # Stage A: Cover all reachable uncovered chains first
            while True:
                best_cand = None
                best_cost = float(INF_COST)
                for c, cid in spot_chain.items():
                    if cid in covered or sim_left.get(c, 0) <= 0:
                        continue
                    bonus = -10000.0 if (allow_alt and cid not in all_coll) else 0.0
                    for pid, t in ts.items():
                        if c in t or c in pre[pid]:
                            continue
                        new_t = try_insert_spot(t, c, dm, step_budgets[pid], fuels[pid], alt_matrix=alt_m)
                        if new_t is not None:
                            ns, nf = evaluate_tour_cost(new_t, dm)
                            if nf > fuels[pid] and alt_m is not None:
                                ns, nf = evaluate_tour_cost(new_t, alt_m)
                            os, of = cur_costs[pid]
                            df = nf - of
                            ds = ns - os
                            jit = rng_tie.uniform(0.0, 1.5) if rng_tie is not None else 0.0
                            marginal = bonus + ((df * 3 + ds) if tight_fuel else (ds * 2 + df)) + jit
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
                    walk_tour(ts[qid], alt_m or dm, spot_chain, sim_left, set(pre[qid]), covered)

            if strict_conserve_all:
                return ts

            # Stage B: Fast multi-patrol stock sweep for Criterion 3 Udons respecting floor_f
            sim_left = dict(left)
            seen_p: Dict[int, Set[int]] = {}
            p_mat: Dict[int, Any] = {}
            p_legs: Dict[int, Any] = {}
            p_cost: Dict[int, Tuple[int, int]] = {}
            max_f_b = {pid: max(0, fuels[pid] - floor_f[pid]) for pid in ts}
            for pid in sorted(ts):
                sn = set(pre[pid])
                s_d, f_d = evaluate_tour_cost(ts[pid], dm)
                use_f = allow_alt and alt_m is not None and (
                    f_d > max_f_b[pid]
                    or (fuels[pid] <= 120 and step_budgets[pid] > int(max_f_b[pid] * 0.58))
                )
                mat_p = alt_m if use_f else dm
                lgs_p = leg_spots_f if use_f else leg_spots
                if use_f:
                    s_f, f_f = evaluate_tour_cost(ts[pid], mat_p)
                    if s_f <= step_budgets[pid] and f_f <= f_d:
                        s_d, f_d = s_f, f_f
                    else:
                        mat_p = dm
                        lgs_p = leg_spots
                t_p = ts[pid]
                for i in range(len(t_p) - 1):
                    for sc_c in lgs_p.get((t_p[i], t_p[i + 1]), ()):
                        if sc_c not in sn and sim_left.get(sc_c, 0) > 0:
                            sn.add(sc_c)
                            sim_left[sc_c] -= 1
                seen_p[pid] = sn
                p_mat[pid] = mat_p
                p_legs[pid] = lgs_p
                p_cost[pid] = (s_d, f_d)

            def _best_stage_b_for_patrol(pid: int):
                os, of = p_cost[pid]
                rem_s = step_budgets[pid] - os
                rem_f = max_f_b[pid] - of
                t = ts[pid]
                n = len(t)
                if n == 0 or rem_s <= 0:
                    return None
                if rem_f < 0 and allow_alt and alt_m is not None and p_mat[pid] is dm:
                    s_f, f_f = evaluate_tour_cost(t, alt_m)
                    if s_f <= step_budgets[pid] and f_f < of:
                        p_mat[pid] = alt_m
                        p_legs[pid] = leg_spots_f
                        p_cost[pid] = (s_f, f_f)
                        os, of = s_f, f_f
                        rem_s = step_budgets[pid] - os
                        rem_f = max_f_b[pid] - of
                if rem_f < 0:
                    return None
                mat_p = p_mat[pid]
                sn = seen_p[pid]
                fuel_tight_p = (rem_s > rem_f) if fuels[pid] > 120 else (rem_s > int(rem_f * 0.58))
                best_p = None
                best_m = float(INF_COST)
                for c in spot_chain:
                    if sim_left.get(c, 0) <= 0 or c in sn or c in t:
                        continue
                    best_k = None
                    best_c_m = INF_COST
                    best_ds = best_df = 0
                    for k in range(1, n + 1):
                        u = t[k - 1]
                        e1 = mat_p.get((u, c))
                        if e1 is None or e1.steps >= INF_COST:
                            continue
                        if k < n:
                            v = t[k]
                            e2 = mat_p.get((c, v))
                            if e2 is None or e2.steps >= INF_COST:
                                continue
                            e_old = mat_p[(u, v)]
                            ds = e1.steps + e2.steps - e_old.steps
                            df = e1.fuel + e2.fuel - e_old.fuel
                        else:
                            ds = e1.steps
                            df = e1.fuel
                        if ds <= rem_s and df <= rem_f:
                            cm = (df * 3 + ds) if fuel_tight_p else (ds * 2 + df)
                            if cm < best_c_m:
                                best_c_m = cm
                                best_k = k
                                best_ds = ds
                                best_df = df
                    if best_k is not None:
                        jit = rng_tie.uniform(0.0, 1.5) if rng_tie is not None else 0.0
                        marg = best_c_m + jit
                        if marg < best_m:
                            best_m = marg
                            best_p = (marg, c, best_k, best_ds, best_df)
                if best_p is None and allow_alt and alt_m is not None and p_mat[pid] is dm and rem_s >= 4:
                    s_f, f_f = evaluate_tour_cost(t, alt_m)
                    if s_f <= step_budgets[pid] and f_f < of:
                        p_mat[pid] = alt_m
                        p_legs[pid] = leg_spots_f
                        p_cost[pid] = (s_f, f_f)
                        return _best_stage_b_for_patrol(pid)
                return best_p

            best_per_p = {pid: _best_stage_b_for_patrol(pid) for pid in sorted(ts)}
            while True:
                win_pid = None
                win_entry = None
                for pid in sorted(ts):
                    cand_e = best_per_p[pid]
                    while cand_e is not None and (sim_left.get(cand_e[1], 0) <= 0 or cand_e[1] in seen_p[pid]):
                        cand_e = _best_stage_b_for_patrol(pid)
                        best_per_p[pid] = cand_e
                    if cand_e is not None and (win_entry is None or cand_e[0] < win_entry[0]):
                        win_entry = cand_e
                        win_pid = pid
                if win_pid is None or win_entry is None:
                    break
                _, b_c, b_k, b_ds, b_df = win_entry
                t_b = ts[win_pid]
                t_b.insert(b_k, b_c)
                os, of = p_cost[win_pid]
                p_cost[win_pid] = (os + b_ds, of + b_df)
                lgs_p = p_legs[win_pid]
                sn_b = seen_p[win_pid]
                for sc_c in lgs_p.get((t_b[b_k - 1], b_c), ()):
                    if sc_c not in sn_b and sim_left.get(sc_c, 0) > 0:
                        sn_b.add(sc_c)
                        sim_left[sc_c] -= 1
                if b_k + 1 < len(t_b):
                    for sc_c in lgs_p.get((b_c, t_b[b_k + 1]), ()):
                        if sc_c not in sn_b and sim_left.get(sc_c, 0) > 0:
                            sn_b.add(sc_c)
                            sim_left[sc_c] -= 1
                best_per_p[win_pid] = _best_stage_b_for_patrol(win_pid)

            # Deterministic 2-opt tour untangling pass
            for pid in sorted(ts):
                t_pid = ts[pid]
                if len(t_pid) >= 4:
                    mat_pid = p_mat[pid]
                    best_s, best_f = p_cost[pid]
                    improved_2opt = True
                    passes = 0
                    while improved_2opt and passes < 5:
                        improved_2opt = False
                        passes += 1
                        n_t = len(t_pid)
                        for i in range(1, n_t - 1):
                            for j in range(i + 1, n_t):
                                cand_t = t_pid[:i] + t_pid[i:j + 1][::-1] + t_pid[j + 1:]
                                cs, cf = evaluate_tour_cost(cand_t, mat_pid)
                                if (cs < best_s and cf <= max_f_b[pid]) or (cs == best_s and cf < best_f):
                                    best_s, best_f = cs, cf
                                    t_pid = cand_t
                                    improved_2opt = True
                                    break
                            if improved_2opt:
                                break
                    ts[pid] = t_pid
                    p_cost[pid] = (best_s, best_f)

            # Secondary greedy fill pass with freed budget
            best_per_p = {pid: _best_stage_b_for_patrol(pid) for pid in sorted(ts)}
            while True:
                win_pid = None
                win_entry = None
                for pid in sorted(ts):
                    cand_e = best_per_p[pid]
                    while cand_e is not None and (sim_left.get(cand_e[1], 0) <= 0 or cand_e[1] in seen_p[pid]):
                        cand_e = _best_stage_b_for_patrol(pid)
                        best_per_p[pid] = cand_e
                    if cand_e is not None and (win_entry is None or cand_e[0] < win_entry[0]):
                        win_entry = cand_e
                        win_pid = pid
                if win_pid is None or win_entry is None:
                    break
                _, b_c, b_k, b_ds, b_df = win_entry
                t_b = ts[win_pid]
                t_b.insert(b_k, b_c)
                os, of = p_cost[win_pid]
                p_cost[win_pid] = (os + b_ds, of + b_df)
                lgs_p = p_legs[win_pid]
                sn_b = seen_p[win_pid]
                for sc_c in lgs_p.get((t_b[b_k - 1], b_c), ()):
                    if sc_c not in sn_b and sim_left.get(sc_c, 0) > 0:
                        sn_b.add(sc_c)
                        sim_left[sc_c] -= 1
                if b_k + 1 < len(t_b):
                    for sc_c in lgs_p.get((b_c, t_b[b_k + 1]), ()):
                        if sc_c not in sn_b and sim_left.get(sc_c, 0) > 0:
                            sn_b.add(sc_c)
                            sim_left[sc_c] -= 1
                best_per_p[win_pid] = _best_stage_b_for_patrol(win_pid)

            return ts

        seed_allow_alt = (
            not strict_conserve_all
            and fuel_dm is not None
            and (
                max_steps > 64
                or self.current_day >= self.match_days - 1
                or any(step_budgets[pid] > max(0, fuels[pid] - floor_f[pid]) for pid in cur)
            )
        )
        best_used_alt = need_init_alt
        seed_modes = [False, True] if seed_allow_alt else [False]
        for s_alt in seed_modes:
            for seed_cand in (
                build_cheapest_insertion(cur, allow_alt=s_alt),
                build_cheapest_insertion({pid: [t[0]] for pid, t in cur.items()}, allow_alt=s_alt),
            ):
                sc_seed = score(seed_cand, allow_alt=s_alt)
                if sc_seed is not None and sc_seed > cur_score:
                    cur, cur_score = seed_cand, sc_seed
                    best_used_alt = s_alt

        # Exact lexicographic 6-tier energy: (all_time, daily, safe_fuel, udons, excess_fuel, -steps).
        C = len({s.chain_id for s in gm.spots.values()}) + 1
        U = sum(stock0.values()) + 1
        S = len(cur) * max_steps + 1
        SF_MAX = sum(floor_f.values())
        EF_MAX = sum(fuels[pid] for pid in sorted_pids) + 1
        CHAIN_SCALE = 4.0 * (SF_MAX + U + 2)
        SUB_DENOM = float(EF_MAX * S + 1)

        def energy(sc):
            a, d, sf, u, ef, neg_steps = sc
            sub_udon = (ef * S + ((S - 1) + neg_steps)) / SUB_DENOM
            return (a * C + d) * CHAIN_SCALE + sf * 3.0 + (u + sub_udon) * 2.0

        cur_E = energy(cur_score)
        best, best_score = cur, cur_score
        t0 = max(1.5, 0.75 * S * self.t0_scale) if strict_conserve_all else max(3.0, 40.0 * self.t0_scale)
        t1 = 0.75 if strict_conserve_all else 0.25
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

        explicit_mi = getattr(self, "max_iters", None)
        wave_iters = explicit_mi if explicit_mi is not None else default_mi
        total_it = 0
        wave = 0
        while True:
            if time.perf_counter() >= deadline or (stop_event is not None and stop_event.is_set()):
                break
            allow_alt = wave > 0 or seed_allow_alt
            if wave > 0:
                if explicit_mi is not None:
                    break
                if wave == 1:
                    best_kick = None
                    best_ksc = None
                    for ks_fn in (
                        lambda: build_cheapest_insertion(best, allow_alt=True),
                        lambda: build_cheapest_insertion({pid: [t[0]] for pid, t in best.items()}, allow_alt=True, rng_tie=rng),
                    ):
                        if time.perf_counter() >= deadline or (stop_event is not None and stop_event.is_set()):
                            break
                        ks = ks_fn()
                        ksc = score(ks, allow_alt=True)
                        if ksc is not None and (best_ksc is None or ksc > best_ksc):
                            best_kick, best_ksc = ks, ksc
                    if best_kick is not None and best_ksc is not None:
                        cur, cur_score, cur_E = best_kick, best_ksc, energy(best_ksc)
                        if best_ksc > best_score:
                            best, best_score, best_used_alt = best_kick, best_ksc, True
                    else:
                        cur = {pid: list(t) for pid, t in best.items()}
                        cur_score, cur_E = best_score, energy(best_score)
                elif wave % 3 == 0:
                    ks = build_cheapest_insertion({pid: [t[0]] for pid, t in best.items()}, allow_alt=True, rng_tie=rng)
                    ksc = score(ks, allow_alt=True)
                    if ksc is not None:
                        cur, cur_score, cur_E = ks, ksc, energy(ksc)
                        if ksc > best_score:
                            best, best_score, best_used_alt = ks, ksc, True
                    else:
                        cur = {pid: list(t) for pid, t in best.items()}
                        cur_score, cur_E = best_score, energy(best_score)
                else:
                    cur = {pid: list(t) for pid, t in best.items()}
                    for _ in range(2):
                        pert = self._neighbor(
                            cur, pids, pool, rng, step_budgets, fuels,
                            spot_chain=spot_chain, chain_spots=chain_spots, base_chains=base_chains,
                            alt_dm=fuel_dm, rem_stock=left,
                        )
                        if pert is not None and score(pert, allow_alt=True) is not None:
                            cur = pert
                    cur_score = score(cur, allow_alt=True)
                    cur_E = energy(cur_score)

            w_t0 = t0 if wave == 0 else max(1.2, t0 * 0.65)
            it = 0
            stag = 0
            alt_w = fuel_dm if allow_alt else None
            while it < wave_iters:
                if time.perf_counter() >= deadline or (stop_event is not None and stop_event.is_set()):
                    break
                it += 1
                total_it += 1
                if total_it % 256 == 0:
                    time.sleep(0)  # yield the GIL to the HTTP thread
                if strict_conserve_all and wave == 0:
                    cand = self._neighbor(cur, pids, pool, rng, step_budgets, fuels)
                else:
                    cand = self._neighbor(
                        cur, pids, pool, rng, step_budgets, fuels,
                        spot_chain=spot_chain, chain_spots=chain_spots, base_chains=base_chains,
                        alt_dm=alt_w, rem_stock=left,
                    )
                if cand is None:
                    continue
                sc = score(cand, allow_alt=allow_alt)
                if sc is None:
                    continue
                cand_E = energy(sc)
                d_e = cand_E - cur_E
                temp = w_t0 * (t1 / w_t0) ** (it / wave_iters)
                if d_e >= 0 or rng.random() < math.exp(d_e / temp):
                    cur, cur_score, cur_E = cand, sc, cand_E
                    better = (sc[:3] > best_score[:3]) if (strict_conserve_all and wave > 0) else (sc > best_score)
                    if better:
                        best, best_score = cand, sc
                        best_used_alt = allow_alt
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
            wave += 1
            if explicit_mi is not None:
                break

        self.last_iterations = total_it

        # Post-SA 2-opt untangling on best solution
        polished_best = {pid: list(t) for pid, t in best.items()}
        polished_any = False
        for pid in sorted(polished_best):
            t_pid = polished_best[pid]
            if len(t_pid) >= 4:
                mat_pid = fuel_dm if best_used_alt and fuel_dm is not None else dm
                best_s, best_f = evaluate_tour_cost(t_pid, mat_pid)
                imp = True
                passes = 0
                while imp and passes < 5:
                    imp = False
                    passes += 1
                    n_t = len(t_pid)
                    for i in range(1, n_t - 1):
                        for j in range(i + 1, n_t):
                            cand_t = t_pid[:i] + t_pid[i:j + 1][::-1] + t_pid[j + 1:]
                            cs, cf = evaluate_tour_cost(cand_t, mat_pid)
                            if (cs < best_s and cf <= max(0, fuels[pid] - floor_f[pid])) or (cs == best_s and cf < best_f):
                                best_s, best_f = cs, cf
                                t_pid = cand_t
                                imp = True
                                break
                        if imp:
                            break
                if t_pid != polished_best[pid]:
                    polished_best[pid] = t_pid
                    polished_any = True
        if polished_any:
            pol_sc = score(polished_best, allow_alt=best_used_alt)
            if pol_sc is not None and pol_sc > best_score:
                best, best_score = polished_best, pol_sc

        # Opportunistic extra insertion on freed step budget
        for pid in sorted(best):
            t_pid = list(best[pid])
            for c in pool:
                if c not in t_pid:
                    mat_pid = fuel_dm if best_used_alt and fuel_dm is not None else None
                    new_t = try_insert_spot(t_pid, c, dm, step_budgets[pid], fuels[pid], alt_matrix=mat_pid)
                    if new_t is not None:
                        cand_b = dict(best)
                        cand_b[pid] = new_t
                        c_sc = score(cand_b, allow_alt=best_used_alt)
                        if c_sc is not None and c_sc > best_score:
                            best, best_score = cand_b, c_sc
                            t_pid = new_t

        if best_score[:4] <= start_score[:4]:
            return None
        if not is_rank_improvement((best_score[0], best_score[1], best_score[3]),
                                   (start_score[0], start_score[1], start_score[3])):
            return None

        def _materialize_plans(spare_plain_swaps: bool) -> Dict[int, List[Any]]:
            out_p: Dict[int, List[Any]] = {}
            for pid, t in best.items():
                steps_d, fuel_d = evaluate_tour_cost(t, dm)
                target_f = fuels[pid] - floor_f[pid]
                need_alt = best_used_alt and fuel_dm is not None and fuel_d > target_f and steps_d <= step_budgets[pid]
                want_plain = spare_plain_swaps and fuel_dm is not None and steps_d <= step_budgets[pid]
                if need_alt or want_plain:
                    entries = [(t[i], t[i + 1], dm[(t[i], t[i + 1])]) for i in range(len(t) - 1)]
                    cur_s, cur_f = steps_d, fuel_d
                    swaps = []
                    for idx_l, (u, v, e) in enumerate(entries):
                        ef = fuel_dm.get((u, v))
                        if ef is not None and ef.steps < INF_COST and ef.fuel < e.fuel and cur_s + (ef.steps - e.steps) <= step_budgets[pid]:
                            swaps.append(((ef.steps - e.steps) / (e.fuel - ef.fuel), idx_l, u, v, e, ef))
                    swaps.sort(key=lambda x: x[0])
                    for _, idx_l, u, v, e, ef in swaps:
                        over_target = need_alt and cur_f > target_f
                        if not over_target:
                            if not want_plain:
                                break
                            if not set(leg_spots[(u, v)]).issubset(set(leg_spots_f[(u, v)])):
                                continue
                        ds = ef.steps - e.steps
                        if cur_s + ds <= step_budgets[pid]:
                            entries[idx_l] = (u, v, ef)
                            cur_s += ds
                            cur_f -= (e.fuel - ef.fuel)
                    acts_p = list(prefix_plans.get(pid, []))
                    rem_s = step_budgets[pid]
                    for _, _, entry in entries:
                        leg_acts = []
                        t_rem = rem_s
                        ok_l = True
                        for i in range(len(entry.path) - 1):
                            cs = gm.get_movement_cost(entry.path[i]).steps
                            if t_rem < cs:
                                ok_l = False
                                break
                            t_rem -= cs
                            leg_acts.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=entry.path[i + 1]))
                        if not ok_l:
                            break
                        acts_p.extend(leg_acts)
                        rem_s = t_rem
                    out_p[pid] = acts_p
                else:
                    out_p[pid] = prefix_plans.get(pid, []) + reconstruct_plan_from_tour(pid, t, dm, gm, step_budgets[pid])
            return out_p

        def _merge_and_eval(cp: Dict[int, List[Any]]):
            m = {pid: list(base_plans.get(pid, [])) for pid in frozen}
            for r in self.refuels:
                m[r.agent_id] = list(base_plans.get(r.agent_id, []))
            m.update(cp)
            if self.refuels and not frozen:
                from solver.dynamic_intercept_planner import plan_dynamic_intercepts
                locked_prefixes = build_refuel_locked_prefixes(
                    gm, self.refuels, base_plans, self.last_splits, max_steps, self._last_split_checkpoints
                )
                self.last_locked_prefixes = locked_prefixes
                try:
                    refuel_plans = plan_dynamic_intercepts(
                        game_map=gm,
                        refuels=self.refuels,
                        patrols=patrols,
                        patrol_plans=m,
                        max_steps=max_steps,
                        locked_prefixes=locked_prefixes,
                    )
                except TypeError:
                    refuel_plans = plan_dynamic_intercepts(
                        game_map=gm,
                        refuels=self.refuels,
                        patrols=patrols,
                        patrol_plans=m,
                        max_steps=max_steps,
                    )
                m.update(refuel_plans)
            return evaluate_team_score(m, patrols, gm, self.all_collected_chains, max_steps, refuels=self.refuels)

        cand_plans = _materialize_plans(spare_plain_swaps=False)
        exact_cand = _merge_and_eval(cand_plans)
        if conserve and (max_steps > 64 or self.current_day >= self.match_days - 1) and not self.refuels and fuel_dm is not None:
            cand_plain = _materialize_plans(spare_plain_swaps=True)
            if cand_plain != cand_plans:
                exact_plain = _merge_and_eval(cand_plain)
                if exact_plain >= exact_cand:
                    cand_plans, exact_cand = cand_plain, exact_plain
        exact_base = evaluate_team_score(base_plans, patrols, gm, self.all_collected_chains, max_steps, refuels=self.refuels)
        if not is_rank_improvement(exact_cand, exact_base):
            return None
        return cand_plans

    def _neighbor(
        self,
        cur,
        pids,
        pool,
        rng,
        max_steps,
        fuels,
        spot_chain: Optional[Dict[int, int]] = None,
        chain_spots: Optional[Dict[int, List[int]]] = None,
        base_chains: Optional[Set[int]] = None,
        alt_dm: Optional[Dict[Tuple[int, int], PathEntry]] = None,
        rem_stock: Optional[Dict[int, int]] = None,
    ):
        dm = self.dist_matrix
        ts = {pid: list(t) for pid, t in cur.items()}
        pid = rng.choice(pids)
        t = ts[pid]
        sb_pid = max_steps[pid] if isinstance(max_steps, dict) else max_steps
        n_ops = 8 if (spot_chain is not None and chain_spots is not None) else 6
        op = rng.randrange(n_ops)

        def _pick_spot(free_list: List[int], tour: Optional[List[int]] = None) -> int:
            ref_t = tour if tour is not None else t
            if spot_chain is not None and rng.random() < 0.65:
                cov = set(base_chains) if base_chains else set()
                for qt in cur.values():
                    for qc in qt[1:]:
                        if qc in spot_chain:
                            cov.add(spot_chain[qc])
                missing = [c for c in free_list if spot_chain.get(c) not in cov]
                if missing:
                    unseen_all = [c for c in missing if spot_chain.get(c) not in self.all_collected_chains]
                    cands = unseen_all if unseen_all else missing
                    if ref_t:
                        sorted_c = sorted(
                            cands,
                            key=lambda c: min(dm.get((u, c), PathEntry(999, 999, [])).steps for u in ref_t),
                        )
                        return rng.choice(sorted_c[:min(3, len(sorted_c))])
                    return rng.choice(cands)
            if rem_stock is not None:
                avail = [
                    c for c in free_list
                    if sum(1 for qt in cur.values() if c in qt[1:]) < rem_stock.get(c, 0)
                ]
                if avail:
                    return rng.choice(avail)
            return rng.choice(free_list)

        if op == 0:  # insert
            free = [c for c in pool if c not in t]
            if not free:
                return None
            new = try_insert_spot(t, _pick_spot(free), dm, sb_pid, fuels[pid], alt_matrix=alt_dm)
            if new is None:
                return None
            ts[pid] = new
        elif op == 1:  # remove
            if len(t) < 2:
                return None
            del t[rng.randrange(1, len(t))]
        elif op == 2:  # replace 1-1 (best-position reinsertion)
            free = [c for c in pool if c not in t]
            if len(t) < 2 or not free:
                return None
            idx = rng.randrange(1, len(t))
            short_t = t[:idx] + t[idx + 1:]
            new_c = _pick_spot(free, short_t)
            new = try_insert_spot(short_t, new_c, dm, sb_pid, fuels[pid], alt_matrix=alt_dm)
            if new is not None:
                ts[pid] = new
            else:
                t[idx] = new_c
        elif op == 3:  # 2-opt segment reversal (+ opportunistic fill on long tours)
            if len(t) < 4:
                return None
            n_t = len(t)
            if n_t >= 8 and rng.random() < 0.6:
                best_ij = None
                best_delta = INF_COST
                for _ in range(6):
                    ia, jb = sorted(rng.sample(range(1, n_t), 2))
                    e_new1 = dm.get((t[ia - 1], t[jb]))
                    if e_new1 is None or e_new1.steps >= INF_COST:
                        continue
                    old_s = dm[(t[ia - 1], t[ia])].steps
                    new_s = e_new1.steps
                    if jb + 1 < n_t:
                        e_new2 = dm.get((t[ia], t[jb + 1]))
                        if e_new2 is None or e_new2.steps >= INF_COST:
                            continue
                        old_s += dm[(t[jb], t[jb + 1])].steps
                        new_s += e_new2.steps
                    dl = new_s - old_s
                    if dl < best_delta:
                        best_delta = dl
                        best_ij = (ia, jb)
                if best_ij is None:
                    return None
                i, j = best_ij
                t[i:j + 1] = t[i:j + 1][::-1]
                if best_delta < 0 and rng.random() < 0.5:
                    free = [c for c in pool if c not in t]
                    if free:
                        packed = try_insert_spot(t, _pick_spot(free), dm, sb_pid, fuels[pid], alt_matrix=alt_dm)
                        if packed is not None:
                            ts[pid] = packed
            else:
                i, j = sorted(rng.sample(range(1, n_t), 2))
                t[i:j + 1] = t[i:j + 1][::-1]
        elif op == 4:  # relocate one spot to another patrol
            if len(pids) < 2 or len(t) < 2:
                return None
            other = rng.choice([q for q in pids if q != pid])
            c = t.pop(rng.randrange(1, len(t)))
            if c in ts[other]:
                return None
            sb_other = max_steps[other] if isinstance(max_steps, dict) else max_steps
            new = try_insert_spot(ts[other], c, dm, sb_other, fuels[other], alt_matrix=alt_dm)
            if new is None:
                return None
            ts[other] = new
        elif op == 5:  # cross 2-swap (best-position reinsertion on multi-spot tours)
            if len(pids) < 2:
                return None
            other = rng.choice([q for q in pids if q != pid])
            u = ts[other]
            if len(t) < 2 or len(u) < 2:
                return None
            i, j = rng.randrange(1, len(t)), rng.randrange(1, len(u))
            if t[i] in u or u[j] in t:
                return None
            if len(t) >= 4 or len(u) >= 4:
                c_t = t[i]
                c_u = u[j]
                sb_other = max_steps[other] if isinstance(max_steps, dict) else max_steps
                nt = try_insert_spot(t[:i] + t[i + 1:], c_u, dm, sb_pid, fuels[pid], alt_matrix=alt_dm)
                nu = try_insert_spot(u[:j] + u[j + 1:], c_t, dm, sb_other, fuels[other], alt_matrix=alt_dm)
                if nt is not None and nu is not None:
                    ts[pid] = nt
                    ts[other] = nu
                else:
                    return None
            else:
                t[i], u[j] = u[j], t[i]
        elif op == 6:  # same-chain branch swap
            if len(t) < 2 or not spot_chain or not chain_spots:
                return None
            idx = rng.randrange(1, len(t))
            old_c = t[idx]
            cid = spot_chain.get(old_c)
            if cid is None:
                return None
            sibs = [s for s in chain_spots.get(cid, ()) if s != old_c and s not in t]
            if not sibs:
                return None
            short_t = t[:idx] + t[idx + 1:]
            sib = rng.choice(sibs)
            new = try_insert_spot(short_t, sib, dm, sb_pid, fuels[pid], alt_matrix=alt_dm)
            if new is None:
                return None
            ts[pid] = new
        else:  # intra-tour 1-spot Or-opt reinsertion (+ opportunistic fill)
            if len(t) < 3:
                return None
            idx = rng.randrange(1, len(t))
            c = t.pop(idx)
            new = try_insert_spot(t, c, dm, sb_pid, fuels[pid], alt_matrix=alt_dm)
            if new is None:
                return None
            if len(new) >= 8 and rng.random() < 0.35:
                free = [fc for fc in pool if fc not in new]
                if free:
                    packed = try_insert_spot(new, _pick_spot(free, new), dm, sb_pid, fuels[pid], alt_matrix=alt_dm)
                    if packed is not None:
                        new = packed
            ts[pid] = new
        return ts
