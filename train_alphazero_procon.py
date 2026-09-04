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
from solver.baseline_solver import BaselineSolver

def simulate_single_match(seed: int, num_teams: int = 8) -> list[tuple[torch.Tensor, float]]:
    """
    Top-level worker function executed across parallel CPU cores.
    Simulates a full 8-TEAM SIMULTANEOUS BATTLE with realistic traffic accumulation across all 8 rivals!
    """
    w, h = 16, 16
    num_agents = 4
    game_map, agent_positions = generate_benchmark_map(
        width=w, height=h, num_agents=num_agents, num_chains=6, num_spots=12, seed=seed
    )

    # 8 Distinct Team Archetypes competing simultaneously
    team_names = [
        "AlphaZero_Champion",  # Our learning AI
        "AlphaZero_Clone",     # Mirror Clone
        "Saboteur_Bravo",      # Intentional Day 1 Chokepoint Jammer
        "Defender_Charlie",    # Long-range Plain traveler
        "Rival_Greedy_1",      # Aggressive road rusher
        "Rival_Greedy_2",      # Aggressive road rusher
        "Rival_Random_1",      # Stochastic patrol
        "Rival_Random_2",      # Conservative patrol
    ][:num_teams]

    solvers = {
        team_names[0]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
        team_names[1]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
        team_names[2]: ApexChampionSolver(TacticalPlanMode.PLAN_BRAVO_SABOTAGE),
        team_names[3]: ApexChampionSolver(TacticalPlanMode.PLAN_CHARLIE_RANGE),
        team_names[4]: BaselineSolver(),
        team_names[5]: BaselineSolver(),
        team_names[6]: BaselineSolver(),
        team_names[7]: BaselineSolver(),
    }
    # Trim to num_teams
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

    # Run the 8-team simultaneous match with traffic formulas
    leaderboard = engine.run_match(solvers)

    # Calculate outcome reward z based on 8-team rank
    team1_rank = 8
    for r in leaderboard:
        if r["team_id"] == team_names[0]:
            team1_rank = r["rank"]
            break

    # Rank 1: +1.0, Rank 2: +0.6, Rank 3: +0.2, Rank 4-8: -0.2 to -1.0
    rank_rewards = {1: 1.0, 2: 0.6, 3: 0.2, 4: -0.2, 5: -0.4, 6: -0.6, 7: -0.8, 8: -1.0}
    outcome_z = rank_rewards.get(team1_rank, -0.5)

    return [(st, outcome_z) for st in recorded_states]

class AlphaZeroMultiWorkerTrainer:
    """
    High-Performance 8-Team Multi-Worker AlphaZero Trainer tailored for AMD Ryzen 7 (16 Threads) + 24GB RAM.
    Simulates full 8-team battles with multi-team traffic dynamics in parallel.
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
        print("=" * 80)
        print(f"🏆 KHỞI ĐỘNG HUẤN LUYỆN ALPHAZERO ĐẠI CHIẾN {self.num_teams} ĐỘI ĐỒNG THỜI ({self.num_workers} WORKERS)")
        print(f"🎯 Mục tiêu: {total_games} trận 8-Đội | Replay Buffer: {self.replay_buffer.maxlen} | Batch Size: {batch_size}")
        print("=" * 80)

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
        print(f"\n🎉 HOÀN THÀNH {total_games} TRẬN 8 ĐỘI TRONG {total_time:.2f} GIÂY (Trung bình: {total_games/total_time:.1f} trận/giây)!")
        print(f"✅ Trọng số cuối cùng được lưu tại: {self.weights_path}")

if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description="Multi-Worker 8-Team AlphaZero Trainer for HEXUDON")
    parser.add_argument("--games", type=int, default=50, help="Số lượng trận đấu 8-đội cần mô phỏng")
    parser.add_argument("--workers", type=int, default=12, help="Số worker CPU song song (mặc định 12)")
    parser.add_argument("--teams", type=int, default=8, help="Số đội tham gia trong mỗi trận (mặc định 8)")
    parser.add_argument("--batch_size", type=int, default=64, help="Kích thước batch huấn luyện")
    args = parser.parse_args()

    trainer = AlphaZeroMultiWorkerTrainer(num_workers=args.workers, num_teams=args.teams)
    trainer.run_training_loop(total_games=args.games, batch_size=args.batch_size)
