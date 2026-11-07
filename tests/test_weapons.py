import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from solver.flying_rendezvous import plan_multi_flying_rendezvous
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode

def test_flying_rendezvous_coordination():
    w, h = 12, 12
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        15: UdonSpot(spot_id=0, cell_id=15, chain_id=0, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    
    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999)
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=2, fuel=4, max_fuel=12)

    plans = plan_multi_flying_rendezvous(game_map, [refuel], [patrol], max_steps=20)

    assert len(plans[0]) > 0
    assert len(plans[1]) > 0

def test_flying_rendezvous_multi_stop_harvesting():
    w, h = 6, 6
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=5, current_stock=5),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=5, current_stock=5),
        3: UdonSpot(spot_id=2, cell_id=3, chain_id=2, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)

    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999)
    plans = plan_multi_flying_rendezvous(game_map, [refuel], [patrol], max_steps=20)
    targets = [act.target_cell_id for act in plans[1] if act.action_type == AgentActionType.MOVE]
    # In multi-stop harvesting, patrol must visit all reachable candidate spots instead of stopping at 1
    assert 1 in targets
    assert 2 in targets
    assert 3 in targets

def test_apex_champion_solver_with_plan_modes():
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
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=2, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=2, steps_per_day=[25, 25])

    # Test Plan Alpha (Blitzkrieg)
    solver_alpha = ApexChampionSolver(mode=TacticalPlanMode.PLAN_ALPHA_BLITZ)
    plan_alpha = solver_alpha.plan_day(engine)
    assert len(plan_alpha) == 3

