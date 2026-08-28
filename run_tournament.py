"""
Tournament Benchmark Runner for Procon-2026 HEXUDON.
Evaluates LNSSolver vs BaselineSolver across multiple generated benchmark maps.
"""
import sys
import random

if sys.platform == "win32":
    try:
        sys.stdout.reconfigure(encoding="utf-8")
    except Exception:
        pass

from mock_server.tournament import run_head_to_head_match
from solver.lns_solver import LNSSolver
from solver.baseline_solver import BaselineSolver

def run_benchmark(num_matches: int = 10):
    print("=" * 65)
    print("[PROCON 2026 HEXUDON] TOURNAMENT BENCHMARK ARENA")
    print("Matchup: LNSSolver (Team A) vs. BaselineSolver (Team B)")
    print(f"Total Matches: {num_matches}")
    print("=" * 65)

    solver_a = LNSSolver(time_budget_sec=0.1)
    solver_b = BaselineSolver()

    wins_a = 0
    wins_b = 0
    ties = 0

    map_sizes = [(10, 10), (12, 12), (16, 16)]
    agent_counts = [3, 4, 6]

    for match_idx in range(1, num_matches + 1):
        w, h = random.choice(map_sizes)
        num_agents = random.choice(agent_counts)
        num_chains = max(2, int(num_agents * 0.8))
        num_spots = max(4, int(num_agents * 1.5))
        num_days = random.randint(3, 5)
        seed = 1000 + match_idx

        result = run_head_to_head_match(
            solver_a=solver_a,
            solver_b=solver_b,
            width=w,
            height=h,
            num_agents=num_agents,
            num_chains=num_chains,
            num_spots=num_spots,
            num_days=num_days,
            steps_per_day=[25] * num_days,
            seed=seed,
        )

        winner = result["winner"]
        if winner == "A":
            wins_a += 1
            status = "[WIN] Team A (LNS)"
        elif winner == "B":
            wins_b += 1
            status = "[WIN] Team B (Baseline)"
        else:
            ties += 1
            status = "[TIE]"

        sa = result["score_a"]
        sb = result["score_b"]
        print(f"Match #{match_idx:02d} [{w}x{h}, {num_agents} cars, {num_days} days] -> {status} | Score A: (U:{sa['unique_chains']}, D:{sa['daily_sum']}, T:{sa['total_udons']}) vs Score B: (U:{sb['unique_chains']}, D:{sb['daily_sum']}, T:{sb['total_udons']})")

    print("\n" + "=" * 65)
    print("TOURNAMENT FINAL STANDINGS")
    print(f"  Team A (LNSSolver):      {wins_a}/{num_matches} ({wins_a/num_matches*100:.1f}% Win Rate)")
    print(f"  Team B (BaselineSolver): {wins_b}/{num_matches} ({wins_b/num_matches*100:.1f}% Win Rate)")
    print(f"  Ties:                    {ties}/{num_matches}")
    print("=" * 65)

if __name__ == "__main__":
    run_benchmark(num_matches=10)
