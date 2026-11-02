from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from mock_server.bots.base_bot import BaseArenaBot


class ApexCloneBot(BaseArenaBot):
    """
    ApexCloneBot:
    Mirror match using ApexChampionSolver with bounded computation budget.
    """
    def __init__(
        self,
        name: str = "ApexClone",
        mode: TacticalPlanMode = TacticalPlanMode.PLAN_ALPHA_BLITZ,
        seed: int = 42,
    ):
        super().__init__(name=name, seed=seed)
        self.solver = ApexChampionSolver(mode=mode)

    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        from core.simulator import SimulationEngine

        mock_engine = SimulationEngine(
            game_map=game_map,
            agents=agents,
            match_days=day,
            steps_per_day=[steps] * day,
        )
        mock_engine.current_day = day
        raw_plan = self.solver.plan_day(mock_engine)

        padded_plan: Dict[int, List[AgentAction]] = {}
        for aid, agent in agents.items():
            acts = list(raw_plan.get(aid, []))
            valid_acts: List[AgentAction] = []
            curr_cell = agent.cell_id
            curr_fuel = agent.fuel
            used_steps = 0

            for act in acts:
                if act.action_type == AgentActionType.WAIT:
                    w = act.wait_steps if act.wait_steps > 0 else 1
                    if used_steps + w <= steps:
                        valid_acts.append(AgentAction(AgentActionType.WAIT, None, wait_steps=w))
                        used_steps += w
                    else:
                        break
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cost = game_map.get_movement_cost(curr_cell)
                    if used_steps + cost.steps > steps:
                        break
                    if agent.agent_type == AgentType.PATROL and curr_fuel < cost.fuel:
                        break
                    valid_acts.append(act)
                    used_steps += cost.steps
                    if agent.agent_type == AgentType.PATROL:
                        curr_fuel -= cost.fuel
                    curr_cell = act.target_cell_id

            while used_steps < steps:
                valid_acts.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
                used_steps += 1

            padded_plan[aid] = valid_acts
        return padded_plan
