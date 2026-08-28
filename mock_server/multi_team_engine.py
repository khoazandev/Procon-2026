import copy
import time
from core.terrain import TerrainType, RoadState
from core.map import GameMap
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.traffic import TrafficTracker
from core.simulator import SimulationEngine, MatchScore

class MultiTeamSimulationEngine:
    """
    Official Multi-Team Match Engine for Procon-2026 HEXUDON.
    Simulates 2 to 8 competing teams simultaneously on the same map with exact traffic dynamics.
    """
    def __init__(
        self,
        base_map: GameMap,
        teams_agents: dict[str, dict[int, AgentState]],  # team_id -> agent_dict
        match_days: int = 5,
        steps_per_day: list[int] | None = None,
        congestion_threshold: float = 3.0,
        jam_threshold: float = 6.0,
    ):
        self.base_map = base_map
        self.team_ids = list(teams_agents.keys())
        self.num_teams = len(self.team_ids)
        self.match_days = match_days
        self.steps_per_day = steps_per_day if steps_per_day is not None else [25] * match_days

        self.traffic_tracker = TrafficTracker(congestion_threshold, jam_threshold)
        self.road_cell_ids = {
            cid for cid, t in enumerate(base_map.terrain_grid) if t == TerrainType.ROAD
        }

        # Initialize isolated simulation engine for each team
        self.team_engines: dict[str, SimulationEngine] = {}
        for team_id in self.team_ids:
            team_map = copy.deepcopy(base_map)
            team_agents = copy.deepcopy(teams_agents[team_id])
            self.team_engines[team_id] = SimulationEngine(
                game_map=team_map,
                agents=team_agents,
                match_days=match_days,
                steps_per_day=self.steps_per_day,
            )

    def run_match(self, solvers: dict[str, object]) -> list[dict]:
        """
        Runs the full multi-day, multi-team match and returns the final leaderboard ranked 1 to N.
        """
        for day in range(1, self.match_days + 1):
            # 1. Compute today's road states from all teams' previous traffic
            shared_road_states = self.traffic_tracker.compute_road_states(
                day=day,
                road_cell_ids=self.road_cell_ids,
                num_teams=self.num_teams,
            )

            # Update road states in each team's map
            for engine in self.team_engines.values():
                engine.game_map.road_states = copy.deepcopy(shared_road_states)

            # 2. Get plans from all solvers for today
            day_plans: dict[str, dict[int, list[AgentAction]]] = {}
            for team_id, solver in solvers.items():
                engine = self.team_engines[team_id]
                t0 = time.time()
                plan = solver.plan_day(engine)
                elapsed_ms = (time.time() - t0) * 1000
                engine.total_response_time_ms += elapsed_ms
                day_plans[team_id] = plan

            # 3. Simulate day step-by-step across all teams and record road stops
            max_day_steps = self.steps_per_day[day - 1]
            for step in range(max_day_steps):
                for team_id in self.team_ids:
                    engine = self.team_engines[team_id]
                    plan = day_plans[team_id]

                    # Execute actions
                    for agent_id, acts in plan.items():
                        if step < len(acts):
                            engine.execute_agent_action(agent_id, acts[step])

                    # Record road stops for all agents of this team
                    for agent in engine.agents.values():
                        if agent.cell_id in self.road_cell_ids:
                            self.traffic_tracker.record_stop(
                                day=day,
                                team_id=team_id,
                                cell_id=agent.cell_id,
                                steps=1,
                            )

                    engine.current_step += 1

            # 4. Advance day for all teams
            if day < self.match_days:
                for engine in self.team_engines.values():
                    engine.advance_day()

        # 5. Calculate scores and produce official leaderboard
        results = []
        for team_id, engine in self.team_engines.items():
            score = engine.calculate_scores()
            results.append({
                "team_id": team_id,
                "score_obj": score,
                "unique_chains": score.unique_chains_total,
                "daily_sum": score.daily_unique_chains_sum,
                "total_udons": score.total_udons,
                "response_time_ms": score.response_time_ms,
            })

        # Sort using official MatchScore comparator (higher score_obj is better)
        results.sort(key=lambda r: r["score_obj"], reverse=True)

        for rank_idx, r in enumerate(results, start=1):
            r["rank"] = rank_idx

        return results
