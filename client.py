"""
Official Tournament Client Bridge for Procon-2026 HEXUDON.
Plans each day with ApexChampionSolver and responds to match server requests in milliseconds.
Features pre-match optimal agent role declaration (PATROL vs REFUEL).
"""
import copy
import json
import time
from typing import Optional, Dict, List, Any, Tuple, Union
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from core.time_budget import TimeBudgetManager
from core.match_cache import MatchStateCache, PreFlightValidator
from solver.two_phase_orchestrator import TwoPhaseOrchestrator, DailyGoalEvaluator
from solver.anytime_local_search import is_rank_improvement
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.fleet_role_allocator import allocate_fleet_roles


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

    def commit_day_plan(self, plan: Union[Dict[int, List[AgentAction]], str, None]) -> None:
        """
        Commits the executed day plan to internal engine memory so cross-day
        all_collected_chains, daily_unique_chains_sum, and total_udons_collected
        persist accurately across Day 1 -> Day N in live matches.
        """
        if self.engine is None or not plan:
            return
        parsed_plan: Dict[int, List[AgentAction]] = {}
        if isinstance(plan, str):
            try:
                raw = json.loads(plan)
                actions_dict = raw.get("actions", raw) if isinstance(raw, dict) else {}
                for aid_str, acts in actions_dict.items():
                    aid = int(aid_str)
                    parsed_acts: List[AgentAction] = []
                    for a in acts:
                        if a.get("type") == "MOVE":
                            parsed_acts.append(
                                AgentAction(AgentActionType.MOVE, target_cell_id=int(a["target"]))
                            )
                        elif a.get("type") == "WAIT":
                            parsed_acts.append(
                                AgentAction(AgentActionType.WAIT, wait_steps=int(a.get("steps", 1)))
                            )
                    parsed_plan[aid] = parsed_acts
            except Exception:
                return
        elif isinstance(plan, dict):
            parsed_plan = plan
        else:
            return

        sim_engine = copy.deepcopy(self.engine)
        max_day_steps = sim_engine.steps_per_day[sim_engine.current_day - 1]
        sim_engine.simulate_day_discrete(parsed_plan, max_day_steps=max_day_steps)

        day_chains = set()
        for a in sim_engine.agents.values():
            day_chains.update(a.daily_collected_chains)

        self.engine.all_collected_chains.update(day_chains)
        self.engine.daily_unique_chains_sum += len(day_chains)
        self.engine.total_udons_collected = sim_engine.total_udons_collected

    def declare_initial_agent_roles(self, payload: Dict[str, Any]) -> List[Dict[str, Any]]:
        """
        Pre-match configuration phase:
        Calculates optimal fleet roles (PATROL vs REFUEL) and returns declaration list for server.
        """
        width = payload["width"]
        height = payload["height"]
        terrain_grid = [TerrainType(t) for t in payload["terrain_grid"]]

        spots = {}
        for s in payload.get("spots", []):
            spot = UdonSpot(
                spot_id=s["spot_id"],
                cell_id=s["cell_id"],
                chain_id=s["chain_id"],
                max_stock=s["max_stock"],
                current_stock=s.get("current_stock", s["max_stock"]),
            )
            spots[spot.cell_id] = spot

        game_map = GameMap(width=width, height=height, terrain_grid=terrain_grid, spots=spots)

        starting_cells = {a["agent_id"]: a["cell_id"] for a in payload.get("agents", [])}
        roles = allocate_fleet_roles(game_map, starting_cells)

        return [
            {"agent_id": aid, "agent_type": int(role)}
            for aid, role in roles.items()
        ]

    def load_from_server_json(self, payload: Dict[str, Any]):
        """
        Parses standard Procon server JSON format into internal engine.
        Auto-allocates roles if agent_type is not yet assigned.
        """
        width = payload["width"]
        height = payload["height"]
        terrain_grid = [TerrainType(t) for t in payload["terrain_grid"]]

        spots = {}
        for s in payload.get("spots", []):
            spot = UdonSpot(
                spot_id=s["spot_id"],
                cell_id=s["cell_id"],
                chain_id=s["chain_id"],
                max_stock=s["max_stock"],
                current_stock=s.get("current_stock", s["max_stock"]),
            )
            spots[spot.cell_id] = spot

        road_states = {}
        for cid_str, rstate in payload.get("road_states", {}).items():
            road_states[int(cid_str)] = RoadState(rstate)

        game_map = GameMap(width=width, height=height, terrain_grid=terrain_grid, spots=spots, road_states=road_states)

        raw_agents = payload.get("agents", [])
        # Check if roles are already assigned
        needs_roles = any("agent_type" not in a or a["agent_type"] is None for a in raw_agents)
        if needs_roles:
            starting_cells = {a["agent_id"]: a["cell_id"] for a in raw_agents}
            roles = allocate_fleet_roles(game_map, starting_cells)
        else:
            roles = {a["agent_id"]: AgentType(a["agent_type"]) for a in raw_agents}

        agents = {}
        for a in raw_agents:
            aid = a["agent_id"]
            atype = roles[aid]
            agent = AgentState(
                agent_id=aid,
                agent_type=atype,
                cell_id=a["cell_id"],
                fuel=a.get("fuel", 12 if atype == AgentType.PATROL else 100),
                max_fuel=a.get("max_fuel", 12 if atype == AgentType.PATROL else 100),
            )
            agents[agent.agent_id] = agent

        match_days = payload.get("match_days", 5)
        steps_per_day = payload.get("steps_per_day", [30] * match_days)

        self.latest_payload = payload
        if "response_time_sec" in payload:
            self.time_budget.server_timeout_sec = float(payload["response_time_sec"])
        elif "server_timeout_sec" in payload:
            self.time_budget.server_timeout_sec = float(payload["server_timeout_sec"])

        self.setup_match(game_map, agents, match_days, steps_per_day)

    def format_plan_to_json(
        self,
        plan: Dict[int, List[AgentAction]],
        elapsed_ms: float = 0.0,
    ) -> str:
        """Serializes domain plan to server-compliant JSON format."""
        formatted_actions = {}
        for agent_id, actions in plan.items():
            action_list = []
            for act in actions:
                if act.action_type == AgentActionType.MOVE:
                    action_list.append({"type": "MOVE", "target": act.target_cell_id})
                else:
                    action_list.append({"type": "WAIT", "steps": act.wait_steps})
            formatted_actions[str(agent_id)] = action_list

        response = {
            "day": self.engine.current_day if self.engine else 1,
            "actions": formatted_actions,
            "computation_time_ms": round(elapsed_ms, 3),
        }
        return json.dumps(response, indent=2)

    def generate_emergency_fallback_plan(self) -> Tuple[str, Dict[int, List[AgentAction]]]:
        """
        Generates a 100% valid stationary WAIT plan for all fleet agents across all remaining steps.
        Used as a fail-safe base plan if Phase 1 computation raises an exception or fails validation.
        """
        if self.engine is None:
            return json.dumps({"day": 1, "actions": {}, "computation_time_ms": 0.0}), {}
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


if __name__ == "__main__":
    print("🏆 Procon-2026 HEXUDON Tournament Client Ready.")
    print("Usage: Import ProconClient and call client.load_from_server_json(payload)")
