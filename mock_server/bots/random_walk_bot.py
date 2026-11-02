import random
from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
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
            curr_fuel = agent.fuel
            used_steps = 0
            agent_actions: List[AgentAction] = []

            while used_steps < steps:
                cost = game_map.get_movement_cost(curr_cell)
                neighbors = [
                    nbr for nbr in game_map.get_neighbors(curr_cell)
                    if game_map.terrain_grid[nbr] != TerrainType.POND
                ]
                can_move = (
                    bool(neighbors)
                    and (used_steps + cost.steps <= steps)
                    and (agent.agent_type == AgentType.REFUEL or curr_fuel >= cost.fuel)
                )
                if can_move and rng.random() > 0.2:
                    next_cell = rng.choice(neighbors)
                    agent_actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
                    used_steps += cost.steps
                    if agent.agent_type == AgentType.PATROL:
                        curr_fuel -= cost.fuel
                    curr_cell = next_cell
                else:
                    agent_actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
                    used_steps += 1
            plan[agent_id] = agent_actions
        return plan
