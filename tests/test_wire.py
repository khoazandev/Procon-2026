import glob, json
import pytest
from core.agent import AgentType
from core.terrain import RoadState, TerrainType
from core.wire import apply_day, build_agents, decode_plan, encode_plan, parse_config
from core.simulator import pad_plan, simulate_day
from tests.test_official_step_semantics import q6_plan, q6_setup

MAPS = sorted(glob.glob("official/jp/maps/*.json"))


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def test_q6_plan_encodes_to_the_official_arrays():
    gm, agents = q6_setup()
    assert encode_plan(gm, agents, q6_plan(agents)) == [
        [2, 2, 2, -1], [-1, 2, 2, 2], [-2, 2, 2, -1], [-3, 2, -2],
        [5, 5, -2], [5, 5, -2], [-2, 5, 5], [5, 5, -2],
    ]


def test_decode_inverts_encode():
    gm, agents = q6_setup()
    wire = encode_plan(gm, agents, q6_plan(agents))
    assert encode_plan(gm, agents, decode_plan(gm, agents, wire)) == wire


@pytest.mark.parametrize("path", MAPS)
def test_every_official_map_parses(path):
    gm, starts, params = parse_config(load(path))
    assert gm.validate_map()[0]
    assert len(starts) in (3, 4, 5, 6, 7, 8) and len(set(starts)) == len(starts)
    assert params.fuel_limit > 0 and len(params.day_steps) == len(params.day_seconds) >= 4
    assert all(gm.terrain_grid[c] == TerrainType.PLAIN for c in list(gm.spots) + starts)


def test_terrain_codes_follow_the_wire_table():
    gm, _, _ = parse_config(load("official/jp/maps/example_config.json"))
    # example row 0 is [0,1,1,1,1,1,1,1,1,0]; row 1 starts [2,2,1,2,3,...]
    assert gm.terrain_grid[0] == TerrainType.PLAIN and gm.terrain_grid[1] == TerrainType.ROAD
    assert gm.terrain_grid[10] == TerrainType.MOUNTAIN and gm.terrain_grid[14] == TerrainType.POND


def test_apply_day_reads_positions_fuel_and_traffic():
    gm, starts, params = parse_config(load("official/jp/maps/example_config.json"))
    agents = build_agents(starts, [0, 1, 0], params.fuel_limit)
    day = apply_day(gm, agents, {"endsAt": 0, "day": 2, "others": [],
                                 "agents": [{"kind": 0, "pos": 4, "fuel": 7},
                                            {"kind": 1, "pos": 5, "fuel": 20},
                                            {"kind": 0, "pos": 6, "fuel": 0}],
                                 "traffics": [{"pos": 1, "status": 2}]})
    assert day == 2
    assert (agents[0].cell_id, agents[0].fuel, agents[1].agent_type) == (4, 7, AgentType.REFUEL)
    assert gm.road_states[1] == RoadState.JAM
