import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from solver.champion_solver import UltimateChampionSolver

def test_champion_solver_harvests_stock_and_chains():
    w, h = 12, 12
    grid = [TerrainType.PLAIN] * (w * h)
    
    # 4 spots: 2 chains, different stocks
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=5, current_stock=5),
        20: UdonSpot(spot_id=1, cell_id=20, chain_id=1, max_stock=1, current_stock=1),
        30: UdonSpot(spot_id=2, cell_id=30, chain_id=0, max_stock=4, current_stock=4),
        40: UdonSpot(spot_id=3, cell_id=40, chain_id=1, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # 1 Refuel + 3 Patrols
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=2, fuel=12, max_fuel=12),
        3: AgentState(agent_id=3, agent_type=AgentType.PATROL, cell_id=3, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=2, steps_per_day=[25, 25])

    solver = UltimateChampionSolver(time_budget_sec=0.02)
    plan = solver.plan_day(engine)

    assert len(plan) == 4
    for aid in range(4):
        assert aid in plan
        assert len(plan[aid]) > 0

def test_champion_solver_ultra_fast_timing():
    import time
    w, h = 16, 16
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        i * 10: UdonSpot(spot_id=i, cell_id=i * 10, chain_id=i % 4, max_stock=3, current_stock=3)
        for i in range(1, 8)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=2, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=1, steps_per_day=[25])

    solver = UltimateChampionSolver(time_budget_sec=0.02)
    t0 = time.time()
    plan = solver.plan_day(engine)
    elapsed_ms = (time.time() - t0) * 1000

    # Must compute plan under 25 milliseconds
    assert elapsed_ms < 25.0
