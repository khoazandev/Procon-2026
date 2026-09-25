import pytest
import time
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from mock_server.bots.random_walk_bot import RandomWalkBot
from mock_server.bots.greedy_bot import GreedyCollectorBot
from mock_server.bots.saboteur_bot import SaboteurBot


def test_engine_colocation_no_collision():
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    # Both TeamA and TeamB spawn at cell 0
    teams_agents = {
        "TeamA": {1: AgentState(1, AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)},
        "TeamB": {1: AgentState(1, AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)},
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=1, steps_per_day=[5])
    bots = {"TeamA": RandomWalkBot("BotA", seed=10), "TeamB": RandomWalkBot("BotB", seed=20)}
    results, replay = engine.run_match_with_replay(bots)
    assert len(results) == 2
    assert replay.schema_version == "1.0.0"
    assert len(replay.days) == 1
    assert len(replay.days[0]["ticks"]) == 5


def test_engine_determinism_same_seed():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        10: UdonSpot(spot_id=1, cell_id=10, chain_id=101, max_stock=5, current_stock=5)
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    teams_agents = {
        "TeamA": {1: AgentState(1, AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)},
        "TeamB": {1: AgentState(1, AgentType.PATROL, cell_id=7, fuel=12, max_fuel=12)},
    }
    # Run 1
    engine1 = MultiTeamSimulationEngine(game_map, teams_agents, match_days=2, steps_per_day=[5, 5])
    bots1 = {"TeamA": RandomWalkBot("BotA", seed=42), "TeamB": GreedyCollectorBot("BotB", seed=42)}
    res1, rep1 = engine1.run_match_with_replay(bots1)

    # Run 2
    engine2 = MultiTeamSimulationEngine(game_map, teams_agents, match_days=2, steps_per_day=[5, 5])
    bots2 = {"TeamA": RandomWalkBot("BotA", seed=42), "TeamB": GreedyCollectorBot("BotB", seed=42)}
    res2, rep2 = engine2.run_match_with_replay(bots2)

    assert len(res1) == len(res2)
    assert res1[0]["team_id"] == res2[0]["team_id"]
    assert res1[0]["unique_chains"] == res2[0]["unique_chains"]
    assert len(rep1.days) == len(rep2.days)


def test_benchmark_performance_large_map():
    terrain = [TerrainType.PLAIN] * 1024  # 32x32
    game_map = GameMap(width=32, height=32, terrain_grid=terrain, spots={})
    teams_agents = {
        f"Team_{i}": {1: AgentState(1, AgentType.PATROL, cell_id=i * 10, fuel=12, max_fuel=12)}
        for i in range(8)
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=4, steps_per_day=[25, 25, 25, 25])
    bots = {f"Team_{i}": GreedyCollectorBot(f"Bot_{i}") for i in range(8)}

    t0 = time.time()
    results, replay = engine.run_match_with_replay(bots)
    elapsed = time.time() - t0
    assert len(results) == 8
    assert elapsed < 1.5, f"Simulation took {elapsed:.2f}s, expected < 1.5s"
