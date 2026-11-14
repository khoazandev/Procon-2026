from core.map import GameMap, TerrainType, UdonSpot
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from solver.cross_day_positioner import CrossDayPositioner, AgentTerminalState


def test_cross_day_positioner_simulate_trajectory():
    terrain = [TerrainType.PLAIN] * 64  # Plain: 2 steps, 1 fuel
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    agent = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)

    # 2 moves: cell 0 -> 1 -> 2
    actions = [
        AgentAction(AgentActionType.MOVE, target_cell_id=1),
        AgentAction(AgentActionType.MOVE, target_cell_id=2),
    ]
    term = CrossDayPositioner._simulate_agent_trajectory(game_map, agent, actions, max_steps=20)
    assert term.end_cell == 2
    assert term.used_steps == 4    # 2 moves * 2 steps
    assert term.rem_steps == 16   # 20 - 4
    assert term.rem_fuel == 10    # 12 - 2


def test_cross_day_positioner_fleet_clustering():
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})

    # 2 Refuels at cell 0 and cell 63
    # 3 Patrols: P1 at cell 1 (near R0), P2 at cell 2 (near R0), P3 at cell 62 (near R63)
    refuel_terms = {
        10: AgentTerminalState(end_cell=0, rem_fuel=999, used_steps=0, rem_steps=20, visited_spots=set()),
        11: AgentTerminalState(end_cell=63, rem_fuel=999, used_steps=0, rem_steps=20, visited_spots=set()),
    }
    patrol_terms = {
        1: AgentTerminalState(end_cell=1, rem_fuel=10, used_steps=2, rem_steps=18, visited_spots=set()),
        2: AgentTerminalState(end_cell=2, rem_fuel=10, used_steps=4, rem_steps=16, visited_spots=set()),
        3: AgentTerminalState(end_cell=62, rem_fuel=10, used_steps=2, rem_steps=18, visited_spots=set()),
    }

    clustering = CrossDayPositioner._cluster_patrols_to_refuels(game_map, patrol_terms, refuel_terms)
    assert 1 in clustering[10]
    assert 2 in clustering[10]
    assert 3 in clustering[11]


def test_cross_day_rendezvous_low_fuel_patrol():
    # Patrol has 2 fuel remaining, Refuel has 10 steps remaining
    # Path is cells: Plain -> Plain -> Plain (each 2 steps)
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})

    p_term = AgentTerminalState(end_cell=10, rem_fuel=2, used_steps=10, rem_steps=10, visited_spots=set())
    r_term = AgentTerminalState(end_cell=13, rem_fuel=999, used_steps=10, rem_steps=10, visited_spots=set())

    p_moves, r_moves = CrossDayPositioner._plan_refuel_rendezvous(game_map, p_term, r_term)
    # Refuel should navigate towards Patrol to meet
    assert len(r_moves) > 0 or len(p_moves) > 0


def test_cross_day_forward_staging_high_fuel_patrol():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        25: UdonSpot(spot_id=1, cell_id=25, chain_id=102, max_stock=5, current_stock=5)
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)

    # Patrol has 8 fuel and 10 steps remaining at cell 20; target chain 102 at cell 25
    p_term = AgentTerminalState(end_cell=20, rem_fuel=8, used_steps=10, rem_steps=10, visited_spots=set())
    target_chains = {102}

    moves = CrossDayPositioner._plan_forward_staging(game_map, p_term, target_chains)
    assert len(moves) > 0
    # Last action moves closer or to cell 25
    assert moves[-1].action_type == AgentActionType.MOVE


def test_cross_day_final_day_scavenger():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        12: UdonSpot(spot_id=1, cell_id=12, chain_id=101, max_stock=5, current_stock=3)
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)

    # Day 3 of 3 (Final Day). Patrol at cell 10 with 6 fuel and 10 steps left
    p_term = AgentTerminalState(end_cell=10, rem_fuel=6, used_steps=10, rem_steps=10, visited_spots=set())
    moves = CrossDayPositioner._plan_final_day_scavenger(game_map, p_term)
    assert len(moves) > 0
    # Reaches cell 12 to eat remaining stock
    assert any(m.target_cell_id == 12 for m in moves)


def test_cross_day_positioner_full_extension_pipeline():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        20: UdonSpot(spot_id=1, cell_id=20, chain_id=101, max_stock=5, current_stock=5),
        40: UdonSpot(spot_id=2, cell_id=40, chain_id=102, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=7, fuel=999, max_fuel=999),
    }
    base_plans = {
        1: [AgentAction(AgentActionType.MOVE, target_cell_id=1)],
        2: [AgentAction(AgentActionType.WAIT, wait_steps=2)],
    }
    extended = CrossDayPositioner.extend_daily_plans(
        game_map=game_map,
        agents=agents,
        current_day=1,
        match_days=2,
        steps_per_day=[20, 20],
        base_plans=base_plans,
    )
    assert len(extended[1]) >= len(base_plans[1])
    assert len(extended[2]) >= len(base_plans[2])


def test_two_phase_orchestrator_integrates_cross_day_positioning():
    from solver.two_phase_orchestrator import TwoPhaseOrchestrator
    from core.simulator import SimulationEngine

    terrain = [TerrainType.PLAIN] * 64
    spots = {
        10: UdonSpot(spot_id=1, cell_id=10, chain_id=101, max_stock=5, current_stock=5),
        50: UdonSpot(spot_id=2, cell_id=50, chain_id=102, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999),
    }
    engine = SimulationEngine(game_map, agents, match_days=2, steps_per_day=[30, 30])

    orchestrator = TwoPhaseOrchestrator()
    plan1 = orchestrator.run_phase_1(engine)

    from core.match_cache import PreFlightValidator
    valid, err = PreFlightValidator.validate_actions(game_map, agents, plan1, max_steps=30)
    assert valid, f"Validation failed: {err}"


def test_cross_day_positioner_latency_bounds_32x32():
    import time
    # Benchmark on maximum 32x32 map with 8 agents and 30 spots
    terrain = [TerrainType.PLAIN] * 1024
    spots = {
        i * 30: UdonSpot(spot_id=i, cell_id=i * 30, chain_id=100 + (i % 10), max_stock=5, current_stock=5)
        for i in range(1, 31)
    }
    game_map = GameMap(width=32, height=32, terrain_grid=terrain, spots=spots)
    agents = {
        i: AgentState(
            agent_id=i,
            agent_type=AgentType.REFUEL if i <= 2 else AgentType.PATROL,
            cell_id=i * 50,
            fuel=999 if i <= 2 else 12,
            max_fuel=999 if i <= 2 else 12,
        )
        for i in range(1, 9)
    }
    base_plans = {i: [AgentAction(AgentActionType.MOVE, target_cell_id=i * 50 + 1)] for i in range(1, 9)}

    # Warmup run to eliminate cold cache overhead
    CrossDayPositioner.extend_daily_plans(
        game_map=game_map,
        agents=agents,
        current_day=1,
        match_days=3,
        steps_per_day=[30, 30, 30],
        base_plans=base_plans,
    )

    times = []
    for _ in range(5):
        t0 = time.perf_counter()
        extended = CrossDayPositioner.extend_daily_plans(
            game_map=game_map,
            agents=agents,
            current_day=1,
            match_days=3,
            steps_per_day=[30, 30, 30],
            base_plans=base_plans,
        )
        times.append((time.perf_counter() - t0) * 1000.0)
    elapsed_ms = min(times)
    assert elapsed_ms < 5.0, f"Latency {elapsed_ms:.2f}ms exceeds 5.0ms threshold on 32x32 map"
    assert len(extended) == 8



def test_cross_day_multi_day_full_cycle():
    from core.simulator import SimulationEngine
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=101, max_stock=5, current_stock=5),
        25: UdonSpot(spot_id=2, cell_id=25, chain_id=102, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=7, fuel=999, max_fuel=999),
    }
    engine = SimulationEngine(game_map, agents, match_days=2, steps_per_day=[20, 20])

    # Day 1: Patrol visits cell 2 (chain 101)
    base_p1 = {
        1: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.MOVE, target_cell_id=2),
        ],
        2: [],
    }
    ext_day1 = CrossDayPositioner.extend_daily_plans(
        game_map=engine.game_map,
        agents=engine.agents,
        current_day=1,
        match_days=2,
        steps_per_day=engine.steps_per_day,
        base_plans=base_p1,
    )
    # Execute Day 1 actions
    engine.simulate_day_discrete(ext_day1)

    assert 101 in engine.all_collected_chains
    engine.advance_day()
    assert engine.current_day == 2

    # Day 2 (final day): Greedy scavenger activates
    base_p2 = {1: [], 2: []}
    ext_day2 = CrossDayPositioner.extend_daily_plans(
        game_map=engine.game_map,
        agents=engine.agents,
        current_day=2,
        match_days=2,
        steps_per_day=engine.steps_per_day,
        base_plans=base_p2,
    )
    assert len(ext_day2[1]) > 0  # Scavenger generated moves for Patrol


def test_forward_staging_preserves_fuel_reserve_on_large_tank():
    terrain = [TerrainType.PLAIN] * 256
    spots = {255: UdonSpot(spot_id=1, cell_id=255, chain_id=99, max_stock=3, current_stock=3)}
    game_map = GameMap(width=16, height=16, terrain_grid=terrain, spots=spots)
    # Patrol has 20/40 fuel and 30 rem_steps at cell 0; reserve should be 16 (40% of 40)
    p_term = AgentTerminalState(end_cell=0, rem_fuel=20, used_steps=10, rem_steps=30, visited_spots=set())
    moves = CrossDayPositioner._plan_forward_staging(game_map, p_term, {99}, max_fuel=40)
    # Each plain move costs 1 fuel -> at most 4 moves so rem_fuel >= 16
    assert 1 <= len(moves) <= 4


def test_long_day_post_refuel_scavenge_and_road_step_off():
    terrain = [TerrainType.PLAIN] * 64
    terrain[0] = TerrainType.ROAD
    spots = {
        3: UdonSpot(spot_id=3, cell_id=3, chain_id=1, max_stock=2, current_stock=2),
        5: UdonSpot(spot_id=5, cell_id=5, chain_id=1, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=1, fuel=100, max_fuel=100),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=0, fuel=100, max_fuel=100),
    }
    base_plans = {
        0: [AgentAction(AgentActionType.WAIT, wait_steps=1)],
        1: [AgentAction(AgentActionType.WAIT, wait_steps=1)],
    }
    ext = CrossDayPositioner.extend_daily_plans(
        game_map=game_map,
        agents=agents,
        current_day=1,
        match_days=2,
        steps_per_day=[80, 70],
        base_plans=base_plans,
        all_collected_chains={1},
    )
    # Patrol scavenges reachable spots on long day while keeping >= 22% fuel reserve for 70-step Day 2
    assert any(a.action_type == AgentActionType.MOVE and a.target_cell_id == 3 for a in ext[0])
    # Idle tanker starting on ROAD cell 0 steps off onto an adjacent PLAIN cell instead of parking on ROAD
    assert any(a.action_type == AgentActionType.MOVE and a.target_cell_id in game_map.get_neighbors(0) for a in ext[1])






