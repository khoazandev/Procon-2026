from enum import IntEnum
from dataclasses import dataclass, field

class AgentType(IntEnum):
    PATROL = 0
    REFUEL = 1

class AgentActionType(IntEnum):
    MOVE = 0
    WAIT = 1

@dataclass
class AgentAction:
    action_type: AgentActionType
    target_cell_id: int | None = None
    wait_steps: int = 0

@dataclass
class AgentState:
    agent_id: int
    agent_type: AgentType
    cell_id: int
    fuel: int
    max_fuel: int
    collected_chains: set[int] = field(default_factory=set)
    daily_collected_chains: set[int] = field(default_factory=set)
    daily_collected_spots: set[int] = field(default_factory=set)

    def reset_daily(self):
        self.daily_collected_chains.clear()
        self.daily_collected_spots.clear()
