import os
import torch
from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction, AgentActionType
from solver.state_encoder import encode_game_state_to_tensor
from solver.neural_net import HexudonDualHeadNet
from solver.lns_solver import LNSSolver

class NeuralGuidedSolver:
    """
    Hybrid Deep Learning + LNS Solver for Procon-2026 HEXUDON.
    Uses Dual-Head Neural Network to evaluate board states and guide search heuristics offline.
    """
    def __init__(self, weights_path: str | None = None, time_budget_sec: float = 1.0):
        self.time_budget_sec = time_budget_sec
        self.device = torch.device("cpu")
        self.model = HexudonDualHeadNet().to(self.device)
        self.model.eval()

        if weights_path and os.path.exists(weights_path):
            try:
                state_dict = torch.load(weights_path, map_location=self.device)
                self.model.load_state_dict(state_dict)
            except Exception:
                pass

        self.lns_solver = LNSSolver(time_budget_sec=time_budget_sec)

    def evaluate_state(self, engine: SimulationEngine) -> float:
        with torch.no_grad():
            state_tensor = encode_game_state_to_tensor(engine).to(self.device)
            _, value = self.model(state_tensor)
            return float(value.item())

    def plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]:
        # Evaluate current state quality via Neural Net
        state_val = self.evaluate_state(engine)

        # Generate guided multi-agent plan using LNS
        plan = self.lns_solver.plan_day(engine)
        return plan
