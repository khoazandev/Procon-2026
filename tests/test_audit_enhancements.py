"""
Unit tests for the enhancements implemented from the Technical Audit:
1. Hungarian Min-Cost Bipartite Matching MCMF VRP.
2. Lazy Loading of MCTS / PyTorch in ApexChampionSolver.
3. Fleet Role Allocator & Pre-Match Role Declaration in ProconClient.
"""
import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentActionType
from core.simulator import SimulationEngine
from solver.mcmf_vrp_optimizer import min_cost_bipartite_matching, solve_mcmf_vrp_daily_plan
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.fleet_role_allocator import determine_optimal_refuel_count, allocate_fleet_roles
from client import ProconClient


def test_hungarian_bipartite_matching_exact():
    # 3 workers, 3 jobs
    cost_matrix = [
        [4.0, 1.0, 3.0],
        [2.0, 0.0, 5.0],
        [3.0, 2.0, 2.0],
    ]
    # Optimal: Worker 0 -> Job 2 (cost 3), Worker 1 -> Job 1 (cost 0), Worker 2 -> Job 0 (cost 3) -> sum 6
    # Or Worker 0 -> Job 1 (1), Worker 1 -> Job 0 (2), Worker 2 -> Job 2 (2) -> sum 5!
    matching = min_cost_bipartite_matching(cost_matrix)
    assert len(matching) == 3
    # Check that all jobs are distinct
    assert len(set(matching)) == 3
    total_cost = sum(cost_matrix[i][matching[i]] for i in range(3))
    assert total_cost == 5.0


def test_mcmf_vrp_multi_stop():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    # Put 3 spots close together
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        3: UdonSpot(spot_id=2, cell_id=3, chain_id=2, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)

    # 30 steps is plenty to visit multiple spots
    plans = solve_mcmf_vrp_daily_plan(game_map, [patrol], max_steps=30)
    assert 0 in plans
    # Moves should chain to multiple spots
    targets = [act.target_cell_id for act in plans[0] if act.action_type == AgentActionType.MOVE]
    assert 1 in targets


def test_apex_champion_lazy_loading():
    solver = ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ)
    # _mcts_engine should be None initially
    assert solver._mcts_engine is None

    # Accessing mcts_engine property triggers lazy load
    engine = solver.mcts_engine
    assert engine is not None
    assert solver._mcts_engine is not None


def test_fleet_role_allocator_sizes():
    # 4 agents -> 1 refuel
    assert determine_optimal_refuel_count(width=16, height=16, num_agents=4) == 1
    # 6 agents on small map (16x16 = 256 cells) -> 1 refuel
    assert determine_optimal_refuel_count(width=16, height=16, num_agents=6) == 1
    # 6 agents on large map (32x32 = 1024 cells) -> 2 refuels
    assert determine_optimal_refuel_count(width=32, height=32, num_agents=6) == 2
    # 8 agents -> 2 refuels
    assert determine_optimal_refuel_count(width=16, height=16, num_agents=8) == 2


def test_fleet_role_allocator_centrality():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    # Spots clustered around center (x=5, y=5)
    center_cell = 5 * w + 5
    spots = {
        center_cell: UdonSpot(spot_id=0, cell_id=center_cell, chain_id=0, max_stock=3, current_stock=3)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # Agent 0 is at corner (0,0), Agent 1 is at center (5,5), Agent 2 is at corner (9,9)
    starting = {
        0: 0,
        1: center_cell,
        2: 9 * w + 9,
    }
    roles = allocate_fleet_roles(game_map, starting)
    # Agent 1 is closest to center -> should be REFUEL
    assert roles[1] == AgentType.REFUEL
    assert roles[0] == AgentType.PATROL
    assert roles[2] == AgentType.PATROL


def test_client_declare_roles():
    client = ProconClient()
    payload = {
        "width": 10,
        "height": 10,
        "terrain_grid": [0] * 100,
        "spots": [
            {"spot_id": 0, "cell_id": 55, "chain_id": 0, "max_stock": 2, "current_stock": 2}
        ],
        "agents": [
            {"agent_id": 0, "cell_id": 0},
            {"agent_id": 1, "cell_id": 54},
            {"agent_id": 2, "cell_id": 99},
        ],
        "match_days": 3,
        "steps_per_day": [20, 20, 20],
    }

    declarations = client.declare_initial_agent_roles(payload)
    assert len(declarations) == 3
    # Exactly one refuel agent
    refuels = [d for d in declarations if d["agent_type"] == int(AgentType.REFUEL)]
    assert len(refuels) == 1
    # Agent 1 is at cell 54 (adjacent to 55), so it should be the refuel agent
    assert refuels[0]["agent_id"] == 1


def test_preflight_validator_space_time_rendezvous():
    from core.match_cache import PreFlightValidator
    from core.agent import AgentAction, AgentActionType
    w, h = 4, 4
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    # Patrol has only 2 initial fuel (max 12), needs 4 fuel to make 4 moves
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }

    # Case A: Co-location Rendezvous at cell 4 at step 2
    # Agent 0: 0 -> 4 -> 5 -> 6 -> 7
    # Agent 1: 1 -> 4 -> wait
    plans_rendezvous = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=4),  # t=0..2, fuel: 2->1
            AgentAction(AgentActionType.MOVE, target_cell_id=5),  # t=2..4, refueled to 12 at t=2, fuel: 12->11
            AgentAction(AgentActionType.MOVE, target_cell_id=6),  # t=4..6, fuel: 11->10
            AgentAction(AgentActionType.MOVE, target_cell_id=7),  # t=6..8, fuel: 10->9
        ],
        1: [
            AgentAction(AgentActionType.MOVE, target_cell_id=4),  # t=0..2, meets agent 0 at cell 4!
            AgentAction(AgentActionType.WAIT, wait_steps=6),
        ],
    }
    valid_a, msg_a = PreFlightValidator.validate_actions(game_map, agents, plans_rendezvous, max_steps=10)
    assert valid_a is True, f"Expected valid rendezvous but got: {msg_a}"

    # Case B: Missed Rendezvous (Agent 1 moves to cell 5 instead of 4 at t=0, so no refuel at cell 4)
    # Agent 0 runs out of fuel when attempting move 3 (cell 5 -> 6)
    plans_missed = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=4),  # t=0..2, fuel: 2->1
            AgentAction(AgentActionType.MOVE, target_cell_id=5),  # t=2..4, fuel: 1->0
            AgentAction(AgentActionType.MOVE, target_cell_id=6),  # t=4..6, fuel 0 < 1 -> FAILS
        ],
        1: [
            AgentAction(AgentActionType.MOVE, target_cell_id=2),  # moves away from agent 0
            AgentAction(AgentActionType.WAIT, wait_steps=6),
        ],
    }
    valid_b, msg_b = PreFlightValidator.validate_actions(game_map, agents, plans_missed, max_steps=10)
    assert valid_b is False
    assert "FUEL" in msg_b.upper()


def test_daily_goal_evaluator_space_time_rendezvous():
    from solver.two_phase_orchestrator import DailyGoalEvaluator
    from core.agent import AgentAction, AgentActionType
    w, h = 4, 4
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        7: UdonSpot(spot_id=0, cell_id=7, chain_id=0, max_stock=2, current_stock=2)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[10])

    plans_rendezvous = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=4),
            AgentAction(AgentActionType.MOVE, target_cell_id=5),
            AgentAction(AgentActionType.MOVE, target_cell_id=6),
            AgentAction(AgentActionType.MOVE, target_cell_id=7),
        ],
        1: [
            AgentAction(AgentActionType.MOVE, target_cell_id=4),
            AgentAction(AgentActionType.WAIT, wait_steps=6),
        ],
    }

    all_met, chains, udons = DailyGoalEvaluator.evaluate(engine, plans_rendezvous)
    assert all_met is True
    assert chains == 1
    assert udons == 1
