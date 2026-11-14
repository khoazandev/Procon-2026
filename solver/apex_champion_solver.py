from enum import Enum
from typing import Optional, Dict, List
from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction
from solver.flying_rendezvous import plan_multi_flying_rendezvous


class TacticalPlanMode(str, Enum):
    PLAN_ALPHA_BLITZ = "PLAN_ALPHA_BLITZ"       # Multi-stop hunting + Flying Rendezvous only
    PLAN_AUTO_ADAPTIVE = "PLAN_AUTO_ADAPTIVE"   # Live mode: ALPHA + end-of-day cross-day positioning


class ApexChampionSolver:
    """
    Daily planner used by the live tournament client:
    multi-stop patrol hunting with Flying Rendezvous refueling (solver/flying_rendezvous.py).
    PLAN_AUTO_ADAPTIVE additionally extends the plan with CrossDayPositioner when called
    without a stop cap (the orchestrator applies that extension itself in Phase 1).
    """
    def __init__(self, mode: TacticalPlanMode = TacticalPlanMode.PLAN_ALPHA_BLITZ):
        self.mode = mode

    def plan_day(
        self,
        engine: SimulationEngine,
        max_stops_per_patrol: Optional[int] = None,
        apply_positioning: bool = True,
    ) -> Dict[int, List[AgentAction]]:
        game_map = engine.game_map
        max_steps = engine.steps_per_day[engine.current_day - 1]
        patrols = [a for a in engine.agents.values() if a.agent_type == AgentType.PATROL]
        refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]

        plan = plan_multi_flying_rendezvous(
            game_map,
            refuels,
            patrols,
            max_steps,
            all_collected_chains=engine.all_collected_chains,
            current_day=engine.current_day,
            match_days=engine.match_days,
            max_stops_per_patrol=max_stops_per_patrol,
        )
        if apply_positioning and self.mode == TacticalPlanMode.PLAN_AUTO_ADAPTIVE and max_stops_per_patrol is None:
            from solver.cross_day_positioner import CrossDayPositioner
            plan = CrossDayPositioner.extend_daily_plans(
                game_map=game_map,
                agents=engine.agents,
                current_day=engine.current_day,
                match_days=engine.match_days,
                steps_per_day=engine.steps_per_day,
                base_plans=plan,
                all_collected_chains=engine.all_collected_chains,
            )
        return plan
