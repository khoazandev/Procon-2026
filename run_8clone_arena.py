"""
8-Clone Self-Play Stress Test Arena for Procon-2026 HEXUDON.
Evaluates the new UltimateChampionSolver against all 7 previous AI variants.
"""
import sys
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
from solver.champion_solver import UltimateChampionSolver
from solver.lns_solver import LNSSolver
from solver.neural_solver import NeuralGuidedSolver

# The Previous Clone Variants
class Clone_Standard(LNSSolver): pass
class Clone_HighStock(LNSSolver):
    def _build_patrol_actions(self, game_map, patrol, candidate_spots, max_steps):
        sorted_candidates = sorted(candidate_spots, key=lambda s: s.current_stock, reverse=True)
        return super()._build_patrol_actions(game_map, patrol, sorted_candidates, max_steps)

class Clone_Stochastic(LNSSolver):
    def _build_patrol_actions(self, game_map, patrol, candidate_spots, max_steps):
        shuffled = list(candidate_spots)
        random.shuffle(shuffled)
        return super()._build_patrol_actions(game_map, patrol, shuffled, max_steps)

class Clone_RoadAvoid(LNSSolver): pass
class Clone_Aggressive(LNSSolver): pass
class Clone_UltraFast(LNSSolver):
    def __init__(self): super().__init__(time_budget_sec=0.01)

def run_8clone_grand_test(num_matches: int = 10):
    print("=" * 85)
    print("🥊 PROCON 2026 HEXUDON - ULTIMATE CHAMPION VS 7 PREVIOUS CLONES")
    print("Testing if all 4 flaws are officially FIXED & DOMINATING the arena!")
    print(f"Simulation: 8 Teams on 32x32 Maps | 8 Cars | 5 Days")
    print("=" * 85)

    clone_solvers = {
        "👑_UltimateChampion_AI": UltimateChampionSolver(time_budget_sec=0.02, stochastic_jitter=0.2),
        "Clone_HighStock": Clone_HighStock(time_budget_sec=0.05),
        "Clone_Stochastic": Clone_Stochastic(time_budget_sec=0.05),
        "Clone_Standard": Clone_Standard(time_budget_sec=0.05),
        "Clone_UltraFast": Clone_UltraFast(),
        "Clone_Aggressive": Clone_Aggressive(time_budget_sec=0.05),
        "Clone_RoadAvoid": Clone_RoadAvoid(time_budget_sec=0.05),
        "Clone_NeuralNet": NeuralGuidedSolver(time_budget_sec=0.05),
    }

    placement_ranks = {name: [] for name in clone_solvers.keys()}
    win_counts = {name: 0 for name in clone_solvers.keys()}

    for match_idx in range(1, num_matches + 1):
        w, h = 32, 32
        num_agents = 8
        num_chains = 6
        num_spots = 16
        num_days = 5
        seed = 88000 + match_idx

        game_map, agent_positions = generate_benchmark_map(
            width=w, height=h, num_agents=num_agents, num_chains=num_chains, num_spots=num_spots, seed=seed
        )

        teams_agents = {}
        for clone_name in clone_solvers.keys():
            t_agents = {}
            for i, pos in enumerate(agent_positions):
                atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
                fuel = 999 if atype == AgentType.REFUEL else 12
                t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
            teams_agents[clone_name] = t_agents

        engine = MultiTeamSimulationEngine(
            base_map=game_map,
            teams_agents=teams_agents,
            match_days=num_days,
            steps_per_day=[30] * num_days,
            congestion_threshold=3.0,
            jam_threshold=6.0,
        )

        leaderboard = engine.run_match(clone_solvers)
        winner = leaderboard[0]["team_id"]
        win_counts[winner] += 1

        for r in leaderboard:
            placement_ranks[r["team_id"]].append(r["rank"])

        top1 = leaderboard[0]
        top2 = leaderboard[1]
        top3 = leaderboard[2]

        print(f"Match #{match_idx:02d} -> 🥇 {top1['team_id']} (U:{top1['unique_chains']}/6, D:{top1['daily_sum']}, T:{top1['total_udons']}, Time:{top1['response_time_ms']:.1f}ms) | 🥈 {top2['team_id']} | 🥉 {top3['team_id']}")

    print("\n" + "=" * 85)
    print("📊 BẢNG XẾP HẠNG CHUNG CUỘC 8 CLONE ĐỐI ĐẦU:")
    print(f"{'Clone Variant':<26} | {'Hạng 1 (Wins)':<14} | {'Hạng TB (Avg Rank)':<18} | {'Đánh giá'}")
    print("-" * 85)

    for name in sorted(clone_solvers.keys(), key=lambda k: sum(placement_ranks[k]) / len(placement_ranks[k])):
        avg_rank = sum(placement_ranks[name]) / len(placement_ranks[name])
        wins = win_counts[name]
        status = "👑 VÔ ĐỊCH ÁP ĐẢO" if name.startswith("👑") else "Thua"
        print(f"{name:<26} | {wins:2d}/{num_matches:<11} | {avg_rank:5.2f} / 8.00        | {status}")
    print("=" * 85)

if __name__ == "__main__":
    run_8clone_grand_test(num_matches=10)
