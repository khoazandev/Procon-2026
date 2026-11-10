"""
Dynamic Spatio-Temporal Intercept Planner for HEXUDON Refuel Fleets.
Coordinates mid-day waypoint intercepts so refuel vehicles meet patrol cars
at their future trajectory waypoints instead of lagging behind.
Supports multi-patrol sequential intercepts within a single day.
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
    max_fuel: int = 12,
) -> Optional[Tuple[PatrolWaypoint, List[int], int]]:
    """
    Finds the best waypoint along a patrol's trajectory that the refuel car can intercept.
    Returns (intercept_waypoint, path_to_waypoint, arrival_step) or None.
    For the terminal waypoint, the patrol stays at that cell through max_steps,
    so arrival_step > wp.step is valid up to max_steps and meets at max(wp.step, arrival_step).
    """
    best_candidate = None
    best_score = -float("inf")
    w = game_map.width
    rx, ry = cell_id_to_xy(r_cell, w)
    n_wps = len(waypoints)

    for idx in range(n_wps - 1, -1, -1):
        wp = waypoints[idx]
        is_terminal = idx == n_wps - 1
        if not is_terminal and (wp.step == 0 or wp.rem_fuel > int(max_fuel * 0.75)):
            continue
        deadline_step = max(wp.step, max_steps) if is_terminal else wp.step
        if deadline_step < r_step:
            continue

        time_available = deadline_step - r_step
        if time_available <= 0:
            if r_cell == wp.cell_id:
                meet_wp = PatrolWaypoint(wp.cell_id, max(1, wp.step, r_step), wp.rem_fuel)
                return (meet_wp, [r_cell], r_step)
            continue

        wx, wy = cell_id_to_xy(wp.cell_id, w)
        h_dist = hex_distance(rx, ry, wx, wy)
        if h_dist > time_available:
            continue

        fuel_deficit = max(0, max_fuel - wp.rem_fuel)
        if (fuel_deficit * 100.0) - (h_dist * 2.0) < best_score:
            continue

        path = find_shortest_path_a_star(game_map, r_cell, wp.cell_id, max_steps=time_available)
        if not path:
            continue

        used_steps = 0
        curr = r_cell
        for nxt in path[1:]:
            cst = game_map.get_movement_cost(curr)
            used_steps += cst.steps
            curr = nxt

        arrival_step = r_step + used_steps
        if arrival_step <= deadline_step and arrival_step <= max_steps:
            meet_step = max(1, wp.step, arrival_step) if is_terminal else wp.step
            slack = max(0, wp.step - arrival_step)
            score = (fuel_deficit * 100.0) - (used_steps * 2.0) - (slack * 1.0)
            if score >= best_score:
                best_score = score
                meet_wp = PatrolWaypoint(wp.cell_id, meet_step, wp.rem_fuel)
                best_candidate = (meet_wp, path, arrival_step)

    return best_candidate


def plan_dynamic_intercepts(
    game_map: GameMap,
    refuels: List[AgentState],
    patrols: List[AgentState],
    patrol_plans: Dict[int, List[AgentAction]],
    max_steps: int,
    locked_prefixes: Optional[Dict[int, Tuple[List[AgentAction], int, int, Set[int]]]] = None,
) -> Dict[int, List[AgentAction]]:
    """
    Main entry point for dynamic spatio-temporal intercept planning:
    For all refuel vehicles, assigns and routes them to intercept patrols at future waypoints.
    Supports chaining multiple patrol intercepts per refuel vehicle within the same day.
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
    r_cell = {r.agent_id: r.cell_id for r in refuels}
    r_step = {r.agent_id: 0 for r in refuels}
    last_pid: Dict[int, Optional[int]] = {r.agent_id: None for r in refuels}
    last_wp_step = {r.agent_id: 0 for r in refuels}
    if locked_prefixes:
        for rid, (pref_acts, end_rc, end_rs, s_pids) in locked_prefixes.items():
            if rid in refuel_plans:
                refuel_plans[rid] = list(pref_acts)
                r_cell[rid] = end_rc
                r_step[rid] = end_rs
                serviced_patrols.update(s_pids)
                if s_pids:
                    last_pid[rid] = next(iter(s_pids))
                    last_wp_step[rid] = end_rs
    active_r = {r.agent_id for r in refuels}

    while active_r:
        progressed = False
        for r in refuels:
            rid = r.agent_id
            if rid not in active_r or r_step[rid] >= max_steps:
                active_r.discard(rid)
                continue
            candidate_p_ids = [p.agent_id for p in patrols if p.agent_id not in serviced_patrols]
            if not candidate_p_ids:
                active_r.discard(rid)
                continue

            best_choice = None
            best_key = None
            for pid in candidate_p_ids:
                wps = trajectories.get(pid, [])
                if not wps:
                    continue
                max_f = patrol_dict[pid].max_fuel
                intercept = find_optimal_waypoint_intercept(
                    game_map=game_map,
                    r_cell=r_cell[rid],
                    r_step=r_step[rid],
                    waypoints=wps,
                    max_steps=max_steps,
                    max_fuel=max_f,
                )
                if intercept is not None:
                    wp, path, arrival_step = intercept
                    tier = (
                        0
                        if wp.rem_fuel <= max(5, int(max_f * 0.35))
                        else (1 if wp.rem_fuel <= int(max_f * 0.75) else 2)
                    )
                    key = (tier, wp.step * 2 + wp.rem_fuel, patrol_dict[pid].fuel)
                    if best_key is None or key < best_key:
                        best_key = key
                        best_choice = (pid, wp, path, arrival_step)

            if best_choice is None:
                active_r.discard(rid)
                continue

            pid, wp, path, arrival_step = best_choice
            serviced_patrols.add(pid)
            last_pid[rid] = pid
            last_wp_step[rid] = wp.step
            progressed = True

            curr = r_cell[rid]
            for nxt in path[1:]:
                cost = game_map.get_movement_cost(curr)
                if r_step[rid] + cost.steps <= max_steps:
                    refuel_plans[rid].append(AgentAction(AgentActionType.MOVE, target_cell_id=nxt))
                    r_step[rid] += cost.steps
                    curr = nxt
                else:
                    break
            r_cell[rid] = curr

            slack_steps = wp.step - r_step[rid]
            if slack_steps > 0 and r_step[rid] + slack_steps <= max_steps:
                for _ in range(slack_steps):
                    refuel_plans[rid].append(AgentAction(AgentActionType.WAIT, None, wait_steps=1))
                r_step[rid] += slack_steps

        if not progressed:
            break

    staged_targets: Set[int] = set()
    for r in refuels:
        rid = r.agent_id
        actions = refuel_plans[rid]
        curr_r_cell = r_cell[rid]
        curr_r_step = r_step[rid]
        last_serviced_pid = last_pid[rid]
        last_serviced_wp_step = last_wp_step[rid]

        if curr_r_step < max_steps:
            # Prefer advancing toward the most depleted unserviced patrol for tomorrow morning
            unserviced = [
                p.agent_id for p in patrols
                if p.agent_id not in serviced_patrols
                and p.agent_id not in staged_targets
                and trajectories.get(p.agent_id)
                and trajectories[p.agent_id][-1].rem_fuel <= int(p.max_fuel * 0.65)
            ]
            unserviced.sort(key=lambda pid: (trajectories[pid][-1].rem_fuel, patrol_dict[pid].fuel))
            if unserviced:
                target_pid = unserviced[0]
                staged_targets.add(target_pid)
                fallback_target = trajectories[target_pid][-1].cell_id
                if fallback_target != curr_r_cell:
                    path = find_shortest_path_a_star(game_map, curr_r_cell, fallback_target)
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
                        curr_r_cell = curr

        # If steps still remain, escort last serviced patrol or advance to nearest patrol
        if last_serviced_pid is not None and curr_r_step < max_steps:
            wps = trajectories.get(last_serviced_pid, [])
            post_wps = [w for w in wps if w.step > last_serviced_wp_step]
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
        elif last_serviced_pid is None and curr_r_step < max_steps:
            # Fallback: Advance towards most urgent patrol's terminal cell
            candidate_p_ids = [p.agent_id for p in patrols]
            candidate_p_ids.sort(key=lambda pid: (trajectories[pid][-1].rem_fuel if trajectories.get(pid) else 999, patrol_dict[pid].fuel))
            fallback_target = None
            if candidate_p_ids:
                target_wps = trajectories.get(candidate_p_ids[0], [])
                if target_wps:
                    fallback_target = target_wps[-1].cell_id

            if fallback_target is not None and fallback_target != curr_r_cell:
                path = find_shortest_path_a_star(game_map, curr_r_cell, fallback_target)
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

    return refuel_plans
