import math
from core.map import GameMap
from core.terrain import TerrainType, RoadState
from core.agent import AgentState, AgentAction, AgentActionType
from solver.pathfinding import find_shortest_path_a_star

def detect_chokepoints_and_plan_sabotage(
    game_map: GameMap,
    num_teams: int = 8,
    jam_threshold: float = 6.0,
) -> list[int]:
    """
    Weapon 2: Traffic Sabotage Engine.
    Detects critical road chokepoints that connect dense Udon clusters.
    """
    road_cells = [cid for cid, t in enumerate(game_map.terrain_grid) if t == TerrainType.ROAD]
    if not road_cells:
        return []

    # Score each road cell by how many shortest paths between Udon spots pass through it
    spot_cells = list(game_map.spots.keys())
    road_usage_score = {rc: 0 for rc in road_cells}

    for i in range(len(spot_cells)):
        for j in range(i + 1, len(spot_cells)):
            p1, p2 = spot_cells[i], spot_cells[j]
            path = find_shortest_path_a_star(game_map, p1, p2)
            if path:
                for c in path:
                    if c in road_usage_score:
                        road_usage_score[c] += 1

    # Sort road cells by betweenness centrality score
    sorted_chokepoints = sorted(road_cells, key=lambda rc: road_usage_score[rc], reverse=True)
    return sorted_chokepoints[:8]

def plan_sabotage_route(
    game_map: GameMap,
    refuel: AgentState,
    target_chokepoints: list[int],
    max_steps: int,
) -> list[AgentAction]:
    """
    Routes the Refuel Car (infinite fuel) on Day 1 to repeatedly occupy target chokepoints,
    deliberately generating road stops to force them into JAM (4 steps) on Day 2 for all opponents!
    """
    actions: list[AgentAction] = []
    curr = refuel.cell_id
    used_steps = 0

    for chokepoint in target_chokepoints:
        if used_steps >= max_steps:
            break
        path = find_shortest_path_a_star(game_map, curr, chokepoint)
        if path and len(path) > 1:
            for c in path[1:]:
                cost = game_map.get_movement_cost(curr)
                if used_steps + cost.steps <= max_steps:
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c))
                    used_steps += cost.steps
                    curr = c
            # Linger on the chokepoint to generate multiple stops
            while used_steps < max_steps and len(actions) < max_steps:
                actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))
                used_steps += 1

    if not actions:
        actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))

    return actions
