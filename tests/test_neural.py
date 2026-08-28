import pytest
import torch
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from solver.state_encoder import encode_game_state_to_tensor
from solver.neural_net import HexudonDualHeadNet
from solver.neural_solver import NeuralGuidedSolver

def test_state_encoder_tensor_shape():
    w, h = 12, 12
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=1, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=10)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol, 1: refuel}, match_days=3, steps_per_day=[20, 20, 20])

    tensor = encode_game_state_to_tensor(engine)
    # Tensor shape: [Batch=1, Channels=12, Height=12, Width=12]
    assert isinstance(tensor, torch.Tensor)
    assert tensor.shape == (1, 12, h, w)

def test_neural_net_forward_pass():
    model = HexudonDualHeadNet(in_channels=12, num_actions=7)  # 6 directions + 1 wait
    dummy_input = torch.randn(2, 12, 16, 16)
    policy_logits, value = model(dummy_input)

    assert policy_logits.shape == (2, 7)
    assert value.shape == (2, 1)

def test_neural_guided_solver_generates_actions():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spot = UdonSpot(spot_id=0, cell_id=5, chain_id=0, max_stock=2, current_stock=2)
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots={5: spot})

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=10)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol, 1: refuel}, match_days=1, steps_per_day=[10])

    solver = NeuralGuidedSolver()
    plan = solver.plan_day(engine)

    assert 0 in plan
    assert 1 in plan
    assert len(plan[0]) > 0
