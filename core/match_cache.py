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
        from core.simulator import pad_plan, simulate_day
        for aid in actions:
            if aid not in agents:
                return False, f"Unknown agent_id {aid}"
        padded = pad_plan(game_map, agents, actions, max_steps)
        r = simulate_day(game_map, agents, padded, max_steps, strict=True)
        return r.valid, (r.error or "OK")
