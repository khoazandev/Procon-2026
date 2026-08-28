import pytest
from core.terrain import TerrainType
from core.map import GameMap
from core.agent import AgentType, AgentState
from solver.rendezvous import (
    find_rendezvous_cell,
    plan_refueling_car_route,
    needs_refueling,
)

def test_needs_refueling_condition():
    # Max fuel 10. If fuel is 2, needs refueling
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=10)
    assert needs_refueling(patrol, safety_margin=3) is True

    # If fuel is 8, does not need refueling
    patrol.fuel = 8
    assert needs_refueling(patrol, safety_margin=3) is False

def test_find_rendezvous_cell():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=10)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=4, fuel=999, max_fuel=999)

    # Find meeting point between cell 0 and cell 4
    meeting_cell = find_rendezvous_cell(game_map, patrol, refuel)
    assert meeting_cell is not None
    # Meeting cell should be between 0 and 4
    assert meeting_cell in [0, 1, 2, 3, 4]

def test_plan_refueling_car_route():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999)
    patrol_low = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=3, fuel=1, max_fuel=10)
    patrol_med = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=7, fuel=4, max_fuel=10)

    patrols = [patrol_low, patrol_med]
    route = plan_refueling_car_route(game_map, refuel, patrols)
    
    # Must prioritize visiting the lowest fuel patrol (patrol_low at cell 3) first
    assert len(route) > 0
    assert 3 in route
