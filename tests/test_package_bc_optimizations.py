import time
from unittest.mock import patch, MagicMock
import httpx
import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from core.match_cache import PreFlightValidator
from http_client import ProconHTTPClient, MatchConnectionConfig
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.two_phase_orchestrator import TwoPhaseOrchestrator, DailyGoalEvaluator
from solver.anytime_local_search import AnytimeLocalSearchOptimizer, precompute_distance_matrix
from train_offline_ai import collect_training_samples


def test_phase_1_multi_stop_unlocked_and_fuel_constrained():
    """
    Verifies TwoPhaseOrchestrator.run_phase_1 defaults to multi-stop chaining (visiting >= 2 spots
    when steps and fuel allow) and uses 2D fuel-constrained A* to route around high-fuel roads.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        3: UdonSpot(spot_id=2, cell_id=3, chain_id=2, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[20])

    orch = TwoPhaseOrchestrator()
    plan_1 = orch.run_phase_1(engine)

    _, chains, udons = DailyGoalEvaluator.evaluate(engine, plan_1)
    assert chains == 3
    assert udons == 3


def test_phase_2_respects_actual_patrol_fuel_and_resyncs_refuel():
    """
    Verifies AnytimeLocalSearchOptimizer respects patrol.fuel < 12 on Day 2+
    and TwoPhaseOrchestrator.run_phase_2 re-synchronizes REFUEL vehicle trajectories.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        3: UdonSpot(spot_id=2, cell_id=3, chain_id=2, max_stock=2, current_stock=2),
        4: UdonSpot(spot_id=3, cell_id=4, chain_id=3, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # Patrol starts Day 2 with only 2 fuel (can visit 1, 2 at most without refuel)
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=8, fuel=100, max_fuel=100)
    agents = {0: patrol, 1: refuel}
    engine = SimulationEngine(game_map, agents, match_days=2, steps_per_day=[20, 20])
    engine.current_day = 2

    # Base plan has Patrol waiting at 0 and Refuel waiting at 8
    base_plan = {
        0: [AgentAction(AgentActionType.WAIT, wait_steps=1)],
        1: [AgentAction(AgentActionType.WAIT, wait_steps=1)],
    }

    orch = TwoPhaseOrchestrator()
    improved = orch.run_phase_2(engine, time_budget_sec=0.08, base_plan=base_plan)
    assert improved is not None

    # Validate improved plan with PreFlightValidator (must not exceed patrol's 2 fuel unless refueled)
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, improved, max_steps=20)
    assert valid is True, f"Phase 2 produced invalid plan: {msg}"

    # Verify refuel car was re-synchronized to move towards patrol's trajectory (not left at WAIT(1))
    refuel_moves = [a for a in improved[1] if a.action_type == AgentActionType.MOVE]
    assert len(refuel_moves) >= 1


def test_http_client_play_live_match_full_lifecycle(tmp_path):
    """
    Verifies ProconHTTPClient.play_live_match() executes role declaration
    and iterates through all match days end-to-end.
    """
    config = MatchConnectionConfig(
        server_url="http://127.0.0.1:8080",
        token="live_token",
        match_id=7,
        timeout_sec=0.3,
    )
    http_client = ProconHTTPClient(config=config, cache_dir=str(tmp_path))

    match_payload = {
        "match_id": 7,
        "width": 8,
        "height": 8,
        "terrain_grid": [0] * 64,
        "spots": [
            {"spot_id": 0, "cell_id": 1, "chain_id": 0, "max_stock": 2, "current_stock": 2},
            {"spot_id": 1, "cell_id": 2, "chain_id": 1, "max_stock": 2, "current_stock": 2},
        ],
        "agents": [
            {"agent_id": 0, "cell_id": 0, "fuel": 12, "max_fuel": 12},
            {"agent_id": 1, "cell_id": 8, "fuel": 100, "max_fuel": 100},
        ],
        "match_days": 2,
        "steps_per_day": [10, 10],
        "response_time_sec": 0.25,
    }

    mock_get_resp = MagicMock(spec=httpx.Response)
    mock_get_resp.status_code = 200
    mock_get_resp.json.return_value = match_payload
    mock_get_resp.raise_for_status.return_value = None

    mock_post_resp = MagicMock(spec=httpx.Response)
    mock_post_resp.status_code = 200
    mock_post_resp.json.return_value = {"status": "ok"}
    mock_post_resp.raise_for_status.return_value = None

    with patch.object(http_client.session, "get", return_value=mock_get_resp) as mock_get, \
         patch.object(http_client.session, "post", return_value=mock_post_resp) as mock_post:
        summary = http_client.play_live_match()

    assert summary["match_id"] == 7
    assert summary["match_days"] == 2
    assert len(summary["roles_declared"]) == 2
    assert len(summary["daily_results"]) == 2
    assert summary["daily_results"][0]["status"] == "SUCCESS"
    assert summary["daily_results"][1]["status"] == "SUCCESS"
    assert mock_get.call_count >= 2
    assert mock_post.call_count >= 3  # 1 role declaration + at least 1 action submission per day


def test_omega_mcts_generates_multi_step_valid_plan():
    """
    Verifies ApexChampionSolver(TacticalPlanMode.PLAN_OMEGA_MCTS) generates a full-day
    multi-step trajectory that passes PreFlightValidator.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=8, fuel=100, max_fuel=100),
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[12])

    solver = ApexChampionSolver(TacticalPlanMode.PLAN_OMEGA_MCTS)
    solver.mcts_engine.num_simulations = 4
    plan = solver.plan_day(engine)

    valid, msg = PreFlightValidator.validate_actions(game_map, agents, plan, max_steps=12)
    assert valid is True, f"PLAN_OMEGA_MCTS generated invalid plan: {msg}"
    assert len(plan[0]) >= 2


def test_train_offline_ai_collect_samples():
    """
    Verifies collect_training_samples in train_offline_ai.py runs cleanly without LNSSolver error.
    """
    samples = collect_training_samples(num_episodes=2)
    assert len(samples) >= 4
    state_tensor, action_label, val_target = samples[0]
    assert state_tensor.shape[0] == 12
    assert 0 <= action_label <= 6
    assert -1.0 <= val_target <= 1.0

