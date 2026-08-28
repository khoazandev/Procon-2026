"""
8-Team Grand Arena for Procon-2026 HEXUDON.
Simulates 8 competing teams running simultaneously on the same map with dynamic road congestion.
"""
import sys
import copy
import random

if sys.platform == "win32":
    try:
        sys.stdout.reconfigure(encoding="utf-8")
    except Exception:
        pass

from core.terrain import TerrainType, RoadState
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from solver.lns_solver import LNSSolver
from solver.baseline_solver import BaselineSolver

class RoadRusherSolver:
    """Opponent Archetype: Aggressively uses roads without realizing they will get jammed."""
    def plan_day(self, engine):
        agent_actions = {}
        spots = [s for s in engine.game_map.spots.values() if s.current_stock > 0]
        for agent_id, agent in engine.agents.items():
            actions = []
            if agent.agent_type == AgentType.PATROL and spots:
                target = spots[agent_id % len(spots)]
                from solver.pathfinding import find_shortest_path_a_star
                path = find_shortest_path_a_star(engine.game_map, agent.cell_id, target.cell_id)
                if path and len(path) > 1:
                    for c in path[1:]:
                        actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c))
            if not actions:
                actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))
            agent_actions[agent_id] = actions
        return agent_actions

class DefensiveSolver:
    """Opponent Archetype: Stays safe around the refueling car."""
    def plan_day(self, engine):
        agent_actions = {}
        for agent_id, agent in engine.agents.items():
            actions = [AgentAction(action_type=AgentActionType.WAIT, wait_steps=1)]
            agent_actions[agent_id] = actions
        return agent_actions

def run_8team_grand_arena(num_tournaments: int = 10):
    print("=" * 75)
    print("⚔️ PROCON 2026 HEXUDON - 8-TEAM SIMULTANEOUS GRAND ARENA")
    print("Simulation: 8 Competing Teams on the SAME 32x32 Map with Dynamic Congestion")
    print(f"Total Grand Tournaments: {num_tournaments}")
    print("=" * 75)

    first_place_counts = {
        "Team_1_LNS_AI (OURS)": 0,
        "Team_2_Greedy_Alpha": 0,
        "Team_3_Greedy_Beta": 0,
        "Team_4_RoadRusher_1": 0,
        "Team_5_RoadRusher_2": 0,
        "Team_6_Defensive_1": 0,
        "Team_7_Defensive_2": 0,
        "Team_8_Baseline_Eta": 0,
    }

    team_solvers = {
        "Team_1_LNS_AI (OURS)": LNSSolver(time_budget_sec=0.05),
        "Team_2_Greedy_Alpha": BaselineSolver(),
        "Team_3_Greedy_Beta": BaselineSolver(),
        "Team_4_RoadRusher_1": RoadRusherSolver(),
        "Team_5_RoadRusher_2": RoadRusherSolver(),
        "Team_6_Defensive_1": DefensiveSolver(),
        "Team_7_Defensive_2": DefensiveSolver(),
        "Team_8_Baseline_Eta": BaselineSolver(),
    }

    for t_idx in range(1, num_tournaments + 1):
        w, h = 32, 32
        num_agents = 8
        num_chains = 6
        num_spots = 16
        num_days = 5
        seed = 77000 + t_idx

        game_map, agent_positions = generate_benchmark_map(
            width=w, height=h, num_agents=num_agents, num_chains=num_chains, num_spots=num_spots, seed=seed
        )

        # Initialize 8 teams starting from the same initial positions
        teams_agents = {}
        for team_name in team_solvers.keys():
            t_agents = {}
            for i, pos in enumerate(agent_positions):
                atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
                fuel = 999 if atype == AgentType.REFUEL else 12
                t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
            teams_agents[team_name] = t_agents

        engine = MultiTeamSimulationEngine(
            base_map=game_map,
            teams_agents=teams_agents,
            match_days=num_days,
            steps_per_day=[30] * num_days,
            congestion_threshold=3.0,
            jam_threshold=6.0,
        )

        leaderboard = engine.run_match(team_solvers)
        winner = leaderboard[0]["team_id"]
        first_place_counts[winner] += 1

        # Count jammed road cells at the end of match
        jammed_roads = sum(1 for s in engine.team_engines["Team_1_LNS_AI (OURS)"].game_map.road_states.values() if s == RoadState.JAM)
        congested_roads = sum(1 for s in engine.team_engines["Team_1_LNS_AI (OURS)"].game_map.road_states.values() if s == RoadState.CONGESTED)

        top1 = leaderboard[0]
        top2 = leaderboard[1]
        print(f"Tournament #{t_idx:02d} -> 🥇 1st Place: {winner} (Chains: {top1['unique_chains']}/6, DailySum: {top1['daily_sum']}, Udons: {top1['total_udons']}) | 2nd: {top2['team_id']} | Traffic: {congested_roads} Congested, {jammed_roads} Jams")

    print("\n" + "=" * 75)
    print("🏆 FINAL 8-TEAM ARENA STANDINGS (Rank 1 Placements):")
    for team, wins in sorted(first_place_counts.items(), key=lambda x: x[1], reverse=True):
        pct = (wins / num_tournaments) * 100
        print(f"  {team:28s}: {wins:2d}/{num_tournaments} 1st Place Finishes ({pct:.1f}%)")
    print("=" * 75)

if __name__ == "__main__":
    run_8team_grand_arena(num_tournaments=10)
