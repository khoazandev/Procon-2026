import heapq
from typing import Optional, List
from core.map import GameMap
from core.coordinates import cell_id_to_xy, get_neighbors, hex_distance
from core.terrain import TerrainType

def find_shortest_path_a_star(
    game_map: GameMap,
    start_cell: int,
    goal_cell: int,
    max_steps: Optional[int] = None,
) -> Optional[List[int]]:
    if start_cell == goal_cell:
        return [start_cell]

    w = game_map.width
    h = game_map.height
    terrain = game_map.terrain_grid

    gx, gy = cell_id_to_xy(goal_cell, w)
    sx, sy = cell_id_to_xy(start_cell, w)
    start_h = hex_distance(sx, sy, gx, gy)

    # Priority queue: (f_score, cost_so_far, current_cell)
    frontier = [(start_h, 0, start_cell)]
    visited_costs = {start_cell: 0}
    came_from = {}

    while frontier:
        f, cost, curr = heapq.heappop(frontier)

        if curr == goal_cell:
            path = [curr]
            while curr in came_from:
                curr = came_from[curr]
                path.append(curr)
            path.reverse()
            return path

        if cost > visited_costs.get(curr, float("inf")):
            continue

        if max_steps is not None and cost >= max_steps:
            continue

        curr_cost = game_map.get_movement_cost(curr).steps
        cx, cy = cell_id_to_xy(curr, w)

        for nx, ny in get_neighbors(cx, cy, w, h):
            nid = ny * w + nx
            if terrain[nid] == TerrainType.POND:
                continue

            new_cost = cost + curr_cost
            if max_steps is not None and new_cost > max_steps:
                continue

            if new_cost < visited_costs.get(nid, float("inf")):
                visited_costs[nid] = new_cost
                came_from[nid] = curr
                nh = hex_distance(nx, ny, gx, gy)
                heapq.heappush(frontier, (new_cost + nh, new_cost, nid))

    return None
