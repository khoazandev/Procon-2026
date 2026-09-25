import pytest
import os
import json
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from mock_server.replay_manager import ReplayManager
from mock_server.bots import (
    RandomWalkBot,
    GreedyCollectorBot,
    AStarHeuristicBot,
    SaboteurBot,
    ApexCloneBot,
)
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode


def test_full_arena_e2e_integration(tmp_path):
    # 1. Generate map with 16x16, 4 agents, 4 chains, 8 spots
    game_map, agent_positions = generate_benchmark_map(
        width=16, height=16, num_agents=4, num_chains=4, num_spots=8, seed=42
    )

    # 2. Setup 4 teams with different bot brains
    teams = {
        "Apex_Champion": ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
        "Saboteur_Bot": SaboteurBot("SaboteurBot", seed=42),
        "AStar_Bot": AStarHeuristicBot("AStarBot", seed=42),
        "Greedy_Bot": GreedyCollectorBot("GreedyBot", seed=42),
    }

    teams_agents = {}
    for t_name in teams.keys():
        t_agents = {}
        for i, pos in enumerate(agent_positions):
            atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
            fuel = 999 if atype == AgentType.REFUEL else 12
            t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
        teams_agents[t_name] = t_agents

    # 3. Run multi-team simulation for 3 days, 20 steps
    engine = MultiTeamSimulationEngine(
        base_map=game_map,
        teams_agents=teams_agents,
        match_days=3,
        steps_per_day=[20, 20, 20],
        match_seed=42,
    )

    results, replay = engine.run_match_with_replay(teams)

    # 4. Verify results
    assert len(results) == 4
    assert results[0]["rank"] == 1
    assert replay.schema_version == "1.0.0"
    assert len(replay.days) == 3
    assert len(replay.days[0]["ticks"]) == 20

    # 5. Export replay to JSON and reload
    export_path = str(tmp_path / "integration_replay.json")
    ReplayManager.export_json(replay, export_path)
    assert os.path.exists(export_path)

    reloaded = ReplayManager.load_json(export_path)
    assert reloaded.match_id == replay.match_id
    assert len(reloaded.final_ranking) == 4
    assert reloaded.final_ranking[0]["rank"] == 1
