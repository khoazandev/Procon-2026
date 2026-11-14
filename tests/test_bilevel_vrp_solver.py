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


from core.simulator import SimulationEngine
from core.traffic import TrafficTracker
from solver.bilevel_vrp_solver import (
    BiLevelVRPSolver,
    _decongest_plan_for_tomorrow,
    _exact_eod_parked_sweep,
)


def test_exact_eod_parked_sweep_refuels_multiple_parked_patrols():
    w, h = 6, 3
    gm = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots={}, road_states={})
    p0 = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=5, max_fuel=40)
    p1 = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=5, fuel=6, max_fuel=40)
    p2 = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=17, fuel=4, max_fuel=40)
    r3 = AgentState(agent_id=3, agent_type=AgentType.REFUEL, cell_id=2, fuel=40, max_fuel=40)
    agents = {0: p0, 1: p1, 2: p2, 3: r3}
    day_steps = 20

    swept, claimed = _exact_eod_parked_sweep(
        game_map=gm,
        refuels=[r3],
        patrols=[p0, p1, p2],
        tanker_prefixes={3: ([], 2, 0)},
        patrol_stops={0: (0, 2, 5), 1: (5, 3, 6), 2: (17, 4, 4)},
        already_full_patrols=set(),
        day_steps=day_steps,
        danger_line=15,
    )
    assert claimed == {0, 1, 2}
    plan = pad_plan(
        gm,
        agents,
        {
            0: [AgentAction(AgentActionType.WAIT, wait_steps=day_steps)],
            1: [AgentAction(AgentActionType.WAIT, wait_steps=day_steps)],
            2: [AgentAction(AgentActionType.WAIT, wait_steps=day_steps)],
            3: swept[3],
        },
        day_steps=day_steps,
    )
    res = simulate_day(gm, agents, plan, day_steps=day_steps, strict=True)
    assert res.valid, res.error
    assert res.fuels[0] == 40 and res.fuels[1] == 40 and res.fuels[2] == 40


def test_decongest_plan_for_tomorrow_reroutes_risky_road_onto_plain():
    w, h = 5, 3
    terrain = [TerrainType.PLAIN] * (w * h)
    for x in range(1, 4):
        terrain[x] = TerrainType.ROAD
    spots = {4: UdonSpot(spot_id=0, cell_id=4, chain_id=1, max_stock=3, current_stock=3)}
    gm = GameMap(
        width=w,
        height=h,
        terrain_grid=terrain,
        spots=spots,
        road_states={x: RoadState.SMOOTH for x in range(1, 4)},
    )
    agents = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=40, max_fuel=40)}
    day_steps = 14
    road_plan = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.MOVE, target_cell_id=2),
            AgentAction(AgentActionType.MOVE, target_cell_id=3),
            AgentAction(AgentActionType.MOVE, target_cell_id=4),
        ]
    }
    r_before = simulate_day(gm, agents, pad_plan(gm, agents, road_plan, day_steps), day_steps, strict=True)
    assert r_before.valid and sum(r_before.stays.get(x, 0) for x in range(1, 4)) > 0

    rerouted = _decongest_plan_for_tomorrow(
        base_plan=road_plan,
        game_map=gm,
        agents=agents,
        day_steps=day_steps,
        current_day=1,
        match_days=5,
        danger_line=10,
        prev_stays={},
        busy_th=1.0,
        players=1,
    )
    assert rerouted is not None
    r_after = simulate_day(gm, agents, rerouted, day_steps, strict=True)
    assert r_after.valid, r_after.error
    assert r_after.chains == r_before.chains and r_after.udons == r_before.udons
    assert sum(r_after.stays.get(x, 0) for x in range(1, 4)) == 0


def test_bilevel_solver_refuels_multiple_patrols_in_one_day():
    w, h = 10, 6
    terrain = [TerrainType.PLAIN] * (w * h)
    spot_coords = [
        (1, 0), (4, 0), (8, 0),
        (2, 2), (5, 2), (8, 2),
        (1, 4), (4, 4), (7, 4), (9, 5),
    ]
    spots = {
        y * w + x: UdonSpot(spot_id=i, cell_id=y * w + x, chain_id=i, max_stock=5, current_stock=5)
        for i, (x, y) in enumerate(spot_coords)
    }
    gm = GameMap(width=w, height=h, terrain_grid=terrain, spots=spots, road_states={})
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=2 * w + 1, fuel=6, max_fuel=40),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=2 * w + 6, fuel=8, max_fuel=40),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=4 * w + 5, fuel=8, max_fuel=40),
        3: AgentState(agent_id=3, agent_type=AgentType.REFUEL, cell_id=2 * w + 4, fuel=40, max_fuel=40),
    }
    eng = SimulationEngine(game_map=gm, agents=agents, match_days=5, steps_per_day=[46] * 5)
    solver = BiLevelVRPSolver(time_budget_sec=0.45, workers=1, include_legacy_baseline=False)
    plan = solver.plan_day(eng)
    padded = pad_plan(gm, agents, plan, day_steps=46)
    res = simulate_day(gm, agents, padded, day_steps=46, strict=True)
    assert res.valid, res.error
    end_patrol_fuel_sum = res.fuels[0] + res.fuels[1] + res.fuels[2]
    # Started with only 6+8+8=22 total patrol fuel; >42 remaining after collecting chains proves >=2 refuels!
    assert end_patrol_fuel_sum > 42, f"Expected >=2 patrol refuels, got fuels={res.fuels}"
    assert len(res.chains) >= 6


def test_bilevel_solver_harvests_free_pre_refuel_udons():
    w, h = 8, 5
    terrain = [TerrainType.PLAIN] * (w * h)
    spot_coords = [(1, 1), (3, 1), (6, 1), (2, 3), (5, 3)]
    spots = {
        y * w + x: UdonSpot(spot_id=i, cell_id=y * w + x, chain_id=i, max_stock=5, current_stock=5)
        for i, (x, y) in enumerate(spot_coords)
    }
    gm = GameMap(width=w, height=h, terrain_grid=terrain, spots=spots, road_states={})
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=30, max_fuel=30),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=7, fuel=30, max_fuel=30),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=2 * w + 3, fuel=30, max_fuel=30),
    }
    eng = SimulationEngine(game_map=gm, agents=agents, match_days=4, steps_per_day=[38] * 4)
    solver = BiLevelVRPSolver(time_budget_sec=0.35, workers=1, include_legacy_baseline=False)
    plan = solver.plan_day(eng)
    padded = pad_plan(gm, agents, plan, day_steps=38)
    res = simulate_day(gm, agents, padded, day_steps=38, strict=True)
    assert res.valid, res.error
    assert len(res.chains) == 5
    assert res.udons >= 7
    assert max(res.fuels[0], res.fuels[1]) == 30


def test_bilevel_solver_five_day_match_zero_invalid_days():
    w, h = 9, 6
    terrain = [TerrainType.PLAIN] * (w * h)
    for x in range(1, 8):
        terrain[2 * w + x] = TerrainType.ROAD
    spot_coords = [(1, 0), (4, 0), (7, 0), (1, 3), (4, 3), (7, 3), (2, 5), (6, 5)]
    spots = {
        y * w + x: UdonSpot(spot_id=i, cell_id=y * w + x, chain_id=i, max_stock=5, current_stock=5)
        for i, (x, y) in enumerate(spot_coords)
    }
    road_ids = {2 * w + x for x in range(1, 8)}
    gm = GameMap(width=w, height=h, terrain_grid=terrain, spots=spots, road_states={c: RoadState.SMOOTH for c in road_ids})
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=24, max_fuel=24),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=8, fuel=24, max_fuel=24),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=45, fuel=24, max_fuel=24),
        3: AgentState(agent_id=3, agent_type=AgentType.REFUEL, cell_id=22, fuel=24, max_fuel=24),
    }
    day_steps = [38, 40, 36, 40, 42]
    eng = SimulationEngine(game_map=gm, agents=agents, match_days=5, steps_per_day=day_steps)
    tracker = TrafficTracker(1.0, 2.0)
    solver = BiLevelVRPSolver(
        time_budget_sec=0.25,
        workers=1,
        busy_threshold=1.0,
        jam_threshold=2.0,
        players=1,
        include_legacy_baseline=False,
    )
    for idx, steps in enumerate(day_steps):
        d = idx + 1
        eng.game_map.road_states = tracker.compute_road_states(day=d, road_cell_ids=road_ids, num_teams=1)
        plan = solver.plan_day(eng)
        padded = pad_plan(eng.game_map, eng.agents, plan, day_steps=steps)
        r = simulate_day(eng.game_map, eng.agents, padded, day_steps=steps, strict=True)
        assert r.valid, f"Day {d} invalid: {r.error}"
        for cid, cnt in r.stays.items():
            if cid in road_ids and cnt:
                tracker.record_stop(day=d, cell_id=cid, steps=cnt)
        eng.apply_day_result(r)
        if d < len(day_steps):
            eng.advance_day()

    sc = eng.calculate_scores()
    assert sc.unique_chains_total == 8
    assert sc.daily_unique_chains_sum >= 36


from tools.bench_vn import run_vn_map


def test_bench_vn_runner_smoke():
    entry = {
        "name": "Q_SYNTH",
        "qid": "00000000-0000-0000-0000-000000000001",
        "ceiling": 6,
        "config": {
            "daySeconds": [10.0, 10.0],
            "daySteps": [24, 24],
            "map": {
                "width": 6,
                "height": 4,
                "cells": [[0] * 6 for _ in range(4)],
            },
            "spots": [
                {"pos": 1, "brand": 1, "stocks": 5},
                {"pos": 10, "brand": 2, "stocks": 5},
                {"pos": 20, "brand": 3, "stocks": 5},
            ],
            "agents": [0, 5, 15],
            "busyThreshold": 2,
            "jammedThreshold": 4,
            "fuelLimits": 30,
            "players": 1,
        },
        "top1": {
            "rank": 1,
            "team_id": 1,
            "team_name": "TopTeam",
            "chains": 3,
            "daily": 5,
            "udons": 6,
            "response_time": 1.0,
            "days_submitted": 2,
        },
        "leaderboard": [
            {
                "rank": 1,
                "team_id": 1,
                "team_name": "TopTeam",
                "chains": 3,
                "daily": 5,
                "udons": 6,
                "response_time": 1.0,
                "days_submitted": 2,
            }
        ],
    }
    res_bi = run_vn_map(entry, solver_spec="bilevel", budget_sec=0.12, workers=1)
    assert res_bi["invalid_days"] == 0
    assert res_bi["daily"] == 6
    assert res_bi["projected_rank"] == 1

    res_cur = run_vn_map(entry, solver_spec="current", budget_sec=0.12, workers=1)
    assert res_cur["invalid_days"] == 0
    assert len(res_cur["per_day"]) == 2


from solver.rust_v2_bridge import get_rust_v2_engine


def test_rust_v2_engine_multi_patrol_eod_sweep_and_traffic_awareness():
    v2 = get_rust_v2_engine()
    assert v2 is not None, "Expected compiled rust_v2/bin/hexudon_v2.dll"

    # 1. Verify Rust v2 internal Stage 4 sweeps >=2 parked low-fuel patrols sequentially in ONE day!
    w, h = 8, 4
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=5, current_stock=5),
        6: UdonSpot(spot_id=1, cell_id=6, chain_id=1, max_stock=5, current_stock=5),
        25: UdonSpot(spot_id=2, cell_id=25, chain_id=2, max_stock=5, current_stock=5),
    }
    gm = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots=spots, road_states={})
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=6, max_fuel=40),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=7, fuel=6, max_fuel=40),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=24, fuel=6, max_fuel=40),
        3: AgentState(agent_id=3, agent_type=AgentType.REFUEL, cell_id=3, fuel=40, max_fuel=40),
    }
    plan_v2, meta_v2 = v2.solve_day_v2(
        gm,
        agents,
        day_steps=32,
        current_day=1,
        total_days=5,
        future_day_steps=[70, 70, 70, 70],
        time_budget_ms=120.0,
        seed=2026,
        num_threads=4,
    )
    res_v2 = simulate_day(gm, agents, plan_v2, day_steps=32, strict=True)
    assert res_v2.valid, res_v2.error
    assert meta_v2["lang"] == "rust_v2"
    full_patrols = sum(1 for pid in (0, 1, 2) if res_v2.fuels[pid] == 40)
    assert full_patrols >= 2, f"Expected >=2 patrols swept to full tank inside Rust v2, got {res_v2.fuels}"

    # 2. Verify proactive 2-day jam avoidance on about-to-jam CONGESTED ROAD
    terrain2 = [TerrainType.PLAIN] * (5 * 3)
    for x in range(1, 4):
        terrain2[x] = TerrainType.ROAD
    gm2 = GameMap(
        width=5,
        height=3,
        terrain_grid=terrain2,
        spots={4: UdonSpot(spot_id=0, cell_id=4, chain_id=1, max_stock=3, current_stock=3)},
        road_states={x: RoadState.CONGESTED for x in range(1, 4)},
    )
    ag2 = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=40, max_fuel=40)}
    plan_jam, _ = v2.solve_day_v2(
        gm2,
        ag2,
        day_steps=16,
        current_day=2,
        total_days=8,
        future_day_steps=[70] * 6,
        prev_road_stays={1: 2, 2: 2, 3: 2},
        busy_threshold=1.0,
        jam_threshold=2.0,
        players=1,
        time_budget_ms=60.0,
        seed=7,
        num_threads=2,
    )
    r_jam = simulate_day(gm2, ag2, plan_jam, day_steps=16, strict=True)
    assert r_jam.valid, r_jam.error
    assert r_jam.udons == 1
    assert sum(r_jam.stays.get(x, 0) for x in range(1, 4)) == 0
