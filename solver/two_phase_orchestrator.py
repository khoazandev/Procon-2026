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
        sim_map = copy.deepcopy(engine.game_map)
        sim_agents = copy.deepcopy(engine.agents)
        max_day_steps = engine.steps_per_day[engine.current_day - 1]
        sim_engine = SimulationEngine(
            game_map=sim_map,
            agents=sim_agents,
            match_days=1,
            steps_per_day=[max_day_steps],
        )
        sim_engine.all_collected_chains = copy.copy(engine.all_collected_chains)
        sim_engine.simulate_day_discrete(plan, max_day_steps=max_day_steps)
        collected_chains = set()
        for a in sim_agents.values():
            collected_chains.update(a.daily_collected_chains)
        return collected_chains, sim_engine.total_udons_collected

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
                min(0.25, max(0.02, time_budget_sec * 0.25))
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
                    last_splits = getattr(optimizer, "last_splits", {}) or {}
                    locked_prefixes = {}
                    if last_splits:
                        for r in refuels:
                            rc = r.cell_id
                            rs = 0
                            r_acts = base_plan.get(r.agent_id, [])
                            matched_pids = set()
                            target_cell = r.cell_id
                            target_step = 0
                            # Trace r's trajectory in base_plan to see which split patrols it serviced
                            step_cell = {0: rc}
                            for act in r_acts:
                                if rs >= max_steps:
                                    break
                                if act.action_type == AgentActionType.WAIT:
                                    w_st = act.wait_steps if act.wait_steps > 0 else 1
                                    nxt_s = min(max_steps, rs + w_st)
                                    for st in range(rs + 1, nxt_s + 1):
                                        step_cell[st] = rc
                                    rs = nxt_s
                                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                                    cst = engine.game_map.get_movement_cost(rc).steps
                                    nxt_s = min(max_steps, rs + cst)
                                    for st in range(rs + 1, min(max_steps, rs + cst - 1) + 1):
                                        step_cell[st] = rc
                                    rc = act.target_cell_id
                                    rs = nxt_s
                                    step_cell[rs] = rc
                            for st in range(rs + 1, max_steps + 1):
                                step_cell[st] = rc
                            for pid, (ref_c, meet_s) in last_splits.items():
                                if step_cell.get(meet_s) == ref_c:
                                    matched_pids.add(pid)
                                    if meet_s >= target_step:
                                        target_step = meet_s
                                        target_cell = ref_c
                            if matched_pids:
                                pref_acts = []
                                cur_c = r.cell_id
                                cur_s = 0
                                for act in r_acts:
                                    if cur_s >= target_step:
                                        break
                                    if act.action_type == AgentActionType.WAIT:
                                        w_st = act.wait_steps if act.wait_steps > 0 else 1
                                        take = min(w_st, target_step - cur_s)
                                        pref_acts.append(AgentAction(AgentActionType.WAIT, wait_steps=take))
                                        cur_s += take
                                    elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                                        cst = engine.game_map.get_movement_cost(cur_c).steps
                                        if cur_s + cst <= target_step:
                                            pref_acts.append(act)
                                            cur_s += cst
                                            cur_c = act.target_cell_id
                                        else:
                                            break
                                if cur_s < target_step:
                                    pref_acts.append(AgentAction(AgentActionType.WAIT, wait_steps=target_step - cur_s))
                                    cur_s = target_step
                                locked_prefixes[r.agent_id] = (pref_acts, target_cell, target_step, matched_pids)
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
