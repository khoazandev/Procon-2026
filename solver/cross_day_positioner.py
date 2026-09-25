"""
Cross-Day Strategic Positioning & End-of-Day Rendezvous Engine.
"""
from dataclasses import dataclass
from typing import Dict, List, Set, Optional, Tuple
from core.map import GameMap, cell_id_to_xy, get_distance_cube
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from solver.pathfinding import find_shortest_path_a_star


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
