from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.map import GameMap, UdonSpot
from core.simulator import pad_plan, simulate_day
from core.terrain import RoadState, TerrainType
from solver.flat_bitmask_tables import (
    INF_COST,
    allocate_step_weighted_roles,
    build_day_bitmask_context,
)


def _make_corridor_map() -> GameMap:
    terrain = [TerrainType.PLAIN] * (6 * 4)
    for x in range(6):
        terrain[1 * 6 + x] = TerrainType.ROAD
    terrain[2 * 6 + 3] = TerrainType.MOUNTAIN
    terrain[3 * 6 + 2] = TerrainType.POND
    spots = {
        0 * 6 + 1: UdonSpot(spot_id=0, cell_id=1, chain_id=10, max_stock=5, current_stock=5),
        0 * 6 + 4: UdonSpot(spot_id=1, cell_id=4, chain_id=20, max_stock=5, current_stock=5),
        2 * 6 + 5: UdonSpot(spot_id=2, cell_id=17, chain_id=10, max_stock=2, current_stock=2),
    }
    road_states = {1 * 6 + x: RoadState.SMOOTH for x in range(6)}
    return GameMap(width=6, height=4, terrain_grid=terrain, spots=spots, road_states=road_states)


def test_flat_matrix_exact_parity_with_simulator():
    gm = _make_corridor_map()
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=12, fuel=40, max_fuel=40),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=23, fuel=40, max_fuel=40),
    }
    ctx = build_day_bitmask_context(gm, agents, all_collected_chains={10}, current_day=1, match_days=5)
    assert all(gm.terrain_grid[ctx.node_cells[h]] == TerrainType.PLAIN for h in ctx.hub_node_indices)
    assert not ctx.all_stocks_abundant or len([a for a in agents.values() if a.agent_type == AgentType.PATROL]) <= 2

    u = ctx.cell_to_node[12]
    for v in ctx.spot_node_indices:
        for mat in (ctx.fast, ctx.eco):
            idx = u * ctx.num_nodes + v
            steps = mat.steps[idx]
            fuel = mat.fuel[idx]
            path = mat.paths[idx]
            assert steps < INF_COST
            acts = [AgentAction(AgentActionType.MOVE, target_cell_id=c) for c in path[1:]]
            plan = pad_plan(gm, agents, {0: acts, 1: []}, day_steps=steps)
            res = simulate_day(gm, agents, plan, day_steps=steps, strict=True)
            assert res.valid, res.error
            assert res.cells[0] == ctx.node_cells[v]
            assert 40 - res.fuels[0] == fuel
            spot_mask = mat.pass_spot_mask[idx]
            assert spot_mask.bit_count() == len(res.collected[0])
            chain_mask = ctx.chain_mask_from_spot_mask(spot_mask)
            assert chain_mask.bit_count() == len(res.chains)


def test_self_jam_penalty_prefers_plain_when_road_near_jam():
    terrain = [TerrainType.PLAIN] * (5 * 3)
    for x in range(1, 4):
        terrain[x] = TerrainType.ROAD
    spots = {4: UdonSpot(spot_id=0, cell_id=4, chain_id=1, max_stock=3, current_stock=3)}
    road_states = {x: RoadState.CONGESTED for x in range(1, 4)}
    gm = GameMap(width=5, height=3, terrain_grid=terrain, spots=spots, road_states=road_states)
    agents = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=50, max_fuel=50)}
    ctx_mid = build_day_bitmask_context(
        gm,
        agents,
        set(),
        current_day=2,
        match_days=10,
        prev_day_road_stays={1: 1, 2: 1, 3: 1},
        busy_threshold=1.0,
        jam_threshold=2.0,
        players=1,
    )
    u = ctx_mid.cell_to_node[0]
    v = ctx_mid.cell_to_node[4]
    path_mid = ctx_mid.fast.paths[u * ctx_mid.num_nodes + v]
    assert not any(gm.terrain_grid[c] == TerrainType.ROAD for c in path_mid[1:-1])


def test_step_weighted_role_allocator_avoids_mountain_trapped_spawn():
    # Agent 0 at cell 0 is ringed by MOUNTAIN cells (1, 6, 7), requiring >=3 steps to exit;
    # Agent 1 at cell 9 sits on SMOOTH ROAD right next to spots 2 and 8.
    terrain = [TerrainType.PLAIN] * (6 * 3)
    for m_cell in (0, 1, 6, 7):
        terrain[m_cell] = TerrainType.MOUNTAIN
    terrain[9] = TerrainType.ROAD
    terrain[8] = TerrainType.PLAIN
    spots = {
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=1, max_stock=5, current_stock=5),
        8: UdonSpot(spot_id=1, cell_id=8, chain_id=2, max_stock=5, current_stock=5),
        15: UdonSpot(spot_id=2, cell_id=15, chain_id=3, max_stock=5, current_stock=5),
    }
    gm = GameMap(width=6, height=3, terrain_grid=terrain, spots=spots, road_states={9: RoadState.SMOOTH})
    starts = {0: 0, 1: 9, 2: 17}
    roles = allocate_step_weighted_roles(gm, starts, day_steps=[60, 60], fuel_limit=40)
    assert sum(1 for r in roles.values() if r == AgentType.REFUEL) == 1
    assert roles[1] == AgentType.REFUEL
    assert roles[0] == AgentType.PATROL
