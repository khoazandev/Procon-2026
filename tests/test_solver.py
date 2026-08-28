import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from solver.pathfinding import find_shortest_path_a_star
from solver.baseline_solver import BaselineSolver

def test_a_star_avoids_pond():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    # Block direct path with pond
    grid[1] = TerrainType.POND
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    path = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=2)
    assert path is not None
    assert 1 not in path  # Avoided Pond

def test_baseline_solver_completes_day():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spot = UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=2, current_stock=2)
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots={2: spot})

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=10)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol}, match_days=1, steps_per_day=[10])

    solver = BaselineSolver()
    actions = solver.plan_day(engine)
    assert 0 in actions
    assert len(actions[0]) > 0
