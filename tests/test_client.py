import pytest
import json
from client import ProconClient
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState

def test_client_initialization_and_plan():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    }

    client = ProconClient()
    # Test setting map & agents
    client.setup_match(game_map=game_map, agents=agents, match_days=2, steps_per_day=[15, 15])
    
    # Compute daily actions formatted as JSON string
    response_json = client.compute_day_actions()
    data = json.loads(response_json)

    assert "actions" in data
    assert "0" in data["actions"] or 0 in data["actions"]
    assert "1" in data["actions"] or 1 in data["actions"]
