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
    """Single refuel car flying rendezvous wrapper."""
    plans = plan_multi_flying_rendezvous(game_map, [refuel], patrols, max_steps)
    return plans.get(refuel.agent_id, [AgentAction(AgentActionType.WAIT, 1)]), {
        p.agent_id: plans.get(p.agent_id, [AgentAction(AgentActionType.WAIT, 1)]) for p in patrols
    }

def plan_multi_flying_rendezvous(
    game_map: GameMap,
    refuels: list[AgentState],
    patrols: list[AgentState],
    max_steps: int,
) -> dict[int, list[AgentAction]]:
    """
    Weapon 1 Multi-Fleet Extension:
    Supports ANY arbitrary fleet composition (e.g. 2 Refuel + 6 Patrol, 1 Refuel + 7 Patrol, 3 Refuel + 5 Patrol).
    Partitions patrol cars among all available refuel cars and coordinates parallel flying refueling!
    """
    all_agent_plans: dict[int, list[AgentAction]] = {}
    patrol_trajectories: dict[int, list[tuple[int, int]]] = {}

    # 1. Plan Forward Hunting Trajectories for ALL Patrol Cars
    for p in patrols:
        actions = []
        trajectory = [(p.cell_id, 0)]
        curr = p.cell_id
        curr_step = 0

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

        all_agent_plans[p.agent_id] = actions
        patrol_trajectories[p.agent_id] = trajectory

    # 2. If no refuel cars exist, return patrol plans directly
    if not refuels:
        return all_agent_plans

    # 3. Partition Patrol Cars among available Refuel Cars
    # Each patrol car is assigned to its geographically closest refuel car
    refuel_assignments: dict[int, list[AgentState]] = {r.agent_id: [] for r in refuels}
    
    for p in patrols:
        closest_refuel = min(refuels, key=lambda r: len(find_shortest_path_a_star(game_map, r.cell_id, p.cell_id) or [0]*999))
        refuel_assignments[closest_refuel.agent_id].append(p)

    # 4. Compute Interception Trajectory for EACH Refuel Car in Parallel
    for refuel in refuels:
        assigned_patrols = refuel_assignments[refuel.agent_id]
        refuel_actions: list[AgentAction] = []
        curr_refuel_cell = refuel.cell_id
        used_refuel_steps = 0

        # Sort assigned patrols by lowest fuel urgency
        critical_patrols = sorted(assigned_patrols, key=lambda p: p.fuel)

        for p in critical_patrols:
            traj = patrol_trajectories.get(p.agent_id, [])
            if not traj or used_refuel_steps >= max_steps:
                continue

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

        all_agent_plans[refuel.agent_id] = refuel_actions

    return all_agent_plans
