import time
from unittest.mock import MagicMock

from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType


def _move(*cells):
    return [AgentAction(AgentActionType.MOVE, target_cell_id=c) for c in cells]


def test_guard_ranks_new_all_time_chain_above_extra_udons():
    """Base: 2 udons of already-collected chain 0. Candidate: 1 udon of new chain 1.
    Criterion 1 (all-time chains) dominates, so the candidate must be sent."""
    from client import ProconClient

    w, h = 8, 8
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=1, current_stock=1),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=0, max_stock=1, current_stock=1),
        16: UdonSpot(spot_id=2, cell_id=16, chain_id=1, max_stock=1, current_stock=1),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots=spots)
    agents = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)}
    client = ProconClient()
    client.setup_match(game_map, agents, match_days=2, steps_per_day=[20, 20])
    client.engine.all_collected_chains = {0}

    base_plan = {0: _move(1, 2)}
    cand_plan = {0: _move(8, 16)}
    client.orchestrator.run_phase_2 = MagicMock(return_value=cand_plan)

    plan2_json, _, meta = client.compute_phase_2(base_plan, time_budget_sec=0.5)

    assert plan2_json is not None
    assert meta["phase_2_improved"] is True
    assert client.orchestrator.run_phase_2.call_args.kwargs["post_proc_reserve_sec"] >= 0.015


def test_guard_score_is_deterministic():
    """Base and candidate must be judged on the same state: same plan -> same score."""
    from core.simulator import SimulationEngine
    from solver.two_phase_orchestrator import DailyGoalEvaluator
    w, h = 8, 8
    spots = {2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=2, current_stock=2)}
    gm = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(gm, agents, match_days=2, steps_per_day=[20, 20])
    plan = {0: [AgentAction(AgentActionType.WAIT, wait_steps=1)], 1: _move(1, 2)}
    assert DailyGoalEvaluator.score(engine, plan) == DailyGoalEvaluator.score(engine, plan) == (1, 1, 1)
