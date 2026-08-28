from enum import IntEnum
from dataclasses import dataclass

class TerrainType(IntEnum):
    PLAIN = 0
    MOUNTAIN = 1
    POND = 2
    ROAD = 3

class RoadState(IntEnum):
    SMOOTH = 0
    CONGESTED = 1
    JAM = 2

@dataclass(frozen=True)
class TerrainCost:
    steps: int
    fuel: int
    passable: bool

def get_terrain_cost(terrain: TerrainType, road_state: RoadState = RoadState.SMOOTH) -> TerrainCost:
    if terrain == TerrainType.PLAIN:
        return TerrainCost(steps=2, fuel=1, passable=True)
    elif terrain == TerrainType.MOUNTAIN:
        return TerrainCost(steps=3, fuel=2, passable=True)
    elif terrain == TerrainType.POND:
        return TerrainCost(steps=0, fuel=0, passable=False)
    elif terrain == TerrainType.ROAD:
        if road_state == RoadState.SMOOTH:
            return TerrainCost(steps=1, fuel=2, passable=True)
        elif road_state == RoadState.CONGESTED:
            return TerrainCost(steps=2, fuel=2, passable=True)
        elif road_state == RoadState.JAM:
            return TerrainCost(steps=4, fuel=2, passable=True)
        raise ValueError(f"Unknown road state: {road_state}")
    raise ValueError(f"Unknown terrain type: {terrain}")
