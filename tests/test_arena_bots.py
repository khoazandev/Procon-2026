import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap
from core.agent import AgentType, AgentState, AgentActionType
from mock_server.bots.random_walk_bot import RandomWalkBot


def test_random_walk_bot_valid_moves_and_determinism():
    terrain = [TerrainType.PLAIN] * 64
    terrain[9] = TerrainType.POND  # Obstacle
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})

    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=8, fuel=12, max_fuel=12),
    }

    bot1 = RandomWalkBot(name="Random_1", seed=42)
    plan1 = bot1.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})

    # Check plan structure
    assert 1 in plan1 and 2 in plan1
    assert len(plan1[1]) == 10
    assert len(plan1[2]) == 10

    # Determinism check: same seed produces identical plan
    bot2 = RandomWalkBot(name="Random_2", seed=42)
    plan2 = bot2.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    for aid in [1, 2]:
        for step in range(10):
            assert plan1[aid][step].action_type == plan2[aid][step].action_type
            assert plan1[aid][step].target_cell_id == plan2[aid][step].target_cell_id

    # Verify no agent steps into POND (cell 9)
    for aid in [1, 2]:
        for step in range(10):
            assert plan1[aid][step].target_cell_id != 9
