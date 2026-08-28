from core.map import GameMap
from core.agent import AgentState, AgentType
from solver.pathfinding import find_shortest_path_a_star

def needs_refueling(patrol: AgentState, safety_margin: int = 3) -> bool:
    if patrol.agent_type != AgentType.PATROL:
        return False
    # If fuel is at or below safety margin, or below 35% of max fuel
    threshold = max(safety_margin, int(patrol.max_fuel * 0.35))
    return patrol.fuel <= threshold

def find_rendezvous_cell(game_map: GameMap, patrol: AgentState, refuel: AgentState) -> int | None:
    # Compute path from refuel to patrol
    path = find_shortest_path_a_star(game_map, refuel.cell_id, patrol.cell_id)
    if not path:
        return None
    # If refuel can reach patrol, the meeting point is either patrol's current cell or halfway
    # When patrol is critically low, meeting at patrol's current cell is safest
    return patrol.cell_id

def plan_refueling_car_route(
    game_map: GameMap,
    refuel: AgentState,
    patrols: list[AgentState],
) -> list[int]:
    # Sort patrols needing fuel by remaining fuel (lowest first)
    needy_patrols = [p for p in patrols if p.agent_type == AgentType.PATROL and needs_refueling(p)]
    if not needy_patrols:
        # If no patrol is low, follow the closest patrol car
        patrol_cars = [p for p in patrols if p.agent_type == AgentType.PATROL]
        if not patrol_cars:
            return []
        target = patrol_cars[0]
        path = find_shortest_path_a_star(game_map, refuel.cell_id, target.cell_id)
        return path if path else []

    needy_patrols.sort(key=lambda p: (p.fuel, p.agent_id))
    
    full_route = [refuel.cell_id]
    curr_cell = refuel.cell_id

    for patrol in needy_patrols:
        path = find_shortest_path_a_star(game_map, curr_cell, patrol.cell_id)
        if path and len(path) > 1:
            full_route.extend(path[1:])
            curr_cell = patrol.cell_id

    return full_route
