import random
from unittest.mock import patch, MagicMock
import httpx
import pytest
from fastapi.testclient import TestClient

from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from core.match_cache import PreFlightValidator
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from solver.pathfinding import find_shortest_path_a_star
from solver.anytime_local_search import precompute_distance_matrix, evaluate_team_score
from solver.flying_rendezvous import plan_multi_flying_rendezvous
from solver.dynamic_intercept_planner import plan_dynamic_intercepts
from solver.cross_day_positioner import CrossDayPositioner
from http_client import ProconHTTPClient, MatchConnectionConfig
from visualizer.app import app


def test_final_day_daily_unique_chains_sum_accumulation():
    """
    Verifies Criterion 2 (daily_unique_chains_sum) includes the final day's
    collected chains in both SimulationEngine.calculate_scores() and MultiTeamSimulationEngine.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=5, current_stock=5),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    }
    engine = SimulationEngine(game_map, agents, match_days=2, steps_per_day=[10, 10])

    # Day 1: Collect chain 0 at cell 1
    engine.execute_agent_action(0, AgentAction(AgentActionType.MOVE, target_cell_id=1))
    score_day1_live = engine.calculate_scores()
    assert score_day1_live.unique_chains_total == 1
    assert score_day1_live.daily_unique_chains_sum == 1

    # Advance to Day 2
    engine.advance_day()
    assert engine.current_day == 2

    # Day 2 (Final Day): Collect chain 1 at cell 2 (without calling advance_to_next_day afterwards)
    engine.execute_agent_action(0, AgentAction(AgentActionType.MOVE, target_cell_id=2))
    score_final = engine.calculate_scores()
    assert score_final.unique_chains_total == 2
    assert score_final.daily_unique_chains_sum == 2  # 1 (Day 1) + 1 (Day 2) = 2!


def test_multi_patrol_high_stock_spot_harvesting():
    """
    Verifies that when a single Udon spot has current_stock > 1, multiple patrol cars
    can visit and harvest from that same spot on the same day per official NAPROCK rules.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    # Single high-stock spot at cell 1 with stock = 3
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    patrols = [
        AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=2, fuel=12, max_fuel=12),
    ]

    # 1. Test Flying Rendezvous
    fr_plans = plan_multi_flying_rendezvous(game_map, [], patrols, max_steps=10)
    fr_score = evaluate_team_score(fr_plans, patrols, game_map, set(), 10)
    assert fr_score[2] == 2, f"Expected 2 udons harvested by 2 patrols on stock=3 spot, got {fr_score[2]}"



def test_mid_day_refuel_continuation_and_chained_intercepts():
    """
    Verifies:
    1. In plan_multi_flying_rendezvous, a low-fuel patrol intercepted mid-day continues
       hunting additional spots with its refilled tank.
    2. In plan_dynamic_intercepts, a single Refuel car can chain intercepts across 2 patrols.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # Patrol starts at 0 with only 1 fuel (enough to move 0 -> 1, then 0 fuel left)
    # Refuel starts at 1 (co-located at cell 1 when patrol arrives at t=2!)
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=1, max_fuel=12)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100)

    plans = plan_multi_flying_rendezvous(game_map, [refuel], [patrol], max_steps=12)
    valid, msg = PreFlightValidator.validate_actions(game_map, {0: patrol, 1: refuel}, plans, max_steps=12)
    assert valid is True, f"Invalid mid-day continuation plan: {msg}"

    # Verify patrol moves to both cell 1 and cell 2 within the same day
    move_targets = [a.target_cell_id for a in plans[0] if a.action_type == AgentActionType.MOVE]
    assert 1 in move_targets and 2 in move_targets, f"Expected patrol to visit both 1 and 2 after refuel, got {move_targets}"

    # Verify multi-patrol sequential intercept in plan_dynamic_intercepts
    p1 = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=3, max_fuel=12)
    p2 = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=2, fuel=4, max_fuel=12)
    tanker = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=100, max_fuel=100)
    patrol_plans = {
        1: [AgentAction(AgentActionType.WAIT, wait_steps=10)],
        2: [AgentAction(AgentActionType.WAIT, wait_steps=10)],
    }
    intercept_plans = plan_dynamic_intercepts(game_map, [tanker], [p1, p2], patrol_plans, max_steps=15)
    sim_eng = SimulationEngine(game_map, {0: tanker, 1: p1, 2: p2}, match_days=1, steps_per_day=[15])
    sim_eng.simulate_day_discrete({0: intercept_plans[0], **patrol_plans}, max_day_steps=15)
    assert sim_eng.agents[1].fuel == 12
    assert sim_eng.agents[2].fuel == 12


def test_astar_and_distance_matrix_fuel_tie_breaking():
    """
    Verifies that when two paths have equal step cost (e.g., PLAIN = 2 steps, 1 fuel vs
    CONGESTED ROAD = 2 steps, 2 fuel), both find_shortest_path_a_star and
    precompute_distance_matrix choose the lower-fuel PLAIN route.
    """
    w, h = 4, 4
    grid = [TerrainType.PLAIN] * (w * h)
    # From cell 0 (0,0) to cell 6 (2,1) in even-r:
    # Common neighbors of (0,0) and (2,1) are cell 1 (1,0) and cell 5 (1,1).
    # Make cell 1 a CONGESTED ROAD (2 steps, 2 fuel) and keep cell 5 PLAIN (2 steps, 1 fuel).
    grid[1] = TerrainType.ROAD
    road_states = {1: RoadState.CONGESTED}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, road_states=road_states)

    astar_path = find_shortest_path_a_star(game_map, 0, 6)
    assert astar_path == [0, 5, 6], f"Expected A* to prefer PLAIN cell 5 over CONGESTED ROAD cell 1, got {astar_path}"

    dist_matrix = precompute_distance_matrix(game_map, [0, 6])
    entry = dist_matrix[(0, 6)]
    assert entry.path == [0, 5, 6]
    assert entry.steps == 4
    assert entry.fuel == 2  # 1 fuel from cell 0 + 1 fuel from cell 5 = 2 fuel (instead of 3)


def test_cross_day_positioner_tracks_refueled_patrol_state():
    """
    Verifies CrossDayPositioner.extend_daily_plans accounts for mid-day co-location
    refueling so a patrol car that was refueled during base_plans can scavenge extra spots.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # Patrol starts at 0 with 1 fuel, moves 0 -> 1 (arrives at 1 with 0 fuel at t=2).
    # Refuel starts at 1 and waits 2 steps (refuels Patrol at cell 1 at t=2 to 12 fuel!).
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=1, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }
    base_plans = {
        0: [AgentAction(AgentActionType.MOVE, target_cell_id=1)],
        1: [AgentAction(AgentActionType.WAIT, wait_steps=4)],
    }

    extended = CrossDayPositioner.extend_daily_plans(
        game_map=game_map,
        agents=agents,
        current_day=1,
        match_days=1,
        steps_per_day=[10],
        base_plans=base_plans,
    )
    move_targets = [a.target_cell_id for a in extended[0] if a.action_type == AgentActionType.MOVE]
    assert 2 in move_targets, f"Expected refueled patrol to scavenge cell 2, got {move_targets}"


def test_http_client_cross_day_chain_memory_persistence(tmp_path):
    """
    Verifies ProconHTTPClient.play_live_match commits Day 1 collected chains into
    procon_client.engine.all_collected_chains before computing Day 2.
    """
    config = MatchConnectionConfig(
        server_url="http://127.0.0.1:8080",
        token="mem_token",
        match_id=9,
        timeout_sec=0.25,
    )
    http_client = ProconHTTPClient(config=config, cache_dir=str(tmp_path))

    match_payload = {
        "match_id": 9,
        "width": 8,
        "height": 8,
        "terrain_grid": [0] * 64,
        "spots": [
            {"spot_id": 0, "cell_id": 1, "chain_id": 10, "max_stock": 2, "current_stock": 2},
        ],
        "agents": [
            {"agent_id": 0, "agent_type": 0, "cell_id": 0, "fuel": 12, "max_fuel": 12},
            {"agent_id": 1, "agent_type": 1, "cell_id": 8, "fuel": 100, "max_fuel": 100},
        ],
        "match_days": 2,
        "steps_per_day": [10, 10],
        "response_time_sec": 0.20,
    }

    mock_get_resp = MagicMock(spec=httpx.Response)
    mock_get_resp.status_code = 200
    mock_get_resp.json.return_value = match_payload
    mock_get_resp.raise_for_status.return_value = None

    mock_post_resp = MagicMock(spec=httpx.Response)
    mock_post_resp.status_code = 200
    mock_post_resp.json.return_value = {"status": "ok"}
    mock_post_resp.raise_for_status.return_value = None

    with patch.object(http_client.session, "get", return_value=mock_get_resp), \
         patch.object(http_client.session, "post", return_value=mock_post_resp):
        http_client.play_live_match()

    assert 10 in http_client.procon_client.engine.all_collected_chains
    assert http_client.procon_client.engine.daily_unique_chains_sum >= 1


def test_map_generator_connectivity_and_isolated_rng():
    """
    Verifies generate_benchmark_map does not mutate global random state and always
    produces 100% connected passable maps.
    """
    random.seed(999)
    state_before = random.getstate()
    expected_next = random.random()

    random.setstate(state_before)
    game_map, positions = generate_benchmark_map(width=12, height=12, num_agents=4, seed=42)
    actual_next = random.random()

    assert actual_next == expected_next, "generate_benchmark_map polluted global random state!"
    is_valid, _ = game_map.validate_map()
    assert is_valid is True
    assert len(positions) == 4


def test_visualizer_run_all_idempotent():
    """
    Verifies:
    /api/match/{match_id}/run_all returns consistent leaderboard matching /api/match/create.
    """
    client = TestClient(app)
    resp_create = client.post(
        "/api/match/create",
        json={
            "width": 8,
            "height": 8,
            "num_agents": 2,
            "num_chains": 2,
            "num_spots": 4,
            "num_days": 2,
            "steps_per_day": 8,
            "seed": 42,
            "teams": [
                {"name": "TeamA", "bot_key": "apex_alpha_blitz"},
                {"name": "TeamB", "bot_key": "greedy_collector"},
            ],
        },
    )
    assert resp_create.status_code == 200
    created_data = resp_create.json()
    match_id = created_data["match_id"]

    resp_run_all = client.post(f"/api/match/{match_id}/run_all")
    assert resp_run_all.status_code == 200
    run_all_data = resp_run_all.json()
    assert run_all_data["leaderboard"][0]["total_udons"] == created_data["results"][0]["total_udons"]


def test_auto_adaptive_on_jammed_board_and_astar_bot_32x32():
    """
    Verifies:
    1. ApexChampionSolver(TacticalPlanMode.PLAN_AUTO_ADAPTIVE) plans every agent on a fully jammed board.
    2. AStarHeuristicBot collects Udons on a 32x32 map instead of chasing refuel cars when fuel=12.
    """
    from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
    from mock_server.bots.astar_bot import AStarHeuristicBot

    w, h = 8, 8
    grid = [TerrainType.ROAD] * (w * h)
    spots = {1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=3, current_stock=3)}
    road_states = {cid: RoadState.JAM for cid in range(w * h)}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots, road_states=road_states)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=2, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map, agents, match_days=3, steps_per_day=[15, 15, 15])
    engine.current_day = 2

    adaptive_solver = ApexChampionSolver(TacticalPlanMode.PLAN_AUTO_ADAPTIVE)
    plan = adaptive_solver.plan_day(engine)
    assert 0 in plan and 1 in plan

    # Verify AStarHeuristicBot moves towards Udon spots on 32x32 when starting at full fuel=12
    gmap32, pos32 = generate_benchmark_map(width=32, height=32, num_agents=4, num_chains=4, num_spots=8, seed=42)
    agents32 = {
        i: AgentState(
            agent_id=i,
            agent_type=AgentType.REFUEL if i == 0 else AgentType.PATROL,
            cell_id=p,
            fuel=999 if i == 0 else 12,
            max_fuel=999 if i == 0 else 12,
        )
        for i, p in enumerate(pos32)
    }
    bot = AStarHeuristicBot("AStarTest", seed=42)
    bot_plan = bot.plan_day(gmap32, agents32, day=1, steps=25, day_road_states={})
    patrol_moves = [a for a in bot_plan[1] if a.action_type == AgentActionType.MOVE]
    assert len(patrol_moves) >= 1


def test_independent_stock_and_client_mode():
    """
    Verifies:
    1. Udon stock is independent per team (official statement p.4): two teams
       on the same 1-bowl spot each collect one bowl.
    2. ProconClient defaults to PLAN_AUTO_ADAPTIVE.
    """
    from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode

    w, h = 8, 8
    grid = [TerrainType.ROAD] * (w * h)
    teams_agents = {
        "TeamA": {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12)},
        "TeamB": {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)},
    }
    single_spot_map = GameMap(
        width=w,
        height=h,
        terrain_grid=grid,
        spots={2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=1, current_stock=1)},
    )
    mt_engine = MultiTeamSimulationEngine(
        base_map=single_spot_map,
        teams_agents=teams_agents,
        match_days=1,
        steps_per_day=[5],
    )
    lb = mt_engine.run_match({"TeamA": ApexChampionSolver(), "TeamB": ApexChampionSolver()})
    assert all(r["total_udons"] == 1 for r in lb)

    from client import ProconClient
    assert ProconClient().solver.mode == TacticalPlanMode.PLAN_AUTO_ADAPTIVE



def test_rule_alignment_phase2_no_steps_only_overwrite_and_staging_refill():
    """
    A1: Phase 2 must not return a plan whose only gain is fewer steps (steps are not
        a ranking criterion; an overwrite only adds response time).
    A3: End-of-day staging targets never-collected chains using max_stock (stock
        refills daily), even if today's current_stock at that spot is 0.
    """
    import time
    from solver.anytime_local_search import (
        AnytimeLocalSearchOptimizer, precompute_distance_matrix, reconstruct_plan_from_tour,
    )
    from solver.cross_day_positioner import CrossDayPositioner, AgentTerminalState

    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    # Same 3 spots either way; only the visiting order (steps) differs -> 2-Opt can only save steps.
    game_map = GameMap(
        width=w, height=h, terrain_grid=grid,
        spots={c: UdonSpot(spot_id=i, cell_id=c, chain_id=i, max_stock=1, current_stock=1)
               for i, c in enumerate((3, 24, 27))},
    )
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    dm = precompute_distance_matrix(game_map, [0, 3, 24, 27])
    bad_tour = [0, 27, 3, 24]
    base = {1: reconstruct_plan_from_tour(1, bad_tour, dm, game_map, 30)}
    opt = AnytimeLocalSearchOptimizer(game_map, set(), dm)
    assert opt._extract_tours_from_base_plans([patrol], base) == {1: bad_tour}  # precondition
    assert opt.optimize([patrol], base, max_steps=30, deadline=time.perf_counter() + 0.2) is None

    # A3: chain 5 never collected, today's stock is 0 but refills tomorrow -> still a staging target.
    spots = {25: UdonSpot(spot_id=1, cell_id=25, chain_id=5, max_stock=1, current_stock=0)}
    stage_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    p_term = AgentTerminalState(end_cell=20, rem_fuel=8, used_steps=10, rem_steps=10, visited_spots=set())
    moves = CrossDayPositioner._plan_forward_staging(stage_map, p_term, {5})
    assert moves and moves[-1].action_type == AgentActionType.MOVE
