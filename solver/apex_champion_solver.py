from enum import Enum
from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction, AgentActionType, AgentState
from solver.flying_rendezvous import plan_flying_rendezvous
from solver.traffic_sabotage import detect_chokepoints_and_plan_sabotage, plan_sabotage_route
from solver.mcmf_vrp_optimizer import solve_mcmf_vrp_daily_plan
from solver.evolutionary_optimizer import StrategyGenome, ParameterizedEvolutionarySolver

class TacticalPlanMode(str, Enum):
    PLAN_ALPHA_BLITZ = "PLAN_ALPHA_BLITZ"       # Tấn công thần tốc gom Udon (MCMF + Flying Rendezvous)
    PLAN_BRAVO_SABOTAGE = "PLAN_BRAVO_SABOTAGE" # Gài bẫy kẹt xe đối thủ ở Ngày 1
    PLAN_CHARLIE_RANGE = "PLAN_CHARLIE_RANGE"   # Phòng thủ siêu tầm xa né tắc đường

class ApexChampionSolver:
    """
    The Apex Grandmaster Championship Solver.
    Integrates all 4 top-tier weapons:
    1. Flying Rendezvous (Tiếp tế lướt không dừng)
    2. Traffic Sabotage (Gài bẫy kẹt xe đối thủ)
    3. MCMF VRP (Quy hoạch toàn cục tối ưu toán học)
    4. Tactical Mode Switching (Chuyển đổi chiến thuật tác chiến tức thì)
    """
    def __init__(
        self,
        mode: TacticalPlanMode = TacticalPlanMode.PLAN_ALPHA_BLITZ,
        genome_path: str = "models/invincible_champion_genome.json",
    ):
        self.mode = mode
        try:
            genome = StrategyGenome.from_json(genome_path)
        except Exception:
            genome = StrategyGenome(name="Apex_Default")
        self.base_solver = ParameterizedEvolutionarySolver(genome)

    def set_tactical_mode(self, new_mode: TacticalPlanMode):
        self.mode = new_mode

    def plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]:
        game_map = engine.game_map
        max_steps = engine.steps_per_day[engine.current_day - 1]
        patrols = [a for a in engine.agents.values() if a.agent_type == AgentType.PATROL]
        refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]

        # Tactical Branch 1: Plan Bravo (Day 1 Sabotage Trap)
        if self.mode == TacticalPlanMode.PLAN_BRAVO_SABOTAGE and engine.current_day == 1 and refuels:
            chokepoints = detect_chokepoints_and_plan_sabotage(game_map, num_teams=8)
            if chokepoints:
                refuel_actions = plan_sabotage_route(game_map, refuels[0], chokepoints, max_steps)
                # Patrol cars proceed with standard hunting
                base_plan = self.base_solver.plan_day(engine)
                base_plan[refuels[0].agent_id] = refuel_actions
                return base_plan

        # Tactical Branch 2: Plan Alpha (Flying Rendezvous Blitzkrieg)
        if self.mode == TacticalPlanMode.PLAN_ALPHA_BLITZ and refuels:
            refuel_actions, patrol_plans = plan_flying_rendezvous(game_map, refuels[0], patrols, max_steps)
            plans = dict(patrol_plans)
            plans[refuels[0].agent_id] = refuel_actions
            return plans

        # Tactical Branch 3: Plan Charlie / Standard Evolved Baseline
        return self.base_solver.plan_day(engine)
