import random
from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType
from core.terrain import RoadState, TerrainType
from mock_server.bots.base_bot import BaseArenaBot


class RandomWalkBot(BaseArenaBot):
    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        plan: Dict[int, List[AgentAction]] = {}
        for agent_id, agent in agents.items():
            rng = random.Random(self.seed + day * 1000 + agent_id)
            curr_cell = agent.cell_id
            agent_actions: List[AgentAction] = []

            for _ in range(steps):
                neighbors = [
                    nbr for nbr in game_map.get_neighbors(curr_cell)
                    if game_map.terrain_grid[nbr] != TerrainType.POND
                ]
                if neighbors and rng.random() > 0.2:
                    next_cell = rng.choice(neighbors)
                    agent_actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
                    curr_cell = next_cell
                else:
                    agent_actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
            plan[agent_id] = agent_actions
        return plan
