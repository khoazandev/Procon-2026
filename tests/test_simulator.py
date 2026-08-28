import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentActionType, AgentAction, AgentState
from core.simulator import SimulationEngine, MatchScore

def test_match_score_hierarchy():
    # Rank 1: Total unique chains (higher is better)
    s1 = MatchScore(unique_chains_total=5, daily_unique_chains_sum=10, total_udons=20, response_time_ms=100.0)
    s2 = MatchScore(unique_chains_total=4, daily_unique_chains_sum=20, total_udons=50, response_time_ms=10.0)
    assert s1 > s2

    # Rank 2: Daily unique chains sum (higher is better)
    s3 = MatchScore(unique_chains_total=5, daily_unique_chains_sum=12, total_udons=15, response_time_ms=100.0)
    assert s3 > s1

    # Rank 3: Total udons (higher is better)
    s4 = MatchScore(unique_chains_total=5, daily_unique_chains_sum=10, total_udons=25, response_time_ms=100.0)
    assert s4 > s1

    # Rank 4: Response time (lower is better)
    s5 = MatchScore(unique_chains_total=5, daily_unique_chains_sum=10, total_udons=20, response_time_ms=50.0)
    assert s5 > s1

def test_origin_cell_cost_rule():
    # Grid: Cell 0 is PLAIN (cost 2 steps, 1 fuel), Cell 1 is MOUNTAIN (cost 3 steps, 2 fuel)
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[1] = TerrainType.MOUNTAIN
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=10)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol}, match_days=1, steps_per_day=[10])

    # Moving FROM cell 0 (PLAIN) TO cell 1 (MOUNTAIN) must cost PLAIN cost (2 steps, 1 fuel)
    success, msg = engine.execute_agent_action(0, AgentAction(AgentActionType.MOVE, target_cell_id=1))
    assert success is True
    assert patrol.cell_id == 1
    assert patrol.fuel == 9  # Consumed 1 fuel (Plain), not 2 (Mountain)
    assert patrol.busy_until_step == 2  # 2 steps (Plain), not 3 (Mountain)

def test_refuel_car_recharges_patrol_car():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=10)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol, 1: refuel}, match_days=1, steps_per_day=[10])

    # Refuel car moves to cell 0 (where patrol car is)
    engine.execute_agent_action(1, AgentAction(AgentActionType.MOVE, target_cell_id=0))
    # Check that patrol car is immediately refueled to max_fuel
    engine.check_and_apply_refueling()
    assert patrol.fuel == 10
