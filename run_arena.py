import argparse
import sys
import time
import os

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")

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
from solver.baseline_solver import BaselineSolver


def run_mode_8team(size=32, days=5, steps=30, num_agents=8, export_path=None):
    print("=" * 85)
    print(f"🏆 CHẾ ĐỘ 1: ĐẠI CHIẾN 8 ĐỘI ĐỒNG THỜI (MAP {size}x{size}, {days} NGÀY, {steps} STEPS/NGÀY)")
    print("=" * 85)

    game_map, agent_positions = generate_benchmark_map(
        width=size,
        height=size,
        num_agents=num_agents,
        num_chains=8,
        num_spots=20,
        seed=42,
    )

    team_names = [
        "👑 Team 1: APEX Alpha (Our Champion)",
        "💣 Team 2: Saboteur Bot (Opponent)",
        "📐 Team 3: AStar Heuristic Bot (Opponent)",
        "⚡ Team 4: Greedy Collector Bot (Opponent)",
        "🎲 Team 5: Random Walk Bot (Opponent)",
        "🛡️ Team 6: APEX Charlie Range (Internal Rival)",
        "🧠 Team 7: APEX Bravo Trap (Internal Rival)",
        "🚗 Team 8: Baseline Greedy (Classic Rival)",
    ]

    solvers = {
        team_names[0]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
        team_names[1]: SaboteurBot("SaboteurBot", seed=42),
        team_names[2]: AStarHeuristicBot("AStarBot", seed=42),
        team_names[3]: GreedyCollectorBot("GreedyBot", seed=42),
        team_names[4]: RandomWalkBot("RandomBot", seed=42),
        team_names[5]: ApexChampionSolver(TacticalPlanMode.PLAN_CHARLIE_RANGE),
        team_names[6]: ApexChampionSolver(TacticalPlanMode.PLAN_BRAVO_SABOTAGE),
        team_names[7]: BaselineSolver(),
    }

    teams_agents = {}
    for name in team_names:
        t_agents = {}
        for i, pos in enumerate(agent_positions):
            atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
            fuel = 999 if atype == AgentType.REFUEL else 12
            t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
        teams_agents[name] = t_agents

    engine = MultiTeamSimulationEngine(
        base_map=game_map,
        teams_agents=teams_agents,
        match_days=days,
        steps_per_day=[steps] * days,
        match_seed=42,
    )

    t0 = time.time()
    leaderboard, replay = engine.run_match_with_replay(solvers)
    elapsed = (time.time() - t0) * 1000

    print(f"\n✅ KẾT QUẢ ĐẠI CHIẾN 8 ĐỘI (Thời gian giải lập: {elapsed:.1f}ms):")
    print(f"{'Hạng':<5} | {'Đội thi':<44} | {'Chuỗi Cả Trận':<14} | {'Điểm Ngày':<10} | {'Tổng Tô':<8} | {'Độ trễ':<8}")
    print("-" * 105)
    for r in leaderboard:
        print(f"#{r['rank']:<4} | {r['team_id']:<44} | {r['unique_chains']:<14} | {r['daily_sum']:<10} | {r['total_udons']:<8} | {r['response_time_ms']:.1f}ms")

    if export_path:
        ReplayManager.export_json(replay, export_path)
        print(f"\n💾 Đã xuất file Replay JSON thành công tới: {export_path}")
        print(f"👉 Mở trình duyệt tại http://localhost:8000 và kéo thả file này vào để xem lại!")


def run_mode_1000(num_matches=1000):
    print("=" * 85)
    print(f"🚀 CHẾ ĐỘ 2: BENCHMARK KHỦNG {num_matches} TRẬN ĐẤU MÔ PHỎNG")
    print("=" * 85)

    apex_wins = 0
    total_time_ms = 0.0

    for match_id in range(1, num_matches + 1):
        seed = 1000 + match_id
        game_map, agent_positions = generate_benchmark_map(width=16, height=16, num_agents=4, seed=seed)

        team_names = ["Apex_Champion", "Rival_Baseline"]
        solvers = {
            team_names[0]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
            team_names[1]: BaselineSolver(),
        }

        teams_agents = {}
        for name in team_names:
            t_agents = {}
            for i, pos in enumerate(agent_positions):
                atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
                fuel = 999 if atype == AgentType.REFUEL else 12
                t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
            teams_agents[name] = t_agents

        engine = MultiTeamSimulationEngine(base_map=game_map, teams_agents=teams_agents, match_days=3, steps_per_day=[25]*3)
        t0 = time.time()
        leaderboard = engine.run_match(solvers)
        t_ms = (time.time() - t0) * 1000
        total_time_ms += t_ms

        if leaderboard[0]["team_id"] == "Apex_Champion":
            apex_wins += 1

        if match_id % 200 == 0 or match_id == num_matches:
            win_rate = (apex_wins / match_id) * 100
            print(f"   Trận {match_id:4d}/{num_matches}: Thắng {apex_wins}/{match_id} ({win_rate:.1f}%) | Latency tb: {total_time_ms/match_id:.2f}ms/trận")

    print(f"\n🏆 TỔNG KẾT {num_matches} TRẬN: TỈ LỆ THẮNG = {(apex_wins/num_matches)*100:.2f}%!")


def run_mode_2maps():
    print("=" * 85)
    print("🏔️ CHẾ ĐỘ 3: KIỂM THỬ CHUYÊN SÂU 2 BẢN ĐỒ LỚN 32x32")
    print("=" * 85)
    for name, seed in [("Bản đồ 1: Địa hình Núi & Nút thắt Yết hầu", 42), ("Bản đồ 2: Đại đô thị Đồng bằng & Mạng lưới đường", 9999)]:
        print(f"\n▶ Đang chạy thử nghiệm: {name} (Seed: {seed})...")
        game_map, agent_positions = generate_benchmark_map(width=32, height=32, num_agents=8, num_chains=8, num_spots=20, seed=seed)
        team_names = ["Our_Apex_Champion", "Rival_AStar_Bot"]
        solvers = {
            team_names[0]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
            team_names[1]: AStarHeuristicBot("AStarBot", seed=seed),
        }
        teams_agents = {}
        for tname in team_names:
            t_agents = {}
            for i, pos in enumerate(agent_positions):
                atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
                fuel = 999 if atype == AgentType.REFUEL else 12
                t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
            teams_agents[tname] = t_agents

        engine = MultiTeamSimulationEngine(base_map=game_map, teams_agents=teams_agents, match_days=4, steps_per_day=[30]*4)
        lb = engine.run_match(solvers)
        top = lb[0]
        print(f"   Quán quân: {top['team_id']} | Chuỗi: {top['unique_chains']}/8 | Điểm ngày: {top['daily_sum']} | Tô: {top['total_udons']}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="HEXUDON Grandmaster Procon Arena CLI")
    parser.add_argument("--mode", choices=["8team", "1000", "2map", "studio"], default="8team", help="Chế độ thi đấu")
    parser.add_argument("--size", type=int, default=32, help="Kích thước bản đồ (mặc định 32)")
    parser.add_argument("--days", type=int, default=5, help="Số ngày thi đấu (mặc định 5)")
    parser.add_argument("--steps", type=int, default=30, help="Số bước mỗi ngày (mặc định 30)")
    parser.add_argument("--agents", type=int, default=8, help="Số lượng xe (mặc định 8)")
    parser.add_argument("--export-replay", type=str, default=None, help="Đường dẫn file để xuất Replay JSON")
    args = parser.parse_args()

    if args.mode == "8team":
        run_mode_8team(size=args.size, days=args.days, steps=args.steps, num_agents=args.agents, export_path=args.export_replay)
    elif args.mode == "1000":
        run_mode_1000()
    elif args.mode == "2map":
        run_mode_2maps()
    elif args.mode == "studio":
        import uvicorn
        print("🚀 Khởi chạy Grandmaster Arena Studio Web Server tại http://localhost:8000...")
        uvicorn.run("visualizer.app:app", host="0.0.0.0", port=8000, reload=True)
