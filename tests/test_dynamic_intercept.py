import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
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

    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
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

    # Patrol has low fuel initially
    patrol.fuel = 2

    # Execute simulation
    for step in range(10):
        # Move refuel if it has an action at this step
        if step < len(r_actions):
            engine.execute_agent_action(0, r_actions[step])
        if step < len(patrol_actions):
            engine.execute_agent_action(1, patrol_actions[step])

    # Must have refueled patrol car during the day
    assert patrol.fuel > 2, f"Expected patrol to be refueled, but fuel is {patrol.fuel}"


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


