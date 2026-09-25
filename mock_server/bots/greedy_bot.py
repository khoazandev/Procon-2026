from collections import deque
from typing import Dict, List, Optional
from core.map import GameMap
from core.coordinates import cell_id_to_xy, hex_distance
from core.agent import AgentState, AgentAction, AgentActionType
from core.terrain import RoadState, TerrainType
from mock_server.bots.base_bot import BaseArenaBot


class GreedyCollectorBot(BaseArenaBot):
    """
    GreedyCollectorBot:
    Finds the nearest accessible Udon spot and moves towards it using BFS.
    """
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
        active_spots = [cid for cid, s in game_map.spots.items() if s.current_stock > 0]

        for aid, agent in agents.items():
            actions: List[AgentAction] = []
            curr = agent.cell_id

            target = None
            if active_spots:
                target = min(active_spots, key=lambda s: self._dist(game_map, curr, s))

            path = self._bfs(game_map, curr, target) if target is not None else []
            step_idx = 0
            while len(actions) < steps:
                if step_idx < len(path):
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=path[step_idx]))
                    step_idx += 1
                else:
                    actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
            plan[aid] = actions
        return plan

    def _dist(self, game_map: GameMap, c1: int, c2: int) -> int:
        x1, y1 = cell_id_to_xy(c1, game_map.width)
        x2, y2 = cell_id_to_xy(c2, game_map.width)
        return hex_distance(x1, y1, x2, y2)

    def _bfs(self, game_map: GameMap, start: int, target: int) -> List[int]:
        if start == target:
            return []
        queue = deque([(start, [])])
        visited = {start}
        while queue:
            node, path = queue.popleft()
            for nbr in game_map.get_neighbors(node):
                if nbr not in visited and game_map.terrain_grid[nbr] != TerrainType.POND:
                    visited.add(nbr)
                    new_path = path + [nbr]
                    if nbr == target:
                        return new_path
                    queue.append((nbr, new_path))
        return []
