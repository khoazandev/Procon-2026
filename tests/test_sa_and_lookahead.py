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


def _plain_map(w, h, spots):
    return GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots=spots)


def test_fast_team_score_matches_exact_simulation_without_refuel():
    from solver.anytime_local_search import (
        precompute_distance_matrix, reconstruct_plan_from_tour, evaluate_team_score, fast_team_score,
    )
    spots = {
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=1, current_stock=1),
        4: UdonSpot(spot_id=1, cell_id=4, chain_id=1, max_stock=1, current_stock=1),
        22: UdonSpot(spot_id=2, cell_id=22, chain_id=1, max_stock=2, current_stock=2),
    }
    gm = _plain_map(10, 10, spots)
    patrols = [
        AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=20, fuel=12, max_fuel=12),
    ]
    dm = precompute_distance_matrix(gm, [0, 20, 2, 4, 22])
    tours = {1: [0, 2, 4], 2: [20, 22]}
    plans = {pid: reconstruct_plan_from_tour(pid, t, dm, gm, 30) for pid, t in tours.items()}

    fast = fast_team_score(
        tours, {1: 12, 2: 12}, {1: set(), 2: set()}, dm,
        {c: s.chain_id for c, s in spots.items()}, {c: s.current_stock for c, s in spots.items()},
        set(), 0, {5}, 30,
    )
    assert fast == evaluate_team_score(plans, patrols, gm, {5}, 30)


def test_fast_team_score_rejects_tour_over_fuel():
    from solver.anytime_local_search import precompute_distance_matrix, fast_team_score
    spots = {4: UdonSpot(spot_id=0, cell_id=4, chain_id=0, max_stock=1, current_stock=1)}
    gm = _plain_map(10, 10, spots)
    dm = precompute_distance_matrix(gm, [0, 4])
    score = fast_team_score({1: [0, 4]}, {1: 1}, {1: set()}, dm, {4: 0}, {4: 1}, set(), 0, set(), 30)
    assert score is None


def test_sa_replace_move_swaps_in_new_chain_when_tour_is_full():
    """Fuel 2 only reaches one spot. Base visits chain 0 (already collected on an earlier
    day); swapping it for chain 1 raises all-time chains. Insert cannot help (no fuel)."""
    from solver.anytime_local_search import AnytimeLocalSearchOptimizer, precompute_distance_matrix
    spots = {
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=1, current_stock=1),
        32: UdonSpot(spot_id=1, cell_id=32, chain_id=1, max_stock=1, current_stock=1),
    }
    gm = _plain_map(16, 8, spots)
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12)
    dm = precompute_distance_matrix(gm, [0, 2, 32])
    opt = AnytimeLocalSearchOptimizer(gm, {0}, dm)

    improved = opt.optimize([patrol], {1: _move(1, 2)}, max_steps=20, deadline=time.perf_counter() + 0.2)

    assert improved is not None
    assert 32 in [a.target_cell_id for a in improved[1]]
    assert opt.last_iterations > 0


def test_sa_freezes_refuel_dependent_patrol_and_keeps_others_mutable():
    from solver.anytime_local_search import AnytimeLocalSearchOptimizer, precompute_distance_matrix
    spots = {
        6: UdonSpot(spot_id=0, cell_id=6, chain_id=0, max_stock=1, current_stock=1),
        66: UdonSpot(spot_id=1, cell_id=66, chain_id=1, max_stock=1, current_stock=1),
    }
    gm = _plain_map(16, 8, spots)
    needs_refuel = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12)
    healthy = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=64, fuel=12, max_fuel=12)
    dm = precompute_distance_matrix(gm, [0, 64, 6, 66])
    opt = AnytimeLocalSearchOptimizer(gm, set(), dm)
    base = {1: _move(1, 2, 3, 4, 5, 6), 2: [AgentAction(AgentActionType.WAIT, wait_steps=1)]}

    improved = opt.optimize([needs_refuel, healthy], base, max_steps=30, deadline=time.perf_counter() + 0.2)

    assert opt.last_frozen_ids == {1}
    assert improved is not None and 1 not in improved
    assert 66 in [a.target_cell_id for a in improved[2]]


def test_orchestrator_keeps_base_refuel_plan_when_a_patrol_is_frozen(monkeypatch):
    import solver.anytime_local_search as als
    from core.simulator import SimulationEngine
    from solver.two_phase_orchestrator import TwoPhaseOrchestrator

    spots = {66: UdonSpot(spot_id=0, cell_id=66, chain_id=0, max_stock=1, current_stock=1)}
    gm = _plain_map(16, 8, spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=3, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=64, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(gm, agents, match_days=2, steps_per_day=[30, 30])
    # Distinctive base refuel schedule (2 moves + wait) that the intercept re-planner would not reproduce.
    base_refuel = _move(4, 5) + [AgentAction(AgentActionType.WAIT, wait_steps=26)]
    base = {0: base_refuel, 1: [AgentAction(AgentActionType.WAIT, wait_steps=1)], 2: [AgentAction(AgentActionType.WAIT, wait_steps=1)]}

    class StubOptimizer:
        def __init__(self, *a, **k):
            self.last_frozen_ids = {1}

        def optimize(self, **kwargs):
            return {2: _move(65, 66)}

    monkeypatch.setattr(als, "AnytimeLocalSearchOptimizer", StubOptimizer)
    cand = TwoPhaseOrchestrator().run_phase_2(engine, time_budget_sec=0.3, base_plan=base)

    assert cand is not None
    assert cand[0][: len(base_refuel)] == base_refuel


def _lookahead_map():
    """16x8. Row 0: cells 0..7 ROAD, cell 8 PLAIN spot A (chain 0).
    Column 0: cells 16, 32 PLAIN, cell 48 PLAIN spot B (chain 1). Everything else POND.
    From cell 0: A costs 8 steps today, 32 if all roads JAM (delta 24);
    B costs 1+2+2 = 5 today, 4+2+2 = 8 if JAM (delta 3)."""
    w, h = 16, 8
    grid = [TerrainType.POND] * (w * h)
    for c in range(8):
        grid[c] = TerrainType.ROAD
    for c in (8, 16, 32, 48):
        grid[c] = TerrainType.PLAIN
    spots = {
        8: UdonSpot(spot_id=0, cell_id=8, chain_id=0, max_stock=1, current_stock=1),
        48: UdonSpot(spot_id=1, cell_id=48, chain_id=1, max_stock=1, current_stock=1),
    }
    # Day-1 state: every road SMOOTH (1 step), which d_now = 8 relies on.
    road_states = {c: RoadState.SMOOTH for c in range(8)}
    return GameMap(width=w, height=h, terrain_grid=grid, spots=spots, road_states=road_states)


def test_road_deferral_delta_values():
    from solver.flying_rendezvous import road_deferral_delta
    gm = _lookahead_map()
    assert all(gm.get_movement_cost(c).steps == 1 for c in range(8))  # SMOOTH roads
    assert road_deferral_delta(gm, [0]) == {8: 24, 48: 3}


def test_lookahead_prefers_road_dependent_new_chain_early_and_nearest_on_final_day():
    from solver.flying_rendezvous import plan_multi_flying_rendezvous
    gm = _lookahead_map()

    def first_target(day):
        patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=20, max_fuel=20)
        plan = plan_multi_flying_rendezvous(
            gm, [], [patrol], 30, all_collected_chains=set(),
            current_day=day, match_days=3, max_stops_per_patrol=1,
        )
        return plan[1][-1].target_cell_id

    # Day 1: A = 18000 + 50 - 400 + 960 = 18610 > B = 18000 + 50 - 150 + 120 = 18020
    assert first_target(1) == 8
    # Day 3 (final, no bonus): A = 17650 < B = 17900
    assert first_target(3) == 48



