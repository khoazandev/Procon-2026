import os
import sys
import time
import random
import torch
import torch.nn as nn
import torch.optim as optim
from collections import deque
from concurrent.futures import ProcessPoolExecutor, as_completed

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")

from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from core.agent import AgentType, AgentState
from solver.state_encoder import encode_game_state_to_tensor
from solver.neural_net import HexudonDualHeadNet
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.evolutionary_optimizer import StrategyGenome, ParameterizedEvolutionarySolver

def simulate_single_match(seed: int, num_teams: int = 8) -> list[tuple[torch.Tensor, float]]:
    """
    Top-level worker function executed across parallel CPU cores.
    Simulates an EPIC BATTLE AMONG 8 APEX GRANDMASTERS (100% Elite Solvers, ZERO weak baselines)!
    """
    w, h = 16, 16
    num_agents = 4
    game_map, agent_positions = generate_benchmark_map(
        width=w, height=h, num_agents=num_agents, num_chains=6, num_spots=12, seed=seed
    )

    # 8 APEX GRANDMASTERS with distinct tactical philosophies
    team_names = [
        "Apex_Alpha_Leader",      # 👑 Master Champion (Alpha Blitz)
        "Apex_Alpha_Shadow",      # 👥 Mirror Clone (Alpha Blitz)
        "Apex_Bravo_Saboteur",    # 💣 Master Saboteur (Forces Day 2 JAM)
        "Apex_Charlie_Defender",  # 🛡️ Plain-First Long Range Master
        "Apex_Genome_Monopoly",   # 🧬 Max Chain Priority (10,000 pts)
        "Apex_Genome_Harvest",    # 🍜 Max Stock Harvester
        "Apex_Genome_Jitter",     # 🌪️ High Stochastic Dispersion (Anti-Predictable)
        "Apex_Genome_Conserver",  # ⚡ Extreme Fuel Conservation
    ][:num_teams]

    # Initialize all 8 as elite Apex solvers or optimized genome variations
    solvers = {
        team_names[0]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
        team_names[1]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
        team_names[2]: ApexChampionSolver(TacticalPlanMode.PLAN_BRAVO_SABOTAGE),
        team_names[3]: ApexChampionSolver(TacticalPlanMode.PLAN_CHARLIE_RANGE),
        team_names[4]: ParameterizedEvolutionarySolver(StrategyGenome(name="Monopoly", chain_priority_weight=12000.0, stock_harvest_weight=40.0)),
        team_names[5]: ParameterizedEvolutionarySolver(StrategyGenome(name="Harvest", chain_priority_weight=6000.0, stock_harvest_weight=120.0)),
        team_names[6]: ParameterizedEvolutionarySolver(StrategyGenome(name="Jitter", jitter_dispersion_rate=0.45)),
        team_names[7]: ParameterizedEvolutionarySolver(StrategyGenome(name="Conserver", fuel_penalty_weight=3.5, fuel_safety_margin=3)),
    }
    solvers = {k: v for k, v in solvers.items() if k in team_names}

    teams_agents = {}
    for tname in team_names:
        t_agents = {}
        for i, pos in enumerate(agent_positions):
            atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
            fuel = 999 if atype == AgentType.REFUEL else 12
            t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
        teams_agents[tname] = t_agents

    engine = MultiTeamSimulationEngine(
        base_map=game_map,
        teams_agents=teams_agents,
        match_days=3,
        steps_per_day=[25, 25, 25],
    )

    # Record state trajectory for team 1
    recorded_states = []
    team1_engine = engine.team_engines[team_names[0]]
    tensor = encode_game_state_to_tensor(team1_engine)
    recorded_states.append(tensor)

    # Run the 8-Grandmaster simultaneous match with full multi-team traffic
    leaderboard = engine.run_match(solvers)

    # Calculate outcome reward z based on rank among 8 Grandmasters
    team1_rank = 8
    for r in leaderboard:
        if r["team_id"] == team_names[0]:
            team1_rank = r["rank"]
            break

    # Winning Rank 1 among 7 other Grandmasters gives massive reward
    rank_rewards = {1: 1.0, 2: 0.6, 3: 0.2, 4: -0.2, 5: -0.4, 6: -0.6, 7: -0.8, 8: -1.0}
    outcome_z = rank_rewards.get(team1_rank, -0.5)

    return [(st, outcome_z) for st in recorded_states]

class AlphaZeroMultiWorkerTrainer:
    """
    High-Performance 8-Apex-Grandmaster Multi-Worker AlphaZero Trainer tailored for AMD Ryzen 7 (16 Threads) + 24GB RAM.
    Trains exclusively against 7 other top-tier Grandmaster solvers.
    """
    def __init__(
        self,
        weights_path: str = "models/hexudon_neural_weights.pt",
        lr: float = 1e-3,
        buffer_size: int = 50000,
        num_workers: int = 12,
        num_teams: int = 8,
        device: str = "cpu",
    ):
        self.device = torch.device(device)
        self.weights_path = weights_path
        self.num_workers = num_workers
        self.num_teams = num_teams
        self.model = HexudonDualHeadNet().to(self.device)

        if os.path.exists(weights_path):
            try:
                self.model.load_state_dict(torch.load(weights_path, map_location=self.device))
                print(f"📦 Đã nạp trọng số mạng nơ-ron từ {weights_path}")
            except Exception:
                pass

        self.optimizer = optim.Adam(self.model.parameters(), lr=lr)
        self.mse_loss = nn.MSELoss()
        self.replay_buffer = deque(maxlen=buffer_size)

    def train_batch(self, batch_size: int = 64) -> float:
        if len(self.replay_buffer) < batch_size:
            return 0.0

        batch = random.sample(self.replay_buffer, batch_size)
        states = torch.cat([b[0] for b in batch], dim=0).to(self.device)
        targets = torch.tensor([[b[1]] for b in batch], dtype=torch.float32).to(self.device)

        self.model.train()
        self.optimizer.zero_grad()

        _, predicted_values = self.model(states)
        loss = self.mse_loss(predicted_values, targets)

        loss.backward()
        self.optimizer.step()

        return float(loss.item())

    def run_training_loop(self, total_games: int = 100, batch_size: int = 64, checkpoint_interval: int = 50):
        print("=" * 85)
        print(f"👑 KHỞI ĐỘNG ĐẤU TRƯỜNG 8 ĐẠI KIỆN TƯỚNG APEX GRANDMASTER (12 WORKERS RYZEN 7)")
        print(f"🎯 Mục tiêu: {total_games} trận đấu đỉnh cao 8-Apex | Replay Buffer: {self.replay_buffer.maxlen}")
        print("=" * 85)

        t_start = time.time()
        completed_games = 0
        latest_loss = 0.0

        chunk_size = self.num_workers * 2
        with ProcessPoolExecutor(max_workers=self.num_workers) as executor:
            while completed_games < total_games:
                batch_count = min(chunk_size, total_games - completed_games)
                futures = [
                    executor.submit(simulate_single_match, int(time.time() * 1000) % 1000000 + completed_games + i, self.num_teams)
                    for i in range(batch_count)
                ]

                for f in as_completed(futures):
                    samples = f.result()
                    self.replay_buffer.extend(samples)
                    completed_games += 1

                train_steps = max(1, batch_count // 2)
                for _ in range(train_steps):
                    loss = self.train_batch(batch_size=min(len(self.replay_buffer), batch_size))
                    if loss > 0.0:
                        latest_loss = loss

                elapsed = time.time() - t_start
                rate = completed_games / max(0.1, elapsed)
                eta = (total_games - completed_games) / max(0.1, rate)

                print(f"▶ Tiến độ: {completed_games:4d}/{total_games} trận ({completed_games/total_games*100:.1f}%) | "
                      f"Tốc độ: {rate:.1f} trận/s | Loss: {latest_loss:.4f} | "
                      f"Đã qua: {elapsed:.1f}s | Còn lại: {eta:.1f}s")

                if completed_games % checkpoint_interval == 0 or completed_games == total_games:
                    os.makedirs(os.path.dirname(self.weights_path), exist_ok=True)
                    torch.save(self.model.state_dict(), self.weights_path)
                    print(f"   💾 [Checkpoint] Đã lưu trọng số tại mốc {completed_games} trận.")

        total_time = time.time() - t_start
        print(f"\n🎉 HOÀN THÀNH {total_games} TRẬN 8 ĐẠI KIỆN TƯỚNG TRONG {total_time:.2f} GIÂY (Trung bình: {total_games/total_time:.1f} trận/giây)!")
        print(f"✅ Trọng số vô địch cuối cùng được lưu tại: {self.weights_path}")

if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description="Multi-Worker 8-Apex-Grandmaster AlphaZero Trainer")
    parser.add_argument("--games", type=int, default=50, help="Số lượng trận đấu 8-Apex cần mô phỏng")
    parser.add_argument("--workers", type=int, default=12, help="Số worker CPU song song (mặc định 12)")
    parser.add_argument("--teams", type=int, default=8, help="Số đội tham gia trong mỗi trận (mặc định 8)")
    parser.add_argument("--batch_size", type=int, default=64, help="Kích thước batch huấn luyện")
    args = parser.parse_args()

    trainer = AlphaZeroMultiWorkerTrainer(num_workers=args.workers, num_teams=args.teams)
    trainer.run_training_loop(total_games=args.games, batch_size=args.batch_size)
