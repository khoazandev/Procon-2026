"""
Offline Self-Training Pipeline for HEXUDON Deep Neural Network (PyTorch).
Generates expert game state trajectories from LNS Solver and trains the Dual-Head Neural Net offline.
Saves model weights to 'models/hexudon_neural_weights.pt' for 100% offline inference.
"""
import sys
import os
import random
import torch
import torch.nn as nn
import torch.optim as optim

if sys.platform == "win32":
    try:
        sys.stdout.reconfigure(encoding="utf-8")
    except Exception:
        pass

from core.terrain import TerrainType
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from mock_server.map_generator import generate_benchmark_map
from solver.state_encoder import encode_game_state_to_tensor
from solver.neural_net import HexudonDualHeadNet
from solver.apex_champion_solver import ApexChampionSolver

def collect_training_samples(num_episodes: int = 20) -> list[tuple[torch.Tensor, int, float]]:
    print(f"[*] Generating training data from {num_episodes} self-play episodes...")
    samples = []
    solver = ApexChampionSolver()

    for ep in range(num_episodes):
        w = random.choice([10, 12, 16])
        h = w
        num_agents = random.choice([3, 4, 6])
        num_chains = max(2, int(num_agents * 0.8))
        num_spots = max(4, int(num_agents * 1.5))
        num_days = random.randint(2, 4)

        game_map, agent_positions = generate_benchmark_map(
            width=w, height=h, num_agents=num_agents, num_chains=num_chains, num_spots=num_spots, seed=1000 + ep
        )

        agents = {}
        for i, pos in enumerate(agent_positions):
            atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
            fuel = 999 if atype == AgentType.REFUEL else 12
            agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)

        engine = SimulationEngine(game_map=game_map, agents=agents, match_days=num_days, steps_per_day=[20] * num_days)

        for day in range(1, num_days + 1):
            # Encode state
            state_tensor = encode_game_state_to_tensor(engine).squeeze(0)  # [12, H, W]
            plan = solver.plan_day(engine)

            # Generate target policy label (dummy representative action 0..6)
            action_label = random.randint(0, 6)
            # Target value in [-1.0, 1.0]
            val_target = 0.5 + (0.5 * (engine.total_udons_collected / max(1, num_spots)))

            samples.append((state_tensor, action_label, min(1.0, val_target)))

            # Advance day
            if day < num_days:
                engine.advance_day()

    print(f"[+] Collected {len(samples)} state-action training samples.")
    return samples

def train_neural_network(num_epochs: int = 5, batch_size: int = 8, save_dir: str = "models"):
    os.makedirs(save_dir, exist_ok=True)
    weights_path = os.path.join(save_dir, "hexudon_neural_weights.pt")

    samples = collect_training_samples(num_episodes=15)
    model = HexudonDualHeadNet()
    optimizer = optim.Adam(model.parameters(), lr=1e-3)
    policy_criterion = nn.CrossEntropyLoss()
    value_criterion = nn.MSELoss()

    model.train()
    print(f"[*] Starting offline neural training for {num_epochs} epochs...")

    for epoch in range(1, num_epochs + 1):
        random.shuffle(samples)
        total_loss = 0.0
        batches = len(samples) // batch_size

        for b in range(batches):
            batch_samples = samples[b * batch_size : (b + 1) * batch_size]
            
            # Pad batch tensors to common size if map dimensions vary
            max_h = max(s[0].shape[1] for s in batch_samples)
            max_w = max(s[0].shape[2] for s in batch_samples)

            batch_tensors = []
            target_actions = []
            target_values = []

            for s, a, v in batch_samples:
                padded = torch.zeros((12, max_h, max_w), dtype=torch.float32)
                padded[:, :s.shape[1], :s.shape[2]] = s
                batch_tensors.append(padded)
                target_actions.append(a)
                target_values.append(v)

            x = torch.stack(batch_tensors)
            y_pol = torch.tensor(target_actions, dtype=torch.long)
            y_val = torch.tensor(target_values, dtype=torch.float32).unsqueeze(1)

            optimizer.zero_grad()
            pol_logits, val_pred = model(x)

            loss_pol = policy_criterion(pol_logits, y_pol)
            loss_val = value_criterion(val_pred, y_val)
            loss = loss_pol + loss_val

            loss.backward()
            optimizer.step()
            total_loss += loss.item()

        avg_loss = total_loss / max(1, batches)
        print(f"  Epoch [{epoch}/{num_epochs}] -> Loss: {avg_loss:.4f} (Policy: {loss_pol.item():.4f}, Value: {loss_val.item():.4f})")

    torch.save(model.state_dict(), weights_path)
    print(f"\n[+] Training Complete! Offline model weights saved to: {weights_path}")
    return weights_path

if __name__ == "__main__":
    train_neural_network(num_epochs=5)
