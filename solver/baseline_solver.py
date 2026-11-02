from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction, AgentActionType
from solver.pathfinding import find_shortest_path_a_star


class BaselineSolver:
    def plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]:
        agent_actions = {}
        max_steps = (
            engine.steps_per_day[engine.current_day - 1]
            if 1 <= engine.current_day <= len(engine.steps_per_day)
            else (engine.steps_per_day[0] if engine.steps_per_day else 25)
        )
        # Find all uncollected udon spots for today
        target_spots = [
            s for s in engine.game_map.spots.values() if s.current_stock > 0
        ]

        for agent_id, agent in engine.agents.items():
            actions = []
            if agent.agent_type == AgentType.PATROL and target_spots:
                # Find nearest uncollected spot
                best_spot = None
                best_path = None
                for spot in target_spots:
                    path = find_shortest_path_a_star(
                        engine.game_map,
                        agent.cell_id,
                        spot.cell_id,
                        max_steps=max_steps,
                        max_fuel=agent.fuel,
                    )
                    if path is None:
                        path = find_shortest_path_a_star(engine.game_map, agent.cell_id, spot.cell_id)
                    if path and (best_path is None or len(path) < len(best_path)):
                        best_path = path
                        best_spot = spot

                if best_path and len(best_path) > 1:
                    curr_cell = agent.cell_id
                    curr_fuel = agent.fuel
                    used_steps = 0
                    for next_cell in best_path[1:]:
                        cost = engine.game_map.get_movement_cost(curr_cell)
                        if used_steps + cost.steps > max_steps:
                            break
                        if curr_fuel < cost.fuel:
                            break
                        actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
                        used_steps += cost.steps
                        curr_fuel -= cost.fuel
                        curr_cell = next_cell

            if not actions:
                actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))

            agent_actions[agent_id] = actions

        return agent_actions
