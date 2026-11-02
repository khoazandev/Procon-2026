from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType
from solver.fleet_role_allocator import allocate_fleet_roles


def test_lake_obstacle_avoids_euclidean_trap():
    """
    On a 10x10 map, Udon spots are at (5, 5) [cell 55] and (6, 5) [cell 56].
    Agent 0 is at (4, 5) [cell 54] — Euclidean distance 1.0, but completely walled off
    on its right side by a vertical POND barrier so it must detour all the way around!
    Agent 1 is at (5, 7) [cell 75] — Euclidean distance 2.0, with an unobstructed direct path (2 hops).
    Topological BFS 1-Median must select Agent 1 as REFUEL instead of the Euclidean-trapped Agent 0.
    """
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)

    # Create a POND wall separating column 4 from column 5 across rows 1..8
    for r in range(1, 9):
        grid[r * w + 4] = TerrainType.POND

    # Place Agent 0 at (3, 5) [cell 53], just left of the POND wall
    # Place Udon spots at (5, 5) [cell 55] and (6, 5) [cell 56], just right of the POND wall
    # Place Agent 1 at (7, 5) [cell 57], unobstructed 2 hops from cell 55 and 1 hop from cell 56
    # Wait: Euclidean centroid of spots (5,5) and (5,5) -> let's use a single spot at (5, 5) [cell 55]:
    # Agent 0 at (3, 5) [cell 53]: Euclidean distance to (5,5) is 2.0, but blocked by POND wall at col 4!
    # Agent 1 at (8, 5) [cell 58]: Euclidean distance to (5,5) is 3.0, unobstructed (3 hops)!
    # Agent 2 at (0, 0) [cell 0]: far corner.
    spots = {
        55: UdonSpot(spot_id=0, cell_id=55, chain_id=0, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    starting_cells = {
        0: 53,  # (3, 5): Euclidean dist = 2.0, topological BFS dist = 9+ steps around wall
        1: 58,  # (8, 5): Euclidean dist = 3.0, topological BFS dist = 3 steps direct
        2: 0,   # (0, 0): far corner
    }

    roles = allocate_fleet_roles(game_map, starting_cells)
    assert roles[1] == AgentType.REFUEL
    assert roles[0] == AgentType.PATROL
    assert roles[2] == AgentType.PATROL


def test_exact_1_median_centrality():
    """
    Verifies that role allocation sorts agents by exact sum of BFS topological step distances
    to all Udon spots.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        3: UdonSpot(spot_id=1, cell_id=3, chain_id=1, max_stock=2, current_stock=2),
        10: UdonSpot(spot_id=2, cell_id=10, chain_id=2, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # Cell 2 is adjacent to 1, 3, and 10 (distance 1 to each -> sum = 3)
    starting_cells = {
        10: 63,  # bottom-right corner
        20: 2,   # exact 1-median
        30: 56,  # bottom-left corner
    }
    roles = allocate_fleet_roles(game_map, starting_cells)
    assert roles[20] == AgentType.REFUEL
    assert roles[10] == AgentType.PATROL
    assert roles[30] == AgentType.PATROL
