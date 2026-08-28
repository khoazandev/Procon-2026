import heapq
from core.map import GameMap
from core.coordinates import cell_id_to_xy, get_neighbors, xy_to_cell_id, hex_distance
from core.terrain import TerrainType

def find_shortest_path_a_star(game_map: GameMap, start_cell: int, goal_cell: int) -> list[int] | None:
    if start_cell == goal_cell:
        return [start_cell]

    gx, gy = cell_id_to_xy(goal_cell, game_map.width)

    # Priority queue: (f_score, cost_so_far, current_cell, path)
    sx, sy = cell_id_to_xy(start_cell, game_map.width)
    start_h = hex_distance(sx, sy, gx, gy)

    frontier = [(start_h, 0, start_cell, [start_cell])]
    visited_costs = {start_cell: 0}

    while frontier:
        f, cost, curr, path = heapq.heappop(frontier)

        if curr == goal_cell:
            return path

        if cost > visited_costs.get(curr, float("inf")):
            continue

        cx, cy = cell_id_to_xy(curr, game_map.width)
        curr_cost = game_map.get_movement_cost(curr)

        for nx, ny in get_neighbors(cx, cy, game_map.width, game_map.height):
            nid = xy_to_cell_id(nx, ny, game_map.width)
            if game_map.terrain_grid[nid] == TerrainType.POND:
                continue

            new_cost = cost + curr_cost.steps
            if new_cost < visited_costs.get(nid, float("inf")):
                visited_costs[nid] = new_cost
                nh = hex_distance(nx, ny, gx, gy)
                heapq.heappush(frontier, (new_cost + nh, new_cost, nid, path + [nid]))

    return None
