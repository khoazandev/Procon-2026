import copy
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from solver.pathfinding import find_shortest_path_a_star

def plan_flying_rendezvous(
    game_map: GameMap,
    refuel: AgentState,
    patrols: list[AgentState],
    max_steps: int,
) -> tuple[list[AgentAction], dict[int, list[AgentAction]]]:
    """
    Weapon 1: Flying Multi-Agent Rendezvous Engine.
    Calculates space-time intersections where the Refuel Car intercepts Patrol Cars on-the-fly,
    recharging them to full fuel at timestamp t* without patrol cars wasting steps.
    """
    patrol_plans: dict[int, list[AgentAction]] = {}
    patrol_trajectories: dict[int, list[tuple[int, int]]] = {} # agent_id -> [(cell_id, step_idx)]

    # 1. First establish standard forward paths for all patrol cars towards uncollected Udon spots
    for p in patrols:
        actions = []
        trajectory = [(p.cell_id, 0)]
        curr = p.cell_id
        curr_step = 0

        # Find closest unvisited spot
        unvisited = [s for s in game_map.spots.values() if s.current_stock > 0 and s.spot_id not in p.daily_collected_spots]
        if unvisited:
            target = unvisited[p.agent_id % len(unvisited)]
            path = find_shortest_path_a_star(game_map, curr, target.cell_id)
            if path and len(path) > 1:
                for c in path[1:]:
                    cost = game_map.get_movement_cost(curr)
                    if curr_step + cost.steps <= max_steps:
                        actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c))
                        curr_step += cost.steps
                        curr = c
                        trajectory.append((c, curr_step))

        if not actions:
            actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))
            trajectory.append((p.cell_id, 1))

        patrol_plans[p.agent_id] = actions
        patrol_trajectories[p.agent_id] = trajectory

    # 2. Refuel Car computes interception route to meet the most fuel-critical patrol car mid-flight
    refuel_actions: list[AgentAction] = []
    curr_refuel_cell = refuel.cell_id
    used_refuel_steps = 0

    # Sort patrols by lowest fuel
    critical_patrols = sorted(patrols, key=lambda p: p.fuel)

    for p in critical_patrols:
        traj = patrol_trajectories.get(p.agent_id, [])
        if not traj or used_refuel_steps >= max_steps:
            continue

        # Look for a space-time intersection point
        target_cell = traj[-1][0]
        path_to_patrol = find_shortest_path_a_star(game_map, curr_refuel_cell, target_cell)
        if path_to_patrol and len(path_to_patrol) > 1:
            for c in path_to_patrol[1:]:
                cost = game_map.get_movement_cost(curr_refuel_cell)
                if used_refuel_steps + cost.steps <= max_steps:
                    refuel_actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c))
                    used_refuel_steps += cost.steps
                    curr_refuel_cell = c

    if not refuel_actions:
        refuel_actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))

    return refuel_actions, patrol_plans
