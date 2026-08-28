import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from solver.flying_rendezvous import plan_multi_flying_rendezvous
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode

def test_multi_refuel_fleet_coordination():
    w, h = 16, 16
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=5, current_stock=5),
        20: UdonSpot(spot_id=1, cell_id=20, chain_id=1, max_stock=5, current_stock=5),
        30: UdonSpot(spot_id=2, cell_id=30, chain_id=2, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # 8 Agents: 2 Refuel Cars + 6 Patrol Cars!
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=15, fuel=999, max_fuel=999),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=2, fuel=12, max_fuel=12),
        3: AgentState(agent_id=3, agent_type=AgentType.PATROL, cell_id=3, fuel=12, max_fuel=12),
        4: AgentState(agent_id=4, agent_type=AgentType.PATROL, cell_id=4, fuel=12, max_fuel=12),
        5: AgentState(agent_id=5, agent_type=AgentType.PATROL, cell_id=5, fuel=12, max_fuel=12),
        6: AgentState(agent_id=6, agent_type=AgentType.PATROL, cell_id=6, fuel=12, max_fuel=12),
        7: AgentState(agent_id=7, agent_type=AgentType.PATROL, cell_id=7, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=2, steps_per_day=[25, 25])

    solver = ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ)
    plan = solver.plan_day(engine)

    assert len(plan) == 8
    for aid in range(8):
        assert aid in plan
        assert len(plan[aid]) > 0
