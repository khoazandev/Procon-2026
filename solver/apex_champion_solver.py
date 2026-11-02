from enum import Enum
import copy
from typing import Optional, Dict, List
from core.map import GameMap
from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction, AgentActionType, AgentState
from core.match_cache import PreFlightValidator
from solver.flying_rendezvous import plan_multi_flying_rendezvous
from solver.traffic_sabotage import detect_chokepoints_and_plan_sabotage, plan_sabotage_route
from solver.mcmf_vrp_optimizer import solve_mcmf_vrp_daily_plan
from solver.evolutionary_optimizer import StrategyGenome, ParameterizedEvolutionarySolver


class TacticalPlanMode(str, Enum):
    PLAN_ALPHA_BLITZ = "PLAN_ALPHA_BLITZ"       # Tấn công thần tốc gom Udon (MCMF + Flying Rendezvous)
    PLAN_BRAVO_SABOTAGE = "PLAN_BRAVO_SABOTAGE" # Gài bẫy kẹt xe đối thủ ở Ngày 1
    PLAN_CHARLIE_RANGE = "PLAN_CHARLIE_RANGE"   # Phòng thủ siêu tầm xa né tắc đường
    PLAN_OMEGA_MCTS = "PLAN_OMEGA_MCTS"         # 🧠 Chế độ Tư Duy Sâu AlphaZero MCTS


class ApexChampionSolver:
    """
    The Apex Grandmaster Championship Solver.
    Integrates all top-tier weapons:
    1. Multi-Fleet Flying Rendezvous (Hỗ trợ tùy ý 1, 2, 3... xe tiếp tế và bất kỳ số lượng xe tuần tra)
    2. Traffic Sabotage (Gài bẫy kẹt xe đối thủ)
    3. MCMF VRP (Quy hoạch toàn cục tối ưu toán học)
    4. AlphaZero MCTS Deep Lookahead (Tư duy sâu 5-10 bước - Lazy Loaded)
    5. Tactical Mode Switching (Chuyển đổi chiến thuật tác chiến tức thì)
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
        self._mcts_engine = None

    @property
    def mcts_engine(self):
        """Lazy loads PyTorch neural net and MCTS only when PLAN_OMEGA_MCTS is requested."""
        if self._mcts_engine is None:
            from solver.mcts_engine import HexudonMCTSEngine
            self._mcts_engine = HexudonMCTSEngine(num_simulations=20)
        return self._mcts_engine

    @mcts_engine.setter
    def mcts_engine(self, engine):
        self._mcts_engine = engine

    def set_tactical_mode(self, new_mode: TacticalPlanMode):
        self.mode = new_mode

    def plan_day(self, engine: SimulationEngine, max_stops_per_patrol: Optional[int] = None) -> Dict[int, List[AgentAction]]:
        game_map = engine.game_map
        max_steps = engine.steps_per_day[engine.current_day - 1]
        patrols = [a for a in engine.agents.values() if a.agent_type == AgentType.PATROL]
        refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]

        # Tactical Branch 1: Plan Bravo (Day 1 Sabotage Trap)
        if self.mode == TacticalPlanMode.PLAN_BRAVO_SABOTAGE and engine.current_day == 1 and refuels:
            chokepoints = detect_chokepoints_and_plan_sabotage(game_map, num_teams=8)
            if chokepoints:
                base_plan = self.base_solver.plan_day(engine)
                for r in refuels:
                    base_plan[r.agent_id] = plan_sabotage_route(game_map, r, chokepoints, max_steps)
                return base_plan

        # Tactical Branch 2: Plan Alpha (Multi-Fleet Flying Rendezvous Blitzkrieg)
        if self.mode == TacticalPlanMode.PLAN_ALPHA_BLITZ:
            return plan_multi_flying_rendezvous(
                game_map,
                refuels,
                patrols,
                max_steps,
                all_collected_chains=engine.all_collected_chains,
                current_day=engine.current_day,
                match_days=engine.match_days,
                max_stops_per_patrol=max_stops_per_patrol,
            )

        # Tactical Branch 3: Plan Omega (AlphaZero MCTS Deep Lookahead)
        if self.mode == TacticalPlanMode.PLAN_OMEGA_MCTS:
            step_actions = self.mcts_engine.run_mcts_search(engine)
            sim_spots = {cid: copy.copy(spot) for cid, spot in game_map.spots.items()}
            sim_map = GameMap(
                width=game_map.width,
                height=game_map.height,
                terrain_grid=game_map.terrain_grid,
                spots=sim_spots,
                road_states=dict(game_map.road_states),
            )
            sim_agents = {
                aid: AgentState(
                    agent_id=a.agent_id,
                    agent_type=a.agent_type,
                    cell_id=a.cell_id,
                    fuel=a.fuel,
                    max_fuel=a.max_fuel,
                    busy_until_step=a.busy_until_step,
                    daily_collected_spots=set(a.daily_collected_spots),
                    daily_collected_chains=set(a.daily_collected_chains),
                    collected_chains=set(a.collected_chains),
                )
                for aid, a in engine.agents.items()
            }
            sim_engine = SimulationEngine(
                game_map=sim_map,
                agents=sim_agents,
                match_days=engine.match_days,
                steps_per_day=list(engine.steps_per_day),
            )
            sim_engine.current_day = engine.current_day
            sim_engine.all_collected_chains = set(engine.all_collected_chains)

            opening_plan: Dict[int, List[AgentAction]] = {}
            used_steps: Dict[int, int] = {}
            for aid, act in step_actions.items():
                agent = sim_engine.agents[aid]
                if act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cost = sim_map.get_movement_cost(agent.cell_id)
                    ok, _ = sim_engine.execute_agent_action(aid, act)
                    if ok:
                        opening_plan[aid] = [act]
                        used_steps[aid] = cost.steps
                    else:
                        opening_plan[aid] = [AgentAction(AgentActionType.WAIT, wait_steps=1)]
                        used_steps[aid] = 1
                else:
                    w_steps = max(1, min(act.wait_steps, max_steps))
                    opening_plan[aid] = [AgentAction(AgentActionType.WAIT, wait_steps=w_steps)]
                    used_steps[aid] = w_steps

            rem_steps = max_steps - max(used_steps.values(), default=1)
            if rem_steps >= 1:
                sim_patrols = [a for a in sim_engine.agents.values() if a.agent_type == AgentType.PATROL]
                sim_refuels = [a for a in sim_engine.agents.values() if a.agent_type == AgentType.REFUEL]
                continuation = plan_multi_flying_rendezvous(
                    sim_map,
                    sim_refuels,
                    sim_patrols,
                    rem_steps,
                    all_collected_chains=sim_engine.all_collected_chains,
                    current_day=engine.current_day,
                    match_days=engine.match_days,
                    max_stops_per_patrol=max_stops_per_patrol,
                )
                combined_plan = {
                    aid: opening_plan.get(aid, []) + continuation.get(aid, [])
                    for aid in engine.agents
                }
                valid, _ = PreFlightValidator.validate_actions(game_map, engine.agents, combined_plan, max_steps)
                if valid:
                    return combined_plan

            return opening_plan

        # Tactical Branch 4: Plan Charlie / Standard Evolved Baseline
        return self.base_solver.plan_day(engine)
