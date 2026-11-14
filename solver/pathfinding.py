import heapq
from typing import Optional, List, Dict
from core.map import GameMap
from core.coordinates import cell_id_to_xy, get_neighbors, hex_distance
from core.terrain import TerrainType


def _find_1d_a_star(
    game_map: GameMap,
    start_cell: int,
    goal_cell: int,
    max_steps: Optional[int] = None,
    fuel_weight: float = 0.0,
) -> Optional[List[int]]:
    w = game_map.width
    h = game_map.height
    terrain = game_map.terrain_grid

    gx, gy = cell_id_to_xy(goal_cell, w)
    sx, sy = cell_id_to_xy(start_cell, w)
    start_h = hex_distance(sx, sy, gx, gy)
    if max_steps is not None and start_h > max_steps:
        return None
    if start_h == 1 and terrain[goal_cell] != TerrainType.POND:
        sc = game_map.get_movement_cost(start_cell).steps
        if max_steps is None or sc <= max_steps:
            return [start_cell, goal_cell]

    h_mult = min(1.0 + 2.0 * fuel_weight, 2.0 + fuel_weight) if fuel_weight > 0.0 else 1.0
    frontier = [(start_h * h_mult, 0.0, 0, 0, start_cell)]
    visited_costs = {start_cell: (0.0, 0, 0)}
    came_from = {}

    while frontier:
        _, obj, cost, fuel, curr = heapq.heappop(frontier)

        if curr == goal_cell:
            path = [curr]
            while curr in came_from:
                curr = came_from[curr]
                path.append(curr)
            path.reverse()
            return path

        best_obj, best_cost, best_fuel = visited_costs.get(curr, (1e18, 999999, 999999))
        if (obj, cost, fuel) > (best_obj, best_cost, best_fuel):
            continue

        if max_steps is not None and cost >= max_steps:
            continue

        move_cost = game_map.get_movement_cost(curr)
        curr_cost = move_cost.steps
        curr_fuel = move_cost.fuel
        new_cost = cost + curr_cost
        if max_steps is not None and new_cost > max_steps:
            continue
        new_fuel = fuel + curr_fuel
        new_obj = new_cost + fuel_weight * new_fuel
        cx, cy = cell_id_to_xy(curr, w)

        for nx, ny in get_neighbors(cx, cy, w, h):
            nid = ny * w + nx
            if terrain[nid] == TerrainType.POND:
                continue

            nh = hex_distance(nx, ny, gx, gy)
            if max_steps is not None and new_cost + nh > max_steps:
                continue

            prev = visited_costs.get(nid, (1e18, 999999, 999999))
            cand = (new_obj, new_cost, new_fuel)
            if cand < prev:
                visited_costs[nid] = cand
                came_from[nid] = curr
                heapq.heappush(frontier, (new_obj + nh * h_mult, new_obj, new_cost, new_fuel, nid))

    return None


def find_shortest_path_a_star(
    game_map: GameMap,
    start_cell: int,
    goal_cell: int,
    max_steps: Optional[int] = None,
    max_fuel: Optional[int] = None,
    fuel_weight: float = 0.0,
) -> Optional[List[int]]:
    if start_cell == goal_cell:
        return [start_cell]

    if max_fuel is not None and max_fuel <= 0:
        return None

    # Fast path: run 1D step-optimal (or fuel-weighted) A* first
    path_1d = _find_1d_a_star(game_map, start_cell, goal_cell, max_steps=max_steps, fuel_weight=fuel_weight)
    if path_1d is None and fuel_weight > 0.0 and max_steps is not None:
        path_1d = _find_1d_a_star(game_map, start_cell, goal_cell, max_steps=max_steps, fuel_weight=0.0)
    if max_fuel is None or path_1d is None:
        return path_1d

    # Check if the 1D shortest-step path already satisfies max_fuel
    fuel_1d = sum(game_map.get_movement_cost(c).fuel for c in path_1d[:-1])
    if fuel_1d <= max_fuel:
        return path_1d

    # 2D Pareto Resource-Constrained A*: state = (cell_id, fuel_used)
    w = game_map.width
    h = game_map.height
    terrain = game_map.terrain_grid

    gx, gy = cell_id_to_xy(goal_cell, w)
    sx, sy = cell_id_to_xy(start_cell, w)
    start_h = hex_distance(sx, sy, gx, gy)

    # best_steps[cell_id] maps fuel_used -> min_steps
    best_steps: Dict[int, Dict[int, int]] = {start_cell: {0: 0}}
    # Priority queue: (f_score, steps_so_far, fuel_so_far, curr_cell, path)
    frontier = [(start_h, 0, 0, start_cell, [start_cell])]

    while frontier:
        _, steps_so_far, fuel_so_far, curr, path = heapq.heappop(frontier)

        if curr == goal_cell:
            return path

        cell_front = best_steps.get(curr)
        if cell_front is not None:
            # Check if dominated by an existing state with <= fuel and < steps
            if steps_so_far > cell_front.get(fuel_so_far, 999999):
                continue

        cost_obj = game_map.get_movement_cost(curr)
        step_c = cost_obj.steps
        fuel_c = cost_obj.fuel

        new_steps = steps_so_far + step_c
        new_fuel = fuel_so_far + fuel_c

        if max_steps is not None and new_steps > max_steps:
            continue
        if new_fuel > max_fuel:
            continue

        cx, cy = cell_id_to_xy(curr, w)
        for nx, ny in get_neighbors(cx, cy, w, h):
            nid = ny * w + nx
            if terrain[nid] == TerrainType.POND:
                continue

            nid_front = best_steps.get(nid)
            if nid_front is not None:
                # Pareto dominance check: any f_prev <= new_fuel with s_prev <= new_steps?
                dominated = any(
                    f_prev <= new_fuel and s_prev <= new_steps
                    for f_prev, s_prev in nid_front.items()
                )
                if dominated:
                    continue
                nid_front[new_fuel] = new_steps
            else:
                best_steps[nid] = {new_fuel: new_steps}

            nh = hex_distance(nx, ny, gx, gy)
            if max_steps is not None and new_steps + nh > max_steps:
                continue

            heapq.heappush(
                frontier,
                (new_steps + nh, new_steps, new_fuel, nid, path + [nid]),
            )

    return None
