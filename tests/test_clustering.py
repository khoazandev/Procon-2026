import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from solver.clustering import (
    group_spots_by_chain,
    partition_chains_across_days,
    assign_daily_chains_to_patrols,
)

def test_group_spots_by_chain():
    spots = {
        10: UdonSpot(spot_id=0, cell_id=10, chain_id=1, max_stock=2, current_stock=2),
        20: UdonSpot(spot_id=1, cell_id=20, chain_id=2, max_stock=2, current_stock=2),
        30: UdonSpot(spot_id=2, cell_id=30, chain_id=1, max_stock=2, current_stock=2),
    }
    grouped = group_spots_by_chain(spots)
    assert len(grouped[1]) == 2
    assert len(grouped[2]) == 1

def test_partition_chains_across_days():
    # 5 chains across 3 days -> all 5 chains must appear at least once across the 3 days
    chain_ids = [0, 1, 2, 3, 4]
    num_days = 3
    daily_schedule = partition_chains_across_days(chain_ids, num_days)
    
    assert len(daily_schedule) == num_days
    # Total unique chains across all days must be 100% (5)
    all_assigned = set()
    for day_chains in daily_schedule:
        all_assigned.update(day_chains)
    assert all_assigned == set(chain_ids)

def test_assign_daily_chains_to_patrols():
    day_chains = [0, 1, 2, 3]
    patrol_ids = [0, 1]
    # 4 chains, 2 patrols -> 2 chains per patrol
    assignment = assign_daily_chains_to_patrols(day_chains, patrol_ids)
    assert len(assignment[0]) == 2
    assert len(assignment[1]) == 2
    # No duplicate chains between patrols on the same day
    assert set(assignment[0]).isdisjoint(set(assignment[1]))
