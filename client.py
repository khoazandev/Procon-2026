"""
Official Tournament Client Bridge for Procon-2026 HEXUDON.
Loads the evolved Invincible Champion Genome and responds to match server requests in milliseconds.
Features pre-match optimal agent role declaration (PATROL vs REFUEL).
"""
import os
import json
import time
from typing import Optional, Dict, List, Any, Tuple
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from core.time_budget import TimeBudgetManager
from core.match_cache import MatchStateCache, PreFlightValidator
from solver.two_phase_orchestrator import TwoPhaseOrchestrator, DailyGoalEvaluator
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.fleet_role_allocator import allocate_fleet_roles


class ProconClient:
    def __init__(
        self,
        genome_path: str = "models/invincible_champion_genome.json",
        server_timeout_sec: float = 2.0,
        initial_rtt_ms: float = 100.0,
        safety_buffer_ms: float = 300.0,
        cache_dir: str = ".cache",
    ):
        self.solver = ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ, genome_path=genome_path)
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

    def compute_day_actions(self) -> str:
        """
        Computes actions for the current day and returns JSON string for submission.
        """
        if self.engine is None:
            raise ValueError("Match has not been set up yet.")

        t0 = time.perf_counter()
        plan = self.solver.plan_day(self.engine)
        elapsed_ms = (time.perf_counter() - t0) * 1000.0

        return self.format_plan_to_json(plan, elapsed_ms)

    def generate_emergency_fallback_plan(self) -> Tuple[str, Dict[int, List[AgentAction]]]:
        """
        Generates a 100% valid stationary WAIT plan for all fleet agents across all remaining steps.
        Used as a fail-safe base plan if Phase 1 computation raises an exception or fails validation.
        """
        if self.engine is None:
            raise ValueError("Match has not been set up yet.")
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

    def compute_day_two_phase(
        self,
        server_timeout_sec: Optional[float] = None,
        deep_solver: Optional[Any] = None,
    ) -> Tuple[str, Optional[str], Dict[str, Any]]:
        """
        Executes two-phase turn computation:
        - Starts time budget with half-rtt offset.
        - Computes phase 1 (< 1ms). Validates with PreFlightValidator.
        - Evaluates daily goal via DailyGoalEvaluator.
        - If 100% target chains met, sets early_exit=True, returns (plan1_json, None, meta).
        - If not 100% and can_run_phase_2(), runs phase 2 with remaining budget. If improved, validates and returns (plan1_json, plan2_json, meta).
        """
        if self.engine is None:
            raise ValueError("Match has not been set up yet.")

        if server_timeout_sec is not None:
            self.time_budget.server_timeout_sec = float(server_timeout_sec)

        # 1. Start time budget with half-rtt offset
        self.time_budget.start_day()

        # 2. Compute Phase 1 (< 1-2 ms)
        t0 = time.perf_counter()
        plan_1 = self.orchestrator.run_phase_1(self.engine)
        p1_latency_ms = (time.perf_counter() - t0) * 1000.0

        # Validate with PreFlightValidator
        max_steps = self.engine.steps_per_day[self.engine.current_day - 1]
        valid1, _ = PreFlightValidator.validate_actions(
            self.engine.game_map, self.engine.agents, plan_1, max_steps
        )
        if not valid1:
            plan_1 = {
                aid: [AgentAction(action_type=AgentActionType.WAIT, wait_steps=max_steps)]
                for aid in self.engine.agents
            }

        plan1_json = self.format_plan_to_json(plan_1, p1_latency_ms)

        # 3. Evaluate daily goal via DailyGoalEvaluator
        all_met, chains_count, udons_count = DailyGoalEvaluator.evaluate(self.engine, plan_1)

        # 4. If 100% target chains met -> early exit
        if all_met:
            meta = {
                "phase_1_latency_ms": round(p1_latency_ms, 3),
                "early_exit": True,
                "chains_count": chains_count,
                "udons_count": udons_count,
                "phase_2_latency_ms": None,
                "phase_2_improved": False,
                "day": self.engine.current_day,
            }
            return plan1_json, None, meta

        # 5. If not 100% met and can_run_phase_2(), run phase 2
        plan_2 = None
        p2_latency_ms = None
        phase_2_improved = False
        final_chains = chains_count
        final_udons = udons_count

        if self.time_budget.can_run_phase_2(min_budget_sec=0.50):
            remaining_budget = self.time_budget.get_remaining_budget()
            t_p2_start = time.perf_counter()
            cand_plan_2 = self.orchestrator.run_phase_2(
                self.engine,
                time_budget_sec=remaining_budget,
                base_plan=plan_1,
                deep_solver=deep_solver,
            )
            p2_latency_ms = (time.perf_counter() - t_p2_start) * 1000.0

            if cand_plan_2 is not None:
                valid2, _ = PreFlightValidator.validate_actions(
                    self.engine.game_map, self.engine.agents, cand_plan_2, max_steps
                )
                if valid2:
                    plan_2 = cand_plan_2
                    phase_2_improved = True
                    _, final_chains, final_udons = DailyGoalEvaluator.evaluate(self.engine, plan_2)

        plan2_json = (
            self.format_plan_to_json(plan_2, p2_latency_ms)
            if (plan_2 is not None and phase_2_improved)
            else None
        )

        meta = {
            "phase_1_latency_ms": round(p1_latency_ms, 3),
            "early_exit": False,
            "chains_count": final_chains,
            "udons_count": final_udons,
            "phase_2_latency_ms": round(p2_latency_ms, 3) if p2_latency_ms is not None else None,
            "phase_2_improved": phase_2_improved,
            "day": self.engine.current_day,
        }
        return plan1_json, plan2_json, meta


if __name__ == "__main__":
    print("🏆 Procon-2026 HEXUDON Tournament Client Ready.")
    print("Usage: Import ProconClient and call client.load_from_server_json(payload)")
