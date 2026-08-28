import pytest
import time
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from solver.master_solver import MasterChampionSolver

def test_master_champion_solver_execution():
    w, h = 16, 16
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        i * 10: UdonSpot(spot_id=i, cell_id=i * 10, chain_id=i % 4, max_stock=5, current_stock=5)
        for i in range(1, 10)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=2, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=2, steps_per_day=[30, 30])

    solver = MasterChampionSolver()
    t0 = time.time()
    plan = solver.plan_day(engine)
    elapsed_ms = (time.time() - t0) * 1000

    assert len(plan) == 3
    assert 0 in plan and 1 in plan and 2 in plan
    # Fast execution time
    assert elapsed_ms < 30.0
