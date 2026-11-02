import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentActionType
from core.match_cache import PreFlightValidator
from mock_server.bots.random_walk_bot import RandomWalkBot
from mock_server.bots.greedy_bot import GreedyCollectorBot
from mock_server.bots.astar_bot import AStarHeuristicBot
from mock_server.bots.saboteur_bot import SaboteurBot
from mock_server.bots.apex_clone_bot import ApexCloneBot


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

    # Check plan structure and PreFlightValidator compliance
    assert 1 in plan1 and 2 in plan1
    assert 1 <= len(plan1[1]) <= 10
    assert 1 <= len(plan1[2]) <= 10
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, plan1, max_steps=10)
    assert valid, msg

    # Determinism check: same seed produces identical plan
    bot2 = RandomWalkBot(name="Random_2", seed=42)
    plan2 = bot2.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    for aid in [1, 2]:
        assert len(plan1[aid]) == len(plan2[aid])
        for step in range(len(plan1[aid])):
            assert plan1[aid][step].action_type == plan2[aid][step].action_type
            assert plan1[aid][step].target_cell_id == plan2[aid][step].target_cell_id

    # Verify no agent steps into POND (cell 9)
    for aid in [1, 2]:
        for step in range(len(plan1[aid])):
            assert plan1[aid][step].target_cell_id != 9


def test_greedy_collector_bot_targets_spots():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        15: UdonSpot(spot_id=1, cell_id=15, chain_id=101, max_stock=5, current_stock=5)
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)}

    bot = GreedyCollectorBot(name="Greedy")
    plan = bot.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    assert 1 <= len(plan[1]) <= 10
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, plan, max_steps=10)
    assert valid, msg
    # First action should move towards cell 15
    assert plan[1][0].action_type == AgentActionType.MOVE
    assert plan[1][0].target_cell_id is not None


def test_astar_heuristic_bot_dynamic_fuel_recharge():
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    # Patrol far away with low fuel
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=63, fuel=2, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=0, fuel=12, max_fuel=12),
    }
    bot = AStarHeuristicBot(name="AStar")
    plan = bot.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    assert 1 <= len(plan[1]) <= 10
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, plan, max_steps=10)
    assert valid, msg
    # Patrol with low fuel (2) must seek rendezvous with refuel car at 0
    assert plan[1][0].action_type == AgentActionType.MOVE


def test_saboteur_bot_targets_roads_on_day_1():
    terrain = [TerrainType.PLAIN] * 64
    terrain[10] = TerrainType.ROAD
    terrain[11] = TerrainType.ROAD
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=0, fuel=12, max_fuel=12),
    }
    bot = SaboteurBot(name="Saboteur")
    plan = bot.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    assert 1 <= len(plan[1]) <= 10
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, plan, max_steps=10)
    assert valid, msg
    # Refuel car should move to road cell
    assert plan[1][0].action_type == AgentActionType.MOVE


def test_apex_clone_bot():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        10: UdonSpot(spot_id=1, cell_id=10, chain_id=101, max_stock=5, current_stock=5)
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=1, fuel=12, max_fuel=12),
    }
    bot = ApexCloneBot(name="ApexClone")
    plan = bot.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    assert 1 in plan and 2 in plan
    assert 1 <= len(plan[1]) <= 10
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, plan, max_steps=10)
    assert valid, msg
