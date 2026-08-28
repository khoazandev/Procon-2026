import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from solver.lns_solver import LNSSolver

def test_lns_solver_generates_valid_daily_plan():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    
    # 3 spots of 2 different chains
    spots = {
        15: UdonSpot(spot_id=0, cell_id=15, chain_id=0, max_stock=2, current_stock=2),
        25: UdonSpot(spot_id=1, cell_id=25, chain_id=1, max_stock=2, current_stock=2),
        35: UdonSpot(spot_id=2, cell_id=35, chain_id=0, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # 1 Patrol + 1 Refuel
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=10)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol, 1: refuel}, match_days=2, steps_per_day=[20, 20])

    solver = LNSSolver(time_budget_sec=0.2)
    plan = solver.plan_day(engine)

    assert 0 in plan  # Patrol plan exists
    assert 1 in plan  # Refuel plan exists
    assert len(plan[0]) > 0
    assert len(plan[1]) > 0

    # Ensure actions are valid instances of AgentAction
    for action in plan[0]:
        assert isinstance(action, AgentAction)
