"""
100-Seed Monte Carlo Benchmark for HEXUDON Grandmaster AI.
Simulates 100 random tournament matches across varied procedural maps
to compute empirical win rate, average rank, chain capture, and udon score.
"""
import os
import sys
import time
import argparse
from typing import Dict, List, Any
from collections import defaultdict

# Ensure project root is in sys.path
PROJECT_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
if PROJECT_ROOT not in sys.path:
    sys.path.insert(0, PROJECT_ROOT)

from core.map import GameMap
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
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


def run_100_seed_benchmark(
    num_seeds: int = 100,
    start_seed: int = 1000,
    width: int = 16,
    height: int = 16,
    num_agents: int = 4,
    num_chains: int = 6,
    num_spots: int = 14,
    match_days: int = 3,
    steps_per_day: List[int] = None,
):
    if steps_per_day is None:
        steps_per_day = [20] * match_days

    team_names = [
        "1. Grandmaster_Apex (Ours)",
        "2. Apex_Blitz (Old System)",
        "3. AStar_Heuristic",
        "4. Greedy_Collector",
        "5. Saboteur_Blocker",
        "6. Random_Walker",
    ]

    print("=" * 88)
    print("      NAPROCK / KOSEN PROCON 2026 - HEXUDON 100-SEED TOURNAMENT BENCHMARK")
    print("=" * 88)
    print(f"[*] Total Matches: {num_seeds} procedural seeds (Seeds {start_seed} to {start_seed + num_seeds - 1})")
    print(f"[*] Map Dimensions: {width}x{height} hex grid")
    print(f"[*] Fleet Configuration: {num_agents} agents/team (1 Refuel + {num_agents - 1} Patrols)")
    print(f"[*] Match Schedule: {match_days} Days x {steps_per_day[0]} steps/day")
    print(f"[*] Chains / Spots: {num_chains} Chains across {num_spots} Udon Spots")
    print(f"[*] Competing Teams: {len(team_names)} Autonomous Solvers")
    print("-" * 88)

    # Accumulator structures
    wins_count = defaultdict(int)
    top3_count = defaultdict(int)
    rank_distribution = {t: [0] * (len(team_names) + 1) for t in team_names}
    total_chains_sum = defaultdict(float)
    daily_sum_sum = defaultdict(float)
    total_udons_sum = defaultdict(float)
    total_time_ms_sum = defaultdict(float)
    head_to_head_wins = defaultdict(lambda: defaultdict(int))

    t_bench_start = time.perf_counter()

    for idx in range(num_seeds):
        current_seed = start_seed + idx

        # Generate unique procedural map for this seed
        game_map, agent_positions = generate_benchmark_map(
            width=width,
            height=height,
            num_agents=num_agents,
            num_chains=num_chains,
            num_spots=num_spots,
            seed=current_seed,
        )

        solvers = {
            "1. Grandmaster_Apex (Ours)": GrandmasterBot("Grandmaster_Apex", seed=current_seed),
            "2. Apex_Blitz (Old System)": ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
            "3. AStar_Heuristic": AStarHeuristicBot("AStar_Heuristic", seed=current_seed),
            "4. Greedy_Collector": GreedyCollectorBot("Greedy_Collector", seed=current_seed),
            "5. Saboteur_Blocker": SaboteurBot("Saboteur_Blocker", seed=current_seed),
            "6. Random_Walker": RandomWalkBot("Random_Walker", seed=current_seed),
        }

        teams_agents = {}
        for t_name in team_names:
            t_agents = {}
            for a_idx, pos in enumerate(agent_positions):
                atype = AgentType.REFUEL if a_idx == 0 else AgentType.PATROL
                fuel = 999 if atype == AgentType.REFUEL else 12
                t_agents[a_idx] = AgentState(a_idx, atype, pos, fuel, fuel)
            teams_agents[t_name] = t_agents

        engine = MultiTeamSimulationEngine(
            base_map=game_map,
            teams_agents=teams_agents,
            match_days=match_days,
            steps_per_day=steps_per_day,
            match_seed=current_seed,
        )

        results, _ = engine.run_match_with_replay(solvers)

        # Parse match rankings
        team_rank_map = {}
        for r in results:
            t_name = r["team_id"]
            rnk = r["rank"]
            team_rank_map[t_name] = rnk
            rank_distribution[t_name][rnk] += 1
            if rnk == 1:
                wins_count[t_name] += 1
            if rnk <= 3:
                top3_count[t_name] += 1

            total_chains_sum[t_name] += r["unique_chains"]
            daily_sum_sum[t_name] += r["daily_sum"]
            total_udons_sum[t_name] += r["total_udons"]
            total_time_ms_sum[t_name] += r["response_time_ms"]

        # Head to head pairs
        for t1 in team_names:
            for t2 in team_names:
                if t1 != t2:
                    if team_rank_map[t1] < team_rank_map[t2]:
                        head_to_head_wins[t1][t2] += 1

        # Periodic progress logging
        if (idx + 1) % 10 == 0 or (idx + 1) == num_seeds:
            gm_wins = wins_count["1. Grandmaster_Apex (Ours)"]
            gm_winrate = (gm_wins / (idx + 1)) * 100.0
            print(f"  [>] Completed {idx + 1:3d}/{num_seeds} matches | Grandmaster Win Rate: {gm_winrate:5.1f}% ({gm_wins}/{idx + 1})")

    t_bench_total = time.perf_counter() - t_bench_start

    print("\n" + "=" * 88)
    print(f"       BENCHMARK RESULTS OVER {num_seeds} RANDOM SEEDS (Total Time: {t_bench_total:.2f}s)")
    print("=" * 88)
    print(
        f"{'Rank':<5} | {'Team Name':<28} | {'Win Rate':<10} | {'Top-3 %':<9} | {'Avg Rank':<9} | {'Avg Chains':<10} | {'Avg Daily':<10} | {'Avg Udons':<10}"
    )
    print("-" * 88)

    # Compute averages and sort by win rate then average rank
    summary_rows = []
    for t_name in team_names:
        w_rate = (wins_count[t_name] / num_seeds) * 100.0
        t3_rate = (top3_count[t_name] / num_seeds) * 100.0
        weighted_rank = sum(r * count for r, count in enumerate(rank_distribution[t_name])) / num_seeds
        avg_chains = total_chains_sum[t_name] / num_seeds
        avg_daily = daily_sum_sum[t_name] / num_seeds
        avg_udons = total_udons_sum[t_name] / num_seeds
        avg_time = total_time_ms_sum[t_name] / num_seeds

        summary_rows.append({
            "team_id": t_name,
            "win_rate": w_rate,
            "top3_rate": t3_rate,
            "avg_rank": weighted_rank,
            "avg_chains": avg_chains,
            "avg_daily": avg_daily,
            "avg_udons": avg_udons,
            "avg_time": avg_time,
        })

    summary_rows.sort(key=lambda x: (-x["win_rate"], x["avg_rank"], -x["avg_chains"], -x["avg_udons"]))

    for pos, row in enumerate(summary_rows, start=1):
        badge = f"[#{pos}]"
        print(
            f"{badge:<6} | {row['team_id']:<28} | {row['win_rate']:>7.1f}%   | {row['top3_rate']:>6.1f}%   | {row['avg_rank']:>7.2f}  | {row['avg_chains']:>8.2f}   | {row['avg_daily']:>8.2f}   | {row['avg_udons']:>8.2f}"
        )

    print("=" * 88)

    # Rank Distribution Matrix
    print("\n[+] DETAILED FINISH-POSITION DISTRIBUTION (Counts out of 100 matches):")
    print(f"{'Team Name':<28} | {'1st (Gold)':<10} | {'2nd':<6} | {'3rd':<6} | {'4th':<6} | {'5th':<6} | {'6th':<6}")
    print("-" * 78)
    for row in summary_rows:
        t_name = row["team_id"]
        dist = rank_distribution[t_name]
        print(f"{t_name:<28} | {dist[1]:>10d} | {dist[2]:>6d} | {dist[3]:>6d} | {dist[4]:>6d} | {dist[5]:>6d} | {dist[6]:>6d}")

    # Head-to-Head Matrix for Grandmaster
    print("\n[+] HEAD-TO-HEAD WIN RATE: Grandmaster_Apex vs Opponents:")
    gm_name = "1. Grandmaster_Apex (Ours)"
    for opponent in team_names:
        if opponent == gm_name:
            continue
        h2h_w = head_to_head_wins[gm_name][opponent]
        h2h_pct = (h2h_w / num_seeds) * 100.0
        print(f"  * vs {opponent:<28} : {h2h_pct:5.1f}% ({h2h_w}/{num_seeds} matches won)")

    print("=" * 88)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Run 100-Seed Monte Carlo HEXUDON Tournament Benchmark")
    parser.add_argument("--num_seeds", type=int, default=100, help="Number of random map seeds (default: 100)")
    parser.add_argument("--start_seed", type=int, default=1000, help="Starting random seed integer (default: 1000)")
    parser.add_argument("--width", type=int, default=16, help="Map width (default: 16)")
    parser.add_argument("--height", type=int, default=16, help="Map height (default: 16)")
    parser.add_argument("--agents", type=int, default=4, help="Agents per team (default: 4)")
    parser.add_argument("--chains", type=int, default=6, help="Number of franchise chains (default: 6)")
    parser.add_argument("--spots", type=int, default=14, help="Number of Udon spots (default: 14)")
    parser.add_argument("--days", type=int, default=3, help="Match days (default: 3)")
    parser.add_argument("--steps", type=int, default=20, help="Steps per day (default: 20)")
    args = parser.parse_args()

    run_100_seed_benchmark(
        num_seeds=args.num_seeds,
        start_seed=args.start_seed,
        width=args.width,
        height=args.height,
        num_agents=args.agents,
        num_chains=args.chains,
        num_spots=args.spots,
        match_days=args.days,
        steps_per_day=[args.steps] * args.days,
    )
