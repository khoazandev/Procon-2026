import pytest
import json
from client import ProconClient
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState

def test_client_initialization_and_plan():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    }

    client = ProconClient()
    # Test setting map & agents
    client.setup_match(game_map=game_map, agents=agents, match_days=2, steps_per_day=[15, 15])
    
    # Compute daily actions formatted as JSON string
    response_json = client.compute_day_actions()
    data = json.loads(response_json)

    assert "actions" in data
    assert "0" in data["actions"] or 0 in data["actions"]
    assert "1" in data["actions"] or 1 in data["actions"]


def test_client_compute_phase_1_fast():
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

    plan1_json, base_plan, meta = client.compute_phase_1()
    assert plan1_json is not None
    assert len(base_plan) == 2
    assert meta["phase_1_latency_ms"] < 50.0
    parsed = json.loads(plan1_json)
    assert "actions" in parsed
    assert "day" in parsed
    assert parsed["day"] == 1


def test_client_emergency_fallback_plan():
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

    fallback_json, fallback_plan = client.generate_emergency_fallback_plan()
    assert fallback_json is not None
    assert len(fallback_plan) == 2
    from core.agent import AgentActionType
    for aid, actions in fallback_plan.items():
        assert len(actions) == 1
        assert actions[0].action_type == AgentActionType.WAIT
        assert actions[0].wait_steps == 15

    from core.match_cache import PreFlightValidator
    valid, err = PreFlightValidator.validate_actions(game_map, agents, fallback_plan, 15)
    assert valid is True
    assert err == "Valid"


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
    # Even if meta1["all_met"] is True, compute_phase_2 must not be blocked by an early exit trap
    plan2_json, improved_plan, meta2 = client.compute_phase_2(base_plan, time_budget_sec=0.20)
    assert "phase_2_latency_ms" in meta2
    assert meta2["phase_2_latency_ms"] is not None
    assert meta2["early_exit"] is False


def test_compute_day_two_phase_wrapper_equivalence():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=3, current_stock=3)}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    }
    client = ProconClient()
    client.setup_match(game_map=game_map, agents=agents, match_days=1, steps_per_day=[15])

    p1, p2, meta = client.compute_day_two_phase(server_timeout_sec=2.0)
    assert p1 is not None
    assert isinstance(meta, dict)
    assert "phase_1_latency_ms" in meta
    assert "phase_2_improved" in meta



