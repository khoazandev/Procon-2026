import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from solver.pathfinding import find_shortest_path_a_star
from solver.anytime_local_search import (
    PathEntry,
    precompute_distance_matrix,
)


def test_distance_matrix_precomputation():
    """
    Verifies that precomputing the all-pairs distance matrix produces exact
    matches with find_shortest_path_a_star and calculates correct step and fuel costs.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[1] = TerrainType.ROAD
    grid[2] = TerrainType.MOUNTAIN
    grid[3] = TerrainType.POND

    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=5, current_stock=5),
        20: UdonSpot(spot_id=1, cell_id=20, chain_id=1, max_stock=5, current_stock=5),
        30: UdonSpot(spot_id=2, cell_id=30, chain_id=2, max_stock=5, current_stock=5),
    }
    road_states = {1: RoadState.SMOOTH}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots, road_states=road_states)

    nodes = [0, 10, 20, 30]
    dist_matrix = precompute_distance_matrix(game_map, nodes)

    # 1. Check all pairs exist
    for u in nodes:
        for v in nodes:
            assert (u, v) in dist_matrix, f"Missing pair ({u}, {v}) in dist_matrix"

    # 2. Check identity: (u, u) -> steps=0, fuel=0, path=[u]
    for u in nodes:
        entry = dist_matrix[(u, u)]
        assert entry.steps == 0
        assert entry.fuel == 0
        assert entry.path == [u]

    # 3. Check (0, 10) matches A*
    entry_0_10 = dist_matrix[(0, 10)]
    astar_path = find_shortest_path_a_star(game_map, 0, 10)
    assert astar_path is not None
    assert entry_0_10.path == astar_path
    expected_steps = sum(game_map.get_movement_cost(c).steps for c in astar_path[:-1])
    expected_fuel = sum(game_map.get_movement_cost(c).fuel for c in astar_path[:-1])
    assert entry_0_10.steps == expected_steps
    assert entry_0_10.fuel == expected_fuel
