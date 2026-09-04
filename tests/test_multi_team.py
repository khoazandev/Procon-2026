import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from solver.apex_champion_solver import ApexChampionSolver
from solver.baseline_solver import BaselineSolver

def test_multi_team_traffic_accumulation_and_scoring():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    # Cell 5 is a Road
    grid[5] = TerrainType.ROAD
    
    spots = {
        15: UdonSpot(spot_id=0, cell_id=15, chain_id=0, max_stock=4, current_stock=4),
        25: UdonSpot(spot_id=1, cell_id=25, chain_id=1, max_stock=4, current_stock=4),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # 4 Teams competing simultaneously
    teams_dict = {}
    solvers_dict = {}
    for team_id in ["Team_Apex", "Team_Greedy1", "Team_Greedy2", "Team_Greedy3"]:
        agents = {
            0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
            1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=10, max_fuel=10),
        }
        teams_dict[team_id] = agents
        solvers_dict[team_id] = ApexChampionSolver() if "Apex" in team_id else BaselineSolver()

    engine = MultiTeamSimulationEngine(
        base_map=game_map,
        teams_agents=teams_dict,
        match_days=3,
        steps_per_day=[15, 15, 15],
        congestion_threshold=2.0,
        jam_threshold=4.0,
    )

    # Run 3-day tournament
    leaderboard = engine.run_match(solvers_dict)

    assert len(leaderboard) == 4
    # Leaderboard is sorted by rank 1..4
    assert leaderboard[0]["rank"] == 1
    # Check rankings and scores are valid
    assert leaderboard[0]["unique_chains"] >= leaderboard[-1]["unique_chains"]
    assert any(r["team_id"] == "Team_Apex" for r in leaderboard)
