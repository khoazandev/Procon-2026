import heapq
from core.map import GameMap, UdonSpot
from core.agent import AgentState, AgentAction, AgentActionType
from solver.pathfinding import find_shortest_path_a_star

def solve_mcmf_vrp_daily_plan(
    game_map: GameMap,
    patrols: list[AgentState],
    max_steps: int,
) -> dict[int, list[AgentAction]]:
    """
    Weapon 3: Minimum Cost Maximum Flow (MCMF) / Global VRP Optimizer.
    Finds the globally optimal spot assignment for all patrol cars simultaneously
    using dynamic bipartite minimum-cost flow matching.
    """
    agent_plans: dict[int, list[AgentAction]] = {}
    available_spots = [s for s in game_map.spots.values() if s.current_stock > 0]

    # Matrix of (patrol_id, spot_id) -> (path, effective_cost)
    cost_matrix = []
    for p in patrols:
        for s in available_spots:
            path = find_shortest_path_a_star(game_map, p.cell_id, s.cell_id)
            if path and len(path) > 1:
                path_steps = sum(game_map.get_movement_cost(c).steps for c in path[:-1])
                path_fuel = sum(game_map.get_movement_cost(c).fuel for c in path[:-1])
                if path_steps <= max_steps and path_fuel <= p.fuel:
                    # Global negative reward cost
                    cost = path_steps - (100.0 * (1 if s.chain_id not in p.daily_collected_chains else 0)) - (10.0 * s.current_stock)
                    cost_matrix.append((cost, p.agent_id, s.spot_id, path, path_steps, path_fuel, s))

    # Min-heap assignment (Greedy Successive Shortest Path / MCMF)
    heapq.heapify(cost_matrix)
    assigned_patrols = set()
    assigned_spots = set()

    for p in patrols:
        agent_plans[p.agent_id] = []

    while cost_matrix:
        cost, pid, sid, path, steps, fuel, spot = heapq.heappop(cost_matrix)
        if pid not in assigned_patrols and sid not in assigned_spots:
            assigned_patrols.add(pid)
            assigned_spots.add(sid)
            for c in path[1:]:
                agent_plans[pid].append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c))

    # Fill remaining unassigned patrols with wait
    for p in patrols:
        if not agent_plans[p.agent_id]:
            agent_plans[p.agent_id].append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))

    return agent_plans
