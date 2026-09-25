import pytest
from core.map import GameMap, TerrainType, UdonSpot
from solver.multi_day_planner import MultiDayChainPartitioner


def test_multi_day_chain_partitioner_even_distribution():
    # Create an 8x8 map with 6 distinct chains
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
