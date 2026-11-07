"""
Phase 2 Anytime Local Search Engine for HEXUDON.
Exploits remaining idle CPU budget to optimize fleet VRP tours in-memory
via precomputed distance cache, 2-Opt edge swaps, unvisited spot insertions,
and cross-patrol load rebalancing with strict lexicographical monotonicity.
"""

import heapq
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
        dist = [999999] * num_cells
        fuel_cost = [999999] * num_cells
        parent = [-1] * num_cells
        settled_targets: Set[int] = set()

        dist[u] = 0
        fuel_cost[u] = 0
        pq = [(0, 0, u)]
        rem = len(target_set)

        while pq and rem > 0:
            d, f, curr = heapq.heappop(pq)
            if d > dist[curr] or (d == dist[curr] and f > fuel_cost[curr]):
                continue
            if curr in target_set and curr not in settled_targets:
                settled_targets.add(curr)
                rem -= 1
                if rem == 0:
                    break

            cost_s = step_costs[curr]
            cost_f = fuel_costs[curr]
            for v in neighbors_list[curr]:
                nd = d + cost_s
                nf = f + cost_f
                if nd < dist[v] or (nd == dist[v] and nf < fuel_cost[v]):
                    dist[v] = nd
                    fuel_cost[v] = nf
                    parent[v] = curr
                    heapq.heappush(pq, (nd, nf, v))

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


def evaluate_team_score(
    plans: Dict[int, List[Any]],
    patrols: List[Any],
    game_map: GameMap,
    all_collected_chains: Set[int],
) -> Tuple[int, int, int, int]:
    """
    Simulates fleet execution of plans to compute
    (all_time_unique_chains, daily_unique_chains_sum, total_udons, -total_steps).
    Tracks daily_collected_spots per patrol agent (matching official NAPROCK rules
    where multiple patrols can harvest from the same spot if current_stock > 1).
    """
    import copy
    from core.agent import AgentType, AgentActionType

    sim_map = copy.deepcopy(game_map)
    sim_agents = {p.agent_id: copy.deepcopy(p) for p in patrols}

    daily_collected_chains: Set[int] = set()
    total_udons = 0
    total_steps = 0

    for aid, actions in plans.items():
        if aid not in sim_agents:
            continue
        agent = sim_agents[aid]
        agent_spots: Set[int] = set(agent.daily_collected_spots)
        for act in actions:
            if act.action_type == AgentActionType.MOVE:
                if act.target_cell_id is None:
                    continue
                cost = sim_map.get_movement_cost(agent.cell_id)
                if agent.agent_type == AgentType.PATROL and agent.fuel < cost.fuel:
                    break
                agent.fuel -= cost.fuel
                total_steps += cost.steps
                agent.cell_id = act.target_cell_id

                if agent.cell_id in sim_map.spots:
                    spot = sim_map.spots[agent.cell_id]
                    if spot.spot_id not in agent_spots and spot.current_stock > 0:
                        spot.current_stock -= 1
                        agent_spots.add(spot.spot_id)
                        daily_collected_chains.add(spot.chain_id)
                        total_udons += 1
            elif act.action_type == AgentActionType.WAIT:
                total_steps += act.wait_steps

    all_time_chains = len(all_collected_chains.union(daily_collected_chains))
    daily_sum = len(daily_collected_chains)
    return (all_time_chains, daily_sum, total_udons, -total_steps)


INF_COST = 999999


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
        if steps > max_steps or fuel > patrol_fuels[pid]:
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

    best_tour: Optional[List[int]] = None
    best_steps = 999999

    for k in range(1, len(tour) + 1):
        cand_tour = tour[:k] + [spot_cell] + tour[k:]
        steps, fuel = evaluate_tour_cost(cand_tour, dist_matrix)
        if steps <= max_steps and fuel <= max_fuel:
            if steps < best_steps:
                best_steps = steps
                best_tour = cand_tour

    return best_tour


def try_two_opt_swap(
    tour: List[int],
    dist_matrix: Dict[Tuple[int, int], PathEntry],
    max_fuel: int = 12,
) -> Optional[List[int]]:
    """
    Operator 2: 2-Opt Edge Swap on tour [S_0, S_1, ..., S_m].
    Tries reversing sub-tour tour[i:j+1] for 1 <= i < j < len(tour).
    Returns the untangled tour if total steps are strictly reduced and fuel <= max_fuel.
    """
    if len(tour) < 4:
        return None

    current_steps, current_fuel = evaluate_tour_cost(tour, dist_matrix)
    best_tour: Optional[List[int]] = None
    best_steps = current_steps

    n = len(tour)
    for i in range(1, n - 1):
        for j in range(i + 1, n):
            cand_tour = tour[:i] + tour[i:j+1][::-1] + tour[j+1:]
            steps, fuel = evaluate_tour_cost(cand_tour, dist_matrix)
            if steps < best_steps and fuel <= max_fuel:
                best_steps = steps
                best_tour = cand_tour

    return best_tour


def try_cross_patrol_rebalance(
    tours: Dict[int, List[int]],
    dist_matrix: Dict[Tuple[int, int], PathEntry],
    max_steps: int,
    max_fuel: int = 12,
    patrol_max_fuels: Optional[Dict[int, int]] = None,
) -> Optional[Tuple[int, int, List[int], List[int]]]:
    """
    Operator 3: Cross-Patrol Load Rebalancing.
    Transfers a spot from a busy patrol A to an idle/underloaded patrol B
    such that both patrols remain within step and fuel limits, and total steps
    across the two patrols are reduced.
    Returns (donor_id, receiver_id, new_donor_tour, new_receiver_tour) or None.
    """
    pids = list(tours.keys())
    if len(pids) < 2:
        return None

    for donor_id in pids:
        donor_tour = tours[donor_id]
        if len(donor_tour) < 3:
            continue
        donor_steps_old, _ = evaluate_tour_cost(donor_tour, dist_matrix)
        d_max_fuel = patrol_max_fuels.get(donor_id, max_fuel) if patrol_max_fuels else max_fuel

        for receiver_id in pids:
            if receiver_id == donor_id:
                continue
            receiver_tour = tours[receiver_id]
            receiver_steps_old, _ = evaluate_tour_cost(receiver_tour, dist_matrix)
            old_combined_steps = donor_steps_old + receiver_steps_old
            r_max_fuel = patrol_max_fuels.get(receiver_id, max_fuel) if patrol_max_fuels else max_fuel

            for idx in range(1, len(donor_tour)):
                spot_to_move = donor_tour[idx]
                new_donor_tour = donor_tour[:idx] + donor_tour[idx + 1:]
                donor_steps, donor_fuel = evaluate_tour_cost(new_donor_tour, dist_matrix)
                if donor_fuel > d_max_fuel or donor_steps > max_steps:
                    continue

                new_receiver_tour = try_insert_spot(
                    receiver_tour, spot_to_move, dist_matrix, max_steps, r_max_fuel
                )
                if new_receiver_tour is not None:
                    receiver_steps, receiver_fuel = evaluate_tour_cost(new_receiver_tour, dist_matrix)
                    if receiver_steps + donor_steps < old_combined_steps:
                        return (donor_id, receiver_id, new_donor_tour, new_receiver_tour)

    return None


class AnytimeLocalSearchOptimizer:
    """
    Cooperative anytime optimization engine that refines fleet plans
    within the remaining server time budget (~1.6s).
    Precomputes an all-pairs distance matrix, checks deadline directly in the inner loop,
    yields GIL every ~1ms via time.sleep(0), and enforces strict lexicographical monotonicity.
    """
    def __init__(
        self,
        game_map: GameMap,
        all_collected_chains: Set[int],
        dist_matrix: Dict[Tuple[int, int], PathEntry],
    ):
        self.game_map = game_map
        self.all_collected_chains = set(all_collected_chains)
        self.dist_matrix = dist_matrix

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
        """
        Runs anytime local search until time.perf_counter() >= deadline or stop_event is set.
        Guarantees sub-millisecond exit and strict lexicographical monotonicity.
        """
        import copy
        import random
        import time

        local_patrols = [copy.deepcopy(p) for p in patrols]
        local_base_plans = {k: list(v) for k, v in base_plans.items()}

        base_score = evaluate_team_score(local_base_plans, local_patrols, self.game_map, self.all_collected_chains)
        best_score = base_score
        best_plan: Optional[Dict[int, List[Any]]] = None

        current_tours = self._extract_tours_from_base_plans(local_patrols, local_base_plans)
        patrol_fuels = {p.agent_id: p.fuel for p in local_patrols}
        all_spots = [cid for cid, s in self.game_map.spots.items() if s.current_stock > 0]

        rng = random.Random(42)
        last_yield = time.perf_counter()
        iteration = 0

        while True:
            # 1. Direct timestamp cutoff guard
            now = time.perf_counter()
            if now >= deadline:
                break
            if stop_event is not None and stop_event.is_set():
                break

            # 2. Time-paced GIL yielding every ~1.0 ms or 100 iterations
            iteration += 1
            if iteration % 100 == 0 or (now - last_yield >= 0.001):
                time.sleep(0)
                last_yield = time.perf_counter()

            # 3. Local search mutation
            candidate_tours = {k: list(v) for k, v in current_tours.items()}
            mutated = False

            op_choice = rng.randint(0, 2)
            if op_choice == 0:
                # 2-Opt
                eligible_pids = [pid for pid, t in candidate_tours.items() if len(t) >= 4]
                if eligible_pids:
                    chosen_pid = rng.choice(eligible_pids)
                    untangled = try_two_opt_swap(
                        candidate_tours[chosen_pid],
                        self.dist_matrix,
                        max_fuel=patrol_fuels.get(chosen_pid, 12),
                    )
                    if untangled is not None:
                        candidate_tours[chosen_pid] = untangled
                        mutated = True
            elif op_choice == 1:
                # Spot insertion (respecting multi-stock spots per official rules)
                visit_counts: Dict[int, int] = {}
                for t in candidate_tours.values():
                    for spot in t[1:]:
                        visit_counts[spot] = visit_counts.get(spot, 0) + 1
                available_spots = [
                    s for s in all_spots
                    if visit_counts.get(s, 0) < self.game_map.spots[s].current_stock
                ]
                if available_spots and local_patrols:
                    chosen_spot = rng.choice(available_spots)
                    eligible_pids = [
                        p.agent_id for p in local_patrols
                        if chosen_spot not in candidate_tours[p.agent_id][1:]
                    ]
                    if eligible_pids:
                        chosen_pid = rng.choice(eligible_pids)
                        new_tour = try_insert_spot(
                            candidate_tours[chosen_pid],
                            chosen_spot,
                            self.dist_matrix,
                            max_steps,
                            max_fuel=patrol_fuels.get(chosen_pid, 12),
                        )
                        if new_tour is not None:
                            candidate_tours[chosen_pid] = new_tour
                            mutated = True
            else:
                # Cross-patrol rebalance
                rebal = try_cross_patrol_rebalance(
                    candidate_tours,
                    self.dist_matrix,
                    max_steps,
                    patrol_max_fuels=patrol_fuels,
                )
                if rebal is not None:
                    d_id, r_id, d_tour, r_tour = rebal
                    candidate_tours[d_id] = d_tour
                    candidate_tours[r_id] = r_tour
                    mutated = True

            if mutated:
                cand_plans: Dict[int, List[Any]] = {}
                for pid, t in candidate_tours.items():
                    cand_plans[pid] = reconstruct_plan_from_tour(pid, t, self.dist_matrix, self.game_map, max_steps)

                cand_score = evaluate_team_score(cand_plans, local_patrols, self.game_map, self.all_collected_chains)
                if is_strictly_better_score(cand_score, best_score):
                    best_score = cand_score
                    best_plan = cand_plans
                    current_tours = candidate_tours

        # Steps are not a ranking criterion (official rules): a steps-only gain must not
        # trigger an overwrite, which would only add response time (criterion 4).
        if best_plan is None or not is_rank_improvement(best_score, base_score):
            return None
        return best_plan
