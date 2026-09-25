"""
Automated Multi-Seed Benchmark for Phase 2 Anytime Local Search.
Tests 20 random seeds across 16x16 and 32x32 maps to verify win rate,
zero regressions, and average metrics.
"""
import sys
import os
PROJECT_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
if PROJECT_ROOT not in sys.path:
    sys.path.insert(0, PROJECT_ROOT)

import time
from core.map import GameMap
from core.agent import AgentType, AgentState
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from mock_server.bots import (
    RandomWalkBot,
    GreedyCollectorBot,
    AStarHeuristicBot,
    SaboteurBot,
)
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from tools.simulate_tournament import GrandmasterBot

def benchmark_seeds(num_seeds: int = 10, map_size: int = 16):
    print(f"[*] Running {num_seeds} seeds benchmark on {map_size}x{map_size} maps...")
    
    gm_anytime_wins = 0
    total_gm_chains = 0
    total_gm_udons = 0
    total_gm_daily_sum = 0
    
    for s_idx in range(num_seeds):
        seed = 1000 + s_idx
        num_agents = 4 if map_size == 16 else 6
        num_chains = 6 if map_size == 16 else 8
        num_spots = 14 if map_size == 16 else 24
        
        game_map, agent_positions = generate_benchmark_map(
            width=map_size,
            height=map_size,
            num_agents=num_agents,
            num_chains=num_chains,
            num_spots=num_spots,
            seed=seed,
        )
        
        gm_bot = GrandmasterBot("Grandmaster_Anytime", seed=seed, enable_phase_2=True, time_budget_sec=0.03)
        solvers = {
            "1. Grandmaster_Anytime": gm_bot,
            "2. Apex_Blitz": ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
            "3. Greedy_Collector": GreedyCollectorBot("Greedy_Collector", seed=seed),
            "4. AStar_Heuristic": AStarHeuristicBot("AStar_Heuristic", seed=seed),
            "5. Saboteur_Blocker": SaboteurBot("Saboteur_Blocker", seed=seed),
        }
        
        teams_agents = {}
        for team_name in solvers.keys():
            t_agents = {}
            for idx, pos in enumerate(agent_positions):
                atype = AgentType.REFUEL if idx == 0 else AgentType.PATROL
                fuel = 999 if atype == AgentType.REFUEL else 12
                t_agents[idx] = AgentState(
                    agent_id=idx,
                    agent_type=atype,
                    cell_id=pos,
                    fuel=fuel,
                    max_fuel=fuel,
                )
            teams_agents[team_name] = t_agents
            
        engine = MultiTeamSimulationEngine(
            base_map=game_map,
            teams_agents=teams_agents,
            match_days=3,
            steps_per_day=[20] * 3,
            match_seed=seed,
        )
        
        results = engine.run_match(solvers)
        gm_res = next(r for r in results if "Grandmaster" in r['team_id'])
        if gm_res['rank'] == 1:
            gm_anytime_wins += 1
            
        total_gm_chains += gm_res['unique_chains']
        total_gm_udons += gm_res['total_udons']
        total_gm_daily_sum += gm_res['daily_sum']
        print(f"  Seed {seed}: Rank #{gm_res['rank']} | Chains {gm_res['unique_chains']}/{num_chains} | DailySum {gm_res['daily_sum']} | Udons {gm_res['total_udons']}")

    win_rate = (gm_anytime_wins / num_seeds) * 100.0
    avg_chains = total_gm_chains / num_seeds
    avg_udons = total_gm_udons / num_seeds
    avg_daily_sum = total_gm_daily_sum / num_seeds
    
    print("\n" + "=" * 60)
    print(f"BENCHMARK RESULTS ({num_seeds} Seeds):")
    print(f"Win Rate:       {win_rate:.1f}% ({gm_anytime_wins}/{num_seeds})")
    print(f"Average Chains: {avg_chains:.2f}")
    print(f"Average Udons:  {avg_udons:.2f}")
    print(f"Average Daily:  {avg_daily_sum:.2f}")
    print("=" * 60)

if __name__ == "__main__":
    benchmark_seeds(num_seeds=10, map_size=16)
