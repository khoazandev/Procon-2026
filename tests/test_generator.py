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


import collections
from core.wire import parse_config
from mock_server.map_generator import generate_official_config


def test_official_presets_match_real_final_maps():
    for size, agents, (lo, hi), days in [(16, 4, (10, 14), 5), (24, 5, (14, 20), 6), (32, 7, (20, 28), 7)]:
        for seed in range(5):
            gm, starts, params = parse_config(generate_official_config(size, seed=seed))
            ok, msg = gm.validate_map()
            assert ok, msg
            assert (gm.width, len(starts), len(gm.spots), len(params.day_steps)) == (size, agents, size, days)
            assert lo <= len({s.chain_id for s in gm.spots.values()}) <= hi
            assert (params.busy, params.jammed) == (1, 2)
            assert set(collections.Counter(gm.terrain_grid)) == set(range(4))  # every terrain present (Q35)


def test_wide_mode_respects_statement_ranges():
    for seed in range(20):
        gm, starts, p = parse_config(generate_official_config(seed=seed, wide=True))
        assert gm.validate_map()[0]
        assert 8 <= gm.width <= 32 and 8 <= gm.height <= 32 and 3 <= len(starts) <= 8
        assert 4 <= len(p.day_steps) <= 10
        assert all(gm.width + gm.height <= s <= 4 * (gm.width + gm.height) for s in p.day_steps)
        assert p.day_steps[0] <= p.fuel_limit <= 3 * p.day_steps[0]
        assert len(starts) <= len(gm.spots) <= max(gm.width, gm.height)

