"""
Cross-Day Strategic Positioning & End-of-Day Rendezvous Engine.
"""
from dataclasses import dataclass
from typing import Dict, List, Set, Optional, Tuple
from core.map import GameMap, UdonSpot, cell_id_to_xy, get_distance_cube
from core.coordinates import offset_to_cube, cube_to_offset, HexCoord
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from solver.pathfinding import find_shortest_path_a_star
from solver.multi_day_planner import MultiDayChainPartitioner
from core.match_cache import PreFlightValidator


@dataclass
class AgentTerminalState:
    end_cell: int
    rem_fuel: int
    used_steps: int
    rem_steps: int
    visited_spots: Set[int]


class CrossDayPositioner:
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
        visited_spots = set()

        for act in actions:
            if used_steps >= max_steps:
                break
            if act.action_type == AgentActionType.WAIT:
                used_steps += act.wait_steps if act.wait_steps > 0 else 1
            elif act.action_type == AgentActionType.MOVE:
                if act.target_cell_id is None:
                    continue
                cost = game_map.get_movement_cost(curr_cell)
                if used_steps + cost.steps > max_steps:
                    break
                if agent.agent_type == AgentType.PATROL:
                    if curr_fuel < cost.fuel:
                        break
                    curr_fuel -= cost.fuel
                used_steps += cost.steps
                curr_cell = act.target_cell_id
                if curr_cell in game_map.spots:
                    visited_spots.add(game_map.spots[curr_cell].spot_id)

        rem_steps = max(0, max_steps - used_steps)
        return AgentTerminalState(
            end_cell=curr_cell,
            rem_fuel=curr_fuel,
            used_steps=used_steps,
            rem_steps=rem_steps,
            visited_spots=visited_spots,
        )

    @staticmethod
    def _cluster_patrols_to_refuels(
        game_map: GameMap,
        patrol_terms: Dict[int, AgentTerminalState],
        refuel_terms: Dict[int, AgentTerminalState],
    ) -> Dict[int, List[int]]:
        """Partitions each patrol to the nearest refuel car based on terminal cell distance."""
        clustering: Dict[int, List[int]] = {r_id: [] for r_id in refuel_terms}
        if not refuel_terms:
            return clustering

        for p_id, p_term in patrol_terms.items():
            best_r_id = None
            best_dist = float("inf")
            px, py = cell_id_to_xy(p_term.end_cell, game_map.width)
            for r_id, r_term in refuel_terms.items():
                rx, ry = cell_id_to_xy(r_term.end_cell, game_map.width)
                d = get_distance_cube(px, py, rx, ry)
                if d < best_dist:
                    best_dist = d
                    best_r_id = r_id
            if best_r_id is not None:
                clustering[best_r_id].append(p_id)

        return clustering

    @staticmethod
    def _plan_end_of_day_rendezvous(
        game_map: GameMap,
        p_term: AgentTerminalState,
        r_term: AgentTerminalState,
    ) -> Tuple[List[AgentAction], List[AgentAction]]:
        """
        Coordinates an end-of-day rendezvous between a low-fuel patrol and its assigned refuel car.
        Refuel moves towards patrol along shortest path.
        If refuel cannot reach patrol, patrol can advance towards refuel if safety permits.
        """
        if p_term.end_cell == r_term.end_cell:
            return ([], [])

        path = find_shortest_path_a_star(
            game_map, r_term.end_cell, p_term.end_cell, max_steps=r_term.rem_steps + p_term.rem_steps
        )
        if not path or len(path) <= 1:
            return ([], [])

        r_actions: List[AgentAction] = []
        curr_r_cell = r_term.end_cell
        r_used_steps = 0
        r_reached_idx = 0

        for idx in range(1, len(path)):
            next_cell = path[idx]
            cost = game_map.get_movement_cost(curr_r_cell)
            if r_used_steps + cost.steps <= r_term.rem_steps:
                r_actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=next_cell))
                r_used_steps += cost.steps
                curr_r_cell = next_cell
                r_reached_idx = idx
            else:
                break

        p_actions: List[AgentAction] = []
        if curr_r_cell == p_term.end_cell:
            return (p_actions, r_actions)

        # Refuel could not reach patrol. Patrol walks backwards along path towards Refuel.
        curr_p_cell = p_term.end_cell
        curr_p_fuel = p_term.rem_fuel
        p_used_steps = 0

        for idx in range(len(path) - 2, r_reached_idx - 1, -1):
            next_cell = path[idx]
            cost = game_map.get_movement_cost(curr_p_cell)
            can_meet = (next_cell == curr_r_cell)
            if p_used_steps + cost.steps <= p_term.rem_steps and curr_p_fuel >= cost.fuel:
                if can_meet or (curr_p_fuel - cost.fuel >= 2):
                    p_actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=next_cell))
                    p_used_steps += cost.steps
                    curr_p_fuel -= cost.fuel
                    curr_p_cell = next_cell
                    if can_meet:
                        break
                else:
                    break
            else:
                break

        return (p_actions, r_actions)

    @staticmethod
    def _plan_forward_staging(
        game_map: GameMap,
        p_term: AgentTerminalState,
        target_chains: Set[int],
    ) -> List[AgentAction]:
        """
        Positions a high-fuel patrol adjacent to or on a target chain spot for day d+1.
        Preserves safety fuel margin >= 2.
        """
        if not target_chains or p_term.rem_steps <= 1 or p_term.rem_fuel < 3:
            return []

        candidate_spots = [
            s for s in game_map.spots.values()
            if s.chain_id in target_chains and s.spot_id not in p_term.visited_spots
        ]
        if not candidate_spots:
            candidate_spots = [
                s for s in game_map.spots.values()
                if s.chain_id in target_chains
            ]
        if not candidate_spots:
            return []

        px, py = cell_id_to_xy(p_term.end_cell, game_map.width)
        max_dist = min(p_term.rem_steps, p_term.rem_fuel - 2)
        if max_dist <= 0:
            return []

        reachable_spots = []
        for s in candidate_spots:
            sx, sy = cell_id_to_xy(s.cell_id, game_map.width)
            d = get_distance_cube(px, py, sx, sy)
            if d <= max_dist:
                reachable_spots.append((d, s))

        if not reachable_spots:
            return []

        reachable_spots.sort(key=lambda item: item[0])

        best_path = None
        for d, spot in reachable_spots[:1]:
            path = find_shortest_path_a_star(game_map, p_term.end_cell, spot.cell_id, max_steps=p_term.rem_steps)
            if path and len(path) > 1:
                best_path = path
                break

        if not best_path:
            return []

        actions: List[AgentAction] = []
        curr_cell = p_term.end_cell
        curr_fuel = p_term.rem_fuel
        used_steps = 0

        for next_cell in best_path[1:]:
            cost = game_map.get_movement_cost(curr_cell)
            if used_steps + cost.steps > p_term.rem_steps:
                break
            if curr_fuel - cost.fuel < 2:
                break
            actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=next_cell))
            used_steps += cost.steps
            curr_fuel -= cost.fuel
            curr_cell = next_cell

        return actions

    @staticmethod
    def _plan_refuel_centroid_staging(
        game_map: GameMap,
        r_term: AgentTerminalState,
        assigned_patrol_terms: List[AgentTerminalState],
    ) -> List[AgentAction]:
        """
        Repositions a refuel car towards the geometric centroid of its assigned patrol cluster.
        """
        if not assigned_patrol_terms or r_term.rem_steps <= 1:
            return []

        total_q = 0.0
        total_r = 0.0
        total_s = 0.0
        for p in assigned_patrol_terms:
            px, py = cell_id_to_xy(p.end_cell, game_map.width)
            c = offset_to_cube(px, py)
            total_q += c.q
            total_r += c.r
            total_s += c.s

        n = len(assigned_patrol_terms)
        avg_q = total_q / n
        avg_r = total_r / n
        avg_s = total_s / n

        # Find closest passable cell
        def cube_round(fq: float, fr: float, fs: float) -> Tuple[int, int, int]:
            q = round(fq)
            r = round(fr)
            s = round(fs)
            qd = abs(q - fq)
            rd = abs(r - fr)
            sd = abs(s - fs)
            if qd > rd and qd > sd:
                q = -r - s
            elif rd > sd:
                r = -q - s
            else:
                s = -q - r
            return (q, r, s)

        rq, rr, rs = cube_round(avg_q, avg_r, avg_s)
        col, row = cube_to_offset(HexCoord(rq, rr, rs))
        best_cell = None
        if 0 <= col < game_map.width and 0 <= row < game_map.height:
            cid = row * game_map.width + col
            if game_map.is_passable(cid):
                best_cell = cid

        if best_cell is None:
            min_dist = float("inf")
            for cid in range(game_map.width * game_map.height):
                if not game_map.is_passable(cid):
                    continue
                cx, cy = cell_id_to_xy(cid, game_map.width)
                c = offset_to_cube(cx, cy)
                d = (abs(c.q - avg_q) + abs(c.r - avg_r) + abs(c.s - avg_s)) / 2.0
                if d < min_dist:
                    min_dist = d
                    best_cell = cid

        if best_cell is None or best_cell == r_term.end_cell:
            return []

        path = find_shortest_path_a_star(game_map, r_term.end_cell, best_cell, max_steps=r_term.rem_steps)
        if not path or len(path) <= 1:
            return []

        actions: List[AgentAction] = []
        curr_cell = r_term.end_cell
        used_steps = 0

        for next_cell in path[1:]:
            cost = game_map.get_movement_cost(curr_cell)
            if used_steps + cost.steps > r_term.rem_steps:
                break
            actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=next_cell))
            used_steps += cost.steps
            curr_cell = next_cell

        return actions

    @staticmethod
    def _plan_final_day_scavenger(
        game_map: GameMap,
        p_term: AgentTerminalState,
    ) -> List[AgentAction]:
        """
        Final day greedy scavenger: Uses remaining steps and fuel to harvest any remaining udon stock.
        """
        if p_term.rem_steps <= 1 or p_term.rem_fuel < 1:
            return []

        curr_cell = p_term.end_cell
        curr_fuel = p_term.rem_fuel
        used_steps = 0
        actions: List[AgentAction] = []
        visited_spots = set(p_term.visited_spots)

        while (p_term.rem_steps - used_steps) >= 2 and curr_fuel >= 1:
            candidate_spots = [
                s for s in game_map.spots.values()
                if s.current_stock > 0 and s.spot_id not in visited_spots
            ]
            if not candidate_spots:
                candidate_spots = [
                    s for s in game_map.spots.values()
                    if s.current_stock > 0 and s.cell_id != curr_cell
                ]
            if not candidate_spots:
                break

            rem_s = p_term.rem_steps - used_steps
            px, py = cell_id_to_xy(curr_cell, game_map.width)
            reachable_candidates = []
            for s in candidate_spots:
                sx, sy = cell_id_to_xy(s.cell_id, game_map.width)
                d = get_distance_cube(px, py, sx, sy)
                if d <= rem_s and d <= curr_fuel:
                    reachable_candidates.append((d, s))

            if not reachable_candidates:
                break

            reachable_candidates.sort(key=lambda item: item[0])

            found_target = False
            for d, target_spot in reachable_candidates[:3]:
                path = find_shortest_path_a_star(game_map, curr_cell, target_spot.cell_id, max_steps=rem_s)
                if not path or len(path) <= 1:
                    continue

                path_steps = 0
                path_fuel = 0
                temp_c = curr_cell
                possible = True

                for step_cell in path[1:]:
                    cost = game_map.get_movement_cost(temp_c)
                    if (used_steps + path_steps + cost.steps > p_term.rem_steps) or (curr_fuel < path_fuel + cost.fuel):
                        possible = False
                        break
                    path_steps += cost.steps
                    path_fuel += cost.fuel
                    temp_c = step_cell

                if possible:
                    for step_cell in path[1:]:
                        cost = game_map.get_movement_cost(curr_cell)
                        actions.append(AgentAction(AgentActionType.MOVE, target_cell_id=step_cell))
                        used_steps += cost.steps
                        curr_fuel -= cost.fuel
                        curr_cell = step_cell

                    visited_spots.add(target_spot.spot_id)
                    found_target = True
                    break

            if not found_target:
                break

        return actions

    @staticmethod
    def extend_daily_plans(
        game_map: GameMap,
        agents: Dict[int, AgentState],
        current_day: int,
        match_days: int,
        steps_per_day: List[int],
        base_plans: Dict[int, List[AgentAction]],
        target_chains_by_day: Optional[Dict[int, Set[int]]] = None,
    ) -> Dict[int, List[AgentAction]]:
        """
        Extends base daily plans with strategic cross-day positioning:
        - Day d < D:
            * Low-fuel patrols (rem_fuel <= 4) rendezvous with nearest refuel car.
            * High-fuel patrols (rem_fuel >= 5) forward stage near tomorrow's chains.
            * Uncommitted refuel cars stage to the centroid of their assigned patrol cluster.
        - Day d == D:
            * Patrols greedily scavenge remaining udon stocks.
        Safely validates extended plan via PreFlightValidator; falls back to base_plans on failure.
        """
        if current_day <= 0 or current_day > len(steps_per_day):
            return base_plans

        max_steps = steps_per_day[current_day - 1]

        # 1. Simulate base plan trajectories
        terminal_states: Dict[int, AgentTerminalState] = {}
        for aid, agent in agents.items():
            acts = base_plans.get(aid, [])
            terminal_states[aid] = CrossDayPositioner._simulate_agent_trajectory(
                game_map, agent, acts, max_steps
            )

        patrol_terms = {
            aid: term for aid, term in terminal_states.items()
            if agents[aid].agent_type == AgentType.PATROL
        }
        refuel_terms = {
            aid: term for aid, term in terminal_states.items()
            if agents[aid].agent_type == AgentType.REFUEL
        }

        # 2. Cluster patrols to refuels
        clustering = CrossDayPositioner._cluster_patrols_to_refuels(game_map, patrol_terms, refuel_terms)

        # 3. Branching logic
        extensions: Dict[int, List[AgentAction]] = {aid: [] for aid in agents}

        if current_day == match_days:
            # Final Day: Greedy stock scavenger
            for pid, p_term in patrol_terms.items():
                extensions[pid] = CrossDayPositioner._plan_final_day_scavenger(game_map, p_term)
        else:
            # Multi-day partitioned target chains
            if target_chains_by_day is None:
                target_chains_by_day = MultiDayChainPartitioner.partition_chains(game_map, match_days)

            tomorrow_chains = target_chains_by_day.get(current_day + 1, set())
            refuels_committed: Set[int] = set()
            patrols_handled: Set[int] = set()

            # Handle low-fuel patrols for rendezvous
            for rid, assigned_pids in clustering.items():
                if rid not in refuel_terms:
                    continue
                r_term = refuel_terms[rid]
                low_fuel_pids = [
                    pid for pid in assigned_pids
                    if pid in patrol_terms and patrol_terms[pid].rem_fuel <= 4
                ]
                if low_fuel_pids:
                    best_pid = min(low_fuel_pids, key=lambda p: patrol_terms[p].rem_fuel)
                    p_acts, r_acts = CrossDayPositioner._plan_end_of_day_rendezvous(
                        game_map, patrol_terms[best_pid], r_term
                    )
                    extensions[best_pid].extend(p_acts)
                    extensions[rid].extend(r_acts)
                    refuels_committed.add(rid)
                    patrols_handled.add(best_pid)

            # High-fuel patrols forward staging
            for pid, p_term in patrol_terms.items():
                if pid not in patrols_handled:
                    if p_term.rem_fuel >= 3:
                        p_acts = CrossDayPositioner._plan_forward_staging(
                            game_map, p_term, tomorrow_chains
                        )
                        extensions[pid].extend(p_acts)
                    patrols_handled.add(pid)

            # Uncommitted refuel cars: centroid staging
            for rid, r_term in refuel_terms.items():
                if rid not in refuels_committed:
                    assigned = [
                        patrol_terms[pid] for pid in clustering.get(rid, [])
                        if pid in patrol_terms
                    ]
                    r_acts = CrossDayPositioner._plan_refuel_centroid_staging(
                        game_map, r_term, assigned
                    )
                    extensions[rid].extend(r_acts)

        # 4. Combine base_plans with extensions
        combined_plans: Dict[int, List[AgentAction]] = {}
        for aid in agents:
            base = list(base_plans.get(aid, []))
            ext = extensions.get(aid, [])
            combined_plans[aid] = base + ext

        # 5. Validate with PreFlightValidator
        valid, _ = PreFlightValidator.validate_actions(
            game_map, agents, combined_plans, max_steps=max_steps
        )
        if not valid:
            return base_plans

        return combined_plans


