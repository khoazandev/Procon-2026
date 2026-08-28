import pytest
from core.terrain import TerrainType, RoadState, TerrainCost, get_terrain_cost
from core.map import GameMap, UdonSpot

def test_terrain_costs():
    # Plain: 2 steps, 1 fuel
    plain_cost = get_terrain_cost(TerrainType.PLAIN)
    assert plain_cost == TerrainCost(steps=2, fuel=1, passable=True)

    # Mountain: 3 steps, 2 fuel
    mountain_cost = get_terrain_cost(TerrainType.MOUNTAIN)
    assert mountain_cost == TerrainCost(steps=3, fuel=2, passable=True)

    # Pond: Impassable
    pond_cost = get_terrain_cost(TerrainType.POND)
    assert pond_cost.passable is False

    # Road states: Smooth=1 step/2 fuel, Congested=2 steps/2 fuel, Jam=4 steps/2 fuel
    assert get_terrain_cost(TerrainType.ROAD, RoadState.SMOOTH) == TerrainCost(steps=1, fuel=2, passable=True)
    assert get_terrain_cost(TerrainType.ROAD, RoadState.CONGESTED) == TerrainCost(steps=2, fuel=2, passable=True)
    assert get_terrain_cost(TerrainType.ROAD, RoadState.JAM) == TerrainCost(steps=4, fuel=2, passable=True)

def test_game_map_cost_and_stock_reset():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[5] = TerrainType.ROAD
    spot = UdonSpot(spot_id=0, cell_id=10, chain_id=1, max_stock=3, current_stock=1)
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots={10: spot})

    # Default road state is SMOOTH
    assert game_map.get_movement_cost(5) == TerrainCost(steps=1, fuel=2, passable=True)

    # Change road state to JAM
    game_map.road_states[5] = RoadState.JAM
    assert game_map.get_movement_cost(5) == TerrainCost(steps=4, fuel=2, passable=True)

    # Reset stock
    assert game_map.spots[10].current_stock == 1
    game_map.reset_daily_stocks()
    assert game_map.spots[10].current_stock == 3

def test_map_validation():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    # Valid map
    spot = UdonSpot(spot_id=0, cell_id=10, chain_id=1, max_stock=3, current_stock=3)
    valid_map = GameMap(width=w, height=h, terrain_grid=grid, spots={10: spot})
    is_valid, msg = valid_map.validate_map()
    assert is_valid is True

    # Invalid: spot on Pond
    grid[10] = TerrainType.POND
    invalid_map = GameMap(width=w, height=h, terrain_grid=grid, spots={10: spot})
    is_valid, msg = invalid_map.validate_map()
    assert is_valid is False
    assert "plain" in msg.lower()

    # Invalid: disconnected passable cells (isolated island surrounded by ponds)
    grid = [TerrainType.POND] * (w * h)
    grid[0] = TerrainType.PLAIN
    grid[w * h - 1] = TerrainType.PLAIN  # isolated
    disconnected_map = GameMap(width=w, height=h, terrain_grid=grid, spots={})
    is_valid, msg = disconnected_map.validate_map()
    assert is_valid is False
    assert "connected" in msg.lower()
