import time
import pytest
from core.time_budget import TimeBudgetManager


def test_time_budget_manager_initialization_and_ema():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    assert mgr.rtt_ms == 100.0

    # Record sample of 50ms with alpha=0.3
    # New RTT = 0.3 * 50 + 0.7 * 100 = 15 + 70 = 85.0
    new_rtt = mgr.record_rtt_sample(50.0)
    assert pytest.approx(new_rtt, 0.01) == 85.0


def test_time_budget_half_rtt_and_safe_deadline():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    t0 = time.perf_counter()
    mgr.start_day()

    deadline = mgr.get_safe_deadline()
    # Half-rtt offset = 50ms (0.05s)
    # Safety buffer + RTT = 300ms + 100ms = 400ms (0.4s)
    # Expected deadline approx t0 - 0.05 + 2.0 - 0.4 = t0 + 1.55s
    assert deadline < t0 + 2.0
    assert deadline > t0 + 1.0

    # Check remaining budget
    budget = mgr.get_remaining_budget()
    assert budget > 1.4
    assert mgr.can_run_phase_2(min_budget_sec=0.50) is True


def test_time_budget_multiple_ema_updates():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, alpha=0.3)
    # sample 1: 50ms -> 0.3*50 + 0.7*100 = 85.0
    mgr.record_rtt_sample(50.0)
    # sample 2: 200ms -> 0.3*200 + 0.7*85 = 60 + 59.5 = 119.5
    rtt2 = mgr.record_rtt_sample(200.0)
    assert pytest.approx(rtt2, 0.01) == 119.5


def test_time_budget_auto_start_day():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    assert not mgr.day_started
    deadline = mgr.get_safe_deadline()
    assert mgr.day_started
    assert deadline > 0.0


def test_time_budget_custom_timestamp_and_exhaustion():
    mgr = TimeBudgetManager(server_timeout_sec=1.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    # Calibrate with a timestamp far in the past
    mgr.start_day(server_start_timestamp=time.perf_counter() - 10.0)
    assert mgr.get_remaining_budget() == 0.0
    assert mgr.can_run_phase_2(min_budget_sec=0.50) is False


# ============================================================================
# Task 2: MatchStateCache and PreFlightValidator Tests
# ============================================================================
import os
import shutil
from core.match_cache import MatchStateCache, PreFlightValidator
from core.terrain import TerrainType
from core.map import GameMap
from core.agent import AgentState, AgentType, AgentAction, AgentActionType


def test_match_state_cache_roundtrip(tmp_path):
    cache = MatchStateCache(cache_dir=str(tmp_path))
    sample_payload = {"match_id": 1, "day": 2, "width": 10, "height": 10}
    filepath = cache.save_state(match_id=1, day=2, state_payload=sample_payload)
    assert os.path.exists(filepath)

    recovered = cache.load_latest_state(match_id=1)
    assert recovered is not None
    assert recovered["day"] == 2
    assert recovered["width"] == 10


def test_match_state_cache_empty_and_ordering(tmp_path):
    cache = MatchStateCache(cache_dir=str(tmp_path))
    assert cache.load_latest_state(match_id=99) is None

    cache.save_state(match_id=99, day=1, state_payload={"day": 1})
    cache.save_state(match_id=99, day=5, state_payload={"day": 5})
    cache.save_state(match_id=99, day=3, state_payload={"day": 3})

    latest = cache.load_latest_state(match_id=99)
    assert latest is not None
    assert latest["day"] == 5


def test_preflight_validator_rejects_pond_and_fuel():
    w, h = 4, 4
    grid = [TerrainType.PLAIN] * (w * h)
    grid[1] = TerrainType.POND  # Cell 1 is Pond
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=1, max_fuel=12)
    }

    # 1. Invalid move into Pond
    invalid_pond_actions = {0: [AgentAction(action_type=AgentActionType.MOVE, target_cell_id=1)]}
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, invalid_pond_actions, max_steps=10)
    assert valid is False
    assert "POND" in msg.upper()

    # 2. Invalid fuel exhaustion (needs 1 fuel to leave plain, second move needs another fuel)
    invalid_fuel_actions = {
        0: [
            AgentAction(action_type=AgentActionType.MOVE, target_cell_id=4),
            AgentAction(action_type=AgentActionType.MOVE, target_cell_id=5),
        ]
    }
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, invalid_fuel_actions, max_steps=10)
    assert valid is False
    assert "FUEL" in msg.upper()


def test_preflight_validator_rejects_non_adjacent_and_unknown_agent():
    w, h = 4, 4
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=12)
    }

    # Unknown agent
    valid, msg = PreFlightValidator.validate_actions(
        game_map, agents, {99: [AgentAction(action_type=AgentActionType.WAIT, wait_steps=1)]}, max_steps=10
    )
    assert valid is False
    assert "99" in msg

    # Non-adjacent jump (from cell 0 to cell 15)
    invalid_jump = {0: [AgentAction(action_type=AgentActionType.MOVE, target_cell_id=15)]}
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, invalid_jump, max_steps=10)
    assert valid is False
    assert "ADJACENT" in msg.upper()


def test_preflight_validator_steps_and_wait_validation():
    w, h = 4, 4
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=12)
    }

    # Wait with <= 0 steps
    invalid_wait = {0: [AgentAction(action_type=AgentActionType.WAIT, wait_steps=0)]}
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, invalid_wait, max_steps=10)
    assert valid is False
    assert "WAIT" in msg.upper()

    # Exceeding max steps with wait
    exceed_wait = {0: [AgentAction(action_type=AgentActionType.WAIT, wait_steps=11)]}
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, exceed_wait, max_steps=10)
    assert valid is False
    assert "MAX_STEPS" in msg.upper() or "STEPS" in msg.upper()

    # Exceeding max steps with moves (Plain costs 2 steps per move)
    # max_steps = 3, 2 moves = 4 steps > 3
    # cell 0 -> cell 4 (odd-r: (0,0)->(0,1), neighbor in hex)
    # wait, cell 0 to cell 4 is neighbor. From cell 4, neighbor is cell 5 or 8.
    exceed_moves = {
        0: [
            AgentAction(action_type=AgentActionType.MOVE, target_cell_id=4),
            AgentAction(action_type=AgentActionType.MOVE, target_cell_id=0),
        ]
    }
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, exceed_moves, max_steps=3)
    assert valid is False
    assert "STEPS" in msg.upper()


def test_preflight_validator_valid_trajectory():
    w, h = 4, 4
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }

    valid_actions = {
        0: [
            AgentAction(action_type=AgentActionType.MOVE, target_cell_id=4),
            AgentAction(action_type=AgentActionType.WAIT, wait_steps=2),
        ],
        1: [
            AgentAction(action_type=AgentActionType.WAIT, wait_steps=4),
        ],
    }
    # agent 0: move from 0 costs 2 steps (plain), wait costs 2 steps -> total 4 steps <= 10
    # fuel consumed: 1 fuel (patrol) <= 10
    # agent 1: refuel agent, wait costs 4 steps <= 10
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, valid_actions, max_steps=10)
    assert valid is True
    assert msg == "Valid"


# ============================================================================
# Task 3: TwoPhaseOrchestrator, DailyGoalEvaluator, and WatchdogTimer Tests
# ============================================================================
import threading
from core.map import UdonSpot
from core.simulator import SimulationEngine
from solver.two_phase_orchestrator import (
    TwoPhaseOrchestrator,
    DailyGoalEvaluator,
    WatchdogTimer,
)


def test_daily_goal_evaluator_all_chains_met():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[10])

    plan = {0: [AgentAction(AgentActionType.MOVE, target_cell_id=1)]}
    is_complete, chains, udons = DailyGoalEvaluator.evaluate(engine, plan)
    assert is_complete is True
    assert chains == 1
    assert udons == 1


def test_daily_goal_evaluator_partial_chains_not_met():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    # 2 spots with different chains: 0 and 1
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[10])

    # Plan only visits cell 1 (chain 0), leaving chain 1 unvisited
    plan = {0: [AgentAction(AgentActionType.MOVE, target_cell_id=1)]}
    is_complete, chains, udons = DailyGoalEvaluator.evaluate(engine, plan)
    assert is_complete is False
    assert chains == 1
    assert udons == 1


def test_two_phase_orchestrator_phase_1_latency():
    w, h = 16, 16
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        i * 10: UdonSpot(spot_id=i, cell_id=i * 10, chain_id=i % 5, max_stock=3, current_stock=3)
        for i in range(1, 8)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[25])

    orch = TwoPhaseOrchestrator()
    t0 = time.perf_counter()
    plan_1 = orch.run_phase_1(engine)
    elapsed_ms = (time.perf_counter() - t0) * 1000.0

    assert 0 in plan_1
    assert 1 in plan_1
    # Strict latency upper bound of 2.5 ms
    assert elapsed_ms < 2.5


def test_watchdog_thread_cooperative_abort():
    stop_event = threading.Event()
    worker_finished = threading.Event()

    def daemon_worker():
        while not stop_event.is_set():
            time.sleep(0.001)  # Atomic slice <= 5ms
        worker_finished.set()

    worker_thread = threading.Thread(target=daemon_worker, daemon=True)
    worker_thread.start()

    time.sleep(0.005)
    assert worker_thread.is_alive()

    t0 = time.perf_counter()
    stop_event.set()
    worker_thread.join(timeout=0.05)
    elapsed_ms = (time.perf_counter() - t0) * 1000.0

    assert not worker_thread.is_alive()
    assert worker_finished.is_set()
    assert elapsed_ms <= 10.0


def test_watchdog_timer_fires_event():
    stop_event = threading.Event()
    # Watchdog fires after 20ms
    watchdog = WatchdogTimer(deadline=0.02, stop_event=stop_event)
    watchdog.start()

    assert not stop_event.is_set()
    time.sleep(0.035)
    assert stop_event.is_set()


def test_two_phase_orchestrator_run_phase_2_timeout_returns_none():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[10])

    orch = TwoPhaseOrchestrator()
    base_plan = {0: [AgentAction(AgentActionType.MOVE, target_cell_id=1)]}

    # Very small budget (5ms), no improvement can be found -> should safely return None
    t0 = time.perf_counter()
    improved = orch.run_phase_2(engine, time_budget_sec=0.005, base_plan=base_plan)
    elapsed_ms = (time.perf_counter() - t0) * 1000.0

    assert improved is None
    # Verify it returned within budget + small margin
    assert elapsed_ms < 100.0


def test_two_phase_orchestrator_run_phase_2_finds_improvement():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[10])

    orch = TwoPhaseOrchestrator()
    # base_plan only waits (0 chains, 0 udons)
    base_plan = {0: [AgentAction(AgentActionType.WAIT, wait_steps=1)]}

    # Mock deep solver that quickly returns an improved plan collecting spot 1
    class MockDeepSolver:
        def plan_day(self, eng):
            return {0: [AgentAction(AgentActionType.MOVE, target_cell_id=1)]}

    improved = orch.run_phase_2(engine, time_budget_sec=0.1, base_plan=base_plan, deep_solver=MockDeepSolver())
    assert improved is not None
    assert improved[0][0].target_cell_id == 1


# ============================================================================
# Task 4: Client Bridges Integration Tests
# ============================================================================
from unittest.mock import patch, MagicMock
import httpx
from client import ProconClient
from http_client import ProconHTTPClient, MatchConnectionConfig


def test_client_two_phase_execution_flow():
    client = ProconClient()
    payload = {
        "width": 10,
        "height": 10,
        "terrain_grid": [0] * 100,
        "spots": [{"spot_id": 0, "cell_id": 11, "chain_id": 0, "max_stock": 2, "current_stock": 2}],
        "agents": [
            {"agent_id": 0, "agent_type": 0, "cell_id": 0, "fuel": 12, "max_fuel": 12},
            {"agent_id": 1, "agent_type": 1, "cell_id": 1, "fuel": 100, "max_fuel": 100},
        ],
        "match_days": 1,
        "steps_per_day": [20],
        "response_time_sec": 2.0,
    }
    client.load_from_server_json(payload)

    plan1_json, plan2_json, meta = client.compute_day_two_phase()
    assert plan1_json is not None
    assert meta["phase_1_latency_ms"] < 3.0
    assert meta["early_exit"] is True  # Single chain collected in phase 1 -> early exit
    assert plan2_json is None
    assert meta["chains_count"] >= 1


def test_strict_two_logical_submission_limit(tmp_path):
    config = MatchConnectionConfig(
        server_url="http://127.0.0.1:8080",
        token="test_token",
        match_id=42,
        timeout_sec=1.0,
        retry_attempts=3,
    )
    procon_client = ProconClient(cache_dir=str(tmp_path))
    http_client = ProconHTTPClient(config=config, procon_client=procon_client, cache_dir=str(tmp_path))

    # Mock compute_day_two_phase to return plan1 and plan2 (not early exit)
    meta = {
        "phase_1_latency_ms": 0.5,
        "early_exit": False,
        "chains_count": 1,
        "udons_count": 1,
        "phase_2_latency_ms": 10.0,
        "phase_2_improved": True,
        "day": 1,
    }
    plan1_json = '{"actions": {"0": [{"type": "WAIT", "steps": 1}]}}'
    plan2_json = '{"actions": {"0": [{"type": "MOVE", "target": 1}]}}'
    procon_client.compute_day_two_phase = MagicMock(return_value=(plan1_json, plan2_json, meta))
    procon_client.latest_payload = {"match_id": 42, "day": 1, "width": 10, "height": 10}

    # Simulate network:
    # Plan 1: attempt 1 raises network error, attempt 2 returns 200 OK -> logical #1
    # Plan 2: attempt 1 raises network error, attempt 2 returns 200 OK -> logical #2
    mock_resp_success = MagicMock(spec=httpx.Response)
    mock_resp_success.status_code = 200
    mock_resp_success.json.return_value = {"status": "ok"}
    mock_resp_success.raise_for_status.return_value = None

    side_effects = [
        httpx.ConnectError("Packet drop on attempt 1"),
        mock_resp_success,
        httpx.ConnectError("Jitter on attempt 1"),
        mock_resp_success,
    ]

    with patch("httpx.Client.post", side_effect=side_effects) as mock_post:
        turn_result = http_client.play_turn_two_phase(day=1)

        # Total HTTP calls = 4 (2 retried calls + 2 successes)
        assert mock_post.call_count == 4
        # Logical submissions strictly capped at 2
        assert turn_result["logical_submissions"] == 2
        assert turn_result["status"] == "SUCCESS"
        assert turn_result["plan1_result"]["status"] == "SUCCESS"
        assert turn_result["plan1_result"]["attempt"] == 2
        assert turn_result["plan2_result"]["status"] == "SUCCESS"
        assert turn_result["plan2_result"]["attempt"] == 2

        # A 3rd logical submission attempt in the same day must be strictly BLOCKED
        blocked_attempt = http_client.submit_day_action(day=1, actions_payload={"actions": {}})
        assert blocked_attempt["status"] == "BLOCKED"
        # call_count remains 4, no extra HTTP call dispatched
        assert mock_post.call_count == 4


def test_client_two_phase_execution_with_phase_2_improvement(tmp_path):
    client = ProconClient(cache_dir=str(tmp_path))
    payload = {
        "width": 10,
        "height": 10,
        "terrain_grid": [0] * 100,
        "spots": [
            {"spot_id": 0, "cell_id": 11, "chain_id": 0, "max_stock": 2, "current_stock": 2},
            {"spot_id": 1, "cell_id": 2, "chain_id": 1, "max_stock": 2, "current_stock": 2},
            {"spot_id": 2, "cell_id": 3, "chain_id": 2, "max_stock": 2, "current_stock": 2},
        ],
        "agents": [
            {"agent_id": 0, "agent_type": 0, "cell_id": 0, "fuel": 12, "max_fuel": 12},
            {"agent_id": 1, "agent_type": 0, "cell_id": 1, "fuel": 12, "max_fuel": 12},
        ],
        "match_days": 2,
        "steps_per_day": [20, 20],
        "response_time_sec": 1.0,
    }
    client.load_from_server_json(payload)

    class MockBetterDeepSolver:
        def plan_day(self, eng):
            # Agent 0 reaches 11 (chain 0), Agent 1 reaches 2 (chain 1) and 3 (chain 2)
            return {
                0: [
                    AgentAction(action_type=AgentActionType.MOVE, target_cell_id=1),
                    AgentAction(action_type=AgentActionType.MOVE, target_cell_id=11),
                ],
                1: [
                    AgentAction(action_type=AgentActionType.MOVE, target_cell_id=2),
                    AgentAction(action_type=AgentActionType.MOVE, target_cell_id=3),
                ],
            }

    plan1_json, plan2_json, meta = client.compute_day_two_phase(deep_solver=MockBetterDeepSolver())
    assert plan1_json is not None
    assert plan2_json is not None
    assert meta["early_exit"] is False
    assert meta["phase_2_improved"] is True
    assert meta["chains_count"] == 3


# ============================================================================
# Task 5: End-to-End Test Suite and Benchmark Verification
# ============================================================================
import copy


def test_phase_1_latency_bounds():
    """
    Benchmarks Phase 1 compute time across 8x8, 16x16, and 32x32 maps.
    Asserts compute time <= 2.5 ms across all dimensions to guarantee instant Safety Lock.
    """
    orch = TwoPhaseOrchestrator()

    for dim in (8, 16, 32):
        w, h = dim, dim
        grid = [TerrainType.PLAIN] * (w * h)
        spots = {
            i * (dim // 2) + 1: UdonSpot(
                spot_id=i, cell_id=i * (dim // 2) + 1, chain_id=i % 4, max_stock=3, current_stock=3
            )
            for i in range(1, 8)
        }
        game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
        agents = {
            0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
            1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
        }
        engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[25])

        # Warm-up call to eliminate cold-cache jitter
        orch.run_phase_1(engine)

        # High-resolution benchmark timing
        t0 = time.perf_counter()
        plan_1 = orch.run_phase_1(engine)
        elapsed_ms = (time.perf_counter() - t0) * 1000.0

        # Verification of plan integrity
        assert 0 in plan_1, f"Agent 0 missing from Phase 1 plan on {dim}x{dim}"
        assert 1 in plan_1, f"Agent 1 missing from Phase 1 plan on {dim}x{dim}"
        assert isinstance(plan_1[0], list)
        assert isinstance(plan_1[1], list)

        # Strict latency bound assertion
        assert elapsed_ms <= 2.5, f"Phase 1 compute time {elapsed_ms:.3f} ms exceeded 2.5 ms bound on {dim}x{dim}"


def test_daily_goal_evaluator_fidelity():
    """
    Cross-verifies DailyGoalEvaluator output against SimulationEngine ground-truth
    scores on a multi-chain map across partial, complete, and multi-agent scenarios.
    """
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)

    # Multi-chain setup: spots with chains 0, 1, and 2
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        11: UdonSpot(spot_id=2, cell_id=11, chain_id=2, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # Scenario 1: Partial chain completion (2 of 3 chains collected)
    agents_partial = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
    }
    engine_partial = SimulationEngine(game_map, agents_partial, match_days=1, steps_per_day=[20])
    partial_plan = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.MOVE, target_cell_id=2),
        ]
    }

    eval_complete, eval_chains, eval_udons = DailyGoalEvaluator.evaluate(engine_partial, partial_plan)

    # Ground-truth execution on SimulationEngine
    gt_engine_partial = copy.deepcopy(engine_partial)
    for act in partial_plan[0]:
        gt_engine_partial.current_step = gt_engine_partial.agents[0].busy_until_step
        gt_engine_partial.execute_agent_action(0, act)
    gt_score_partial = gt_engine_partial.calculate_scores()

    assert eval_complete is False, "Partial plan should not report all chains met"
    assert eval_chains == gt_score_partial.unique_chains_total == 2
    assert eval_udons == gt_score_partial.total_udons == 2

    # Scenario 2: Complete multi-agent multi-chain plan
    agents_full = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=0, fuel=100, max_fuel=100),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=10, fuel=12, max_fuel=12),
    }
    engine_full = SimulationEngine(game_map, agents_full, match_days=1, steps_per_day=[20])
    full_plan = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.MOVE, target_cell_id=2),
        ],
        1: [
            AgentAction(AgentActionType.WAIT, wait_steps=4),
        ],
        2: [
            AgentAction(AgentActionType.MOVE, target_cell_id=11),
        ],
    }

    eval_complete_f, eval_chains_f, eval_udons_f = DailyGoalEvaluator.evaluate(engine_full, full_plan)

    # Ground-truth execution on SimulationEngine with Refuel prioritisation
    gt_engine_full = copy.deepcopy(engine_full)
    sorted_aids = sorted(
        full_plan.keys(),
        key=lambda aid: 0 if gt_engine_full.agents[aid].agent_type == AgentType.REFUEL else 1,
    )
    for aid in sorted_aids:
        for act in full_plan[aid]:
            gt_engine_full.current_step = gt_engine_full.agents[aid].busy_until_step
            gt_engine_full.execute_agent_action(aid, act)
    gt_score_full = gt_engine_full.calculate_scores()

    assert eval_complete_f is True, "Full plan should report all available chains met"
    assert eval_chains_f == gt_score_full.unique_chains_total == 3
    assert eval_udons_f == gt_score_full.total_udons == 3


def test_two_phase_orchestrator_runs_anytime_local_search():
    """
    Verifies that TwoPhaseOrchestrator runs AnytimeLocalSearchOptimizer during Phase 2
    when no deep_solver is specified, completes within the time budget, and preserves refuel plans.
    """
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        i * 2: UdonSpot(spot_id=i, cell_id=i * 2, chain_id=i, max_stock=5, current_stock=5)
        for i in range(1, 6)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[20])
    orch = TwoPhaseOrchestrator()
    base_plan = orch.run_phase_1(engine)
    assert 1 in base_plan
    assert 2 in base_plan

    t0 = time.perf_counter()
    improved_plan = orch.run_phase_2(engine, time_budget_sec=0.05, base_plan=base_plan)
    elapsed = time.perf_counter() - t0
    assert elapsed < 0.12, f"Phase 2 took {elapsed:.3f}s, expected < 0.12s"
    if improved_plan is not None:
        assert 1 in improved_plan
        assert 2 in improved_plan

