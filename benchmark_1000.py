"""
High-Performance 1000-Match Parallel Simulation Arena for Procon-2026 HEXUDON.
Evaluates LNSSolver on the LARGEST map configurations (32x32, 8 agents, 4-10 days).
Uses multi-core parallel processing across all available CPU cores.
"""
import sys
import time
import random
from concurrent.futures import ProcessPoolExecutor, as_completed

if sys.platform == "win32":
    try:
        sys.stdout.reconfigure(encoding="utf-8")
    except Exception:
        pass

from mock_server.tournament import run_head_to_head_match
from solver.lns_solver import LNSSolver
from solver.baseline_solver import BaselineSolver

def simulate_single_match(match_id: int) -> dict:
    seed = 50000 + match_id
    rng = random.Random(seed)

    # Largest Map Configurations (Official Max Limits)
    width = 32
    height = 32
    num_agents = 8
    num_chains = rng.randint(5, 8)
    num_spots = rng.randint(12, 20)
    num_days = rng.randint(4, 10)
    steps_per_day = [rng.randint(25, 35) for _ in range(num_days)]

    solver_a = LNSSolver(time_budget_sec=0.05)
    solver_b = BaselineSolver()

    res = run_head_to_head_match(
        solver_a=solver_a,
        solver_b=solver_b,
        width=width,
        height=height,
        num_agents=num_agents,
        num_chains=num_chains,
        num_spots=num_spots,
        num_days=num_days,
        steps_per_day=steps_per_day,
        seed=seed,
    )

    res["match_id"] = match_id
    res["num_chains"] = num_chains
    res["num_spots"] = num_spots
    res["num_days"] = num_days
    return res

def run_1000_tournament(total_matches: int = 1000, num_workers: int = 16):
    print("=" * 70)
    print(f"[PROCON 2026 HEXUDON] 1,000-MATCH SIMULATION ARENA (MAX 32x32 MAPS)")
    print(f"Parameters: Map=32x32, Agents=8, Days=4-10, Chains=5-8, Spots=12-20")
    print(f"Parallel Workers: {num_workers} CPU cores")
    print("=" * 70)

    start_time = time.time()
    wins_a = 0
    wins_b = 0
    ties = 0

    total_chains_a = 0
    total_chains_b = 0
    total_max_chains = 0

    total_daily_sum_a = 0
    total_daily_sum_b = 0

    total_udons_a = 0
    total_udons_b = 0

    completed = 0

    with ProcessPoolExecutor(max_workers=num_workers) as executor:
        futures = {executor.submit(simulate_single_match, i): i for i in range(1, total_matches + 1)}

        for future in as_completed(futures):
            res = future.result()
            completed += 1

            winner = res["winner"]
            if winner == "A":
                wins_a += 1
            elif winner == "B":
                wins_b += 1
            else:
                ties += 1

            sa = res["score_a"]
            sb = res["score_b"]

            total_chains_a += sa["unique_chains"]
            total_chains_b += sb["unique_chains"]
            total_max_chains += res["num_chains"]

            total_daily_sum_a += sa["daily_sum"]
            total_daily_sum_b += sb["daily_sum"]

            total_udons_a += sa["total_udons"]
            total_udons_b += sb["total_udons"]

            if completed % 100 == 0 or completed == total_matches:
                win_pct_a = (wins_a / completed) * 100
                elapsed = time.time() - start_time
                speed = completed / elapsed if elapsed > 0 else 0
                print(f"[{completed:4d}/{total_matches}] -> Team A (LNS) Wins: {wins_a} ({win_pct_a:.1f}%) | Team B Wins: {wins_b} | Ties: {ties} | Speed: {speed:.1f} matches/sec")

    total_time = time.time() - start_time

    print("\n" + "=" * 70)
    print("FINAL 1,000-MATCH BENCHMARK RESULTS (MAX 32x32 MAPS)")
    print("=" * 70)
    print(f"Total Simulation Time: {total_time:.2f} seconds ({total_matches / total_time:.1f} matches/sec)")
    print(f"Total Matches Played:  {total_matches}")
    print(f"\n🏆 HEAD-TO-HEAD WIN RECORD:")
    print(f"  🥇 Team A (LNSSolver):      {wins_a:4d} wins ({wins_a / total_matches * 100:.2f}%)")
    print(f"  🥈 Team B (BaselineSolver): {wins_b:4d} wins ({wins_b / total_matches * 100:.2f}%)")
    print(f"  🤝 Ties:                    {ties:4d} ties ({ties / total_matches * 100:.2f}%)")

    print(f"\n📊 IN-DEPTH STATISTICAL METRICS (Average Per Match):")
    print(f"  1. Unique Franchise Chains Visited (Primary Score):")
    print(f"     - Team A (LNS):      {total_chains_a / total_matches:.2f} / {total_max_chains / total_matches:.2f} ({total_chains_a / total_max_chains * 100:.1f}% coverage)")
    print(f"     - Team B (Baseline): {total_chains_b / total_matches:.2f} / {total_max_chains / total_matches:.2f} ({total_chains_b / total_max_chains * 100:.1f}% coverage)")
    print(f"  2. Daily Unique Chains Sum (Secondary Score):")
    print(f"     - Team A (LNS):      {total_daily_sum_a / total_matches:.2f} ({(total_daily_sum_a / max(1, total_daily_sum_b)):.2f}x higher)")
    print(f"     - Team B (Baseline): {total_daily_sum_b / total_matches:.2f}")
    print(f"  3. Total Udon Portions Collected (Tertiary Score):")
    print(f"     - Team A (LNS):      {total_udons_a / total_matches:.2f} ({(total_udons_a / max(1, total_udons_b)):.2f}x higher)")
    print(f"     - Team B (Baseline): {total_udons_b / total_matches:.2f}")
    print("=" * 70)

if __name__ == "__main__":
    run_1000_tournament(total_matches=1000, num_workers=16)
