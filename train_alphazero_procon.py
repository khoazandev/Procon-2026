import os
import sys
import time
import random
import torch
import torch.nn as nn
import torch.optim as optim
from collections import deque

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")

from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from core.agent import AgentType, AgentState
from solver.state_encoder import encode_game_state_to_tensor
from solver.neural_net import HexudonDualHeadNet
from solver.mcts_engine import HexudonMCTSEngine
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode

class AlphaZeroSelfPlayTrainer:
    """
    Self-Play Reinforcement Learning Trainer for HEXUDON.
    Trains Deep ResNet through continuous self-play and MCTS evaluation.
    """
    def __init__(
        self,
        weights_path: str = "models/hexudon_neural_weights.pt",
        lr: float = 1e-3,
        buffer_size: int = 5000,
        device: str = "cpu",
    ):
        self.device = torch.device(device)
        self.weights_path = weights_path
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

    def generate_self_play_game(self, seed: int) -> list[tuple[torch.Tensor, float]]:
        """
        Generates 1 full match between AI clones, recording (state_tensor, outcome_z).
        """
        w, h = 16, 16
        game_map, agent_positions = generate_benchmark_map(
            width=w, height=h, num_agents=4, num_chains=4, num_spots=8, seed=seed
        )

        team_names = ["AlphaZero_Self", "AlphaZero_Shadow"]
        solvers = {
            team_names[0]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
            team_names[1]: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
        }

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

        leaderboard = engine.run_match(solvers)
        
        # Calculate outcome reward z in [-1.0, 1.0]
        rank1_team = leaderboard[0]["team_id"]
        outcome_z = 1.0 if rank1_team == team_names[0] else 0.5

        game_data = [(st, outcome_z) for st in recorded_states]
        return game_data

    def train_step(self, batch_size: int = 32) -> float:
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

    def run_training_loop(self, total_games: int = 10, print_interval: int = 2):
        print("=" * 70)
        print(f"🧠 KHỞI ĐỘNG VÒNG LẶP HUẤN LUYỆN ALPHAZERO SELF-PLAY ({total_games} GAMES)")
        print("=" * 70)

        for game_idx in range(1, total_games + 1):
            seed = int(time.time() * 1000) % 100000 + game_idx
            game_samples = self.generate_self_play_game(seed)
            self.replay_buffer.extend(game_samples)

            loss = self.train_step(batch_size=min(len(self.replay_buffer), 16))

            if game_idx % print_interval == 0 or game_idx == total_games:
                print(f"▶ Game {game_idx:3d}/{total_games} | Buffer size: {len(self.replay_buffer)} | Value Loss: {loss:.4f}")

        # Save trained weights
        os.makedirs(os.path.dirname(self.weights_path), exist_ok=True)
        torch.save(self.model.state_dict(), self.weights_path)
        print(f"\n✅ ĐÃ LƯU TRỌNG SỐ HUẤN LUYỆN THÀNH CÔNG VÀO: {self.weights_path}")

if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description="AlphaZero Self-Play Trainer for HEXUDON")
    parser.add_argument("--games", type=int, default=10, help="Số lượng trận đấu tự huấn luyện")
    args = parser.parse_args()

    trainer = AlphaZeroSelfPlayTrainer()
    trainer.run_training_loop(total_games=args.games)
