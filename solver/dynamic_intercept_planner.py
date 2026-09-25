"""
Dynamic Spatio-Temporal Intercept Planner for HEXUDON Refuel Fleets.
Coordinates mid-day waypoint intercepts so refuel vehicles meet patrol cars
at their future trajectory waypoints instead of lagging behind.
Operates across all map sizes (8x8, 16x16, 32x32) and fleet topologies.
"""
from dataclasses import dataclass
from typing import Dict, List, Tuple, Optional, Set
from core.map import GameMap
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from core.coordinates import cell_id_to_xy, hex_distance
from solver.pathfinding import find_shortest_path_a_star


@dataclass(frozen=True)
class PatrolWaypoint:
    cell_id: int
    step: int
    rem_fuel: int


def extract_patrol_trajectories(
    game_map: GameMap,
    patrols: Dict[int, AgentState],
    patrol_plans: Dict[int, List[AgentAction]],
    max_steps: int,
) -> Dict[int, List[PatrolWaypoint]]:
    """
    Extracts time-expanded waypoints for each patrol car from its planned actions.
    Each waypoint records (cell_id, step, rem_fuel) at arrival.
    """
    trajectories: Dict[int, List[PatrolWaypoint]] = {}

    for p_id, p in patrols.items():
        curr_cell = p.cell_id
        curr_step = 0
        curr_fuel = p.fuel
        waypoints = [PatrolWaypoint(cell_id=curr_cell, step=0, rem_fuel=curr_fuel)]

        actions = patrol_plans.get(p_id, [])
        for act in actions:
            if curr_step >= max_steps:
                break

            if act.action_type == AgentActionType.WAIT:
                wait_duration = act.wait_steps if act.wait_steps > 0 else 1
                curr_step = min(max_steps, curr_step + wait_duration)
                waypoints.append(PatrolWaypoint(cell_id=curr_cell, step=curr_step, rem_fuel=curr_fuel))

            elif act.action_type == AgentActionType.MOVE:
                if act.target_cell_id is None:
                    continue
                cost = game_map.get_movement_cost(curr_cell)
                if curr_step + cost.steps > max_steps or curr_fuel < cost.fuel:
                    break

                curr_fuel -= cost.fuel
                curr_step += cost.steps
                curr_cell = act.target_cell_id
                waypoints.append(PatrolWaypoint(cell_id=curr_cell, step=curr_step, rem_fuel=curr_fuel))

        trajectories[p_id] = waypoints

    return trajectories


def find_optimal_waypoint_intercept(
    game_map: GameMap,
    r_cell: int,
    r_step: int,
    waypoints: List[PatrolWaypoint],
    max_steps: int,
) -> Optional[Tuple[PatrolWaypoint, List[int], int]]:
    """
    Finds the best waypoint along a patrol's trajectory that the refuel car can intercept.
    Returns (intercept_waypoint, path_to_waypoint, arrival_step) or None.
    """
    best_candidate = None
    best_score = -float("inf")

    for wp in waypoints:
        if wp.step < r_step:
            continue

        time_available = wp.step - r_step
        if time_available <= 0:
            if r_cell == wp.cell_id:
                # Already co-located
                return (wp, [r_cell], r_step)
            continue

        path = find_shortest_path_a_star(game_map, r_cell, wp.cell_id, max_steps=time_available)
        if not path:
            continue

        # Calculate step cost for refuel vehicle along path
        used_steps = 0
        curr = r_cell
        for nxt in path[1:]:
            cst = game_map.get_movement_cost(curr)
            used_steps += cst.steps
            curr = nxt

        arrival_step = r_step + used_steps
        if arrival_step <= wp.step and arrival_step <= max_steps:
            # Feasible intercept: Refuel arrives at or before patrol arrives at wp.cell_id
            fuel_deficit = max(0, 12 - wp.rem_fuel)
            slack = wp.step - arrival_step
            # Score: prioritize high fuel replenishment value, low slack, and early intercept
            score = (fuel_deficit * 100.0) - (used_steps * 2.0) - (slack * 1.0)
            if score > best_score:
                best_score = score
                best_candidate = (wp, path, arrival_step)

    return best_candidate


def plan_dynamic_intercepts(
    game_map: GameMap,
    refuels: List[AgentState],
    patrols: List[AgentState],
    patrol_plans: Dict[int, List[AgentAction]],
    max_steps: int,
) -> Dict[int, List[AgentAction]]:
    """
    Main entry point for dynamic spatio-temporal intercept planning:
    For all refuel vehicles, assigns and routes them to intercept patrols at future waypoints.
    """
    refuel_plans: Dict[int, List[AgentAction]] = {r.agent_id: [] for r in refuels}
    if not refuels:
        return refuel_plans

    if not patrols:
        for r in refuels:
            refuel_plans[r.agent_id] = [AgentAction(AgentActionType.WAIT, None, wait_steps=1)]
        return refuel_plans

    patrol_dict = {p.agent_id: p for p in patrols}
    trajectories = extract_patrol_trajectories(game_map, patrol_dict, patrol_plans, max_steps)

    serviced_patrols: Set[int] = set()

    for r in refuels:
        actions: List[AgentAction] = []
        curr_r_cell = r.cell_id
        curr_r_step = 0

        # Sort candidate patrols by lowest fuel urgency
        candidate_p_ids = [
            p.agent_id for p in patrols
            if p.agent_id not in serviced_patrols
        ]
        candidate_p_ids.sort(key=lambda pid: patrol_dict[pid].fuel)

        # Try to find an intercept
        found_intercept = False
        for pid in candidate_p_ids:
            wps = trajectories.get(pid, [])
            if not wps:
                continue

            intercept = find_optimal_waypoint_intercept(
                game_map=game_map,
                r_cell=curr_r_cell,
                r_step=curr_r_step,
                waypoints=wps,
                max_steps=max_steps,
            )

            if intercept is not None:
                wp, path, arrival_step = intercept
                serviced_patrols.add(pid)
                found_intercept = True

                # 1. Move actions along path
                curr = curr_r_cell
                for nxt in path[1:]:
                    cost = game_map.get_movement_cost(curr)
                    if curr_r_step + cost.steps <= max_steps:
                        actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=nxt))
                        curr_r_step += cost.steps
                        curr = nxt
                    else:
                        break
                curr_r_cell = curr

                # 2. Wait actions if arrived earlier than patrol
                slack_steps = wp.step - curr_r_step
                if slack_steps > 0 and curr_r_step + slack_steps <= max_steps:
                    for _ in range(slack_steps):
                        actions.append(AgentAction(AgentActionType.WAIT, None, wait_steps=1))
                    curr_r_step += slack_steps

                # 3. Post-intercept: follow patrol or continue
                post_wps = [w for w in wps if w.step > wp.step]
                for next_wp in post_wps:
                    if curr_r_step >= max_steps:
                        break
                    p_sub = find_shortest_path_a_star(
                        game_map, curr_r_cell, next_wp.cell_id, max_steps=max_steps - curr_r_step
                    )
                    if p_sub and len(p_sub) > 1:
                        c_sub = curr_r_cell
                        for n_sub in p_sub[1:]:
                            cst = game_map.get_movement_cost(c_sub)
                            if curr_r_step + cst.steps <= max_steps:
                                actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=n_sub))
                                curr_r_step += cst.steps
                                c_sub = n_sub
                            else:
                                break
                        curr_r_cell = c_sub
                break

        # Fallback: If no waypoint intercept was found, advance towards nearest patrol end cell
        if not found_intercept:
            fallback_target = None
            if candidate_p_ids:
                target_pid = candidate_p_ids[0]
                target_wps = trajectories.get(target_pid, [])
                if target_wps:
                    fallback_target = target_wps[-1].cell_id

            if fallback_target is not None and fallback_target != curr_r_cell:
                path = find_shortest_path_a_star(game_map, curr_r_cell, fallback_target, max_steps=max_steps)
                if path and len(path) > 1:
                    curr = curr_r_cell
                    for nxt in path[1:]:
                        cst = game_map.get_movement_cost(curr)
                        if curr_r_step + cst.steps <= max_steps:
                            actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=nxt))
                            curr_r_step += cst.steps
                            curr = nxt
                        else:
                            break

        if not actions:
            actions.append(AgentAction(AgentActionType.WAIT, None, wait_steps=1))

        refuel_plans[r.agent_id] = actions

    return refuel_plans
