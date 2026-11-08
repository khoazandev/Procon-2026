"""
Official Tournament Client Bridge for Procon-2026 HEXUDON.
Plans each day with ApexChampionSolver and responds to match server requests in milliseconds.
Features pre-match optimal agent role declaration (PATROL vs REFUEL).
"""
import copy
import json
import time
from typing import Optional, Dict, List, Any, Tuple
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine, pad_plan, simulate_day
from core.wire import apply_day, build_agents, encode_plan, parse_config
from core.time_budget import TimeBudgetManager
from core.match_cache import MatchStateCache, PreFlightValidator
from solver.two_phase_orchestrator import TwoPhaseOrchestrator, DailyGoalEvaluator
from solver.anytime_local_search import is_rank_improvement
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode


class ProconClient:
    def __init__(
        self,
        server_timeout_sec: float = 2.0,
        initial_rtt_ms: float = 100.0,
        safety_buffer_ms: float = 300.0,
        cache_dir: str = ".cache",
    ):
        self.solver = ApexChampionSolver(TacticalPlanMode.PLAN_AUTO_ADAPTIVE)
        self.engine: Optional[SimulationEngine] = None
        self.time_budget = TimeBudgetManager(
            server_timeout_sec=server_timeout_sec,
            initial_rtt_ms=initial_rtt_ms,
            safety_buffer_ms=safety_buffer_ms,
        )
        self.orchestrator = TwoPhaseOrchestrator(fast_solver=self.solver)
        self.cache = MatchStateCache(cache_dir=cache_dir)
        self.latest_payload: Optional[Dict[str, Any]] = None

    def setup_match(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        match_days: int,
        steps_per_day: List[int],
    ):
        self.engine = SimulationEngine(
            game_map=game_map,
            agents=agents,
            match_days=match_days,
            steps_per_day=steps_per_day,
        )

    def commit_day_plan(self, plan: Optional[Dict[int, List[AgentAction]]]) -> None:
        """
        Commits the executed day plan to internal engine memory so cross-day
        all_collected_chains, daily_unique_chains_sum, and total_udons_collected
        persist accurately across Day 1 -> Day N in live matches.
        """
        if self.engine is None or not isinstance(plan, dict) or not plan:
            return

        sim_engine = copy.deepcopy(self.engine)
        max_day_steps = sim_engine.steps_per_day[sim_engine.current_day - 1]
        sim_engine.simulate_day_discrete(plan, max_day_steps=max_day_steps)

        day_chains = set()
        for a in sim_engine.agents.values():
            day_chains.update(a.daily_collected_chains)

        self.engine.all_collected_chains.update(day_chains)
        self.engine.daily_unique_chains_sum += len(day_chains)
        self.engine.total_udons_collected = sim_engine.total_udons_collected

    def setup_from_config(self, config, kinds):
        game_map, starts, params = parse_config(config)
        self.setup_match(game_map, build_agents(starts, kinds, params.fuel_limit),
                         len(params.day_steps), params.day_steps)
        self.params = params
        return params

    def start_day(self, info):
        day = apply_day(self.engine.game_map, self.engine.agents, info)
        self.engine.current_day = day + 1
        self.engine.current_step = 0
        return day

    def _day_steps(self):
        return self.engine.steps_per_day[self.engine.current_day - 1]

    def to_wire(self, plan):
        padded = pad_plan(self.engine.game_map, self.engine.agents, plan, self._day_steps())
        return encode_plan(self.engine.game_map, self.engine.agents, padded)

    def predict_end_state(self, plan):
        padded = pad_plan(self.engine.game_map, self.engine.agents, plan, self._day_steps())
        r = simulate_day(self.engine.game_map, self.engine.agents, padded, self._day_steps(), strict=True)
        return {aid: (r.cells[aid], r.fuels[aid]) for aid in sorted(self.engine.agents)}

    def format_plan_to_json(self, plan, elapsed_ms=0.0):
        """Official action arrays (one list per agent, 0..5 = direction, <0 = wait)."""
        return json.dumps(self.to_wire(plan))

    def generate_emergency_fallback_plan(self) -> Tuple[str, Dict[int, List[AgentAction]]]:
        """
        Generates a 100% valid stationary WAIT plan for all fleet agents across all remaining steps.
        Used as a fail-safe base plan if Phase 1 computation raises an exception or fails validation.
        """
        if self.engine is None:
            return "[]", {}
        max_steps = self.engine.steps_per_day[self.engine.current_day - 1]
        fallback_plan = {
            aid: [AgentAction(action_type=AgentActionType.WAIT, wait_steps=max_steps)]
            for aid in self.engine.agents
        }
        fallback_json = self.format_plan_to_json(fallback_plan, 0.0)
        return fallback_json, fallback_plan

    def compute_phase_1(self) -> Tuple[str, Dict[int, List[AgentAction]], Dict[str, Any]]:
        """
        Computes Phase 1 plan (< 50ms) using fast MCMF/greedy heuristics.
        Returns (plan1_json, plan_1, meta1).
        """
        if self.engine is None:
            raise ValueError("Match has not been set up yet.")
        self.time_budget.start_day()
        t0 = time.perf_counter()
        plan_1 = self.orchestrator.run_phase_1(self.engine)
        p1_latency_ms = (time.perf_counter() - t0) * 1000.0

        max_steps = self.engine.steps_per_day[self.engine.current_day - 1]
        valid1, _ = PreFlightValidator.validate_actions(
            self.engine.game_map, self.engine.agents, plan_1, max_steps
        )
        if not valid1:
            _, plan_1 = self.generate_emergency_fallback_plan()

        plan1_json = self.format_plan_to_json(plan_1, p1_latency_ms)
        all_met, chains_count, udons_count = DailyGoalEvaluator.evaluate(self.engine, plan_1)

        meta = {
            "phase_1_latency_ms": round(p1_latency_ms, 3),
            "all_met": all_met,
            "chains_count": chains_count,
            "udons_count": udons_count,
            "day": self.engine.current_day,
        }
        return plan1_json, plan_1, meta

    def compute_phase_2(
        self,
        base_plan: Dict[int, List[AgentAction]],
        time_budget_sec: Optional[float] = None,
        min_budget_sec: float = 0.15,
    ) -> Tuple[Optional[str], Optional[Dict[int, List[AgentAction]]], Dict[str, Any]]:
        """
        Computes Phase 2 Anytime Local Search within available remaining time budget.
        Removed the all_met early exit trap so Phase 2 always runs when budget >= min_budget_sec
        to maximize Udon harvesting and optimize steps for tie-breakers.
        Returns (plan2_json, improved_plan, meta2).
        """
        if self.engine is None:
            raise ValueError("Match has not been set up yet.")

        plan_2 = None
        p2_latency_ms = None
        phase_2_improved = False
        t_guard = time.perf_counter()
        base_score = DailyGoalEvaluator.score(self.engine, base_plan)
        guard_sec = time.perf_counter() - t_guard
        final_chains, final_udons = base_score[1], base_score[2]

        budget = (
            time_budget_sec
            if time_budget_sec is not None
            else self.time_budget.get_remaining_budget()
        )

        if budget >= min_budget_sec:
            max_steps = self.engine.steps_per_day[self.engine.current_day - 1]
            t_p2_start = time.perf_counter()
            # Reserve room for the final guard (one more full simulation) after Phase 2 returns.
            cand_plan_2 = self.orchestrator.run_phase_2(
                self.engine,
                time_budget_sec=budget,
                base_plan=base_plan,
                post_proc_reserve_sec=0.015 + 1.5 * guard_sec,
            )
            p2_latency_ms = (time.perf_counter() - t_p2_start) * 1000.0

            if cand_plan_2 is not None:
                valid2, _ = PreFlightValidator.validate_actions(
                    self.engine.game_map, self.engine.agents, cand_plan_2, max_steps
                )
                if valid2:
                    # Full-fleet simulation (incl. refueling). Only overwrite on a real
                    # (chains, udons) gain; anything else just costs response time.
                    c_score = DailyGoalEvaluator.score(self.engine, cand_plan_2)
                    if is_rank_improvement(c_score, base_score):
                        plan_2 = cand_plan_2
                        phase_2_improved = True
                        final_chains, final_udons = c_score[1], c_score[2]

        plan2_json = (
            self.format_plan_to_json(plan_2, p2_latency_ms)
            if (plan_2 is not None and phase_2_improved)
            else None
        )

        meta = {
            "phase_2_latency_ms": round(p2_latency_ms, 3) if p2_latency_ms is not None else None,
            "phase_2_improved": phase_2_improved,
            "early_exit": False,
            "chains_count": final_chains,
            "udons_count": final_udons,
            "day": self.engine.current_day,
        }
        return plan2_json, plan_2, meta
