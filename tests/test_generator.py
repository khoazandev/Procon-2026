import pytest
from mock_server.map_generator import generate_benchmark_map
from core.terrain import TerrainType

def test_generate_valid_map():
    w, h = 12, 12
    num_agents = 4
    num_chains = 3
    num_spots = 8
    game_map, agent_positions = generate_benchmark_map(
        width=w, height=h, num_agents=num_agents, num_chains=num_chains, num_spots=num_spots, seed=42
    )

    is_valid, msg = game_map.validate_map()
    assert is_valid is True

    # Check agent starting positions
    assert len(agent_positions) == num_agents
    for pos in agent_positions:
        assert game_map.terrain_grid[pos] == TerrainType.PLAIN
        assert pos not in game_map.spots  # Cannot be an udon spot

    # Check udon spots
    assert len(game_map.spots) == num_spots
    chains_present = {spot.chain_id for spot in game_map.spots.values()}
    assert len(chains_present) == num_chains
