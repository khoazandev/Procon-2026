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
    try_insert_spot,
    AnytimeLocalSearchOptimizer,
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
    score = evaluate_team_score(plans, [patrol], game_map, all_collected_chains=set(), max_steps=10)
    # score tuple: (all_time_chains, daily_sum, udons, -total_steps)
    assert score[0] >= 1  # at least chain 1 was collected
    assert score[2] >= 1  # at least 1 udon
    assert score[3] < 0   # steps consumed is negative


def test_spot_insertion_captures_unvisited_chain():
    """
    Operator 1: Tests inserting an unvisited spot into an existing patrol tour.
    """
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=1, max_stock=5, current_stock=5),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=2, max_stock=5, current_stock=5),
        3: UdonSpot(spot_id=2, cell_id=3, chain_id=3, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    nodes = [0, 1, 2, 3]
    dist_matrix = precompute_distance_matrix(game_map, nodes)

    # Tour visits 0 -> 3 directly
    base_tour = [0, 3]
    # Try inserting unvisited spot 1 with plenty of steps
    new_tour = try_insert_spot(base_tour, 1, dist_matrix, max_steps=20, max_fuel=12)
    assert new_tour is not None
    assert 1 in new_tour
    assert len(new_tour) == 3

    # Try inserting with impossible step limit (e.g. max_steps = 2 when min steps to 1 and 3 is > 2)
    impossible_tour = try_insert_spot(base_tour, 1, dist_matrix, max_steps=1, max_fuel=12)
    assert impossible_tour is None


def test_watchdog_cooperative_cutoff_real_latency():
    """
    Verifies that AnytimeLocalSearchOptimizer obeys the deadline guard,
    yields GIL properly, and exits within <= 5ms of the deadline.
    """
    import time
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        i: UdonSpot(spot_id=i, cell_id=i * 2, chain_id=i, max_stock=5, current_stock=5)
        for i in range(1, 6)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    patrols = [
        AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    ]
    nodes = [0, 1] + [s.cell_id for s in spots.values()]
    dist_matrix = precompute_distance_matrix(game_map, nodes)

    optimizer = AnytimeLocalSearchOptimizer(
        game_map=game_map,
        all_collected_chains=set(),
        dist_matrix=dist_matrix,
    )

    base_plans = {
        1: [AgentAction(AgentActionType.MOVE, target_cell_id=0)],
        2: [AgentAction(AgentActionType.MOVE, target_cell_id=1)],
    }

    # Run for 50ms
    start_t = time.perf_counter()
    duration = 0.05
    deadline = start_t + duration

    improved = optimizer.optimize(
        patrols=patrols,
        base_plans=base_plans,
        max_steps=20,
        deadline=deadline,
    )
    exit_t = time.perf_counter()
    exit_latency_ms = (exit_t - deadline) * 1000.0

    # Must exit within <= 5ms of deadline
    assert exit_latency_ms < 5.0, f"Exit latency {exit_latency_ms:.2f}ms exceeds 5ms threshold"

    # If an improved plan was returned, it must be strictly better
    if improved is not None:
        cand_score = evaluate_team_score(improved, patrols, game_map, set(), 20)
        base_score = evaluate_team_score(base_plans, patrols, game_map, set(), 20)
        assert is_strictly_better_score(cand_score, base_score)


def test_sa_conserves_fuel_on_non_final_day_against_duplicate_chains():
    import time
    w, h = 16, 16
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots={
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        15: UdonSpot(spot_id=1, cell_id=15, chain_id=1, max_stock=2, current_stock=2),  # same chain 1, far away
    })
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=20, max_fuel=40)
    base_plan = {0: [AgentAction(AgentActionType.MOVE, target_cell_id=1), AgentAction(AgentActionType.MOVE, target_cell_id=2)]}
    dm = precompute_distance_matrix(game_map, [0, 2, 15])
    # On Day 1 of 5, patrol has 20/40 fuel; visiting cell 2 takes 2 fuel (leaving 18 >= reserve 10).
    # Visiting cell 15 (duplicate chain 1) would burn 13 more fuel (leaving 5 < reserve 10) for 0 new chains.
    opt_d1 = AnytimeLocalSearchOptimizer(game_map, {1}, dm, current_day=1, match_days=5)
    res_d1 = opt_d1.optimize([patrol], base_plan, max_steps=40, deadline=time.perf_counter() + 0.05)
    assert res_d1 is None  # refuses to burn reserve fuel for duplicate chain on Day 1


def test_prefix_split_sa_unfreezes_midday_refueled_patrol():
    import time
    w, h = 8, 8
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots={
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=1, max_stock=2, current_stock=2),
        3: UdonSpot(spot_id=1, cell_id=3, chain_id=2, max_stock=2, current_stock=2),
        5: UdonSpot(spot_id=2, cell_id=5, chain_id=3, max_stock=2, current_stock=2),
    })
    # Patrol starts at 0 with 1 fuel (enough for 0->1 at step 2), where Refuel at cell 1 refills it to 40 fuel.
    # Base plan visits 1 -> 2 -> 3 (uses 3 fuel > initial 1 fuel), but misses spot 5 (chain 3).
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=1, max_fuel=40)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=40, max_fuel=40)
    base_plan = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.MOVE, target_cell_id=2),
            AgentAction(AgentActionType.MOVE, target_cell_id=3),
        ],
        1: [AgentAction(AgentActionType.WAIT, wait_steps=20)],
    }
    dm = precompute_distance_matrix(game_map, [0, 1, 3, 5])
    opt = AnytimeLocalSearchOptimizer(game_map, set(), dm, refuels=[refuel])
    res = opt.optimize([patrol], base_plan, max_steps=20, deadline=time.perf_counter() + 0.05)
    assert res is not None
    assert 0 not in opt.last_frozen_ids
    assert opt.last_splits.get(0) == (1, 2)
    targets = [a.target_cell_id for a in res[0] if a.action_type == AgentActionType.MOVE]
    assert 1 in targets and 3 in targets and 5 in targets


def test_deterministic_annealing_and_cheapest_insertion_seed():
    import time
    w, h = 16, 16
    spots = {
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        5: UdonSpot(spot_id=1, cell_id=5, chain_id=2, max_stock=2, current_stock=2),
        9: UdonSpot(spot_id=2, cell_id=9, chain_id=3, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots=spots)
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=40, max_fuel=40)
    base_plan = {0: [AgentAction(AgentActionType.MOVE, target_cell_id=1), AgentAction(AgentActionType.MOVE, target_cell_id=2)]}
    dm = precompute_distance_matrix(game_map, [0, 2, 5, 9])
    opt1 = AnytimeLocalSearchOptimizer(game_map, set(), dm, seed=42)
    opt2 = AnytimeLocalSearchOptimizer(game_map, set(), dm, seed=42)
    res1 = opt1.optimize([patrol], base_plan, max_steps=30, deadline=time.perf_counter() + 0.5)
    res2 = opt2.optimize([patrol], base_plan, max_steps=30, deadline=time.perf_counter() + 1.0)
    assert res1 is not None and res1 == res2
    assert opt1.last_iterations == opt2.last_iterations == 9100




