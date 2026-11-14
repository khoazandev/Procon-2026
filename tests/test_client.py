import json
from pathlib import Path
import pytest
import core.match_cache as match_cache
from client import ProconClient
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentActionType


def _make_simple_client():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=3, current_stock=3)}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    }
    client = ProconClient()
    client.setup_match(game_map=game_map, agents=agents, match_days=2, steps_per_day=[15, 15])
    return client, game_map, agents


def test_client_compute_phase_1_fast():
    client, _, _ = _make_simple_client()
    plan1_json, base_plan, meta = client.compute_phase_1()
    assert plan1_json is not None
    assert len(base_plan) == 2
    assert meta["phase_1_latency_ms"] < 50.0
    parsed = json.loads(plan1_json)
    assert isinstance(parsed, list) and len(parsed) == 2


def test_client_emergency_fallback_plan():
    client, game_map, agents = _make_simple_client()
    fallback_json, fallback_plan = client.generate_emergency_fallback_plan()
    assert fallback_json is not None
    assert len(fallback_plan) == 2
    for aid, actions in fallback_plan.items():
        assert len(actions) == 1
        assert actions[0].action_type == AgentActionType.WAIT
        assert actions[0].wait_steps == 15

    valid, err = match_cache.PreFlightValidator.validate_actions(game_map, agents, fallback_plan, 15)
    assert valid is True
    assert err == "OK"


def test_client_compute_phase_2_without_early_exit():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=3, current_stock=3)}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    }
    client = ProconClient()
    client.setup_match(game_map=game_map, agents=agents, match_days=1, steps_per_day=[15])

    plan1_json, base_plan, meta1 = client.compute_phase_1()
    plan2_json, improved_plan, meta2 = client.compute_phase_2(base_plan, time_budget_sec=0.20)
    assert "phase_2_latency_ms" in meta2
    assert meta2["phase_2_latency_ms"] is not None
    assert meta2["early_exit"] is False


def test_dead_scaffolding_removed():
    client = ProconClient()
    assert not hasattr(client, "cache")
    assert not hasattr(client, "time_budget")
    assert not hasattr(client, "latest_payload")
    assert not hasattr(match_cache, "MatchStateCache")
    assert not Path("core/time_budget.py").exists()


def test_phase_1_exception_falls_back_to_emergency_wait(monkeypatch):
    client, _, _ = _make_simple_client()

    def boom(_engine):
        raise RuntimeError("solver crashed")

    monkeypatch.setattr(client.orchestrator, "run_phase_1", boom)
    plan1_json, plan_1, meta = client.compute_phase_1()
    assert json.loads(plan1_json) == [[-15], [-15]]
    assert all(plan_1[aid][0].action_type == AgentActionType.WAIT for aid in plan_1)
    assert meta["day"] == 1


def test_phase_2_default_budget_and_exception_guard(monkeypatch):
    client, _, _ = _make_simple_client()
    _, base_plan, _ = client.compute_phase_1()

    observed = {}

    def spy_p2(engine, time_budget_sec, base_plan, post_proc_reserve_sec=0.0):
        observed["budget"] = time_budget_sec
        return None

    monkeypatch.setattr(client.orchestrator, "run_phase_2", spy_p2)
    p2_json, p2_plan, meta2 = client.compute_phase_2(base_plan, time_budget_sec=None)
    assert observed["budget"] == 1.0
    assert p2_json is None and p2_plan is None
    assert meta2["phase_2_improved"] is False

    def boom_p2(*_args, **_kwargs):
        raise ValueError("local search explosion")

    monkeypatch.setattr(client.orchestrator, "run_phase_2", boom_p2)
    p2_json, p2_plan, meta2 = client.compute_phase_2(base_plan, time_budget_sec=0.3)
    assert p2_json is None and p2_plan is None
    assert meta2["phase_2_improved"] is False
