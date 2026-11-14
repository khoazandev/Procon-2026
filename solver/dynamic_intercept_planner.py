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
from core.terrain import TerrainType
from solver.pathfinding import find_shortest_path_a_star


@dataclass(frozen=True)
class PatrolWaypoint:
    cell_id: int
    step: int
    rem_fuel: int


def _trace_patrol_with_refuels(
    game_map: GameMap,
    p: AgentState,
    actions: List[AgentAction],
    max_steps: int,
    refuel_events: Optional[List[Tuple[int, int]]] = None,
) -> Tuple[List[PatrolWaypoint], bool]:
    """
    Traces time-expanded waypoints for a patrol car with scheduled (step, cell_id) top-ups.
    Returns (waypoints, stopped_on_fuel).
    """
    events = sorted(refuel_events) if refuel_events else []
    curr_cell = p.cell_id
    curr_step = 0
    curr_fuel = p.fuel
    waypoints = [PatrolWaypoint(cell_id=curr_cell, step=0, rem_fuel=curr_fuel)]
    stopped_on_fuel = False

    for act in actions:
        if curr_step >= max_steps:
            break

        if act.action_type == AgentActionType.WAIT:
            wait_duration = act.wait_steps if act.wait_steps > 0 else 1
            nxt_step = min(max_steps, curr_step + wait_duration)
            for ev_s, ev_c in events:
                if curr_step < ev_s <= nxt_step and ev_c == curr_cell:
                    curr_fuel = p.max_fuel
            curr_step = nxt_step
            waypoints.append(PatrolWaypoint(cell_id=curr_cell, step=curr_step, rem_fuel=curr_fuel))

        elif act.action_type == AgentActionType.MOVE:
            if act.target_cell_id is None:
                continue
            cost = game_map.get_movement_cost(curr_cell)
            if curr_step + cost.steps > max_steps:
                break
            if curr_fuel < cost.fuel:
                stopped_on_fuel = True
                break

            curr_fuel -= cost.fuel
            curr_step += cost.steps
            curr_cell = act.target_cell_id
            if any(ev_s == curr_step and ev_c == curr_cell for ev_s, ev_c in events):
                curr_fuel = p.max_fuel
            waypoints.append(PatrolWaypoint(cell_id=curr_cell, step=curr_step, rem_fuel=curr_fuel))

    if not stopped_on_fuel and curr_step < max_steps:
        for ev_s, ev_c in events:
            if curr_step < ev_s <= max_steps and ev_c == curr_cell:
                curr_step = ev_s
                curr_fuel = p.max_fuel
                waypoints.append(PatrolWaypoint(cell_id=curr_cell, step=curr_step, rem_fuel=curr_fuel))

    return waypoints, stopped_on_fuel


def extract_patrol_trajectories(
    game_map: GameMap,
    patrols: Dict[int, AgentState],
    patrol_plans: Dict[int, List[AgentAction]],
    max_steps: int,
    refuel_events: Optional[Dict[int, List[Tuple[int, int]]]] = None,
) -> Dict[int, List[PatrolWaypoint]]:
    """
    Extracts time-expanded waypoints for each patrol car from its planned actions.
    Each waypoint records (cell_id, step, rem_fuel) at arrival.
    """
    trajectories: Dict[int, List[PatrolWaypoint]] = {}
    for p_id, p in patrols.items():
        evs = refuel_events.get(p_id) if refuel_events else None
        wps, _ = _trace_patrol_with_refuels(game_map, p, patrol_plans.get(p_id, []), max_steps, evs)
        trajectories[p_id] = wps
    return trajectories


def find_optimal_waypoint_intercept(
    game_map: GameMap,
    r_cell: int,
    r_step: int,
    waypoints: List[PatrolWaypoint],
    max_steps: int,
    max_fuel: int = 12,
    min_wp_step: int = 0,
    allow_post_terminal: bool = True,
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
        is_terminal = (idx == n_wps - 1) and allow_post_terminal
        if not is_terminal and (wp.step == 0 or wp.step < min_wp_step or wp.rem_fuel > int(max_fuel * 0.75)):
            continue
        deadline_step = max(wp.step, max_steps) if is_terminal else wp.step
        if deadline_step < r_step or deadline_step < min_wp_step:
            continue

        time_available = deadline_step - r_step
        if time_available <= 0:
            if r_cell == wp.cell_id:
                meet_s = max(1, min_wp_step, wp.step, r_step) if is_terminal else wp.step
                if meet_s <= max_steps and meet_s >= min_wp_step:
                    meet_wp = PatrolWaypoint(wp.cell_id, meet_s, wp.rem_fuel)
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
            meet_step = max(1, min_wp_step, wp.step, arrival_step) if is_terminal else wp.step
            if meet_step > max_steps or meet_step < min_wp_step:
                continue
            slack = max(0, meet_step - arrival_step)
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
    Supports chaining multiple patrol intercepts and multi-refuel shuttling on long days.
    """
    refuel_plans: Dict[int, List[AgentAction]] = {r.agent_id: [] for r in refuels}
    if not refuels:
        return refuel_plans

    if not patrols:
        for r in refuels:
            refuel_plans[r.agent_id] = [AgentAction(AgentActionType.WAIT, None, wait_steps=1)]
        return refuel_plans

    patrol_dict = {p.agent_id: p for p in patrols}
    refuel_dict = {r.agent_id: r for r in refuels}
    refuel_events: Dict[int, List[Tuple[int, int]]] = {p.agent_id: [] for p in patrols}
    trajectories: Dict[int, List[PatrolWaypoint]] = {}
    stopped_on_fuel: Dict[int, bool] = {}
    for p in patrols:
        wps, sof = _trace_patrol_with_refuels(game_map, p, patrol_plans.get(p.agent_id, []), max_steps)
        trajectories[p.agent_id] = wps
        stopped_on_fuel[p.agent_id] = sof

    last_serviced_step: Dict[int, int] = {}
    r_cell = {r.agent_id: r.cell_id for r in refuels}
    r_step = {r.agent_id: 0 for r in refuels}
    last_pid: Dict[int, Optional[int]] = {r.agent_id: None for r in refuels}
    last_wp_step = {r.agent_id: 0 for r in refuels}
    if locked_prefixes:
        locked_at: List[Set[int]] = [set() for _ in range(max_steps + 1)]
        seeded_pids: Set[int] = set()
        for rid, (pref_acts, end_rc, end_rs, s_pids) in locked_prefixes.items():
            if rid in refuel_plans:
                refuel_plans[rid] = list(pref_acts)
                r_cell[rid] = end_rc
                r_step[rid] = end_rs
                rc = refuel_dict[rid].cell_id
                rs = 0
                locked_at[0].add(rc)
                for act in pref_acts:
                    if rs >= max_steps:
                        break
                    if act.action_type == AgentActionType.WAIT:
                        w_st = act.wait_steps if act.wait_steps > 0 else 1
                        nxt_s = min(max_steps, rs + w_st)
                        for st in range(rs + 1, nxt_s + 1):
                            locked_at[st].add(rc)
                        rs = nxt_s
                    elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                        cst = game_map.get_movement_cost(rc).steps
                        if rs + cst > max_steps:
                            break
                        for st in range(rs + 1, rs + cst):
                            locked_at[st].add(rc)
                        rc = act.target_cell_id
                        rs += cst
                        locked_at[rs].add(rc)
                for pid in s_pids:
                    if pid in patrol_dict:
                        last_serviced_step[pid] = max(last_serviced_step.get(pid, 0), end_rs)
                        seeded_pids.add(pid)
                if s_pids:
                    last_pid[rid] = next(iter(s_pids))
                    last_wp_step[rid] = end_rs
        for pid in seeded_pids:
            p = patrol_dict[pid]
            pc, ps, pf = p.cell_id, 0, p.fuel
            for act in patrol_plans.get(pid, []):
                if ps >= max_steps:
                    break
                if act.action_type == AgentActionType.WAIT:
                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                    nxt_s = min(max_steps, ps + w_st)
                    for st in range(ps + 1, nxt_s + 1):
                        if pc in locked_at[st]:
                            pf = p.max_fuel
                            refuel_events[pid].append((st, pc))
                    ps = nxt_s
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cst = game_map.get_movement_cost(pc)
                    if ps + cst.steps > max_steps or pf < cst.fuel:
                        break
                    ps += cst.steps
                    pf -= cst.fuel
                    pc = act.target_cell_id
                    if pc in locked_at[ps]:
                        pf = p.max_fuel
                        refuel_events[pid].append((ps, pc))
            for st in range(ps + 1, max_steps + 1):
                if pc in locked_at[st]:
                    refuel_events[pid].append((st, pc))
                    break
            if refuel_events[pid]:
                wps, sof = _trace_patrol_with_refuels(
                    game_map, p, patrol_plans.get(pid, []), max_steps, refuel_events[pid]
                )
                trajectories[pid] = wps
                stopped_on_fuel[pid] = sof

    active_r = {r.agent_id for r in refuels}

    while active_r:
        progressed = False
        for r in refuels:
            rid = r.agent_id
            if rid not in active_r or r_step[rid] >= max_steps:
                active_r.discard(rid)
                continue
            candidate_p_ids = [
                p.agent_id
                for p in patrols
                if p.agent_id not in last_serviced_step
                or (
                    max_steps >= 60
                    and trajectories.get(p.agent_id)
                    and trajectories[p.agent_id][-1].rem_fuel <= max(5, int(p.max_fuel * 0.35))
                )
            ]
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
                min_s = (last_serviced_step[pid] + 4) if pid in last_serviced_step else 0
                intercept = find_optimal_waypoint_intercept(
                    game_map=game_map,
                    r_cell=r_cell[rid],
                    r_step=r_step[rid],
                    waypoints=wps,
                    max_steps=max_steps,
                    max_fuel=max_f,
                    min_wp_step=min_s,
                    allow_post_terminal=not stopped_on_fuel[pid],
                )
                if intercept is None and stopped_on_fuel[pid] and pid not in last_serviced_step:
                    intercept = find_optimal_waypoint_intercept(
                        game_map=game_map,
                        r_cell=r_cell[rid],
                        r_step=r_step[rid],
                        waypoints=wps,
                        max_steps=max_steps,
                        max_fuel=max_f,
                        min_wp_step=min_s,
                        allow_post_terminal=True,
                    )
                if intercept is not None:
                    wp, path, arrival_step = intercept
                    end_f = wps[-1].rem_fuel
                    end_s = wps[-1].step
                    crit_lim = max(3, int(max_f * 0.10))
                    stopped_early = (
                        max_steps > 64
                        and end_s + 10 <= max_steps
                        and end_f <= max(5, int(max_f * 0.25))
                    )
                    actual_meet = max(wp.step, arrival_step)
                    if end_f <= crit_lim or stopped_early:
                        tier = 0
                        urg = (actual_meet * 2 + end_f) if max_steps > 64 else (wp.step + end_f * 2)
                    elif wp.rem_fuel <= max(5, int(max_f * 0.35)):
                        tier = 1
                        urg = wp.step * 2 + wp.rem_fuel
                    elif wp.rem_fuel <= int(max_f * 0.75):
                        tier = 2
                        urg = wp.step * 2 + wp.rem_fuel
                    else:
                        tier = 3
                        urg = wp.step * 2 + wp.rem_fuel
                    already_serviced = 1 if pid in last_serviced_step else 0
                    key = (tier, already_serviced, urg, patrol_dict[pid].fuel)
                    if best_key is None or key < best_key:
                        best_key = key
                        best_choice = (pid, wp, path, arrival_step)

            if best_choice is None:
                active_r.discard(rid)
                continue

            # ponytail: when >= 2 tankers are active and a patrol started today already paralyzed
            # (<=10% fuel) and is unreachable in 1 day, reserve the nearest tanker from taking Tier >= 1 detours.
            if len(active_r) >= 2 and best_key is not None and best_key[0] >= 1:
                w = game_map.width
                stranded = [
                    qid
                    for qid in candidate_p_ids
                    if qid not in last_serviced_step
                    and trajectories.get(qid)
                    and patrol_dict[qid].fuel <= max(3, int(patrol_dict[qid].max_fuel * 0.10))
                    and trajectories[qid][-1].rem_fuel <= max(3, int(patrol_dict[qid].max_fuel * 0.10))
                ]
                if stranded:
                    rx, ry = cell_id_to_xy(r_cell[rid], w)
                    hold = False
                    for qid in stranded:
                        q_cell = trajectories[qid][-1].cell_id
                        qx, qy = cell_id_to_xy(q_cell, w)
                        closest_rid = min(
                            active_r,
                            key=lambda orid: hex_distance(*cell_id_to_xy(r_cell[orid], w), qx, qy),
                        )
                        if (
                            closest_rid == rid
                            and hex_distance(rx, ry, qx, qy) > 0
                            and find_shortest_path_a_star(game_map, r_cell[rid], q_cell) is not None
                        ):
                            hold = True
                            break
                    if hold:
                        active_r.discard(rid)
                        continue

            pid, wp, path, arrival_step = best_choice
            refuel_events[pid].append((wp.step, wp.cell_id))
            refuel_events[pid].sort()
            last_serviced_step[pid] = wp.step
            wps_new, sof_new = _trace_patrol_with_refuels(
                game_map, patrol_dict[pid], patrol_plans.get(pid, []), max_steps, refuel_events[pid]
            )
            trajectories[pid] = wps_new
            stopped_on_fuel[pid] = sof_new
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
            # Prefer advancing toward the most depleted unserviced or re-depleted patrol for tomorrow morning
            unserviced = [
                p.agent_id
                for p in patrols
                if p.agent_id not in staged_targets
                and trajectories.get(p.agent_id)
                and (
                    (p.agent_id not in last_serviced_step and trajectories[p.agent_id][-1].rem_fuel <= int(p.max_fuel * 0.65))
                    or trajectories[p.agent_id][-1].rem_fuel <= int(p.max_fuel * 0.5)
                )
            ]
            unserviced.sort(
                key=lambda pid: (
                    trajectories[pid][-1].rem_fuel,
                    1 if pid in last_serviced_step else 0,
                    patrol_dict[pid].fuel,
                )
            )
            for target_pid in unserviced:
                fallback_target = trajectories[target_pid][-1].cell_id
                if fallback_target == curr_r_cell:
                    staged_targets.add(target_pid)
                    break
                path = find_shortest_path_a_star(game_map, curr_r_cell, fallback_target)
                if path and len(path) > 1:
                    staged_targets.add(target_pid)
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
                    break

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
                    curr_r_cell = curr

        # ponytail: never leave a tanker idling for 6+ steps on a ROAD cell (adds +1 stay/tick -> self-jamming),
        # unless a patrol is still en route to curr_r_cell or needs t=1 same-cell refuel tomorrow.
        if (
            max_steps > 64
            and max_steps - curr_r_step >= 6
            and game_map.terrain_grid[curr_r_cell] == TerrainType.ROAD
            and not any(
                trajectories.get(p.agent_id)
                and trajectories[p.agent_id][-1].cell_id == curr_r_cell
                and (trajectories[p.agent_id][-1].step > curr_r_step or trajectories[p.agent_id][-1].rem_fuel < p.max_fuel)
                for p in patrols
            )
        ):
            rcst = game_map.get_movement_cost(curr_r_cell)
            if curr_r_step + rcst.steps <= max_steps:
                plain_nbs = [
                    nb for nb in game_map.get_neighbors(curr_r_cell)
                    if game_map.terrain_grid[nb] == TerrainType.PLAIN
                ]
                if plain_nbs:
                    actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=plain_nbs[0]))
                    curr_r_step += rcst.steps
                    curr_r_cell = plain_nbs[0]

        if not actions:
            actions.append(AgentAction(AgentActionType.WAIT, None, wait_steps=1))

    return refuel_plans
