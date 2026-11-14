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
    """Full-fleet day simulation (incl. co-location refueling) used to judge plans."""

    @staticmethod
    def _simulate(engine: SimulationEngine, plan: Dict[int, List[AgentAction]]) -> Tuple[set, int]:
        from core.simulator import simulate_day
        max_day_steps = engine.steps_per_day[engine.current_day - 1]
        res = simulate_day(engine.game_map, engine.agents, plan, max_day_steps, strict=False)
        collected_chains = set(res.chains)
        for a in engine.agents.values():
            collected_chains.update(a.daily_collected_chains)
        return collected_chains, engine.total_udons_collected + res.udons

    @staticmethod
    def evaluate(
        engine: SimulationEngine,
        plan: Dict[int, List[AgentAction]],
    ) -> Tuple[bool, int, int]:
        collected_chains, total_udons = DailyGoalEvaluator._simulate(engine, plan)

        # Target: all distinct chains currently present and unvisited on map with stock > 0
        available_chains = {
            s.chain_id for s in engine.game_map.spots.values()
            if s.current_stock > 0 and s.chain_id not in engine.all_collected_chains
        }
        if not available_chains:
            available_chains = {s.chain_id for s in engine.game_map.spots.values() if s.current_stock > 0}

        all_met = available_chains.issubset(collected_chains) if available_chains else True
        return all_met, len(collected_chains), total_udons

    @staticmethod
    def score(engine: SimulationEngine, plan: Dict[int, List[AgentAction]]) -> Tuple[int, int, int]:
        """(all_time_chains, daily_chains, udons) in official ranking order."""
        collected_chains, total_udons = DailyGoalEvaluator._simulate(engine, plan)
        return len(set(engine.all_collected_chains) | collected_chains), len(collected_chains), total_udons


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
        try:
            base_plan = self.fast_solver.plan_day(
                engine, max_stops_per_patrol=max_stops_per_patrol, apply_positioning=False
            )
        except TypeError:
            try:
                base_plan = self.fast_solver.plan_day(engine, max_stops_per_patrol=max_stops_per_patrol)
            except TypeError:
                base_plan = self.fast_solver.plan_day(engine)
        return CrossDayPositioner.extend_daily_plans(
            game_map=engine.game_map,
            agents=engine.agents,
            current_day=engine.current_day,
            match_days=engine.match_days,
            steps_per_day=engine.steps_per_day,
            base_plans=base_plan,
            all_collected_chains=engine.all_collected_chains,
        )

    def run_phase_2(
        self,
        engine: SimulationEngine,
        time_budget_sec: float,
        base_plan: Dict[int, List[AgentAction]],
        post_proc_reserve_sec: Optional[float] = None,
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

        def worker_target():
            start_t = time.perf_counter()
            from solver.anytime_local_search import (
                AnytimeLocalSearchOptimizer,
                precompute_distance_matrix,
            )
            patrols = [a for a in engine.agents.values() if a.agent_type == AgentType.PATROL]
            refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]
            nodes = [p.cell_id for p in patrols] + list(engine.game_map.spots.keys())
            dist_matrix = precompute_distance_matrix(engine.game_map, nodes)
            try:
                optimizer = AnytimeLocalSearchOptimizer(
                    game_map=engine.game_map,
                    all_collected_chains=engine.all_collected_chains,
                    dist_matrix=dist_matrix,
                    current_day=engine.current_day,
                    match_days=engine.match_days,
                    refuels=refuels,
                )
            except TypeError:
                optimizer = AnytimeLocalSearchOptimizer(
                    game_map=engine.game_map,
                    all_collected_chains=engine.all_collected_chains,
                    dist_matrix=dist_matrix,
                )
            max_steps = engine.steps_per_day[engine.current_day - 1]
            default_reserve = (
                min(0.16, max(0.05 if max_steps > 64 else 0.02, time_budget_sec * 0.12))
                if time_budget_sec >= 0.08
                else (0.015 if time_budget_sec >= 0.04 else 0.0)
            )
            post_proc_reserve = max(default_reserve, post_proc_reserve_sec or 0.0)
            deadline = start_t + max(0.001, time_budget_sec - post_proc_reserve)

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
                improved_plan_container[0] = dict(full_cand)
                refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]
                # Frozen patrols rely on today's base refuel schedule: keep it untouched.
                if refuels and not getattr(optimizer, "last_frozen_ids", set()):
                    from solver.anytime_local_search import build_refuel_locked_prefixes
                    last_splits = getattr(optimizer, "last_splits", {}) or {}
                    locked_prefixes = dict(getattr(optimizer, "last_locked_prefixes", {}) or {})
                    if last_splits:
                        missing_refuels = [r for r in refuels if r.agent_id not in locked_prefixes]
                        if missing_refuels:
                            locked_prefixes.update(
                                build_refuel_locked_prefixes(
                                    engine.game_map,
                                    missing_refuels,
                                    base_plan,
                                    last_splits,
                                    max_steps,
                                    getattr(optimizer, "_last_split_checkpoints", None),
                                )
                            )
                    try:
                        refuel_plans = plan_dynamic_intercepts(
                            game_map=engine.game_map,
                            refuels=refuels,
                            patrols=patrols,
                            patrol_plans=full_cand,
                            max_steps=max_steps,
                            locked_prefixes=locked_prefixes,
                        )
                    except TypeError:
                        refuel_plans = plan_dynamic_intercepts(
                            game_map=engine.game_map,
                            refuels=refuels,
                            patrols=patrols,
                            patrol_plans=full_cand,
                            max_steps=max_steps,
                        )
                    full_cand.update(refuel_plans)
                    improved_plan_container[0] = dict(full_cand)
                extended = CrossDayPositioner.extend_daily_plans(
                    game_map=engine.game_map,
                    agents=engine.agents,
                    current_day=engine.current_day,
                    match_days=engine.match_days,
                    steps_per_day=engine.steps_per_day,
                    base_plans=full_cand,
                    all_collected_chains=engine.all_collected_chains,
                )
                if refuels and max_steps > 64 and not getattr(optimizer, "last_frozen_ids", set()):
                    from core.simulator import simulate_day
                    from core.match_cache import PreFlightValidator
                    from solver.anytime_local_search import build_refuel_locked_prefixes
                    sim_ext = simulate_day(engine.game_map, engine.agents, extended, max_steps, strict=False, record_trace=True)
                    r_ids = [r.agent_id for r in refuels]
                    post_ckpts = {}
                    post_splits = {}
                    for p in patrols:
                        pid = p.agent_id
                        prev_f = p.fuel
                        hits = []
                        for t_idx, snap in enumerate(sim_ext.trace, start=1):
                            pc_t, pf_t = snap[pid]
                            prev_c = p.cell_id if t_idx == 1 else sim_ext.trace[t_idx - 2][pid][0]
                            if (
                                pf_t == p.max_fuel
                                and (prev_f < p.max_fuel or pc_t != prev_c)
                                and any(snap[rid][0] == pc_t for rid in r_ids)
                            ):
                                hits.append((pc_t, t_idx))
                            prev_f = pf_t
                        if hits:
                            post_ckpts[pid] = hits
                            post_splits[pid] = hits[-1]
                    post_locked = dict(locked_prefixes)
                    if post_splits:
                        post_locked.update(
                            build_refuel_locked_prefixes(
                                engine.game_map, refuels, extended, post_splits, max_steps, post_ckpts
                            )
                        )
                    try:
                        refuel_plans_2 = plan_dynamic_intercepts(
                            game_map=engine.game_map,
                            refuels=refuels,
                            patrols=patrols,
                            patrol_plans=extended,
                            max_steps=max_steps,
                            locked_prefixes=post_locked,
                        )
                        ext2 = dict(extended)
                        ext2.update(refuel_plans_2)
                        ext3 = CrossDayPositioner.extend_daily_plans(
                            game_map=engine.game_map,
                            agents=engine.agents,
                            current_day=engine.current_day,
                            match_days=engine.match_days,
                            steps_per_day=engine.steps_per_day,
                            base_plans=ext2,
                            all_collected_chains=engine.all_collected_chains,
                        )
                        ok3, _ = PreFlightValidator.validate_actions(engine.game_map, engine.agents, ext3, max_steps)
                        if ok3:
                            extended = ext3
                    except Exception:
                        pass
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
