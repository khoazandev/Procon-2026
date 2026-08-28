from collections import defaultdict
from core.terrain import RoadState

class TrafficTracker:
    def __init__(self, congestion_threshold: float, jam_threshold: float):
        self.congestion_threshold = congestion_threshold
        self.jam_threshold = jam_threshold
        # day -> cell_id -> total_stop_steps
        self.daily_cell_stops: dict[int, dict[int, int]] = defaultdict(lambda: defaultdict(int))

    def record_stop(self, day: int, team_id: str, cell_id: int, steps: int = 1):
        self.daily_cell_stops[day][cell_id] += steps

    def get_traffic_flow(self, day: int, cell_id: int, num_teams: int) -> float:
        if num_teams <= 0:
            num_teams = 1
        if day == 1:
            return 0.0
        elif day == 2:
            stops = self.daily_cell_stops[1].get(cell_id, 0)
            return stops / num_teams
        else:
            prev1 = self.daily_cell_stops[day - 1].get(cell_id, 0)
            prev2 = self.daily_cell_stops[day - 2].get(cell_id, 0)
            return (prev1 + prev2) / num_teams

    def compute_road_states(self, day: int, road_cell_ids: set[int], num_teams: int) -> dict[int, RoadState]:
        states = {}
        for cell_id in road_cell_ids:
            if day == 1:
                states[cell_id] = RoadState.SMOOTH
            else:
                flow = self.get_traffic_flow(day, cell_id, num_teams)
                if flow < self.congestion_threshold:
                    states[cell_id] = RoadState.SMOOTH
                elif flow < self.jam_threshold:
                    states[cell_id] = RoadState.CONGESTED
                else:
                    states[cell_id] = RoadState.JAM
        return states
