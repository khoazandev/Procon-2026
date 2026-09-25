"""
Phase 2 Anytime Local Search Engine for HEXUDON.
Exploits remaining idle CPU budget to optimize fleet VRP tours in-memory
via precomputed distance cache, 2-Opt edge swaps, unvisited spot insertions,
and cross-patrol load rebalancing with strict lexicographical monotonicity.
"""

from dataclasses import dataclass
from typing import Dict, List, Tuple, Set, Optional, Any
from core.map import GameMap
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
    Uses Origin Cell Cost rule per NAPROCK specifications.
    """
    matrix: Dict[Tuple[int, int], PathEntry] = {}
    node_set = list(dict.fromkeys(nodes))  # preserve order, eliminate duplicates

    for u in node_set:
        matrix[(u, u)] = PathEntry(steps=0, fuel=0, path=[u])
        for v in node_set:
            if u == v:
                continue
            path = find_shortest_path_a_star(game_map, u, v)
            if path is not None:
                steps = sum(game_map.get_movement_cost(c).steps for c in path[:-1])
                fuel = sum(game_map.get_movement_cost(c).fuel for c in path[:-1])
                matrix[(u, v)] = PathEntry(steps=steps, fuel=fuel, path=path)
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


def evaluate_team_score(
    plans: Dict[int, List[Any]],
    patrols: List[Any],
    game_map: GameMap,
    all_collected_chains: Set[int],
) -> Tuple[int, int, int, int]:
    """
    Simulates fleet execution of plans to compute
    (all_time_unique_chains, daily_unique_chains_sum, total_udons, -total_steps).
    """
    import copy
    from core.agent import AgentType, AgentActionType

    sim_map = copy.deepcopy(game_map)
    sim_agents = {p.agent_id: copy.deepcopy(p) for p in patrols}

    daily_collected_spots: Set[int] = set()
    daily_collected_chains: Set[int] = set()
    total_udons = 0
    total_steps = 0

    for aid, actions in plans.items():
        if aid not in sim_agents:
            continue
        agent = sim_agents[aid]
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
                    if spot.spot_id not in daily_collected_spots and spot.current_stock > 0:
                        spot.current_stock -= 1
                        daily_collected_spots.add(spot.spot_id)
                        daily_collected_chains.add(spot.chain_id)
                        total_udons += 1
            elif act.action_type == AgentActionType.WAIT:
                total_steps += act.wait_steps

    all_time_chains = len(all_collected_chains.union(daily_collected_chains))
    daily_sum = len(daily_collected_chains)
    return (all_time_chains, daily_sum, total_udons, -total_steps)
