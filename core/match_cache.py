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
    Features lockstep multi-agent space-time simulation with dynamic co-location refueling.
    """

    @staticmethod
    def validate_actions(
        game_map: GameMap,
        agents: Dict[int, AgentState],
        actions: Dict[int, List[AgentAction]],
        max_steps: int,
    ) -> Tuple[bool, str]:
        # 1. Structural and agent ID checks
        for aid, act_list in actions.items():
            if aid not in agents:
                return False, f"Unknown agent_id {aid}"
            for act in act_list:
                if act.action_type == AgentActionType.WAIT:
                    if act.wait_steps <= 0:
                        return False, f"Agent {aid}: Wait steps must be > 0"
                elif act.action_type == AgentActionType.MOVE:
                    if act.target_cell_id is None:
                        return False, f"Agent {aid}: Target cell is None"
                else:
                    return False, f"Agent {aid}: Unknown action type {act.action_type}"

        # 2. Setup clone state for lockstep simulation
        fleet_state = {
            aid: {
                "cell_id": a.cell_id,
                "fuel": a.fuel,
                "max_fuel": a.max_fuel,
                "agent_type": a.agent_type,
                "busy_until": 0,
                "pending_target": None,
                "act_idx": 0,
            }
            for aid, a in agents.items()
        }

        refuel_states = [st for st in fleet_state.values() if st["agent_type"] == AgentType.REFUEL]
        patrol_states = [st for st in fleet_state.values() if st["agent_type"] == AgentType.PATROL]

        def apply_co_location_refueling():
            if not refuel_states:
                return
            refuel_cells = {st["cell_id"] for st in refuel_states}
            for st in patrol_states:
                if st["cell_id"] in refuel_cells:
                    st["fuel"] = st["max_fuel"]

        # 3. Simulate step-by-step across t in range(max_steps + 1)
        for t in range(max_steps + 1):
            # 1. Process arrivals completing at tick t
            for st in fleet_state.values():
                if st["pending_target"] is not None and st["busy_until"] <= t:
                    st["cell_id"] = st["pending_target"]
                    st["pending_target"] = None

            # 2. Apply dynamic refueling upon arrival / co-location at tick t
            apply_co_location_refueling()

            if t == max_steps:
                break

            # 3. Dispatch next action for idle agents at tick t
            for aid, st in fleet_state.items():
                act_list = actions.get(aid, [])
                if st["act_idx"] < len(act_list) and st["busy_until"] <= t:
                    act = act_list[st["act_idx"]]
                    st["act_idx"] += 1

                    if act.action_type == AgentActionType.WAIT:
                        w = act.wait_steps
                        if t + w > max_steps:
                            return False, f"Agent {aid}: Exceeded max_steps ({t + w} > {max_steps})"
                        st["busy_until"] = t + w

                    elif act.action_type == AgentActionType.MOVE:
                        target = act.target_cell_id
                        if target not in game_map.get_neighbors(st["cell_id"]):
                            return False, f"Agent {aid}: Target {target} not adjacent to {st['cell_id']}"

                        if game_map.terrain_grid[target] == TerrainType.POND:
                            return False, f"Agent {aid}: Cannot move into POND at cell {target}"

                        cost = game_map.get_movement_cost(st["cell_id"])
                        if t + cost.steps > max_steps:
                            return False, f"Agent {aid}: Steps exceeded ({t + cost.steps} > {max_steps})"

                        if st["agent_type"] == AgentType.PATROL:
                            if st["fuel"] < cost.fuel:
                                return False, f"Agent {aid}: Insufficient fuel ({st['fuel']} < {cost.fuel})"
                            st["fuel"] -= cost.fuel

                        st["pending_target"] = target
                        st["busy_until"] = t + cost.steps

        # Check for unexecuted leftover actions
        for aid, st in fleet_state.items():
            act_list = actions.get(aid, [])
            if st["act_idx"] < len(act_list):
                return False, f"Agent {aid}: Steps exceeded (actions remaining after step {max_steps})"

        return True, "Valid"
