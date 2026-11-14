import heapq
from typing import Optional, Set, List, Dict, Tuple
from core.map import GameMap, UdonSpot
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.coordinates import cell_id_to_xy, hex_distance
from core.terrain import TerrainType, RoadState, get_terrain_cost
from solver.pathfinding import find_shortest_path_a_star
from solver.dynamic_intercept_planner import plan_dynamic_intercepts


def _multi_source_steps(game_map: GameMap, sources: List[int], all_roads_jammed: bool) -> List[float]:
    """Multi-source Dijkstra on steps, origin-cell cost rule (cost paid when leaving a cell)."""
    jam_steps = get_terrain_cost(TerrainType.ROAD, RoadState.JAM).steps
    dist = [float("inf")] * (game_map.width * game_map.height)
    pq = []
    for s in set(sources):
        dist[s] = 0
        pq.append((0, s))
    heapq.heapify(pq)
    while pq:
        d, u = heapq.heappop(pq)
        if d > dist[u]:
            continue
        if all_roads_jammed and game_map.terrain_grid[u] == TerrainType.ROAD:
            step = jam_steps
        else:
            step = game_map.get_movement_cost(u).steps
        nd = d + step
        for v in game_map.get_neighbors(u):
            if game_map.terrain_grid[v] != TerrainType.POND and nd < dist[v]:
                dist[v] = nd
                heapq.heappush(pq, (nd, v))
    return dist


def road_deferral_delta(game_map: GameMap, sources: List[int]) -> Dict[int, int]:
    """
    Per spot cell: how many more steps it costs to reach if every road were jammed.
    ponytail: "all roads JAM" is a pessimistic proxy and distance is to the nearest patrol,
    not the assigned one. Upgrade path: predict per-cell traffic from the stop-averaging
    formula; per-patrol passes if measurements show misassignment.
    """
    if not sources or TerrainType.ROAD not in game_map.terrain_grid:
        return {}
    now = _multi_source_steps(game_map, sources, False)
    jam = _multi_source_steps(game_map, sources, True)
    inf = float("inf")
    return {c: int(jam[c] - now[c]) for c in game_map.spots if now[c] != inf and jam[c] != inf}


def plan_multi_flying_rendezvous(
    game_map: GameMap,
    refuels: list[AgentState],
    patrols: list[AgentState],
    max_steps: int,
    all_collected_chains: Optional[Set[int]] = None,
    current_day: int = 1,
    match_days: int = 1,
    max_stops_per_patrol: Optional[int] = None,
    chain_radius: Optional[int] = None,
) -> dict[int, list[AgentAction]]:
    """
    Weapon 1 Multi-Fleet Extension with Multi-Stop Chained VRP & Space-Time Intercept:
    High-performance multi-stop forward hunting trajectories for all patrol cars (< 1ms).
    Supports multi-patrol harvesting on high-stock spots (current_stock > 1) and
    post-refuel continuation when a refuel car intercepts a low-fuel patrol mid-day.
    """
    w, h = game_map.width, game_map.height
    all_agent_plans: Dict[int, List[AgentAction]] = {a.agent_id: [] for a in patrols + refuels}

    # Track team-wide visited chains and remaining stock per spot today
    team_daily_chains: Set[int] = set()
    team_claimed_spots: Set[int] = set()
    remaining_stock: Dict[int, int] = {
        s.spot_id: s.current_stock for s in game_map.spots.values()
    }
    for p in patrols:
        team_daily_chains.update(p.daily_collected_chains)
        team_claimed_spots.update(p.daily_collected_spots)

    # Memoized path cache for this planning step
    path_cache: Dict[Tuple[int, int, int], Optional[List[int]]] = {}
    patrol_end_state: Dict[int, Tuple[int, int, int, Set[int], int]] = {}

    # Multi-day terrain lookahead (spec Part 2): road-dependent new-chain spots get more
    # expensive on later days (roads jam, plains don't), so take them early.
    lookahead_on = all_collected_chains is not None and 1 <= current_day < match_days
    try:
        deferral = road_deferral_delta(game_map, [p.cell_id for p in patrols]) if lookahead_on else {}
    except Exception:
        deferral = {}  # spec: any lookahead failure falls back to the current scoring
    day_weight = (match_days - current_day) / (match_days - 1) if lookahead_on else 0.0

    def hunt_spots_from(
        p: AgentState,
        start_cell: int,
        start_fuel: int,
        start_step: int,
        visited_spots_this_day: Set[int],
        stops_count: int,
        chain_radius: Optional[int] = None,
        stop_limit: Optional[int] = None,
        allow_team_revisit: bool = False,
    ) -> Tuple[List[AgentAction], int, int, int, int]:
        actions: List[AgentAction] = []
        curr_cell = start_cell
        curr_fuel = start_fuel
        curr_step = start_step
        eff_limit = stop_limit if stop_limit is not None else max_stops_per_patrol
        if allow_team_revisit:
            if 1 <= current_day < match_days:
                reserve_fuel = (
                    min(p.max_fuel // 3, max(4, min(16, int(p.max_fuel * 0.12))))
                    if refuels
                    else min(p.max_fuel // 2, max(6, int(p.max_fuel * 0.20)))
                )
            else:
                reserve_fuel = 0
        else:
            reserve_fuel = (
                int(p.max_fuel * 0.35)
                if (1 <= current_day < match_days and p.max_fuel >= 20 and start_fuel >= int(p.max_fuel * 0.50))
                else 0
            )

        while curr_step < max_steps and curr_fuel > 0:
            origin_cost = game_map.get_movement_cost(curr_cell)
            if curr_step + origin_cost.steps > max_steps or curr_fuel < origin_cost.fuel:
                break
            if eff_limit is not None and stops_count >= eff_limit:
                break
            cx, cy = cell_id_to_xy(curr_cell, w)
            candidates = []
            active_spots_count = sum(1 for sp in game_map.spots.values() if sp.current_stock > 0)
            allow_shared_spot = active_spots_count < len(patrols)

            for s in game_map.spots.values():
                rem_s = remaining_stock.get(s.spot_id, 0)
                if rem_s <= 0 or s.spot_id in visited_spots_this_day:
                    continue
                if not allow_team_revisit and s.spot_id in team_claimed_spots and (not allow_shared_spot or stops_count >= 1):
                    continue

                sx, sy = cell_id_to_xy(s.cell_id, w)
                d = hex_distance(cx, cy, sx, sy)
                if stops_count >= 1 and chain_radius is not None and d > chain_radius:
                    continue
                if curr_step + d > max_steps or d > curr_fuel:
                    continue

                is_all_time = (
                    1
                    if (
                        all_collected_chains is not None
                        and s.chain_id not in all_collected_chains
                        and s.chain_id not in team_daily_chains
                    )
                    else 0
                )
                is_team = 1 if s.chain_id not in team_daily_chains else 0
                if not is_all_time and not is_team and curr_fuel - d < reserve_fuel:
                    continue
                is_unclaimed = 1 if s.spot_id not in team_claimed_spots else 0
                is_p_daily = 1 if s.chain_id not in p.daily_collected_chains else 0

                # Cap 1500 < 2000 (is_unclaimed gap): only reorders spots within the same tier.
                look_cap = 400.0 if (len(patrols) > 1 and max_steps <= 64) else 1500.0
                lookahead_bonus = (
                    min(look_cap, 40.0 * deferral.get(s.cell_id, 0) * day_weight) if is_all_time else 0.0
                )
                h_score = (
                    (10000.0 * is_all_time)
                    + (5000.0 * is_team)
                    + (2000.0 * is_unclaimed)
                    + (1000.0 * is_p_daily)
                    + (50.0 * rem_s)
                    - (d * 50.0)
                    + lookahead_bonus
                )
                candidates.append((h_score, d, s))

            if not candidates:
                break

            candidates.sort(key=lambda x: (-x[0], x[1]))

            best_spot = None
            best_path = None
            best_steps = 0
            best_fuel = 0

            # Evaluate top candidate spots via A* (plus closest-distance fallback if top_k fail)
            top_k = 4 if stops_count == 0 else 2
            eval_list = list(candidates[:top_k])
            if len(candidates) > top_k:
                closest_rest = min(candidates[top_k:], key=lambda x: x[1])
                eval_list.append(closest_rest)

            for _, d, s in eval_list:
                pair_key = (curr_cell, s.cell_id, curr_fuel)
                rem_steps = max_steps - curr_step
                fw = (
                    1.6
                    if (max_steps > 64 and rem_steps > int(curr_fuel * 0.58))
                    else (2.0 if rem_steps > curr_fuel else 0.0)
                )
                pair_key = (curr_cell, s.cell_id, rem_steps, curr_fuel, fw)
                if pair_key not in path_cache:
                    path_cache[pair_key] = find_shortest_path_a_star(
                        game_map,
                        curr_cell,
                        s.cell_id,
                        max_steps=rem_steps,
                        max_fuel=curr_fuel,
                        fuel_weight=fw,
                    )
                path = path_cache[pair_key]
                if not path or len(path) <= 1:
                    continue

                p_steps = sum(game_map.get_movement_cost(c).steps for c in path[:-1])
                p_fuel = sum(game_map.get_movement_cost(c).fuel for c in path[:-1])
                is_new_chain = s.chain_id not in team_daily_chains or (
                    all_collected_chains is not None and s.chain_id not in all_collected_chains
                )
                if not is_new_chain and curr_fuel - p_fuel < reserve_fuel:
                    continue

                if curr_step + p_steps <= max_steps and p_fuel <= curr_fuel:
                    best_spot = s
                    best_path = path
                    best_steps = p_steps
                    best_fuel = p_fuel
                    break

            if best_spot is not None and best_path is not None:
                for c in best_path[1:]:
                    cost = game_map.get_movement_cost(curr_cell)
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c))
                    curr_step += cost.steps
                    curr_cell = c

                curr_fuel -= best_fuel
                visited_spots_this_day.add(best_spot.spot_id)
                team_claimed_spots.add(best_spot.spot_id)
                team_daily_chains.add(best_spot.chain_id)
                remaining_stock[best_spot.spot_id] = max(0, remaining_stock.get(best_spot.spot_id, 1) - 1)
                stops_count += 1
            else:
                break

        return actions, curr_cell, curr_fuel, curr_step, stops_count

    # 1. Multi-Stop Chained Hunting for Patrols (Pass 1: 1st spot per patrol; Pass 2: chain continuation)
    init_radius = (
        chain_radius
        if chain_radius is not None
        else (4 if (len(patrols) > 1 and current_day < match_days) else None)
    )
    first_cap = 1 if max_stops_per_patrol is None else min(1, max_stops_per_patrol)
    for p in sorted(patrols, key=lambda x: x.agent_id):
        visited_spots_this_day: Set[int] = set(p.daily_collected_spots)
        init_acts: List[AgentAction] = []
        init_step = 0
        s0 = game_map.spots.get(p.cell_id)
        if s0 is not None and s0.spot_id not in visited_spots_this_day and remaining_stock.get(s0.spot_id, 0) > 0:
            s0_steps = game_map.get_movement_cost(p.cell_id).steps
            if s0_steps >= 2:
                visited_spots_this_day.add(s0.spot_id)
                team_claimed_spots.add(s0.spot_id)
                team_daily_chains.add(s0.chain_id)
                remaining_stock[s0.spot_id] = max(0, remaining_stock.get(s0.spot_id, 1) - 1)
            elif s0_steps == 1 and max_steps >= 1 and p.fuel <= max(3, int(p.max_fuel * 0.25)):
                init_acts.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))
                init_step = 1
                visited_spots_this_day.add(s0.spot_id)
                team_claimed_spots.add(s0.spot_id)
                team_daily_chains.add(s0.chain_id)
                remaining_stock[s0.spot_id] = max(0, remaining_stock.get(s0.spot_id, 1) - 1)
        actions, end_cell, end_fuel, end_step, stops_count = hunt_spots_from(
            p, p.cell_id, p.fuel, init_step, visited_spots_this_day, 0,
            chain_radius=init_radius, stop_limit=first_cap,
        )
        all_agent_plans[p.agent_id] = init_acts + actions
        patrol_end_state[p.agent_id] = (end_cell, end_fuel, end_step, visited_spots_this_day, stops_count)

    if max_stops_per_patrol is None or max_stops_per_patrol > 1:
        for p in patrols:
            end_cell, end_fuel, end_step, visited_spots_this_day, stops_count = patrol_end_state[p.agent_id]
            if stops_count >= 1:
                more_actions, end_cell, end_fuel, end_step, stops_count = hunt_spots_from(
                    p, end_cell, end_fuel, end_step, visited_spots_this_day, stops_count,
                    chain_radius=init_radius, stop_limit=max_stops_per_patrol,
                )
                if more_actions:
                    all_agent_plans[p.agent_id].extend(more_actions)
                    patrol_end_state[p.agent_id] = (end_cell, end_fuel, end_step, visited_spots_this_day, stops_count)

    # Pass 3: Multi-patrol stock sweep for high-servings tie-breaker on remaining stock > 0
    strict_short_conserve = (
        1 <= current_day < match_days
        and max_steps <= 64
        and len(game_map.spots) >= 10
        and bool(patrols)
        and all(p.max_fuel <= 120 for p in patrols)
    )
    if max_stops_per_patrol is None and not strict_short_conserve:
        for p in patrols:
            end_cell, end_fuel, end_step, visited_spots_this_day, stops_count = patrol_end_state[p.agent_id]
            sweep_actions, end_cell, end_fuel, end_step, stops_count = hunt_spots_from(
                p, end_cell, end_fuel, end_step, visited_spots_this_day, stops_count,
                chain_radius=None, stop_limit=None, allow_team_revisit=True,
            )
            if sweep_actions:
                all_agent_plans[p.agent_id].extend(sweep_actions)
                patrol_end_state[p.agent_id] = (end_cell, end_fuel, end_step, visited_spots_this_day, stops_count)

    for p in patrols:
        if not all_agent_plans[p.agent_id]:
            all_agent_plans[p.agent_id].append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))
            end_cell, end_fuel, _, visited_spots_this_day, stops_count = patrol_end_state[p.agent_id]
            patrol_end_state[p.agent_id] = (end_cell, end_fuel, 1, visited_spots_this_day, stops_count)

    # 2. Refuel fleet coordination & Multi-Round Post-Intercept Continuation
    if not refuels:
        return all_agent_plans

    def _build_tanker_at(r_plans: Dict[int, List[AgentAction]]) -> List[Set[int]]:
        t_at: List[Set[int]] = [set() for _ in range(max_steps + 1)]
        for r in refuels:
            rc = r.cell_id
            rs = 0
            t_at[0].add(rc)
            for act in r_plans.get(r.agent_id, []):
                if rs >= max_steps:
                    break
                if act.action_type == AgentActionType.WAIT:
                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                    nxt_s = min(max_steps, rs + w_st)
                    for st in range(rs + 1, nxt_s + 1):
                        t_at[st].add(rc)
                    rs = nxt_s
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cst = game_map.get_movement_cost(rc).steps
                    if rs + cst > max_steps:
                        break
                    for st in range(rs + 1, rs + cst):
                        t_at[st].add(rc)
                    rc = act.target_cell_id
                    rs += cst
                    t_at[rs].add(rc)
            for st in range(rs + 1, max_steps + 1):
                t_at[st].add(rc)
        return t_at

    def _plans_fuel_valid(t_at: List[Set[int]]) -> bool:
        for p in patrols:
            pc, ps, pf = p.cell_id, 0, p.fuel
            for act in all_agent_plans.get(p.agent_id, []):
                if ps >= max_steps:
                    break
                if act.action_type == AgentActionType.WAIT:
                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                    nxt_s = min(max_steps, ps + w_st)
                    for st in range(ps + 1, nxt_s + 1):
                        if pc in t_at[st]:
                            pf = p.max_fuel
                    ps = nxt_s
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cst = game_map.get_movement_cost(pc)
                    if ps + cst.steps > max_steps:
                        break
                    if pf < cst.fuel:
                        return False
                    ps += cst.steps
                    pf -= cst.fuel
                    pc = act.target_cell_id
                    if pc in t_at[ps]:
                        pf = p.max_fuel
        return True

    max_rounds = 3 if max_steps >= 60 else 1
    prev_refuel_step: Dict[int, int] = {p.agent_id: 0 for p in patrols}
    refuel_plans = plan_dynamic_intercepts(
        game_map=game_map,
        refuels=refuels,
        patrols=patrols,
        patrol_plans=all_agent_plans,
        max_steps=max_steps,
    )
    all_agent_plans.update(refuel_plans)

    for _ in range(max_rounds):
        low_fuel_patrols = [
            p
            for p in patrols
            if patrol_end_state[p.agent_id][1] <= max(2, int(p.max_fuel * 0.65))
            and patrol_end_state[p.agent_id][2] + 2 <= max_steps
        ]
        if not low_fuel_patrols:
            break

        tanker_at = _build_tanker_at(refuel_plans)
        any_extended = False

        for p in low_fuel_patrols:
            end_cell, end_fuel, end_step, visited_spots_this_day, stops_count = patrol_end_state[p.agent_id]
            if max_stops_per_patrol is not None and stops_count >= max_stops_per_patrol:
                continue

            pc, ps, pf = p.cell_id, 0, p.fuel
            last_ref_s = 0
            for act in all_agent_plans.get(p.agent_id, []):
                if ps >= max_steps:
                    break
                if act.action_type == AgentActionType.WAIT:
                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                    nxt_s = min(max_steps, ps + w_st)
                    for st in range(ps + 1, nxt_s + 1):
                        if pc in tanker_at[st]:
                            pf = p.max_fuel
                            last_ref_s = st
                    ps = nxt_s
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cst = game_map.get_movement_cost(pc)
                    if ps + cst.steps > max_steps or pf < cst.fuel:
                        break
                    ps += cst.steps
                    pf -= cst.fuel
                    pc = act.target_cell_id
                    if pc in tanker_at[ps]:
                        pf = p.max_fuel
                        last_ref_s = ps

            prev_rs = prev_refuel_step[p.agent_id]
            meet_step: Optional[int] = None
            cont_fuel = pf
            refuel_marker = prev_rs

            if last_ref_s > prev_rs and pf >= 2:
                meet_step = end_step
                cont_fuel = pf
                refuel_marker = last_ref_s
            else:
                for st in range(max(1, end_step, prev_rs + 1), max_steps + 1):
                    if end_cell in tanker_at[st]:
                        meet_step = st
                        cont_fuel = p.max_fuel
                        refuel_marker = st
                        break
                if meet_step is None and last_ref_s > prev_rs and pf > end_fuel:
                    meet_step = end_step
                    cont_fuel = pf
                    refuel_marker = last_ref_s

            if meet_step is not None and meet_step + 2 <= max_steps:
                cont_acts, new_cell, new_fuel, new_step, new_stops = hunt_spots_from(
                    p,
                    end_cell,
                    cont_fuel,
                    meet_step,
                    visited_spots_this_day,
                    stops_count,
                    chain_radius=chain_radius,
                    stop_limit=max_stops_per_patrol,
                    allow_team_revisit=False,
                )
                if max_stops_per_patrol is None and new_step < max_steps and new_fuel > 0:
                    sweep_acts, new_cell, new_fuel, new_step, new_stops = hunt_spots_from(
                        p,
                        new_cell,
                        new_fuel,
                        new_step,
                        visited_spots_this_day,
                        new_stops,
                        chain_radius=None,
                        stop_limit=None,
                        allow_team_revisit=True,
                    )
                    if sweep_acts:
                        cont_acts.extend(sweep_acts)
                if cont_acts:
                    if meet_step > end_step:
                        all_agent_plans[p.agent_id].append(
                            AgentAction(action_type=AgentActionType.WAIT, wait_steps=meet_step - end_step)
                        )
                    all_agent_plans[p.agent_id].extend(cont_acts)
                    patrol_end_state[p.agent_id] = (new_cell, new_fuel, new_step, visited_spots_this_day, new_stops)
                    prev_refuel_step[p.agent_id] = refuel_marker
                    any_extended = True

        if not any_extended:
            break

        cand_refuel_plans = plan_dynamic_intercepts(
            game_map=game_map,
            refuels=refuels,
            patrols=patrols,
            patrol_plans=all_agent_plans,
            max_steps=max_steps,
        )
        if _plans_fuel_valid(_build_tanker_at(cand_refuel_plans)):
            refuel_plans = cand_refuel_plans
            all_agent_plans.update(refuel_plans)
        else:
            break

    return all_agent_plans
