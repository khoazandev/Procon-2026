import pytest
from solver.evolutionary_optimizer import StrategyGenome, ParameterizedEvolutionarySolver
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine

def test_genome_mutation():
    g = StrategyGenome(name="Gen0_Root", generation=0)
    mutant = g.mutate("Gen1_Mutant_1")

    assert mutant.generation == 1
    assert mutant.name == "Gen1_Mutant_1"
    # Parameters should be mutated within valid positive bounds
    assert mutant.chain_priority_weight > 0
    assert mutant.stock_harvest_weight > 0
    assert 0.0 <= mutant.jitter_dispersion_rate <= 0.50

def test_parameterized_solver_execution():
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=3, current_stock=3),
        20: UdonSpot(spot_id=1, cell_id=20, chain_id=1, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map=game_map, agents=agents, match_days=1, steps_per_day=[15])

    genome = StrategyGenome(name="TestGenome")
    solver = ParameterizedEvolutionarySolver(genome)
    plan = solver.plan_day(engine)

    assert 0 in plan
    assert 1 in plan
    assert len(plan[1]) > 0
