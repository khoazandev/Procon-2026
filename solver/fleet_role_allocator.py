"""
Fleet Role Allocator for Procon-2026 HEXUDON.
Computes mathematically optimal fleet role assignments (PATROL vs REFUEL)
prior to match start, considering:
1. Map dimensions (width x height) and cell connectivity.
2. Total agent fleet size (3 to 8 agents).
3. Geometric centrality of starting cells relative to Udon clusters.
"""
from typing import Dict, List, Tuple
from core.map import GameMap
from core.agent import AgentType, AgentState
from core.coordinates import cell_id_to_xy, hex_distance


def determine_optimal_refuel_count(width: int, height: int, num_agents: int) -> int:
    """
    Determines how many refuel cars to field:
    - 3 or 4 agents: exactly 1 refuel car.
    - 5 or 6 agents: 1 refuel car on small/medium maps, 2 on large maps (> 400 cells).
    - 7 or 8 agents: exactly 2 refuel cars.
    """
    if num_agents <= 4:
        return 1
    elif num_agents in (5, 6):
        total_cells = width * height
        return 2 if total_cells > 400 else 1
    else:
        return 2


def allocate_fleet_roles(
    game_map: GameMap,
    agent_starting_cells: Dict[int, int],  # agent_id -> starting_cell_id
) -> Dict[int, AgentType]:
    """
    Allocates PATROL and REFUEL roles to agents.
    The agent(s) closest to the spatial median / centroid of Udon spots
    is assigned REFUEL role, maximizing in-flight rendezvous coverage.
    Remaining agents are assigned PATROL role.
    """
    num_agents = len(agent_starting_cells)
    if num_agents == 0:
        return {}

    num_refuels = determine_optimal_refuel_count(game_map.width, game_map.height, num_agents)

    # 1. Compute Centroid of Udon Spots
    spots = list(game_map.spots.values())
    if spots:
        spot_coords = [cell_id_to_xy(s.cell_id, game_map.width) for s in spots]
        avg_x = sum(c[0] for c in spot_coords) / len(spot_coords)
        avg_y = sum(c[1] for c in spot_coords) / len(spot_coords)
    else:
        avg_x = game_map.width / 2.0
        avg_y = game_map.height / 2.0

    # 2. Score each agent by distance to the Udon centroid
    agent_centrality: List[Tuple[float, int]] = []
    for agent_id, cell_id in agent_starting_cells.items():
        ax, ay = cell_id_to_xy(cell_id, game_map.width)
        # Distance to centroid
        dist_to_centroid = ((ax - avg_x) ** 2 + (ay - avg_y) ** 2) ** 0.5
        agent_centrality.append((dist_to_centroid, agent_id))

    # Sort by closeness to center
    agent_centrality.sort(key=lambda x: x[0])

    # The most central agents become REFUEL
    refuel_ids = {agent_centrality[i][1] for i in range(min(num_refuels, num_agents))}

    roles: Dict[int, AgentType] = {}
    for agent_id in agent_starting_cells:
        if agent_id in refuel_ids:
            roles[agent_id] = AgentType.REFUEL
        else:
            roles[agent_id] = AgentType.PATROL

    return roles
