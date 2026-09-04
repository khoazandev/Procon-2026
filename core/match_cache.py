import os
import json
from pathlib import Path
from typing import Dict, List, Tuple, Optional, Any
from core.terrain import TerrainType
from core.map import GameMap
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from core.coordinates import cell_id_to_xy, get_neighbors


class MatchStateCache:
    """Manages offline JSON state persistence for fail-safe recovery."""

    def __init__(self, cache_dir: str = ".cache"):
        self.cache_path = Path(cache_dir)
        self.cache_path.mkdir(parents=True, exist_ok=True)

    def save_state(self, match_id: int, day: int, state_payload: Dict[str, Any]) -> str:
        """Saves turn state payload to a local JSON file."""
        filepath = self.cache_path / f"match_{match_id}_day_{day}.json"
        with open(filepath, "w", encoding="utf-8") as f:
            json.dump(state_payload, f, indent=2)
        return str(filepath)

    def load_latest_state(self, match_id: int) -> Optional[Dict[str, Any]]:
        """Loads the state payload from the latest recorded day for the given match."""
        pattern = f"match_{match_id}_day_*.json"
        matching_files = list(self.cache_path.glob(pattern))
        if not matching_files:
            return None

        # Sort by day number descending
        def extract_day(p: Path) -> int:
            try:
                return int(p.stem.split("_day_")[-1])
            except Exception:
                return 0

        matching_files.sort(key=extract_day, reverse=True)
        with open(matching_files[0], "r", encoding="utf-8") as f:
            return json.load(f)


class PreFlightValidator:
    """
    Validates agent actions locally before sending HTTP POST.
    Ensures 0% 400 Bad Request by catching step overruns, fuel starvation, and pond entries.
    """

    @staticmethod
    def validate_actions(
        game_map: GameMap,
        agents: Dict[int, AgentState],
        actions: Dict[int, List[AgentAction]],
        max_steps: int,
    ) -> Tuple[bool, str]:
        for aid, act_list in actions.items():
            if aid not in agents:
                return False, f"Unknown agent_id {aid}"
            agent = agents[aid]
            curr_cell = agent.cell_id
            curr_fuel = agent.fuel
            used_steps = 0

            for step_idx, act in enumerate(act_list):
                if act.action_type == AgentActionType.WAIT:
                    if act.wait_steps <= 0:
                        return False, f"Agent {aid}: Wait steps must be > 0"
                    used_steps += act.wait_steps
                    if used_steps > max_steps:
                        return False, f"Agent {aid}: Exceeded max_steps ({used_steps} > {max_steps})"

                elif act.action_type == AgentActionType.MOVE:
                    if act.target_cell_id is None:
                        return False, f"Agent {aid}: Target cell is None"
                    target = act.target_cell_id

                    # Check adjacency
                    cx, cy = cell_id_to_xy(curr_cell, game_map.width)
                    tx, ty = cell_id_to_xy(target, game_map.width)
                    if (tx, ty) not in get_neighbors(cx, cy, game_map.width, game_map.height):
                        return False, f"Agent {aid}: Target {target} not adjacent to {curr_cell}"

                    # Check Pond
                    if game_map.terrain_grid[target] == TerrainType.POND:
                        return False, f"Agent {aid}: Cannot move into POND at cell {target}"

                    # Origin cell cost rule
                    cost = game_map.get_movement_cost(curr_cell)
                    used_steps += cost.steps
                    if used_steps > max_steps:
                        return False, f"Agent {aid}: Steps exceeded ({used_steps} > {max_steps})"

                    if agent.agent_type == AgentType.PATROL:
                        if curr_fuel < cost.fuel:
                            return False, f"Agent {aid}: Insufficient fuel ({curr_fuel} < {cost.fuel})"
                        curr_fuel -= cost.fuel

                    curr_cell = target
                else:
                    return False, f"Agent {aid}: Unknown action type {act.action_type}"

        return True, "Valid"
