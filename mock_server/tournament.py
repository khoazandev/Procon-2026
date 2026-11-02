import copy
import time
from core.terrain import TerrainType
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine, MatchScore
from core.match_cache import PreFlightValidator
from mock_server.map_generator import generate_benchmark_map


def _simulate_day_discrete(
    engine: SimulationEngine,
    plan: dict[int, list[AgentAction]],
    max_day_steps: int,
) -> None:
    valid, _msg = PreFlightValidator.validate_actions(
        engine.game_map, engine.agents, plan, max_day_steps
    )
    if not valid:
        plan = {
            aid: [AgentAction(AgentActionType.WAIT, None, wait_steps=max_day_steps)]
            for aid in engine.agents
        }

    rt_agents = {
        aid: {
            "act_idx": 0,
            "busy_until_step": 0,
            "pending_target_cell": None,
        }
        for aid in engine.agents
    }

    def collect_udon_if_present(agent: AgentState):
        if agent.agent_type == AgentType.PATROL and agent.cell_id in engine.game_map.spots:
            spot = engine.game_map.spots[agent.cell_id]
            if spot.spot_id not in agent.daily_collected_spots and spot.current_stock > 0:
                spot.current_stock -= 1
                agent.daily_collected_spots.add(spot.spot_id)
                agent.daily_collected_chains.add(spot.chain_id)
                agent.collected_chains.add(spot.chain_id)
                engine.all_collected_chains.add(spot.chain_id)
                engine.total_udons_collected += 1

    for step in range(max_day_steps):
        # Phase 1: Arrival
        for agent_id, agent in engine.agents.items():
            rt = rt_agents[agent_id]
            if rt["pending_target_cell"] is not None and step >= rt["busy_until_step"]:
                agent.cell_id = rt["pending_target_cell"]
                rt["pending_target_cell"] = None
                collect_udon_if_present(agent)

        # Phase 2: Co-location refueling
        engine.check_and_apply_refueling()

        # Phase 3: Dispatch
        for agent_id, agent in engine.agents.items():
            rt = rt_agents[agent_id]
            acts = plan.get(agent_id, [])
            if step >= rt["busy_until_step"]:
                if rt["act_idx"] < len(acts):
                    act = acts[rt["act_idx"]]
                    rt["act_idx"] += 1
                    if act.action_type == AgentActionType.WAIT:
                        w = act.wait_steps if act.wait_steps and act.wait_steps > 0 else 1
                        rt["busy_until_step"] = step + w
                    elif act.action_type == AgentActionType.MOVE:
                        cost = engine.game_map.get_movement_cost(agent.cell_id)
                        if agent.agent_type == AgentType.PATROL:
                            agent.fuel -= cost.fuel
                        rt["busy_until_step"] = step + cost.steps
                        rt["pending_target_cell"] = act.target_cell_id
                else:
                    rt["busy_until_step"] = step + 1
            agent.busy_until_step = rt["busy_until_step"]

        engine.current_step += 1

    # End-of-day final arrival (step == max_day_steps)
    for agent_id, agent in engine.agents.items():
        rt = rt_agents[agent_id]
        if rt["pending_target_cell"] is not None and rt["busy_until_step"] <= max_day_steps:
            agent.cell_id = rt["pending_target_cell"]
            rt["pending_target_cell"] = None
            collect_udon_if_present(agent)
    engine.check_and_apply_refueling()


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
        max_day_steps = steps_per_day[day - 1]

        # Solver A planning
        t0 = time.time()
        plan_a = solver_a.plan_day(engine_a)
        engine_a.total_response_time_ms += (time.time() - t0) * 1000

        # Solver B planning
        t1 = time.time()
        plan_b = solver_b.plan_day(engine_b)
        engine_b.total_response_time_ms += (time.time() - t1) * 1000

        # Execute Plan A and Plan B with discrete step simulation
        _simulate_day_discrete(engine_a, plan_a, max_day_steps)
        _simulate_day_discrete(engine_b, plan_b, max_day_steps)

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
