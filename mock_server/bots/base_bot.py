from abc import ABC, abstractmethod
from typing import Dict, List, Any
from core.map import GameMap
from core.agent import AgentState, AgentAction
from core.terrain import RoadState


class BaseArenaBot(ABC):
    def __init__(self, name: str, seed: int = 42):
        self.name = name
        self.seed = seed

    @abstractmethod
    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        """
        Plans all movements for today for this team's fleet of agents.
        Returns a dict mapping agent_id to a list of AgentAction objects of length `steps`.
        """
        pass
