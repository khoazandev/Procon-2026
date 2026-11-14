from core.terrain import TerrainType
from core.map import GameMap
from solver.pathfinding import find_shortest_path_a_star


def test_road_vs_plain_fuel_constrained():
    """
    Dual-route 8x8 map from cell 0 (0,0) to cell 3 (3,0):
    - Route A (Road): 0 -> 1 -> 2 -> 3 (cells 1, 2 ROAD: 4 steps, 5 fuel).
    - Route B (Plain): 0 -> 9 -> 10 -> 11 -> 3 (all PLAIN: 8 steps, 4 fuel).
    """
    w, h = 8, 8
    grid = [TerrainType.POND] * (w * h)
    # Enable Route A: 0 -> 1 -> 2 -> 3
    grid[0] = TerrainType.PLAIN
    grid[1] = TerrainType.ROAD
    grid[2] = TerrainType.ROAD
    grid[3] = TerrainType.PLAIN
    # Enable Route B: 0 -> 9 -> 10 -> 11 -> 3 (even-r row 1 under 0..3)
    grid[9] = TerrainType.PLAIN
    grid[10] = TerrainType.PLAIN
    grid[11] = TerrainType.PLAIN

    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    # With plenty of fuel (max_fuel=10), A* selects faster Road Route A (4 steps, 5 fuel)
    path_fast = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=3, max_steps=20, max_fuel=10)
    assert path_fast == [0, 1, 2, 3]

    # With tight fuel (max_fuel=4), Route A (5 fuel) is infeasible; A* selects Plain Route B (8 steps, 4 fuel)
    path_fuel_safe = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=3, max_steps=20, max_fuel=4)
    assert path_fuel_safe == [0, 9, 10, 11, 3]


def test_unsolvable_fuel_returns_none():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    # Moving from 0 to 3 takes at least 3 hops = 3 fuel on Plain. With max_fuel=2, must return None.
    path = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=3, max_steps=20, max_fuel=2)
    assert path is None


def test_backward_compatible_1d():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[1] = TerrainType.ROAD
    grid[2] = TerrainType.ROAD
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    path_1d = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=3, max_steps=20)
    path_2d_unconstrained = find_shortest_path_a_star(
        game_map, start_cell=0, goal_cell=3, max_steps=20, max_fuel=None
    )
    assert path_1d == path_2d_unconstrained
    assert path_1d == [0, 1, 2, 3]


def test_fuel_weight_step_limit_no_false_negative():
    """
    When fuel_weight > 0 causes a lower-fuel/higher-step Plain path to dominate an
    intermediate cell (11) and then miss max_steps at the goal (19), A* must fall
    back to unweighted 1D A* instead of falsely returning None.
    """
    w, h = 8, 8
    grid = [TerrainType.POND] * (w * h)
    for c in (0, 1, 2):
        grid[c] = TerrainType.ROAD
    for c in (9, 10, 11, 19):
        grid[c] = TerrainType.PLAIN

    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    path_unconstrained = find_shortest_path_a_star(
        game_map, start_cell=0, goal_cell=19, max_steps=6, max_fuel=None, fuel_weight=2.0
    )
    assert path_unconstrained == [0, 1, 2, 11, 19]

    path_constrained = find_shortest_path_a_star(
        game_map, start_cell=0, goal_cell=19, max_steps=6, max_fuel=10, fuel_weight=2.0
    )
    assert path_constrained == [0, 1, 2, 11, 19]
