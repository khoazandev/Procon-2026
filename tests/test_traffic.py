import pytest
from core.terrain import RoadState
from core.traffic import TrafficTracker

def test_day_1_always_smooth():
    tracker = TrafficTracker(congestion_threshold=3.0, jam_threshold=6.0)
    road_cells = {10, 11, 12}
    states = tracker.compute_road_states(day=1, road_cell_ids=road_cells, num_teams=2)
    for cid in road_cells:
        assert states[cid] == RoadState.SMOOTH

def test_day_2_traffic_from_day_1():
    tracker = TrafficTracker(congestion_threshold=3.0, jam_threshold=6.0)
    road_cells = {10, 11, 12}
    # Cell 10: Team A stops 4 steps, Team B stops 4 steps -> total 8 / 2 teams = 4.0 -> CONGESTED
    tracker.record_stop(day=1, team_id="A", cell_id=10, steps=4)
    tracker.record_stop(day=1, team_id="B", cell_id=10, steps=4)

    # Cell 11: Team A stops 12 steps -> total 12 / 2 teams = 6.0 -> JAM
    tracker.record_stop(day=1, team_id="A", cell_id=11, steps=12)

    # Cell 12: No stops -> 0.0 -> SMOOTH

    states = tracker.compute_road_states(day=2, road_cell_ids=road_cells, num_teams=2)
    assert states[10] == RoadState.CONGESTED
    assert states[11] == RoadState.JAM
    assert states[12] == RoadState.SMOOTH

def test_day_3_traffic_from_day_1_and_2():
    tracker = TrafficTracker(congestion_threshold=4.0, jam_threshold=8.0)
    # Cell 20: Day 1: 2 stops, Day 2: 7 stops for 1 team -> total (2 + 7) / 1 = 9.0 -> JAM
    tracker.record_stop(day=1, team_id="A", cell_id=20, steps=2)
    tracker.record_stop(day=2, team_id="A", cell_id=20, steps=7)

    states = tracker.compute_road_states(day=3, road_cell_ids={20}, num_teams=1)
    assert states[20] == RoadState.JAM
