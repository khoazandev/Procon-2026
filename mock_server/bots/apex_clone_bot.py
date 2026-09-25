from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType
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

        # Construct lightweight simulation engine instance for this day
        mock_engine = SimulationEngine(
            game_map=game_map,
            agents=agents,
            match_days=day,
            steps_per_day=[steps] * day,
        )
        mock_engine.current_day = day
        raw_plan = self.solver.plan_day(mock_engine)

        padded_plan: Dict[int, List[AgentAction]] = {}
        for aid in agents.keys():
            acts = list(raw_plan.get(aid, []))
            while len(acts) < steps:
                acts.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
            padded_plan[aid] = acts[:steps]
        return padded_plan
