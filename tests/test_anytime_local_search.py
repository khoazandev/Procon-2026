import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from solver.pathfinding import find_shortest_path_a_star
from solver.anytime_local_search import (
    PathEntry,
    precompute_distance_matrix,
    evaluate_tour_cost,
    reconstruct_plan_from_tour,
    evaluate_team_score,
    is_strictly_better_score,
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


def test_strict_monotonicity():
    """
    Verifies that is_strictly_better_score implements the exact lexicographical
    priority of NAPROCK (Chains -> DailySum -> Udons -> -TotalSteps),
    and that evaluate_tour_cost and reconstruct_plan_from_tour operate consistently.
    """
    # 1. Lexicographical comparisons:
    # Priority 1: Chains
    assert is_strictly_better_score((5, 7, 12, -40), (4, 10, 20, -10)) is True
    assert is_strictly_better_score((4, 10, 20, -10), (5, 7, 12, -40)) is False

    # Priority 2: Daily Sum
    assert is_strictly_better_score((5, 8, 12, -40), (5, 7, 20, -10)) is True
    assert is_strictly_better_score((5, 7, 20, -10), (5, 8, 12, -40)) is False

    # Priority 3: Udons
    assert is_strictly_better_score((5, 7, 13, -40), (5, 7, 12, -10)) is True
    assert is_strictly_better_score((5, 7, 12, -10), (5, 7, 13, -40)) is False

    # Priority 4: Lower total steps (-TotalSteps is higher)
    assert is_strictly_better_score((5, 7, 12, -35), (5, 7, 12, -40)) is True
    assert is_strictly_better_score((5, 7, 12, -40), (5, 7, 12, -35)) is False

    # Critical failure protection: Dropping an Udon to save steps is strictly rejected!
    assert is_strictly_better_score((5, 7, 11, -20), (5, 7, 12, -40)) is False

    # Equal score is NOT strictly better
    assert is_strictly_better_score((5, 7, 12, -40), (5, 7, 12, -40)) is False

    # 2. Test tour cost and plan reconstruction
    w, h = 6, 6
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        5: UdonSpot(spot_id=0, cell_id=5, chain_id=1, max_stock=3, current_stock=3),
        15: UdonSpot(spot_id=1, cell_id=15, chain_id=2, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    nodes = [0, 5, 15]
    dist_matrix = precompute_distance_matrix(game_map, nodes)

    tour = [0, 5, 15]
    steps, fuel = evaluate_tour_cost(tour, dist_matrix)
    assert steps == dist_matrix[(0, 5)].steps + dist_matrix[(5, 15)].steps
    assert fuel == dist_matrix[(0, 5)].fuel + dist_matrix[(5, 15)].fuel

    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    plan = reconstruct_plan_from_tour(1, tour, dist_matrix, game_map, max_steps=10)
    assert len(plan) > 0
    # Must contain MOVE actions reaching spot 5
    action_types = [a.action_type for a in plan]
    assert AgentActionType.MOVE in action_types
    target_cells = [a.target_cell_id for a in plan if a.action_type == AgentActionType.MOVE]
    assert 5 in target_cells

    # 3. Test team score evaluation
    plans = {1: plan}
    score = evaluate_team_score(plans, [patrol], game_map, all_collected_chains=set())
    # score tuple: (all_time_chains, daily_sum, udons, -total_steps)
    assert score[0] >= 1  # at least chain 1 was collected
    assert score[2] >= 1  # at least 1 udon
    assert score[3] < 0   # steps consumed is negative
