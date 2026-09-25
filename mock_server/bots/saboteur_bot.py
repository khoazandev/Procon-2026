from typing import Dict, List
from core.map import GameMap
from core.coordinates import cell_id_to_xy, hex_distance
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState, TerrainType
from solver.pathfinding import find_shortest_path_a_star
from mock_server.bots.base_bot import BaseArenaBot


class SaboteurBot(BaseArenaBot):
    """
    SaboteurBot:
    Day 1: Dispatches Refuel cars (infinite fuel) to linger on road chokepoints
    to trigger JAM (4 steps) on Day 2+.
    Day 2+: Harvests Udons while rivals are trapped in traffic.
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
        road_cells = [cid for cid, t in enumerate(game_map.terrain_grid) if t == TerrainType.ROAD]

        for aid, agent in agents.items():
            actions: List[AgentAction] = []
            curr = agent.cell_id

            if day == 1 and agent.agent_type == AgentType.REFUEL and road_cells:
                # Target a prominent road cell and linger
                target_road = road_cells[aid % len(road_cells)]
                path = []
                if target_road != curr:
                    full_path = find_shortest_path_a_star(game_map, curr, target_road)
                    if full_path and len(full_path) > 1:
                        path = full_path[1:]

                for p in path[:steps]:
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=p))
                while len(actions) < steps:
                    actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
            else:
                # Harvest udon
                spots = [cid for cid, s in game_map.spots.items() if s.current_stock > 0]
                target = None
                if spots:
                    target = min(spots, key=lambda s: self._dist(game_map, curr, s))
                path = []
                if target is not None and target != curr:
                    full_path = find_shortest_path_a_star(game_map, curr, target)
                    if full_path and len(full_path) > 1:
                        path = full_path[1:]

                for p in path[:steps]:
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=p))
                while len(actions) < steps:
                    actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
            plan[aid] = actions
        return plan

    def _dist(self, game_map: GameMap, c1: int, c2: int) -> int:
        x1, y1 = cell_id_to_xy(c1, game_map.width)
        x2, y2 = cell_id_to_xy(c2, game_map.width)
        return hex_distance(x1, y1, x2, y2)
