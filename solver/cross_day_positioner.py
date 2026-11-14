"""
Cross-Day Lookahead & Fleet Positioning Engine for HEXUDON.
Converts end-of-day idle steps into strategic multi-day advantages:
- Days 1..N-1: Forward staging toward next day's target chain centroid,
  coupled with proactive refueling rendezvous when terminal fuel is low.
- Final Day (Day N): Greedy multi-spot stock scavenging to maximize Criterion 3 (Total Udons).
"""

from dataclasses import dataclass, field
from typing import Dict, List, Set, Tuple, Optional
from core.map import GameMap, UdonSpot
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from core.coordinates import HexCoord, cell_id_to_xy, offset_to_cube, cube_to_offset, hex_distance, get_neighbors
from core.terrain import TerrainType
from core.match_cache import PreFlightValidator
from solver.pathfinding import find_shortest_path_a_star


@dataclass
class AgentTerminalState:
    end_cell: int
    rem_fuel: int
    used_steps: int
    rem_steps: int
    visited_spots: Set[int] = field(default_factory=set)
    pre_wait_steps: int = 0


class CrossDayPositioner:
    """
    Post-processing fleet trajectory extender that utilizes remaining step budget
    at the end of each day without mutating or degrading the primary solver's plan.
    """

    @staticmethod
    def _simulate_agent_trajectory(
        game_map: GameMap,
        agent: AgentState,
        actions: List[AgentAction],
        max_steps: int,
    ) -> AgentTerminalState:
        curr_cell = agent.cell_id
        curr_fuel = agent.fuel
        used_steps = 0
        visited_spots = set(agent.daily_collected_spots)

        for act in actions:
            if used_steps >= max_steps:
                break
            if act.action_type == AgentActionType.WAIT:
                w = act.wait_steps if act.wait_steps and act.wait_steps > 0 else 1
                if used_steps + w > max_steps:
                    break
                used_steps += w
            elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                cost = game_map.get_movement_cost(curr_cell)
                if used_steps + cost.steps > max_steps:
                    break
                if agent.agent_type == AgentType.PATROL and curr_fuel < cost.fuel:
                    break
                used_steps += cost.steps
                if agent.agent_type == AgentType.PATROL:
                    curr_fuel -= cost.fuel
                curr_cell = act.target_cell_id
                if curr_cell in game_map.spots:
                    visited_spots.add(game_map.spots[curr_cell].spot_id)

        return AgentTerminalState(
            end_cell=curr_cell,
            rem_fuel=curr_fuel,
            used_steps=used_steps,
            rem_steps=max(0, max_steps - used_steps),
            visited_spots=visited_spots,
        )

    @staticmethod
    def _simulate_fleet_terminal_states(
        game_map: GameMap,
        agents: Dict[int, AgentState],
        base_plans: Dict[int, List[AgentAction]],
        max_steps: int,
    ) -> Dict[int, AgentTerminalState]:
        """
        Simulates all fleet agents in lockstep across t=0..max_steps so mid-day co-location
        refueling is accurately reflected in terminal fuel and step counts.
        """
        fleet_st = {
            aid: {
                "cell_id": a.cell_id,
                "fuel": a.fuel,
                "max_fuel": a.max_fuel,
                "agent_type": a.agent_type,
                "busy_until": 0,
                "pending_target": None,
                "act_idx": 0,
                "used_steps": 0,
                "raw_used_steps": 0,
                "visited_spots": set(a.daily_collected_spots),
            }
            for aid, a in agents.items()
        }
        refuel_sts = [st for st in fleet_st.values() if st["agent_type"] == AgentType.REFUEL]
        patrol_sts = [st for st in fleet_st.values() if st["agent_type"] == AgentType.PATROL]

        for t in range(max_steps + 1):
            for st in fleet_st.values():
                if st["pending_target"] is not None and st["busy_until"] <= t:
                    st["cell_id"] = st["pending_target"]
                    st["pending_target"] = None
                    if st["cell_id"] in game_map.spots:
                        st["visited_spots"].add(game_map.spots[st["cell_id"]].spot_id)

            if t > 0 and refuel_sts:
                r_cells = {st["cell_id"] for st in refuel_sts}
                for st in patrol_sts:
                    if st["cell_id"] in r_cells:
                        if st["fuel"] < st["max_fuel"] and t > st["used_steps"]:
                            st["used_steps"] = t
                        st["fuel"] = st["max_fuel"]

            if t == max_steps:
                break

            for aid, st in fleet_st.items():
                acts = base_plans.get(aid, [])
                if st["act_idx"] < len(acts) and st["busy_until"] <= t:
                    act = acts[st["act_idx"]]
                    st["act_idx"] += 1
                    if act.action_type == AgentActionType.WAIT:
                        w = act.wait_steps if act.wait_steps and act.wait_steps > 0 else 1
                        if t + w <= max_steps:
                            st["busy_until"] = t + w
                            st["used_steps"] = t + w
                            st["raw_used_steps"] = t + w
                    elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                        cost = game_map.get_movement_cost(st["cell_id"])
                        if t + cost.steps <= max_steps and (
                            st["agent_type"] != AgentType.PATROL or st["fuel"] >= cost.fuel
                        ):
                            if st["agent_type"] == AgentType.PATROL:
                                st["fuel"] -= cost.fuel
                            st["pending_target"] = act.target_cell_id
                            st["busy_until"] = t + cost.steps
                            st["used_steps"] = t + cost.steps
                            st["raw_used_steps"] = t + cost.steps

        return {
            aid: AgentTerminalState(
                end_cell=st["cell_id"],
                rem_fuel=st["fuel"],
                used_steps=st["used_steps"],
                rem_steps=max(0, max_steps - st["used_steps"]),
                visited_spots=st["visited_spots"],
                pre_wait_steps=max(0, st["used_steps"] - st["raw_used_steps"]),
            )
            for aid, st in fleet_st.items()
        }

    @staticmethod
    def _cluster_patrols_to_refuels(
        game_map: GameMap,
        patrol_terms: Dict[int, AgentTerminalState],
        refuel_terms: Dict[int, AgentTerminalState],
    ) -> Dict[int, List[int]]:
        """
        Assigns each Patrol car to its nearest Refuel car in hex distance
        to prevent cross-map tanker zig-zagging.
        """
        if not refuel_terms:
            return {}
        w = game_map.width
        clusters: Dict[int, List[int]] = {rid: [] for rid in refuel_terms}

        for pid, p_term in patrol_terms.items():
            px, py = cell_id_to_xy(p_term.end_cell, w)
            best_rid = None
            best_dist = 999999
            for rid, r_term in refuel_terms.items():
                rx, ry = cell_id_to_xy(r_term.end_cell, w)
                d = hex_distance(px, py, rx, ry)
                if d < best_dist:
                    best_dist = d
                    best_rid = rid
            if best_rid is not None:
                clusters[best_rid].append(pid)

        return clusters

    @staticmethod
    def _plan_refuel_rendezvous(
        game_map: GameMap,
        p_term: AgentTerminalState,
        r_term: AgentTerminalState,
        max_steps: int = 30,
    ) -> Tuple[List[AgentAction], List[AgentAction]]:
        """
        Plans a mutual rendezvous between a low-fuel Patrol car and its assigned Refuel car
        so they end the day co-located (triggering automatic refueling for the next day).
        """
        if p_term.end_cell == r_term.end_cell:
            return [], []

        w = game_map.width
        px, py = cell_id_to_xy(p_term.end_cell, w)
        rx, ry = cell_id_to_xy(r_term.end_cell, w)
        dist = hex_distance(px, py, rx, ry)

        # Case 1: Refuel car moves directly to Patrol's end cell while Patrol waits or makes 1 step
        if r_term.rem_steps >= dist:
            r_path = find_shortest_path_a_star(
                game_map, r_term.end_cell, p_term.end_cell, max_steps=r_term.rem_steps
            )
            if r_path and len(r_path) > 1:
                r_steps = sum(game_map.get_movement_cost(c).steps for c in r_path[:-1])
                if r_steps <= r_term.rem_steps:
                    r_actions = [
                        AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c)
                        for c in r_path[1:]
                    ]
                    return [], r_actions

        # Case 2: Meet at an intermediate cell along the shortest path between Patrol and Refuel
        full_path = find_shortest_path_a_star(game_map, p_term.end_cell, r_term.end_cell)
        if not full_path or len(full_path) <= 1:
            return [], []

        p_curr = p_term.end_cell
        p_fuel = p_term.rem_fuel
        p_rem_steps = p_term.rem_steps
        p_actions: List[AgentAction] = []

        for idx in range(1, len(full_path)):
            next_c = full_path[idx]
            cost = game_map.get_movement_cost(p_curr)
            if p_rem_steps < cost.steps or p_fuel < cost.fuel:
                break
            p_rem_steps -= cost.steps
            p_fuel -= cost.fuel
            p_curr = next_c
            p_actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_c))

            # Check if Refuel can reach p_curr within r_term.rem_steps
            r_subpath = full_path[idx:][::-1]  # From r_term.end_cell to p_curr
            r_steps = sum(game_map.get_movement_cost(c).steps for c in r_subpath[:-1])
            if r_steps <= r_term.rem_steps:
                r_actions = [
                    AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c)
                    for c in r_subpath[1:]
                ]
                return p_actions, r_actions

        return [], []

    @staticmethod
    def _plan_forward_staging(
        game_map: GameMap,
        p_term: AgentTerminalState,
        next_day_chains: Set[int],
        max_fuel: int = 12,
        reserve_ratio: float = 0.40,
    ) -> List[AgentAction]:
        """
        Moves Patrol car with remaining steps/fuel toward the closest unvisited spot
        belonging to next_day_chains, keeping a safety reserve of >= reserve_ratio * max_fuel.
        """
        reserve_fuel = max(2, int(max_fuel * reserve_ratio)) if max_fuel >= 20 else 2
        if p_term.rem_steps < 2 or p_term.rem_fuel <= reserve_fuel:
            return []

        w = game_map.width
        px, py = cell_id_to_xy(p_term.end_cell, w)

        # Stock refills to max_stock at the start of every day (official rules),
        # so today's current_stock and visited spots do not matter for tomorrow.
        target_spots = [
            s for s in game_map.spots.values()
            if s.max_stock > 0 and s.chain_id in next_day_chains
        ]
        if not target_spots:
            target_spots = [s for s in game_map.spots.values() if s.max_stock > 0]
        if not target_spots:
            return []

        # Pick closest target spot by hex distance
        reachable_spots = []
        for s in target_spots:
            sx, sy = cell_id_to_xy(s.cell_id, w)
            d = hex_distance(px, py, sx, sy)
            if d > 0:
                reachable_spots.append((d, s))

        if not reachable_spots:
            return []

        reachable_spots.sort(key=lambda item: item[0])

        best_path = None
        for d, spot in reachable_spots[:1]:
            path = find_shortest_path_a_star(
                game_map, p_term.end_cell, spot.cell_id, max_steps=p_term.rem_steps
            )
            if path and len(path) > 1:
                best_path = path
                break

        if not best_path:
            # Partial path toward closest spot even if full spot is beyond rem_steps
            _, closest_spot = reachable_spots[0]
            best_path = find_shortest_path_a_star(game_map, p_term.end_cell, closest_spot.cell_id)

        if not best_path or len(best_path) <= 1:
            return []

        actions: List[AgentAction] = []
        curr_cell = p_term.end_cell
        rem_steps = p_term.rem_steps
        rem_fuel = p_term.rem_fuel

        for next_c in best_path[1:]:
            cost = game_map.get_movement_cost(curr_cell)
            if rem_steps < cost.steps or (rem_fuel - cost.fuel) < reserve_fuel:
                break
            rem_steps -= cost.steps
            rem_fuel -= cost.fuel
            curr_cell = next_c
            actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_c))

        from core.terrain import RoadState
        while (
            actions
            and curr_cell != best_path[-1]
            and game_map.terrain_grid[curr_cell] == TerrainType.ROAD
            and game_map.road_states.get(curr_cell, RoadState.SMOOTH) in (RoadState.CONGESTED, RoadState.JAM)
        ):
            actions.pop()
            curr_cell = best_path[len(actions)]

        return actions

    @staticmethod
    def _compute_hex_centroid_cell(
        game_map: GameMap,
        cell_ids: List[int],
    ) -> Optional[int]:
        """
        Computes the rounded cube-coordinate centroid of a set of cells,
        anchoring to the central Udon spot (1-median among spots) or nearest passable cell.
        """
        if not cell_ids:
            return None
        w, h = game_map.width, game_map.height
        if game_map.spots:
            return min(
                game_map.spots.keys(),
                key=lambda sc: sum(hex_distance(*cell_id_to_xy(sc, w), *cell_id_to_xy(p, w)) for p in cell_ids),
            )
        total_q, total_r, total_s = 0.0, 0.0, 0.0
        for cid in cell_ids:
            x, y = cell_id_to_xy(cid, w)
            c = offset_to_cube(x, y)
            total_q += c.q
            total_r += c.r
            total_s += c.s

        n = len(cell_ids)
        avg_q = total_q / n
        avg_r = total_r / n
        avg_s = total_s / n

        def cube_round(fq: float, fr: float, fs: float) -> Tuple[int, int, int]:
            q = round(fq)
            r = round(fr)
            s = round(fs)
            q_diff = abs(q - fq)
            r_diff = abs(r - fr)
            s_diff = abs(s - fs)
            if q_diff > r_diff and q_diff > s_diff:
                q = -r - s
            elif r_diff > s_diff:
                r = -q - s
            else:
                s = -q - r
            return int(q), int(r), int(s)

        rq, rr, rs = cube_round(avg_q, avg_r, avg_s)
        cx, cy = cube_to_offset(HexCoord(rq, rr, rs))
        cx = max(0, min(w - 1, cx))
        cy = max(0, min(h - 1, cy))
        center_cid = cy * w + cx

        if game_map.terrain_grid[center_cid] != TerrainType.POND:
            return center_cid

        # BFS to nearest passable cell
        visited = {center_cid}
        queue = [center_cid]
        while queue:
            curr = queue.pop(0)
            if game_map.terrain_grid[curr] != TerrainType.POND:
                return curr
            ux, uy = cell_id_to_xy(curr, w)
            for nx, ny in get_neighbors(ux, uy, w, h):
                nid = ny * w + nx
                if nid not in visited:
                    visited.add(nid)
                    queue.append(nid)
        return None

    @staticmethod
    def _plan_refuel_centroid_follow(
        game_map: GameMap,
        r_term: AgentTerminalState,
        target_cell: int,
    ) -> List[AgentAction]:
        if r_term.rem_steps < 1 or r_term.end_cell == target_cell:
            return []

        path = find_shortest_path_a_star(game_map, r_term.end_cell, target_cell)
        if not path or len(path) <= 1:
            return []

        actions: List[AgentAction] = []
        curr_cell = r_term.end_cell
        rem_steps = r_term.rem_steps

        for next_c in path[1:]:
            cost = game_map.get_movement_cost(curr_cell)
            if rem_steps < cost.steps:
                break
            rem_steps -= cost.steps
            curr_cell = next_c
            actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_c))

        return actions

    @staticmethod
    def _plan_final_day_scavenger(
        game_map: GameMap,
        p_term: AgentTerminalState,
        remaining_stock: Optional[Dict[int, int]] = None,
        min_keep_fuel: int = 0,
    ) -> List[AgentAction]:
        """
        Greedy stock scavenger: Uses remaining steps and fuel above min_keep_fuel
        to harvest any remaining udon stock.
        """
        avail_fuel = p_term.rem_fuel - min_keep_fuel
        if p_term.rem_steps < 1 or avail_fuel < 1:
            return []

        w = game_map.width
        curr_cell = p_term.end_cell
        curr_fuel = avail_fuel
        used_steps = 0
        actions: List[AgentAction] = []
        visited_spots = set(p_term.visited_spots)

        while (p_term.rem_steps - used_steps) >= 1 and curr_fuel >= 1:
            candidate_spots = [
                s for s in game_map.spots.values()
                if (remaining_stock.get(s.spot_id, s.current_stock) if remaining_stock is not None else s.current_stock) > 0
                and s.spot_id not in visited_spots
            ]
            if not candidate_spots:
                break

            cx, cy = cell_id_to_xy(curr_cell, w)
            rem_s = p_term.rem_steps - used_steps
            fw = 1.6 if (curr_fuel < rem_s or (rem_s > int(curr_fuel * 0.58) and p_term.rem_fuel <= 120)) else 0.0

            # Filter by hex_distance lower bound
            reachable_candidates = []
            for s in candidate_spots:
                sx, sy = cell_id_to_xy(s.cell_id, w)
                d = hex_distance(cx, cy, sx, sy)
                if 0 < d <= rem_s and (d // 2) <= curr_fuel:
                    reachable_candidates.append((d, s))

            if not reachable_candidates:
                break

            reachable_candidates.sort(key=lambda item: item[0])

            best_leg_path = None
            best_leg_score = 1e18
            top_scav = 4 if p_term.rem_steps > 40 else 2
            for d, target_spot in reachable_candidates[:top_scav]:
                path = find_shortest_path_a_star(
                    game_map, curr_cell, target_spot.cell_id, max_steps=rem_s, max_fuel=curr_fuel, fuel_weight=fw
                )
                if not path or len(path) <= 1:
                    continue

                leg_steps = 0
                leg_fuel = 0
                mid_hits = 0
                temp_cell = curr_cell
                for step_cell in path[1:]:
                    c_cost = game_map.get_movement_cost(temp_cell)
                    leg_steps += c_cost.steps
                    leg_fuel += c_cost.fuel
                    temp_cell = step_cell
                    sp_c = game_map.spots.get(step_cell)
                    if sp_c is not None and sp_c.spot_id not in visited_spots:
                        st_k = remaining_stock.get(sp_c.spot_id, sp_c.current_stock) if remaining_stock is not None else sp_c.current_stock
                        if st_k > 0:
                            mid_hits += 1

                if leg_steps <= rem_s and leg_fuel <= curr_fuel:
                    sc_leg = (leg_steps + fw * leg_fuel) / max(1, mid_hits)
                    if sc_leg < best_leg_score:
                        best_leg_score = sc_leg
                        best_leg_path = path

            if best_leg_path is None:
                break

            for step_cell in best_leg_path[1:]:
                c_cost = game_map.get_movement_cost(curr_cell)
                actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=step_cell))
                used_steps += c_cost.steps
                curr_fuel -= c_cost.fuel
                curr_cell = step_cell
                sp_mid = game_map.spots.get(curr_cell)
                if sp_mid is not None and sp_mid.spot_id not in visited_spots:
                    visited_spots.add(sp_mid.spot_id)
                    if remaining_stock is not None:
                        remaining_stock[sp_mid.spot_id] = max(0, remaining_stock.get(sp_mid.spot_id, 1) - 1)

        return actions

    @staticmethod
    def extend_daily_plans(
        game_map: GameMap,
        agents: Dict[int, AgentState],
        current_day: int,
        match_days: int,
        steps_per_day: List[int],
        base_plans: Dict[int, List[AgentAction]],
        low_fuel_threshold: int = 5,
        all_collected_chains: Optional[Set[int]] = None,
    ) -> Dict[int, List[AgentAction]]:
        """
        Extends base_plans with end-of-day positioning or final-day scavenging.
        Guarantees immutability of existing base_plans actions and validates via PreFlightValidator.
        """
        if not agents or current_day < 1 or current_day > len(steps_per_day):
            return base_plans

        max_steps = steps_per_day[current_day - 1]

        # 1. Fast trajectory simulation; upgrade to lockstep fleet simulation only when a refuel car
        # is present and a patrol car drops into low fuel (preserving < 1.5ms Phase 1 latency).
        terminal_states: Dict[int, AgentTerminalState] = {}
        for aid, agent in agents.items():
            acts = base_plans.get(aid, [])
            terminal_states[aid] = CrossDayPositioner._simulate_agent_trajectory(
                game_map, agent, acts, max_steps
            )

        def _low_limit(aid: int) -> int:
            mf = agents[aid].max_fuel
            return max(low_fuel_threshold, int(mf * 0.45)) if mf >= 20 else low_fuel_threshold

        has_refuels = any(a.agent_type == AgentType.REFUEL for a in agents.values())
        has_low_fuel_patrol = any(
            terminal_states[aid].rem_fuel <= _low_limit(aid)
            for aid, a in agents.items()
            if a.agent_type == AgentType.PATROL
        )
        if has_refuels and (has_low_fuel_patrol or max_steps > 64):
            terminal_states = CrossDayPositioner._simulate_fleet_terminal_states(
                game_map, agents, base_plans, max_steps
            )

        patrol_terms = {
            aid: term for aid, term in terminal_states.items()
            if agents[aid].agent_type == AgentType.PATROL
        }
        refuel_terms = {
            aid: term for aid, term in terminal_states.items()
            if agents[aid].agent_type == AgentType.REFUEL
        }

        # Check if any agent has remaining steps
        if all(term.rem_steps <= 0 for term in terminal_states.values()):
            return base_plans

        work_plans: Dict[int, List[AgentAction]] = {aid: list(base_plans.get(aid, [])) for aid in agents}
        extensions: Dict[int, List[AgentAction]] = {aid: [] for aid in agents}

        if current_day == match_days:
            # Final Day: Greedy stock scavenger with shared remaining stock tracking
            rem_stock = {s.spot_id: s.current_stock for s in game_map.spots.values()}
            for p_term in patrol_terms.values():
                for sid in p_term.visited_spots:
                    if sid in rem_stock:
                        rem_stock[sid] = max(0, rem_stock[sid] - 1)
            for pid, p_term in patrol_terms.items():
                extensions[pid] = CrossDayPositioner._plan_final_day_scavenger(
                    game_map, p_term, remaining_stock=rem_stock
                )
        else:
            # Stage toward chains never collected in this match (criterion 1).
            # Every chain counts again each day (criterion 2), so no per-day chain split.
            spot_chain = {s.spot_id: s.chain_id for s in game_map.spots.values()}
            collected = set(all_collected_chains or set())
            for p_term in patrol_terms.values():
                collected.update(spot_chain[sid] for sid in p_term.visited_spots if sid in spot_chain)
            c1_remaining = {s.chain_id for s in game_map.spots.values()} - collected
            next_day_chains = (
                c1_remaining
                if c1_remaining
                else {s.chain_id for s in game_map.spots.values() if s.max_stock > 0}
            )

            # On long days once all Criterion-1 chains are covered, harvest post-refuel / spare-fuel Udons
            # BEFORE end-of-day tanker rendezvous so patrols convert mid-day refuels into servings first.
            if max_steps > 64 and not c1_remaining:
                rem_stock_pre = {s.spot_id: s.current_stock for s in game_map.spots.values()}
                for pt in patrol_terms.values():
                    for sid in pt.visited_spots:
                        if sid in rem_stock_pre:
                            rem_stock_pre[sid] = max(0, rem_stock_pre[sid] - 1)
                next_steps = steps_per_day[current_day] if current_day < len(steps_per_day) else max_steps
                if has_refuels and next_steps > 100:
                    keep_ratio = 0.40 if next_steps <= 150 else 0.48
                else:
                    keep_ratio = 0.22 if next_steps <= 75 else 0.14
                any_scav = False
                for pid in sorted(patrol_terms):
                    pt = patrol_terms[pid]
                    keep_f_pre = max(10, int(agents[pid].max_fuel * keep_ratio))
                    if pt.rem_fuel > keep_f_pre and pt.rem_steps >= 2:
                        sc_ext = CrossDayPositioner._plan_final_day_scavenger(
                            game_map, pt, remaining_stock=rem_stock_pre, min_keep_fuel=keep_f_pre
                        )
                        if sc_ext:
                            pw_pre = pt.pre_wait_steps
                            wp_pre = [AgentAction(AgentActionType.WAIT, wait_steps=pw_pre)] if pw_pre > 0 else []
                            work_plans[pid] = work_plans[pid] + wp_pre + sc_ext
                            any_scav = True
                if any_scav:
                    terminal_states = (
                        CrossDayPositioner._simulate_fleet_terminal_states(game_map, agents, work_plans, max_steps)
                        if has_refuels
                        else {
                            aid: CrossDayPositioner._simulate_agent_trajectory(game_map, a, work_plans[aid], max_steps)
                            for aid, a in agents.items()
                        }
                    )
                    patrol_terms = {
                        aid: term for aid, term in terminal_states.items()
                        if agents[aid].agent_type == AgentType.PATROL
                    }
                    refuel_terms = {
                        aid: term for aid, term in terminal_states.items()
                        if agents[aid].agent_type == AgentType.REFUEL
                    }

            # Cluster patrols to nearest refuel cars
            clusters = CrossDayPositioner._cluster_patrols_to_refuels(game_map, patrol_terms, refuel_terms)
            busy_refuels: Set[int] = set()
            staged_patrols: Set[int] = set()

            # 2. Priority 1: Refuel Rendezvous for low-fuel patrols
            for rid, assigned_pids in clusters.items():
                r_term = refuel_terms[rid]
                low_fuel_pids = [
                    pid for pid in assigned_pids
                    if patrol_terms[pid].rem_fuel < _low_limit(pid)
                ]
                if not low_fuel_pids:
                    low_fuel_pids = [
                        pid for pid in patrol_terms
                        if pid not in staged_patrols and patrol_terms[pid].rem_fuel < _low_limit(pid)
                    ]
                if low_fuel_pids:
                    # Pick most urgent low-fuel patrol
                    low_fuel_pids.sort(key=lambda pid: patrol_terms[pid].rem_fuel)
                    for urgent_pid in low_fuel_pids:
                        p_ext, r_ext = CrossDayPositioner._plan_refuel_rendezvous(
                            game_map, patrol_terms[urgent_pid], r_term, max_steps
                        )
                        if p_ext or r_ext:
                            extensions[urgent_pid] = p_ext
                            extensions[rid] = r_ext
                            busy_refuels.add(rid)
                            staged_patrols.add(urgent_pid)
                            break

            # 3. Priority 2: Deconflicted Forward Staging onto distinct chains for t=1 harvest tomorrow
            final_patrol_cells: Dict[int, int] = {}
            claimed_stage_chains: Set[int] = set()
            for pid, p_term in patrol_terms.items():
                if pid in staged_patrols:
                    end_c = p_term.end_cell
                    if extensions[pid]:
                        lm = [a for a in extensions[pid] if a.action_type == AgentActionType.MOVE]
                        if lm:
                            end_c = lm[-1].target_cell_id
                    if end_c in game_map.spots and game_map.spots[end_c].max_stock > 0:
                        claimed_stage_chains.add(game_map.spots[end_c].chain_id)

            remaining_unseen = set(next_day_chains) - claimed_stage_chains
            w = game_map.width
            healthy_pids = [
                pid for pid, p_term in patrol_terms.items()
                if pid not in staged_patrols and p_term.rem_fuel >= _low_limit(pid)
            ]
            while remaining_unseen and healthy_pids:
                best_pair = None
                best_d = 999999
                for pid in healthy_pids:
                    if pid in staged_patrols:
                        continue
                    px, py = cell_id_to_xy(patrol_terms[pid].end_cell, w)
                    for s in game_map.spots.values():
                        if s.max_stock > 0 and s.chain_id in remaining_unseen:
                            d = hex_distance(px, py, *cell_id_to_xy(s.cell_id, w))
                            if d < best_d:
                                best_d = d
                                best_pair = (pid, s.chain_id)
                if best_pair is None:
                    break
                b_pid, b_cid = best_pair
                remaining_unseen.discard(b_cid)
                claimed_stage_chains.add(b_cid)
                staged_patrols.add(b_pid)
                if best_d > 0:
                    extensions[b_pid] = CrossDayPositioner._plan_forward_staging(
                        game_map, patrol_terms[b_pid], {b_cid}, max_fuel=agents[b_pid].max_fuel, reserve_ratio=0.40
                    )

            all_map_chains = {s.chain_id for s in game_map.spots.values() if s.max_stock > 0}
            rem_stock_day = {s.spot_id: s.current_stock for s in game_map.spots.values()}
            for pt in patrol_terms.values():
                for sid in pt.visited_spots:
                    if sid in rem_stock_day:
                        rem_stock_day[sid] = max(0, rem_stock_day[sid] - 1)
            for pid, p_term in patrol_terms.items():
                long_day_sweep = max_steps > 64 or agents[pid].max_fuel > 120
                next_steps = steps_per_day[current_day] if current_day < len(steps_per_day) else max_steps
                if has_refuels and next_steps > 100:
                    keep_f = max(24, int(agents[pid].max_fuel * (0.40 if next_steps <= 150 else 0.48)))
                else:
                    keep_f = max(8, min(22, int(agents[pid].max_fuel * 0.12)))
                if pid not in staged_patrols and long_day_sweep and p_term.rem_fuel > keep_f and p_term.rem_steps >= 2:
                    p_ext = CrossDayPositioner._plan_final_day_scavenger(
                        game_map, p_term, remaining_stock=rem_stock_day, min_keep_fuel=keep_f
                    )
                    if p_ext:
                        extensions[pid] = p_ext
                        staged_patrols.add(pid)
                if pid not in staged_patrols and p_term.rem_fuel >= _low_limit(pid):
                    s_here = game_map.spots.get(p_term.end_cell)
                    if s_here is not None and s_here.max_stock > 0:
                        claimed_stage_chains.add(s_here.chain_id)
                        staged_patrols.add(pid)
                    else:
                        unclaimed_cids = all_map_chains - claimed_stage_chains
                        p_ext = CrossDayPositioner._plan_forward_staging(
                            game_map, p_term, unclaimed_cids, max_fuel=agents[pid].max_fuel, reserve_ratio=0.40
                        )
                        if p_ext:
                            lm = [a for a in p_ext if a.action_type == AgentActionType.MOVE]
                            if lm:
                                extensions[pid] = p_ext
                                staged_patrols.add(pid)
                                if lm[-1].target_cell_id in game_map.spots:
                                    claimed_stage_chains.add(game_map.spots[lm[-1].target_cell_id].chain_id)
                            elif s_here is not None and s_here.max_stock > 0:
                                claimed_stage_chains.add(s_here.chain_id)
                                staged_patrols.add(pid)
                # Track final cell after extension
                if extensions[pid]:
                    last_move = [a for a in extensions[pid] if a.action_type == AgentActionType.MOVE]
                    final_patrol_cells[pid] = last_move[-1].target_cell_id if last_move else p_term.end_cell
                else:
                    final_patrol_cells[pid] = p_term.end_cell

            # 4. Priority 3: Idle Refuel cars follow their cluster's final patrol centroid
            for rid, assigned_pids in clusters.items():
                if rid not in busy_refuels and assigned_pids:
                    cluster_cells = [final_patrol_cells[pid] for pid in assigned_pids]
                    centroid_cell = CrossDayPositioner._compute_hex_centroid_cell(game_map, cluster_cells)
                    if centroid_cell is not None:
                        extensions[rid] = CrossDayPositioner._plan_refuel_centroid_follow(
                            game_map, refuel_terms[rid], centroid_cell
                        )

        # Combine work_plans and extensions
        combined_plans: Dict[int, List[AgentAction]] = {}
        for aid in agents:
            base = list(work_plans.get(aid, []))
            ext = extensions.get(aid, [])
            pw = terminal_states[aid].pre_wait_steps if ext else 0
            wait_pref = [AgentAction(AgentActionType.WAIT, wait_steps=pw)] if pw > 0 else []
            combined_plans[aid] = base + wait_pref + ext

        # ponytail: step off ROAD onto adjacent PLAIN when idling >= 6 ticks at end of non-final long day
        # (unless standing on an Udon spot or sharing a refuel cell) to prevent self-jamming.
        if current_day < match_days and max_steps > 64:
            sim_end = (
                CrossDayPositioner._simulate_fleet_terminal_states(game_map, agents, combined_plans, max_steps)
                if has_refuels
                else {
                    aid: CrossDayPositioner._simulate_agent_trajectory(game_map, a, combined_plans[aid], max_steps)
                    for aid, a in agents.items()
                }
            )
            occupied_end = {aid: st.end_cell for aid, st in sim_end.items()}
            for aid, a in agents.items():
                st = sim_end[aid]
                ec = st.end_cell
                if st.rem_steps < 6 or game_map.terrain_grid[ec] != TerrainType.ROAD:
                    continue
                if ec in game_map.spots:
                    continue
                if any(oid != aid and oc == ec for oid, oc in occupied_end.items()):
                    continue
                cst = game_map.get_movement_cost(ec)
                if st.rem_steps < cst.steps:
                    continue
                if a.agent_type == AgentType.PATROL and st.rem_fuel <= _low_limit(aid) + cst.fuel:
                    continue
                plain_nbs = [
                    nb for nb in game_map.get_neighbors(ec)
                    if game_map.terrain_grid[nb] == TerrainType.PLAIN
                ]
                if plain_nbs:
                    pw2 = st.pre_wait_steps
                    wp2 = [AgentAction(AgentActionType.WAIT, wait_steps=pw2)] if pw2 > 0 else []
                    combined_plans[aid] = combined_plans[aid] + wp2 + [
                        AgentAction(AgentActionType.MOVE, target_cell_id=plain_nbs[0])
                    ]

        # 5. Validate with PreFlightValidator
        valid, _ = PreFlightValidator.validate_actions(
            game_map, agents, combined_plans, max_steps
        )
        if not valid:
            return base_plans

        return combined_plans
