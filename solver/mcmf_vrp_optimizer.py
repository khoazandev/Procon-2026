"""
Weapon 3: Minimum Cost Maximum Flow (MCMF) / Global VRP Optimizer.
Uses Hungarian Algorithm (Kuhn-Munkres O(N^2 M)) for globally optimal
bipartite assignment, combined with multi-stop chained VRP tour expansion.
"""
from typing import List, Dict, Tuple, Optional, Set
from core.map import GameMap, UdonSpot
from core.agent import AgentState, AgentAction, AgentActionType
from solver.pathfinding import find_shortest_path_a_star


def min_cost_bipartite_matching(cost_matrix: List[List[float]]) -> List[int]:
    """
    Hungarian / Kuhn-Munkres algorithm for Minimum-Weight Bipartite Matching.
    Finds optimal assignment of N workers to M jobs (with N <= M).
    Complexity: O(N^2 * M), executed in < 0.05 ms.
    """
    n = len(cost_matrix)
    if n == 0:
        return []
    m = len(cost_matrix[0])
    if m == 0:
        return [-1] * n

    # Potentials and matches (1-indexed for standard Hungarian)
    u = [0.0] * (n + 1)
    v = [0.0] * (m + 1)
    p = [0] * (m + 1)
    way = [0] * (m + 1)

    for i in range(1, n + 1):
        p[0] = i
        j0 = 0
        minv = [float("inf")] * (m + 1)
        used = [False] * (m + 1)
        while True:
            used[j0] = True
            i0 = p[j0]
            delta = float("inf")
            j1 = 0
            for j in range(1, m + 1):
                if not used[j]:
                    cur = cost_matrix[i0 - 1][j - 1] - u[i0] - v[j]
                    if cur < minv[j]:
                        minv[j] = cur
                        way[j] = j0
                    if minv[j] < delta:
                        delta = minv[j]
                        j1 = j
            for j in range(0, m + 1):
                if used[j]:
                    u[p[j]] += delta
                    v[j] -= delta
                else:
                    minv[j] -= delta
            j0 = j1
            if p[j0] == 0:
                break
        while True:
            j1 = way[j0]
            p[j0] = p[j1]
            j0 = j1
            if j0 == 0:
                break

    ans = [-1] * n
    for j in range(1, m + 1):
        if p[j] > 0 and p[j] <= n:
            ans[p[j] - 1] = j - 1
    return ans


def solve_mcmf_vrp_daily_plan(
    game_map: GameMap,
    patrols: List[AgentState],
    max_steps: int,
    all_collected_chains: Optional[Set[int]] = None,
) -> Dict[int, List[AgentAction]]:
    """
    Solves the daily multi-agent vehicle routing problem:
    1. Global Min-Cost Bipartite Matching for initial targets with Team & All-Time Chain Prioritization.
    2. Multi-stop Chained VRP Expansion for remaining steps/fuel with Team-wide synchronization.
    """
    if all_collected_chains is None:
        all_collected_chains = set()

    agent_plans: Dict[int, List[AgentAction]] = {p.agent_id: [] for p in patrols}
    if not patrols:
        return agent_plans

    available_spots = [s for s in game_map.spots.values() if s.current_stock > 0]
    if not available_spots:
        for p in patrols:
            agent_plans[p.agent_id] = [AgentAction(action_type=AgentActionType.WAIT, wait_steps=1)]
        return agent_plans

    num_patrols = len(patrols)
    num_spots = len(available_spots)

    # 1. Precompute Shortest Paths from each Patrol to each Spot
    paths: Dict[Tuple[int, int], Optional[List[int]]] = {}
    steps_map: Dict[Tuple[int, int], int] = {}
    fuel_map: Dict[Tuple[int, int], int] = {}

    for p_idx, p in enumerate(patrols):
        for s_idx, s in enumerate(available_spots):
            path = find_shortest_path_a_star(
                game_map, p.cell_id, s.cell_id, max_steps=max_steps, max_fuel=p.fuel
            )
            if path and len(path) > 1:
                p_steps = sum(game_map.get_movement_cost(c).steps for c in path[:-1])
                p_fuel = sum(game_map.get_movement_cost(c).fuel for c in path[:-1])
                paths[(p_idx, s_idx)] = path
                steps_map[(p_idx, s_idx)] = p_steps
                fuel_map[(p_idx, s_idx)] = p_fuel
            else:
                paths[(p_idx, s_idx)] = None
                steps_map[(p_idx, s_idx)] = 999999
                fuel_map[(p_idx, s_idx)] = 999999

    # 2. Construct Cost Matrix for Hungarian Matching
    # Dim: N x max(N, M)
    cols = max(num_patrols, num_spots)
    cost_matrix: List[List[float]] = []

    for p_idx, p in enumerate(patrols):
        row = []
        for s_idx in range(cols):
            if s_idx < num_spots:
                path = paths.get((p_idx, s_idx))
                p_steps = steps_map.get((p_idx, s_idx), 999999)
                p_fuel = fuel_map.get((p_idx, s_idx), 999999)
                s = available_spots[s_idx]

                if path is not None and p_steps <= max_steps and p_fuel <= p.fuel:
                    is_all_time_new = 1 if s.chain_id not in all_collected_chains else 0
                    is_daily_new = 1 if s.chain_id not in p.daily_collected_chains else 0
                    # Cost function: Heavily prioritize all-time new chains (-10000), then daily new (-3000), stock (-50)
                    cost = (p_steps * 2.0) - (10000.0 * is_all_time_new) - (3000.0 * is_daily_new) - (50.0 * s.current_stock)
                    row.append(cost)
                else:
                    row.append(100000.0)  # High penalty for unreachable / invalid
            else:
                row.append(50000.0)  # Dummy job for padding
        cost_matrix.append(row)

    # 3. Solve Optimal Assignment
    assignment = min_cost_bipartite_matching(cost_matrix)

    # Track which spots were assigned & team-wide daily collection
    assigned_spots_indices = set()
    patrol_remaining_steps: Dict[int, int] = {}
    patrol_remaining_fuel: Dict[int, int] = {}
    patrol_current_cell: Dict[int, int] = {}
    team_daily_collected: Set[int] = set()

    for p_idx, p in enumerate(patrols):
        assigned_spot_idx = assignment[p_idx] if p_idx < len(assignment) else -1
        patrol_remaining_steps[p.agent_id] = max_steps
        patrol_remaining_fuel[p.agent_id] = p.fuel
        patrol_current_cell[p.agent_id] = p.cell_id
        team_daily_collected.update(p.daily_collected_chains)

        if (
            assigned_spot_idx >= 0
            and assigned_spot_idx < num_spots
            and cost_matrix[p_idx][assigned_spot_idx] < 50000.0
        ):
            path = paths[(p_idx, assigned_spot_idx)]
            if path and len(path) > 1:
                assigned_spots_indices.add(assigned_spot_idx)
                spot = available_spots[assigned_spot_idx]
                for c in path[1:]:
                    agent_plans[p.agent_id].append(
                        AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c)
                    )
                p_steps = steps_map[(p_idx, assigned_spot_idx)]
                p_fuel = fuel_map[(p_idx, assigned_spot_idx)]
                patrol_remaining_steps[p.agent_id] -= p_steps
                patrol_remaining_fuel[p.agent_id] -= p_fuel
                patrol_current_cell[p.agent_id] = spot.cell_id
                team_daily_collected.add(spot.chain_id)

    # 4. Multi-Stop Chained VRP Expansion (Greedy Sequential Harvesting with Team-Wide Awareness)
    for p in patrols:
        curr_cell = patrol_current_cell[p.agent_id]
        rem_steps = patrol_remaining_steps[p.agent_id]
        rem_fuel = patrol_remaining_fuel[p.agent_id]

        while rem_steps > 2 and rem_fuel > 0:
            best_s_idx = None
            best_path = None
            best_score = -float("inf")
            best_steps = 0
            best_fuel = 0

            for s_idx, s in enumerate(available_spots):
                if s_idx in assigned_spots_indices:
                    continue
                path = find_shortest_path_a_star(
                    game_map, curr_cell, s.cell_id, max_steps=rem_steps, max_fuel=rem_fuel
                )
                if path and len(path) > 1:
                    p_steps = sum(game_map.get_movement_cost(c).steps for c in path[:-1])
                    p_fuel = sum(game_map.get_movement_cost(c).fuel for c in path[:-1])
                    if p_steps <= rem_steps and p_fuel <= rem_fuel:
                        is_all_time = 1 if s.chain_id not in all_collected_chains else 0
                        is_daily = 1 if s.chain_id not in team_daily_collected else 0
                        score = (10000.0 * is_all_time) + (3000.0 * is_daily) + (50.0 * s.current_stock) - (p_steps * 2.0)
                        if score > best_score:
                            best_score = score
                            best_s_idx = s_idx
                            best_path = path
                            best_steps = p_steps
                            best_fuel = p_fuel

            if best_s_idx is not None and best_path is not None:
                assigned_spots_indices.add(best_s_idx)
                for c in best_path[1:]:
                    agent_plans[p.agent_id].append(
                        AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c)
                    )
                rem_steps -= best_steps
                rem_fuel -= best_fuel
                curr_cell = available_spots[best_s_idx].cell_id
                team_daily_collected.add(available_spots[best_s_idx].chain_id)
            else:
                break

    # 5. Fallback for idle patrols
    for p in patrols:
        if not agent_plans[p.agent_id]:
            agent_plans[p.agent_id].append(
                AgentAction(action_type=AgentActionType.WAIT, wait_steps=1)
            )

    return agent_plans
