from core.terrain import TerrainType
from core.map import GameMap
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from solver.dynamic_intercept_planner import (
    plan_dynamic_intercepts,
    extract_patrol_trajectories,
    PatrolWaypoint,
)


def test_extract_patrol_trajectories():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    # Move cell 0 -> 1 -> 2 (each move on Plain takes 2 steps and 1 fuel)
    actions = [
        AgentAction(AgentActionType.MOVE, target_cell_id=1),
        AgentAction(AgentActionType.MOVE, target_cell_id=2),
    ]

    trajs = extract_patrol_trajectories(game_map, {1: patrol}, {1: actions}, max_steps=10)
    assert 1 in trajs
    waypoints = trajs[1]
    assert len(waypoints) == 3
    # Waypoint 0: cell 0 at step 0, fuel 12
    assert waypoints[0] == PatrolWaypoint(cell_id=0, step=0, rem_fuel=12)
    # Waypoint 1: cell 1 at step 2, fuel 11
    assert waypoints[1] == PatrolWaypoint(cell_id=1, step=2, rem_fuel=11)
    # Waypoint 2: cell 2 at step 4, fuel 10
    assert waypoints[2] == PatrolWaypoint(cell_id=2, step=4, rem_fuel=10)


def test_refuel_car_intercepts_moving_patrol_mid_route():
    """
    Patrol starts at cell 0 and moves East: 0 -> 1 -> 2 -> 3 -> 4.
    Refuel car starts at cell 8 (just South of cell 0).
    Instead of chasing cell 0, Refuel car moves directly to intercept Patrol at cell 2 or 3!
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=3, max_fuel=12)
    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=8, fuel=999, max_fuel=999)

    # Patrol moves: 0 -> 1 -> 2 -> 3 (step costs: 2, 4, 6)
    patrol_actions = [
        AgentAction(AgentActionType.MOVE, target_cell_id=1),
        AgentAction(AgentActionType.MOVE, target_cell_id=2),
        AgentAction(AgentActionType.MOVE, target_cell_id=3),
    ]
    patrol_plans = {1: patrol_actions}

    refuel_plans = plan_dynamic_intercepts(
        game_map=game_map,
        refuels=[refuel],
        patrols=[patrol],
        patrol_plans=patrol_plans,
        max_steps=10,
    )

    assert 0 in refuel_plans
    r_actions = refuel_plans[0]
    assert len(r_actions) > 0

    # Simulate both agents to verify co-location occurs
    engine = SimulationEngine(
        game_map=game_map,
        agents={0: refuel, 1: patrol},
        match_days=1,
        steps_per_day=[10],
    )
    engine.simulate_day_discrete({0: r_actions, 1: patrol_actions}, max_day_steps=10)

    # Must have refueled patrol car during the day
    assert patrol.fuel > 3, f"Expected patrol to be refueled, but fuel is {patrol.fuel}"


def test_dynamic_intercept_works_on_different_map_scales():
    """Verifies intercept planner operates safely on 8x8, 16x16, and 32x32 maps."""
    for size in [8, 16, 32]:
        grid = [TerrainType.PLAIN] * (size * size)
        game_map = GameMap(width=size, height=size, terrain_grid=grid)

        p_pos = 0
        r_pos = size + 2
        patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=p_pos, fuel=12, max_fuel=12)
        refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=r_pos, fuel=999, max_fuel=999)

        # Plan 4 moves for patrol
        curr = p_pos
        acts = []
        for _ in range(4):
            nbrs = game_map.get_neighbors(curr)
            if nbrs:
                nxt = nbrs[0]
                acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=nxt))
                curr = nxt

        refuel_plans = plan_dynamic_intercepts(
            game_map=game_map,
            refuels=[refuel],
            patrols=[patrol],
            patrol_plans={1: acts},
            max_steps=20,
        )

        assert 0 in refuel_plans
        assert len(refuel_plans[0]) > 0


def test_multi_patrol_chained_intercept():
    """
    1 Refuel car, 2 Patrol cars.
    Patrol 1 needs fuel early (fuel=2), Patrol 2 needs fuel later.
    Refuel car coordinates intercept for the most urgent patrol.
    """
    w, h = 12, 12
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    patrol1 = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=2, max_fuel=12)
    patrol2 = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=10, fuel=10, max_fuel=12)
    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=13, fuel=999, max_fuel=999)

    patrol_plans = {
        1: [AgentAction(AgentActionType.MOVE, target_cell_id=2)],
        2: [AgentAction(AgentActionType.MOVE, target_cell_id=11)],
    }

    refuel_plans = plan_dynamic_intercepts(
        game_map=game_map,
        refuels=[refuel],
        patrols=[patrol1, patrol2],
        patrol_plans=patrol_plans,
        max_steps=15,
    )

    assert 0 in refuel_plans
    assert len(refuel_plans[0]) > 0


def test_stationary_stranded_patrol_rescued_on_large_fuel_map():
    """
    2 Patrols on max_fuel=80 map:
    - Patrol 1 has fuel=2/80 at cell 3, waiting 1 step (plan ends at step 1 < max_steps=20).
    - Patrol 2 has fuel=75/80 at cell 8, moving 8 -> 9 -> 10.
    Refuel car at cell 0 must rescue the stationary Patrol 1 (at step 6) and then intercept Patrol 2,
    instead of skipping Patrol 1 because wp.step=1 < 6!
    """
    w, h = 8, 8
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h))
    patrol1 = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=3, fuel=2, max_fuel=80)
    patrol2 = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=8, fuel=75, max_fuel=80)
    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=80, max_fuel=80)
    patrol_plans = {
        1: [AgentAction(AgentActionType.WAIT, wait_steps=1)],
        2: [AgentAction(AgentActionType.MOVE, target_cell_id=9), AgentAction(AgentActionType.MOVE, target_cell_id=10)],
    }

    refuel_plans = plan_dynamic_intercepts(game_map, [refuel], [patrol1, patrol2], patrol_plans, max_steps=20)
    sim = SimulationEngine(game_map, {0: refuel, 1: patrol1, 2: patrol2}, match_days=1, steps_per_day=[20])
    sim.simulate_day_discrete({0: refuel_plans[0], **patrol_plans}, max_day_steps=20)
    assert sim.agents[1].fuel == 80


def test_intercept_prefers_low_fuel_waypoint_over_early_high_fuel_waypoint():
    """
    On a map with max_fuel=80, Patrol 1 starts with 80 fuel and moves 0 -> 1 -> 2 -> 3 -> 4 -> 5 -> 6,
    while Patrol 2 is at cell 63 (unreachable after step 12).
    find_optimal_waypoint_intercept must pick a later waypoint where Patrol 1 has spent fuel,
    not step 2 where Patrol 1 still has 79/80 fuel.
    """
    from solver.dynamic_intercept_planner import find_optimal_waypoint_intercept
    w, h = 8, 8
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h))
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=80, max_fuel=80)
    patrol_plans = {
        1: [AgentAction(AgentActionType.MOVE, target_cell_id=c) for c in [1, 2, 3, 4, 5, 6]]
    }
    trajs = extract_patrol_trajectories(game_map, {1: patrol}, patrol_plans, max_steps=24)
    res = find_optimal_waypoint_intercept(game_map, r_cell=8, r_step=0, waypoints=trajs[1], max_steps=24, max_fuel=80)
    assert res is not None
    wp, _, _ = res
    assert wp.step >= 8 and wp.rem_fuel <= 76


def test_single_tanker_refuels_patrol_twice_on_120_step_day():
    """
    On a 120-step day with max_fuel=30, Patrol 1 starts with fuel=20 and plans 55 moves
    around the perimeter (110 steps, 55 fuel needed > 20 + 30 = 50 max from a single refuel).
    A single tanker must refuel Patrol 1 TWICE so it reaches the 55th target cell.
    """
    from solver.pathfinding import find_shortest_path_a_star

    w, h = 16, 16
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h))
    corners = [0, 15, 255, 240, 8]
    path_cells = [0]
    for a, b in zip(corners, corners[1:]):
        seg = find_shortest_path_a_star(game_map, a, b)
        assert seg is not None
        path_cells.extend(seg[1:])
    path_cells = path_cells[:56]  # 55 moves = 110 steps, 55 fuel (> 20 + 30)
    assert len(path_cells) == 56

    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=20, max_fuel=30)
    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=w * 2, fuel=30, max_fuel=30)
    patrol_actions = [AgentAction(AgentActionType.MOVE, target_cell_id=c) for c in path_cells[1:]]
    patrol_plans = {1: patrol_actions}

    refuel_plans = plan_dynamic_intercepts(
        game_map=game_map,
        refuels=[refuel],
        patrols=[patrol],
        patrol_plans=patrol_plans,
        max_steps=120,
    )

    sim = SimulationEngine(game_map, {0: refuel, 1: patrol}, match_days=1, steps_per_day=[120])
    sim.simulate_day_discrete({0: refuel_plans[0], 1: patrol_actions}, max_day_steps=120)
    assert sim.agents[1].cell_id == path_cells[-1]


def test_single_tanker_does_not_abandon_reachable_patrol_for_distant_stranded_patrol():
    """
    With only 1 active tanker, a distant unreachable stranded patrol must NOT trigger hold
    and abandon a reachable Tier 1 patrol nearby.
    """
    w, h = 20, 20
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h))
    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=80, max_fuel=80)
    patrol_near = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=1, fuel=20, max_fuel=80)
    patrol_far = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=w * h - 1, fuel=2, max_fuel=80)
    patrol_plans = {
        1: [AgentAction(AgentActionType.MOVE, target_cell_id=2)],
        2: [AgentAction(AgentActionType.WAIT, wait_steps=1)],
    }

    refuel_plans = plan_dynamic_intercepts(
        game_map=game_map,
        refuels=[refuel],
        patrols=[patrol_near, patrol_far],
        patrol_plans=patrol_plans,
        max_steps=12,
    )
    sim = SimulationEngine(game_map, {0: refuel, 1: patrol_near, 2: patrol_far}, match_days=1, steps_per_day=[12])
    sim.simulate_day_discrete({0: refuel_plans[0], **patrol_plans}, max_day_steps=12)
    assert sim.agents[1].fuel == 80


def test_flying_rendezvous_smooth_start_stock_sweep_and_multi_round_shuttle():
    """
    Verifies Task 3 behaviors in plan_multi_flying_rendezvous:
    1. Full-fuel patrol starting on Smooth Road spot does not prepend WAIT(1).
    2. Pass 3 sweeps extra servings from current_stock > 1 spots while preserving sweep_floor.
    3. Multi-round shuttle on 120-step day extends patrol past 1 tank of fuel.
    """
    from core.map import UdonSpot
    from core.terrain import RoadState
    from solver.flying_rendezvous import plan_multi_flying_rendezvous

    # 1 & 2: Smooth Road start + Pass 3 multi-patrol stock sweep
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[0] = TerrainType.ROAD
    spots = {
        0: UdonSpot(spot_id=0, cell_id=0, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=3, current_stock=3),
    }
    gm = GameMap(width=w, height=h, terrain_grid=grid, spots=spots, road_states={0: RoadState.SMOOTH})
    p1 = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=30, max_fuel=30)
    p2 = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=16, fuel=30, max_fuel=30)
    r0 = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=8, fuel=30, max_fuel=30)
    plans = plan_multi_flying_rendezvous(gm, [r0], [p1, p2], max_steps=20, current_day=1, match_days=3)
    assert plans[1][0].action_type == AgentActionType.MOVE  # no Smooth Road WAIT(1) on full fuel

    sim = SimulationEngine(gm, {0: r0, 1: p1, 2: p2}, match_days=3, steps_per_day=[20, 20, 20])
    sim.simulate_day_discrete(plans, max_day_steps=20)
    # Both patrols should harvest spot 1 (stock 3 -> <= 1) via Pass 3 team revisit
    assert gm.spots[2].current_stock <= 1

    # 3: Multi-round shuttle on 120-step day with max_fuel=20 harvests spots requiring > 35 fuel
    w2, h2 = 16, 16
    spot_cells = [y * w2 + x for y in (0, 4, 8, 12, 15) for x in (2, 6, 10, 14)]
    spots2 = {
        cid: UdonSpot(spot_id=idx, cell_id=cid, chain_id=idx, max_stock=2, current_stock=2)
        for idx, cid in enumerate(spot_cells, start=1)
    }
    gm2 = GameMap(width=w2, height=h2, terrain_grid=[TerrainType.PLAIN] * (w2 * h2), spots=spots2)
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=15, max_fuel=20)
    tanker = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=1, fuel=20, max_fuel=20)
    plans2 = plan_multi_flying_rendezvous(gm2, [tanker], [patrol], max_steps=120, current_day=1, match_days=1)
    move_count = sum(1 for a in plans2[1] if a.action_type == AgentActionType.MOVE)
    assert move_count > 35  # > 15 + 20 moves requires >= 2 mid-day refuels!
    sim2 = SimulationEngine(gm2, {0: tanker, 1: patrol}, match_days=1, steps_per_day=[120])
    sim2.simulate_day_discrete(plans2, max_day_steps=120)
    assert len(sim2.agents[1].daily_collected_spots) >= 10


