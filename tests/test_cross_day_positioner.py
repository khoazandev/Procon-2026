import pytest
from core.map import GameMap, TerrainType, UdonSpot
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from solver.multi_day_planner import MultiDayChainPartitioner
from solver.cross_day_positioner import CrossDayPositioner, AgentTerminalState


def test_multi_day_chain_partitioner_even_distribution():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        10: UdonSpot(spot_id=1, cell_id=10, chain_id=101, max_stock=5, current_stock=5),
        20: UdonSpot(spot_id=2, cell_id=20, chain_id=102, max_stock=5, current_stock=5),
        30: UdonSpot(spot_id=3, cell_id=30, chain_id=103, max_stock=5, current_stock=5),
        40: UdonSpot(spot_id=4, cell_id=40, chain_id=104, max_stock=5, current_stock=5),
        50: UdonSpot(spot_id=5, cell_id=50, chain_id=105, max_stock=5, current_stock=5),
        60: UdonSpot(spot_id=6, cell_id=60, chain_id=106, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)

    partition = MultiDayChainPartitioner.partition_chains(game_map, match_days=3)
    assert len(partition) == 3
    assert all(d in partition for d in [1, 2, 3])

    all_assigned = set()
    for d, chains in partition.items():
        assert len(chains) == 2  # 6 chains / 3 days = 2 per day
        all_assigned.update(chains)

    assert all_assigned == {101, 102, 103, 104, 105, 106}


def test_multi_day_chain_partitioner_single_day():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        10: UdonSpot(spot_id=1, cell_id=10, chain_id=101, max_stock=5, current_stock=5),
        20: UdonSpot(spot_id=2, cell_id=20, chain_id=102, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    partition = MultiDayChainPartitioner.partition_chains(game_map, match_days=1)
    assert partition == {1: {101, 102}}


def test_cross_day_positioner_simulate_trajectory():
    terrain = [TerrainType.PLAIN] * 64  # Plain: 2 steps, 1 fuel
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    agent = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)

    # 2 moves: cell 0 -> 1 -> 2
    actions = [
        AgentAction(AgentActionType.MOVE, target_cell_id=1),
        AgentAction(AgentActionType.MOVE, target_cell_id=2),
    ]
    term = CrossDayPositioner._simulate_agent_trajectory(game_map, agent, actions, max_steps=20)
    assert term.end_cell == 2
    assert term.used_steps == 4    # 2 moves * 2 steps
    assert term.rem_steps == 16   # 20 - 4
    assert term.rem_fuel == 10    # 12 - 2


def test_cross_day_positioner_fleet_clustering():
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})

    # 2 Refuels at cell 0 and cell 63
    # 3 Patrols: P1 at cell 1 (near R0), P2 at cell 2 (near R0), P3 at cell 62 (near R63)
    refuel_terms = {
        10: AgentTerminalState(end_cell=0, rem_fuel=999, used_steps=0, rem_steps=20, visited_spots=set()),
        11: AgentTerminalState(end_cell=63, rem_fuel=999, used_steps=0, rem_steps=20, visited_spots=set()),
    }
    patrol_terms = {
        1: AgentTerminalState(end_cell=1, rem_fuel=10, used_steps=2, rem_steps=18, visited_spots=set()),
        2: AgentTerminalState(end_cell=2, rem_fuel=10, used_steps=4, rem_steps=16, visited_spots=set()),
        3: AgentTerminalState(end_cell=62, rem_fuel=10, used_steps=2, rem_steps=18, visited_spots=set()),
    }

    clustering = CrossDayPositioner._cluster_patrols_to_refuels(game_map, patrol_terms, refuel_terms)
    assert 1 in clustering[10]
    assert 2 in clustering[10]
    assert 3 in clustering[11]
