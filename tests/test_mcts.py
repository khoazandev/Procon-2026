import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentActionType
from core.simulator import SimulationEngine
from solver.mcts_engine import MCTSNode, HexudonMCTSEngine

def test_mcts_node_puct_and_backup():
    root = MCTSNode()
    root.expand([(10, 0.5), (20, 0.5)])

    assert len(root.children) == 2
    assert root.visit_count == 0

    best_act, best_child = root.select_best_child()
    assert best_act in [10, 20]

    best_child.backup(0.8)
    assert best_child.visit_count == 1
    assert best_child.mean_value == 0.8
    assert root.visit_count == 1
    assert root.mean_value == 0.8

def test_mcts_engine_search_execution():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        12: UdonSpot(spot_id=0, cell_id=12, chain_id=0, max_stock=5, current_stock=5),
        22: UdonSpot(spot_id=1, cell_id=22, chain_id=1, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=2, steps_per_day=[15, 15])

    mcts = HexudonMCTSEngine(num_simulations=10)
    actions = mcts.run_mcts_search(engine)

    assert 0 in actions
    assert 1 in actions
    assert actions[0].action_type in [AgentActionType.MOVE, AgentActionType.WAIT]
    assert actions[1].action_type in [AgentActionType.MOVE, AgentActionType.WAIT]
