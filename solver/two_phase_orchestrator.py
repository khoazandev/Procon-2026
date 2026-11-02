import copy
import time
import threading
from typing import Dict, List, Tuple, Optional, Any
from core.simulator import SimulationEngine
from core.map import GameMap
from core.agent import AgentAction, AgentActionType, AgentType, AgentState
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.cross_day_positioner import CrossDayPositioner


class WatchdogTimer:
    """
    Cooperative Watchdog Timer.
    Takes either an absolute deadline timestamp or relative timeout in seconds,
    and sets stop_event when deadline/timeout expires.
    """
    def __init__(self, deadline: float, stop_event: threading.Event, is_timeout: bool = False):
        self.stop_event = stop_event
        self.deadline = deadline
        self.is_timeout = is_timeout
        if is_timeout:
            delay = max(0.0, float(deadline))
        else:
            now = time.perf_counter()
            if deadline > now:
                delay = max(0.0, deadline - now)
            else:
                if deadline > 0 and (now - deadline > 10.0):
                    delay = float(deadline)
                else:
                    delay = max(0.0, deadline - now)
        self.timer = threading.Timer(delay, self._trigger)
        self.timer.daemon = True

    def start(self) -> None:
        self.timer.start()

    def cancel(self) -> None:
        self.timer.cancel()

    def _trigger(self) -> None:
        self.stop_event.set()

    def __enter__(self) -> "WatchdogTimer":
        self.start()
        return self

    def __exit__(self, exc_type, exc_val, exc_tb) -> None:
        self.cancel()

    @property
    def is_alive(self) -> bool:
        return self.timer.is_alive()


class DailyGoalEvaluator:
    """Evaluates whether a planned trajectory achieves 100% of available daily unique chains."""

    @staticmethod
    def evaluate(
        engine: SimulationEngine,
        plan: Dict[int, List[AgentAction]],
    ) -> Tuple[bool, int, int]:
        # Local simulation clone
        sim_map = copy.deepcopy(engine.game_map)
        sim_agents = copy.deepcopy(engine.agents)
        sim_engine = SimulationEngine(
            game_map=sim_map,
            agents=sim_agents,
            match_days=1,
            steps_per_day=[engine.steps_per_day[engine.current_day - 1]],
        )
        sim_engine.all_collected_chains = copy.copy(engine.all_collected_chains)

        # Execute actions synchronously in space-time across all agents
        max_day_steps = sim_engine.steps_per_day[0]
        act_ptrs = {aid: 0 for aid in sim_agents}
        for a in sim_agents.values():
            a.busy_until_step = 0

        # Check initial refueling
        sim_engine.check_and_apply_refueling()

        for t in range(max_day_steps):
            sim_engine.current_step = t
            for aid, agent in sim_agents.items():
                if aid in plan and act_ptrs[aid] < len(plan[aid]):
                    if agent.busy_until_step <= t:
                        act = plan[aid][act_ptrs[aid]]
                        act_ptrs[aid] += 1
                        sim_engine.execute_agent_action(aid, act)
            sim_engine.check_and_apply_refueling()

        # Count collected chains
        collected_chains = set()
        total_udons = sim_engine.total_udons_collected
        for a in sim_agents.values():
            collected_chains.update(a.daily_collected_chains)

        # Target: all distinct chains currently present and unvisited on map with stock > 0
        available_chains = {
            s.chain_id for s in engine.game_map.spots.values()
            if s.current_stock > 0 and s.chain_id not in engine.all_collected_chains
        }
        if not available_chains:
            available_chains = {s.chain_id for s in engine.game_map.spots.values() if s.current_stock > 0}

        all_met = available_chains.issubset(collected_chains) if available_chains else True
        return all_met, len(collected_chains), total_udons


class TwoPhaseOrchestrator:
    """
    Coordinates Two-Phase turn execution:
    - Phase 1: Hungarian MCMF + Flying Rendezvous (< 2.0 ms execution, Safety Lock).
    - Phase 2: Cooperative Daemon Worker Thread bounded by WatchdogTimer.
    """
    def __init__(self, fast_solver: Optional[ApexChampionSolver] = None):
        self.fast_solver = fast_solver or ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ)

    def run_phase_1(self, engine: SimulationEngine, max_stops_per_patrol: Optional[int] = None) -> Dict[int, List[AgentAction]]:
        """Instant sub-millisecond execution for Safety Lock."""
        stops_limit = 3 if max_stops_per_patrol is None else max_stops_per_patrol
        try:
            base_plan = self.fast_solver.plan_day(engine, max_stops_per_patrol=stops_limit)
        except TypeError:
            base_plan = self.fast_solver.plan_day(engine)
        return CrossDayPositioner.extend_daily_plans(
            game_map=engine.game_map,
            agents=engine.agents,
            current_day=engine.current_day,
            match_days=engine.match_days,
            steps_per_day=engine.steps_per_day,
            base_plans=base_plan,
        )

    def run_phase_2(
        self,
        engine: SimulationEngine,
        time_budget_sec: float,
        base_plan: Dict[int, List[AgentAction]],
        deep_solver: Optional[Any] = None,
    ) -> Optional[Dict[int, List[AgentAction]]]:
        """
        Runs deep optimization in a daemon thread.
        Aborts cleanly if Watchdog fires before finding an improvement.
        Only returns an improved plan if it strictly improves over base_plan.
        """
        if time_budget_sec <= 0:
            return None

        stop_event = threading.Event()
        improved_plan_container: List[Optional[Dict[int, List[AgentAction]]]] = [None]

        _, base_chains, base_udons = DailyGoalEvaluator.evaluate(engine, base_plan)

        def worker_target():
            if deep_solver is not None:
                local_engine = copy.deepcopy(engine)
                start_t = time.perf_counter()
                best_cand = None
                base_actions_count = sum(len(acts) for acts in base_plan.values())
                best_c_score = (base_chains, base_udons, -base_actions_count)

                while not stop_event.is_set():
                    if time.perf_counter() - start_t > time_budget_sec:
                        break
                    try:
                        cand = deep_solver.plan_day(local_engine)
                        cand = CrossDayPositioner.extend_daily_plans(
                            game_map=engine.game_map,
                            agents=engine.agents,
                            current_day=engine.current_day,
                            match_days=engine.match_days,
                            steps_per_day=engine.steps_per_day,
                            base_plans=cand,
                        )
                        _, c_chains, c_udons = DailyGoalEvaluator.evaluate(engine, cand)
                        c_actions_count = sum(len(acts) for acts in cand.values())
                        c_score = (c_chains, c_udons, -c_actions_count)
                        if c_score > best_c_score:
                            best_c_score = c_score
                            best_cand = cand
                            improved_plan_container[0] = cand
                    except Exception:
                        break
                    time.sleep(0.005)

                if best_cand is not None and best_c_score > (base_chains, base_udons, -base_actions_count):
                    improved_plan_container[0] = best_cand
            else:
                from solver.anytime_local_search import (
                    AnytimeLocalSearchOptimizer,
                    precompute_distance_matrix,
                )
                patrols = [a for a in engine.agents.values() if a.agent_type == AgentType.PATROL]
                nodes = [p.cell_id for p in patrols] + list(engine.game_map.spots.keys())
                dist_matrix = precompute_distance_matrix(engine.game_map, nodes)
                optimizer = AnytimeLocalSearchOptimizer(
                    game_map=engine.game_map,
                    all_collected_chains=engine.all_collected_chains,
                    dist_matrix=dist_matrix,
                )
                max_steps = engine.steps_per_day[engine.current_day - 1]
                deadline = time.perf_counter() + time_budget_sec

                improved = optimizer.optimize(
                    patrols=patrols,
                    base_plans=base_plan,
                    max_steps=max_steps,
                    deadline=deadline,
                    stop_event=stop_event,
                )
                if improved is not None:
                    from solver.dynamic_intercept_planner import plan_dynamic_intercepts
                    full_cand = dict(base_plan)
                    full_cand.update(improved)
                    refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]
                    if refuels:
                        refuel_plans = plan_dynamic_intercepts(
                            game_map=engine.game_map,
                            refuels=refuels,
                            patrols=patrols,
                            patrol_plans=full_cand,
                            max_steps=max_steps,
                        )
                        full_cand.update(refuel_plans)
                    extended = CrossDayPositioner.extend_daily_plans(
                        game_map=engine.game_map,
                        agents=engine.agents,
                        current_day=engine.current_day,
                        match_days=engine.match_days,
                        steps_per_day=engine.steps_per_day,
                        base_plans=full_cand,
                    )
                    improved_plan_container[0] = extended

        worker_thread = threading.Thread(target=worker_target, daemon=True)
        watchdog = WatchdogTimer(time_budget_sec, stop_event, is_timeout=True)
        watchdog.start()

        try:
            worker_thread.start()
            worker_thread.join(timeout=time_budget_sec)
        finally:
            stop_event.set()
            watchdog.cancel()
            worker_thread.join(timeout=0.05)

        return improved_plan_container[0]
