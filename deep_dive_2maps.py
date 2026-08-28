"""
Deep-Dive 2-Map 32x32 Grand Tournament testing the new InvincibleStochasticFastSolver.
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
from solver.invincible_solver import InvincibleStochasticFastSolver
from solver.lns_solver import LNSSolver
from solver.neural_solver import NeuralGuidedSolver

# The Previous Clone Variants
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
class Clone_UltraFast(LNSSolver):
    def __init__(self): super().__init__(time_budget_sec=0.01)

def run_deep_dive_match(map_name: str, seed: int, num_days: int = 6, steps_per_day_val: int = 30):
    print("=" * 95)
    print(f"🗺️  {map_name.upper()} (32x32, 8 Cars, {num_days} Days, {steps_per_day_val} Steps/Day)")
    print("=" * 95)

    w, h = 32, 32
    num_agents = 8
    num_chains = 8
    num_spots = 20

    game_map, agent_positions = generate_benchmark_map(
        width=w, height=h, num_agents=num_agents, num_chains=num_chains, num_spots=num_spots, seed=seed
    )

    competing_systems = {
        "🔥_Invincible_Fast_AI (OURS)": InvincibleStochasticFastSolver(time_budget_sec=0.01),
        "2. 🎲_Stochastic_AI": Clone_Stochastic(time_budget_sec=0.03),
        "3. ⚡_UltraFast_AI": Clone_UltraFast(),
        "4. 🛡️_RoadAvoid_AI": Clone_RoadAvoid(time_budget_sec=0.03),
        "5. 📦_HighStock_AI": Clone_HighStock(time_budget_sec=0.03),
        "6. 🧠_NeuralGuided_AI": NeuralGuidedSolver(time_budget_sec=0.03),
        "7. 👑_Standard_LNS": LNSSolver(time_budget_sec=0.03),
    }

    teams_agents = {}
    for team_name in competing_systems.keys():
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
        steps_per_day=[steps_per_day_val] * num_days,
        congestion_threshold=3.0,
        jam_threshold=6.0,
    )

    leaderboard = engine.run_match(competing_systems)

    print(f"{'Hạng':<5} | {'Đội Thi (AI System)':<30} | {'Tiêu chí 1 (Chains)':<20} | {'Tiêu chí 2 (DailySum)':<22} | {'Tiêu chí 3 (Udons)':<19} | {'Thời gian'}")
    print("-" * 120)
    for r in leaderboard:
        print(f"#{r['rank']:<4} | {r['team_id']:<30} | {r['unique_chains']:2d}/8 chuỗi ({r['unique_chains']/8*100:4.1f}%)   | {r['daily_sum']:2d} loại/ngày           | {r['total_udons']:3d} tô Udon         | {r['response_time_ms']:6.1f} ms")
    print("-" * 120 + "\n")

if __name__ == "__main__":
    print("=" * 95)
    print("🥊 ĐẠI CHIẾN BẢN MỚI INVINCIBLE FAST AI TRÊN 2 BẢN ĐỒ 32x32")
    print("=" * 95 + "\n")
    
    run_deep_dive_match("Bản đồ 1: Địa hình Núi & Bẫy Cổ Chai Chokepoints", seed=11111, num_days=6, steps_per_day_val=30)
    run_deep_dive_match("Bản đồ 2: Đại Đô Thị Mở & Mật Độ Udon Dày Đặc", seed=22222, num_days=7, steps_per_day_val=32)
