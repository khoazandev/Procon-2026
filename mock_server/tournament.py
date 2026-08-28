import copy
import time
from core.terrain import TerrainType
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine, MatchScore
from mock_server.map_generator import generate_benchmark_map

def run_head_to_head_match(
    solver_a,
    solver_b,
    width: int = 12,
    height: int = 12,
    num_agents: int = 4,
    num_chains: int = 3,
    num_spots: int = 6,
    num_days: int = 3,
    steps_per_day: list[int] | None = None,
    seed: int | None = 42,
) -> dict:
    if steps_per_day is None:
        steps_per_day = [25] * num_days

    # Generate shared map
    game_map, agent_positions = generate_benchmark_map(
        width=width,
        height=height,
        num_agents=num_agents,
        num_chains=num_chains,
        num_spots=num_spots,
        seed=seed,
    )

    # Initialize Team A (1 Refuel + (num_agents-1) Patrols)
    agents_a = {}
    agents_b = {}
    for i, pos in enumerate(agent_positions):
        agent_type = AgentType.REFUEL if i == 0 else AgentType.PATROL
        max_fuel = 999 if agent_type == AgentType.REFUEL else 12
        agents_a[i] = AgentState(agent_id=i, agent_type=agent_type, cell_id=pos, fuel=max_fuel, max_fuel=max_fuel)
        agents_b[i] = AgentState(agent_id=i, agent_type=agent_type, cell_id=pos, fuel=max_fuel, max_fuel=max_fuel)

    engine_a = SimulationEngine(
        game_map=copy.deepcopy(game_map),
        agents=agents_a,
        match_days=num_days,
        steps_per_day=steps_per_day,
    )

    engine_b = SimulationEngine(
        game_map=copy.deepcopy(game_map),
        agents=agents_b,
        match_days=num_days,
        steps_per_day=steps_per_day,
    )

    # Run Days
    for day in range(1, num_days + 1):
        # Solver A planning
        t0 = time.time()
        plan_a = solver_a.plan_day(engine_a)
        engine_a.total_response_time_ms += (time.time() - t0) * 1000

        # Solver B planning
        t1 = time.time()
        plan_b = solver_b.plan_day(engine_b)
        engine_b.total_response_time_ms += (time.time() - t1) * 1000

        # Execute Plan A step-by-step
        max_plan_len_a = max((len(acts) for acts in plan_a.values()), default=0)
        for step_idx in range(max_plan_len_a):
            for agent_id, acts in plan_a.items():
                if step_idx < len(acts):
                    engine_a.execute_agent_action(agent_id, acts[step_idx])
            engine_a.current_step += 1

        # Execute Plan B step-by-step
        max_plan_len_b = max((len(acts) for acts in plan_b.values()), default=0)
        for step_idx in range(max_plan_len_b):
            for agent_id, acts in plan_b.items():
                if step_idx < len(acts):
                    engine_b.execute_agent_action(agent_id, acts[step_idx])
            engine_b.current_step += 1

        if day < num_days:
            engine_a.advance_day()
            engine_b.advance_day()

    score_a = engine_a.calculate_scores()
    score_b = engine_b.calculate_scores()

    if score_a > score_b:
        winner = "A"
    elif score_b > score_a:
        winner = "B"
    else:
        winner = "TIE"

    return {
        "winner": winner,
        "score_a": {
            "unique_chains": score_a.unique_chains_total,
            "daily_sum": score_a.daily_unique_chains_sum,
            "total_udons": score_a.total_udons,
            "response_time_ms": score_a.response_time_ms,
        },
        "score_b": {
            "unique_chains": score_b.unique_chains_total,
            "daily_sum": score_b.daily_unique_chains_sum,
            "total_udons": score_b.total_udons,
            "response_time_ms": score_b.response_time_ms,
        },
    }
