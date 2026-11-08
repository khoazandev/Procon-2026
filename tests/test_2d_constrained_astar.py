import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap
from solver.pathfinding import find_shortest_path_a_star


def test_road_vs_plain_fuel_constrained():
    """
    Dual-route map (8x8):
    Start at cell 0 (0,0), Goal at cell 2 (2,0).
    - Direct route via cell 1: cell 0 and cell 1 are ROAD (SMOOTH: 1 step, 2 fuel each).
      Wait: leaving cell 0 if cell 0 is PLAIN (2 steps, 1 fuel):
      Let's make cell 0 PLAIN (2 steps, 1 fuel).
      From cell 0 (0,0), neighbors are cell 1 (1,0) and cell 8 (0,1).
      Route A (via cell 1 -> cell 2): cell 1 is ROAD (SMOOTH: 1 step, 2 fuel).
        Total cost 0 -> 1 -> 2:
        - Leave 0 (PLAIN): 2 steps, 1 fuel
        - Leave 1 (ROAD): 1 step, 2 fuel
        Total = 3 steps, 3 fuel.
      Route B (via cell 8 -> cell 9 -> cell 2):
        Wait: from (0,1) [cell 8, odd row], neighbors include (1,0) [1] and (1,1) [9].
        From (1,0) [cell 1], if cell 1 is ROAD, let's check (0,1) [cell 8] -> (1,1) [cell 9] -> (2,0) [cell 2]:
        In odd-r: (1,1) [cell 9, odd row] has upper-right neighbor (1+1, 1-1) = (2,0) [cell 2]!
        So 0 -> 8 -> 9 -> 2 is a valid 3-hop path:
        - Leave 0 (PLAIN): 2 steps, 1 fuel
        - Leave 8 (PLAIN): 2 steps, 1 fuel
        - Leave 9 (PLAIN): 2 steps, 1 fuel
        Total = 6 steps, 3 fuel.
      To make Route A cost 4 fuel and 2 steps, set cell 0 = ROAD (1 step, 2 fuel) and cell 1 = ROAD (1 step, 2 fuel):
      Wait: if cell 0 is PLAIN (2 steps, 1 fuel), let's make goal cell 3 (3,0):
      Route A (Road): 0 -> 1 -> 2 -> 3 where 1 and 2 are ROAD (SMOOTH: 1 step, 2 fuel):
        - Leave 0 (PLAIN): 2s, 1f
        - Leave 1 (ROAD): 1s, 2f
        - Leave 2 (ROAD): 1s, 2f
        Total Route A = 4 steps, 5 fuel.
      Route B (Plain): 0 -> 8 -> 9 -> 10 -> 3 where 8, 9, 10 are PLAIN (2s, 1f):
        (0,0)[0] -> (0,1)[8] -> (1,1)[9] -> (2,1)[10] -> (3,0)[3] (since (2,1) odd row has upper-right (3,0)[3]):
        - Leave 0 (PLAIN): 2s, 1f
        - Leave 8 (PLAIN): 2s, 1f
        - Leave 9 (PLAIN): 2s, 1f
        - Leave 10 (PLAIN): 2s, 1f
        Total Route B = 8 steps, 4 fuel.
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
