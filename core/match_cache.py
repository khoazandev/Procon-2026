from typing import Dict, List, Tuple
from core.map import GameMap
from core.agent import AgentState, AgentAction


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
