from dataclasses import dataclass, field
from collections import deque
from core.terrain import TerrainType, RoadState, TerrainCost, get_terrain_cost
from core.coordinates import get_neighbors, cell_id_to_xy, xy_to_cell_id, hex_distance
get_distance_cube = hex_distance

@dataclass
class UdonSpot:
    spot_id: int
    cell_id: int
    chain_id: int
    max_stock: int
    current_stock: int

@dataclass
class GameMap:
    width: int
    height: int
    terrain_grid: list[TerrainType]
    spots: dict[int, UdonSpot] = field(default_factory=dict)  # cell_id -> UdonSpot
    road_states: dict[int, RoadState] = field(default_factory=dict)  # cell_id -> RoadState

    def get_movement_cost(self, cell_id: int) -> TerrainCost:
        terrain = self.terrain_grid[cell_id]
        if terrain == TerrainType.ROAD:
            state = self.road_states.get(cell_id, RoadState.SMOOTH)
            return get_terrain_cost(terrain, state)
        return get_terrain_cost(terrain)

    def reset_daily_stocks(self):
        for spot in self.spots.values():
            spot.current_stock = spot.max_stock

    def get_neighbors(self, cell_id: int) -> list[int]:
        cx, cy = cell_id_to_xy(cell_id, self.width)
        return [xy_to_cell_id(nx, ny, self.width) for nx, ny in get_neighbors(cx, cy, self.width, self.height)]

    def is_passable(self, cell_id: int) -> bool:
        return self.terrain_grid[cell_id] != TerrainType.POND

    def validate_map(self) -> tuple[bool, str]:
        if not (8 <= self.width <= 32 and 8 <= self.height <= 32):
            return False, f"Invalid dimensions {self.width}x{self.height}. Width and height must be in [8, 32]."
        if len(self.terrain_grid) != self.width * self.height:
            return False, f"Terrain grid length {len(self.terrain_grid)} does not match {self.width * self.height}."

        # Check spot validity: must be PLAIN
        for cell_id, spot in self.spots.items():
            if self.terrain_grid[cell_id] != TerrainType.PLAIN:
                return False, f"Udon spot {spot.spot_id} at cell {cell_id} is on {self.terrain_grid[cell_id].name}, must be PLAIN."

        # Check connectivity of all passable cells via BFS
        passable_cells = [cid for cid, t in enumerate(self.terrain_grid) if t != TerrainType.POND]
        if not passable_cells:
            return False, "Map has no passable cells."

        start_cell = passable_cells[0]
        visited = set([start_cell])
        queue = deque([start_cell])

        while queue:
            curr = queue.popleft()
            cx, cy = cell_id_to_xy(curr, self.width)
            for nx, ny in get_neighbors(cx, cy, self.width, self.height):
                nid = xy_to_cell_id(nx, ny, self.width)
                if self.terrain_grid[nid] != TerrainType.POND and nid not in visited:
                    visited.add(nid)
                    queue.append(nid)

        if len(visited) != len(passable_cells):
            return False, f"Passable cells are not fully connected ({len(visited)}/{len(passable_cells)} reached)."

        return True, "Map is valid."
