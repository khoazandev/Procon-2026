from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType
from solver.fleet_role_allocator import allocate_fleet_roles


def test_lake_obstacle_avoids_euclidean_trap():
    """
    On a 10x10 map, Udon spot is at (5, 5) [cell 55].
    Agent 0 at (3, 5) [cell 53] is blocked by a vertical POND barrier at col 4.
    Agent 1 at (8, 5) [cell 58] has an unobstructed direct path.
    Topological step distance must select Agent 1 as REFUEL.
    """
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    for r in range(1, 9):
        grid[r * w + 4] = TerrainType.POND

    spots = {
        55: UdonSpot(spot_id=0, cell_id=55, chain_id=0, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    starting_cells = {
        0: 53,
        1: 58,
        2: 0,
    }

    roles = allocate_fleet_roles(game_map, starting_cells)
    assert roles[1] == AgentType.REFUEL
    assert roles[0] == AgentType.PATROL
    assert roles[2] == AgentType.PATROL


def test_exact_1_median_centrality():
    """
    Verifies that role allocation sorts agents by exact sum of topological step distances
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

    starting_cells = {
        10: 63,
        20: 2,
        30: 56,
    }
    roles = allocate_fleet_roles(game_map, starting_cells)
    assert roles[20] == AgentType.REFUEL
    assert roles[10] == AgentType.PATROL
    assert roles[30] == AgentType.PATROL


def test_two_median_dispersion_spreads_refuel_cars_across_clusters():
    """
    With 7 agents (num_refuels == 2) and two distant spot clusters (West at col 1, East at col 14),
    two adjacent center agents at (7, 4) and (8, 4) have the lowest individual 1-median sums,
    but picking one West agent (1, 4) and one East agent (14, 4) minimizes the 2-median objective!
    """
    w, h = 16, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        3 * w + 1: UdonSpot(spot_id=0, cell_id=3 * w + 1, chain_id=0, max_stock=2, current_stock=2),
        5 * w + 1: UdonSpot(spot_id=1, cell_id=5 * w + 1, chain_id=1, max_stock=2, current_stock=2),
        3 * w + 14: UdonSpot(spot_id=2, cell_id=3 * w + 14, chain_id=2, max_stock=2, current_stock=2),
        5 * w + 14: UdonSpot(spot_id=3, cell_id=5 * w + 14, chain_id=3, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    starting_cells = {
        0: 4 * w + 7,   # center-left (best 1-median, poor 2-median pair)
        1: 4 * w + 8,   # center-right (second-best 1-median, redundant with agent 0)
        2: 4 * w + 1,   # West cluster hub
        3: 4 * w + 14,  # East cluster hub
        4: 0,
        5: 15,
        6: 7 * w,
    }
    roles = allocate_fleet_roles(game_map, starting_cells)
    refuel_ids = {aid for aid, role in roles.items() if role == AgentType.REFUEL}
    assert refuel_ids == {2, 3}


def test_fuel_sufficiency_allocates_all_patrol():
    """
    When fuel_limit >= 2 * sum(day_steps), even worst-case 2.0 fuel/step on smooth roads
    cannot exhaust any agent across the entire match, so all agents become PATROL.
    """
    w, h = 16, 16
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    starting_cells = {i: i for i in range(7)}

    roles = allocate_fleet_roles(game_map, starting_cells, day_steps=[30, 30, 40], fuel_limit=200)
    assert all(role == AgentType.PATROL for role in roles.values())

    single = allocate_fleet_roles(game_map, {0: 0}, day_steps=[30, 30], fuel_limit=20)
    assert single == {0: AgentType.PATROL}
