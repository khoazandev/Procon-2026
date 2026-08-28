import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from solver.adaptive_live_solver import AdaptiveLiveTournamentSolver

def test_adaptive_live_solver_open_map():
    w, h = 16, 16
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
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=2, steps_per_day=[25, 25])

    solver = AdaptiveLiveTournamentSolver()
    plan = solver.plan_day(engine)

    assert 0 in plan and 1 in plan
    assert len(plan[1]) > 0

def test_adaptive_live_solver_mountainous_map():
    w, h = 16, 16
    # 50% Mountain terrain
    grid = [TerrainType.MOUNTAIN if i % 2 == 0 else TerrainType.PLAIN for i in range(w * h)]
    spots = {
        15: UdonSpot(spot_id=0, cell_id=15, chain_id=0, max_stock=4, current_stock=4),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=3, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=1, steps_per_day=[25])

    solver = AdaptiveLiveTournamentSolver()
    plan = solver.plan_day(engine)

    assert len(plan) == 2
