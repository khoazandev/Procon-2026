"""
Fleet Role Allocator for Procon-2026 HEXUDON.
Computes mathematically optimal fleet role assignments (PATROL vs REFUEL)
prior to match start, considering:
1. Map dimensions (width x height) and cell connectivity.
2. Total agent fleet size (3 to 8 agents).
3. Hex-topological 1-median centrality via Single-Source BFS (avoiding POND obstacles).
"""
from collections import deque
from typing import Dict, List, Tuple
from core.map import GameMap
from core.agent import AgentType, AgentState
from core.terrain import TerrainType
from core.coordinates import cell_id_to_xy, hex_distance


def determine_optimal_refuel_count(width: int, height: int, num_agents: int) -> int:
    """
    Determines how many refuel cars to field:
    - 3 to 6 agents: 1 refuel car (3P+1R on 16x16, 4P+1R on 24x24).
    - 7 or 8 agents: 2 refuel cars (5P+2R on 32x32).
    """
    return 1 if num_agents <= 6 else 2


def _bfs_topological_distances(game_map: GameMap, start_cell: int) -> Dict[int, int]:
    """
    Runs a Single-Source BFS over passable hex cells from start_cell.
    Returns a dictionary mapping cell_id -> shortest topological hop distance.
    """
    terrain = game_map.terrain_grid
    dist: Dict[int, int] = {start_cell: 0}
    queue = deque([start_cell])

    while queue:
        curr = queue.popleft()
        d = dist[curr]
        for nbr in game_map.get_neighbors(curr):
            if terrain[nbr] != TerrainType.POND and nbr not in dist:
                dist[nbr] = d + 1
                queue.append(nbr)

    return dist


def allocate_fleet_roles(
    game_map: GameMap,
    agent_starting_cells: Dict[int, int],  # agent_id -> starting_cell_id
) -> Dict[int, AgentType]:
    """
    Allocates PATROL and REFUEL roles to agents using exact 1-median topological
    BFS distance summation across all Udon spots.
    """
    num_agents = len(agent_starting_cells)
    if num_agents == 0:
        return {}

    num_refuels = determine_optimal_refuel_count(game_map.width, game_map.height, num_agents)
    spots = list(game_map.spots.values())
    center_x = game_map.width / 2.0
    center_y = game_map.height / 2.0

    agent_centrality: List[Tuple[float, float, int]] = []
    for agent_id, cell_id in agent_starting_cells.items():
        ax, ay = cell_id_to_xy(cell_id, game_map.width)
        center_tiebreak = ((ax - center_x) ** 2 + (ay - center_y) ** 2) ** 0.5

        if spots:
            topo_dists = _bfs_topological_distances(game_map, cell_id)
            total_topo_dist = sum(topo_dists.get(s.cell_id, 999999) for s in spots)
        else:
            total_topo_dist = center_tiebreak

        agent_centrality.append((float(total_topo_dist), center_tiebreak, agent_id))

    agent_centrality.sort(key=lambda x: (x[0], x[1], x[2]))
    refuel_ids = {agent_centrality[i][2] for i in range(min(num_refuels, num_agents))}

    roles: Dict[int, AgentType] = {}
    for agent_id in agent_starting_cells:
        roles[agent_id] = AgentType.REFUEL if agent_id in refuel_ids else AgentType.PATROL

    return roles
