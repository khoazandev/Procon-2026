import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from solver.god_solver import GodTierChampionSolver

def test_god_tier_solver_execution():
    w, h = 12, 12
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=5, current_stock=5),
        20: UdonSpot(spot_id=1, cell_id=20, chain_id=1, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=1, steps_per_day=[20])

    solver = GodTierChampionSolver()
    plan = solver.plan_day(engine)

    assert 0 in plan
    assert 1 in plan
    assert len(plan[1]) > 0
