import copy
import time
from typing import Dict, List, Any, Tuple
from core.terrain import TerrainType
from core.map import GameMap
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.traffic import TrafficTracker
from core.simulator import SimulationEngine, simulate_day, pad_plan
from core.match_cache import PreFlightValidator
from mock_server.replay_manager import MatchReplay

TEAM_PALETTE = [
    "#38bdf8",  # Sky Blue (Apex)
    "#f87171",  # Red (Saboteur)
    "#fbbf24",  # Amber (Greedy)
    "#34d399",  # Emerald (AStar)
    "#a78bfa",  # Violet (Random)
    "#f472b6",  # Pink
    "#818cf8",  # Indigo
    "#2dd4bf",  # Teal
]


class MultiTeamSimulationEngine:
    """
    Official Multi-Team Match Engine for Procon-2026 HEXUDON.
    Simulates 2 to 8 competing teams simultaneously on the same map with exact traffic dynamics.
    Supports step-by-step recording into MatchReplay JSON structure.
    """
    def __init__(
        self,
        base_map: GameMap,
        teams_agents: dict[str, dict[int, AgentState]],  # team_id -> agent_dict
        match_days: int = 5,
        steps_per_day: list[int] | None = None,
        congestion_threshold: float = 3.0,
        jam_threshold: float = 6.0,
        match_seed: int = 42,
        match_id: str | None = None,
    ):
        self.base_map = base_map
        self.team_ids = list(teams_agents.keys())
        self.num_teams = len(self.team_ids)
        self.match_days = match_days
        self.steps_per_day = steps_per_day if steps_per_day is not None else [25] * match_days
        self.congestion_threshold = congestion_threshold
        self.jam_threshold = jam_threshold
        self.match_seed = match_seed
        self.match_id = match_id or f"match_{int(time.time() * 1000)}"
        self.disqualified_days: dict[str, set[int]] = {tid: set() for tid in self.team_ids}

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

    def run_match_with_replay(self, solvers: dict[str, object]) -> Tuple[list[dict], MatchReplay]:
        return self.run_match(solvers, return_replay=True)

    def run_match(self, solvers: dict[str, object], return_replay: bool = False):
        """
        Runs the full multi-day, multi-team match and returns the final leaderboard ranked 1 to N.
        Optionally returns (results, match_replay).
        """
        replay_days: List[Dict[str, Any]] = []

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

            # Record initial road states for replay
            road_states_start = {str(k): int(v) for k, v in shared_road_states.items()}
            day_ticks: List[Dict[str, Any]] = []
            max_day_steps = self.steps_per_day[day - 1]

            # 2. Get plans from all solvers for today and validate via PreFlightValidator
            day_plans: dict[str, dict[int, list[AgentAction]]] = {}
            for team_id, solver in solvers.items():
                engine = self.team_engines[team_id]
                t0 = time.time()
                # Check if solver expects engine or bot arguments
                if hasattr(solver, "plan_day"):
                    try:
                        plan = solver.plan_day(engine)
                    except TypeError:
                        # BaseArenaBot style signature
                        plan = solver.plan_day(
                            game_map=engine.game_map,
                            agents=engine.agents,
                            day=day,
                            steps=max_day_steps,
                            day_road_states=shared_road_states,
                        )
                else:
                    plan = {}
                elapsed_ms = (time.time() - t0) * 1000
                engine.total_response_time_ms += elapsed_ms

                plan = pad_plan(engine.game_map, engine.agents, plan or {}, max_day_steps)
                valid, _msg = PreFlightValidator.validate_actions(
                    engine.game_map, engine.agents, plan, max_day_steps
                )
                if not valid:
                    self.disqualified_days[team_id].add(day)
                    plan = {
                        aid: [AgentAction(AgentActionType.WAIT, None, wait_steps=max_day_steps)]
                        for aid in engine.agents
                    }
                day_plans[team_id] = plan

            day_results = {}
            for team_id in self.team_ids:
                engine = self.team_engines[team_id]
                r = simulate_day(engine.game_map, engine.agents, day_plans[team_id], max_day_steps,
                                 strict=True, record_trace=True)
                day_results[team_id] = r
                for c, n in r.stays.items():
                    if c in self.road_cell_ids:
                        self.traffic_tracker.record_stop(day=day, cell_id=c, steps=n)

            for team_id in self.team_ids:
                engine = self.team_engines[team_id]
                engine.apply_day_result(day_results[team_id])
                engine.current_step = max_day_steps

            # Replay ticks from traces (state after reflect phase step+1).
            for step in range(max_day_steps):
                step_teams_data, step_traffic_stops = {}, {}
                for team_id in self.team_ids:
                    engine = self.team_engines[team_id]
                    trace = day_results[team_id].trace
                    prev = trace[step - 1] if step > 0 else None
                    agents_step_info = []
                    for aid, agent in engine.agents.items():
                        c, f = trace[step][aid]
                        moved = prev is not None and prev[aid][0] != c
                        agents_step_info.append({
                            "agent_id": aid,
                            "type": "REFUEL" if agent.agent_type == AgentType.REFUEL else "PATROL",
                            "cell_id": c, "fuel": f, "max_fuel": agent.max_fuel,
                            "action": "MOVE" if moved else "WAIT",
                            "target_cell_id": c if moved else None,
                        })
                        if c in self.road_cell_ids:
                            step_traffic_stops[str(c)] = step_traffic_stops.get(str(c), 0) + 1
                    snap = engine.calculate_scores()
                    step_teams_data[team_id] = {
                        "agents": agents_step_info,
                        "daily_chains": snap.daily_unique_chains_sum,
                        "total_chains": snap.unique_chains_total,
                        "total_udons": snap.total_udons,
                    }
                day_ticks.append({"step": step, "teams": step_teams_data, "traffic_stops": step_traffic_stops})

            replay_days.append({
                "day": day,
                "steps": max_day_steps,
                "road_states_start": road_states_start,
                "ticks": day_ticks,
            })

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

        # Sort using official MatchScore comparator
        results.sort(key=lambda r: r["score_obj"], reverse=True)

        for rank_idx, r in enumerate(results, start=1):
            r["rank"] = rank_idx

        if not return_replay:
            return results

        # Construct MatchReplay
        replay_teams = []
        for idx, tid in enumerate(self.team_ids):
            color = TEAM_PALETTE[idx % len(TEAM_PALETTE)]
            bot_obj = solvers.get(tid)
            bot_name = getattr(bot_obj, "name", type(bot_obj).__name__)
            replay_teams.append({
                "team_id": tid,
                "color": color,
                "bot_type": bot_name,
            })

        board_spots = [
            {
                "spot_id": s.spot_id,
                "cell_id": s.cell_id,
                "chain_id": s.chain_id,
                "max_stock": s.max_stock,
                "current_stock": s.current_stock,
            }
            for s in self.base_map.spots.values()
        ]

        final_ranking = [
            {
                "rank": r["rank"],
                "team_id": r["team_id"],
                "total_unique_chains": r["unique_chains"],
                "daily_chains_sum": r["daily_sum"],
                "total_udons": r["total_udons"],
                "total_response_time_ms": r["response_time_ms"],
            }
            for r in results
        ]

        fuel_limits = next(
            (
                a.max_fuel
                for eng in self.team_engines.values()
                for a in eng.agents.values()
                if a.agent_type == AgentType.PATROL
            ),
            12,
        )

        match_replay = MatchReplay(
            schema_version="1.0.0",
            match_id=self.match_id,
            match_seed=self.match_seed,
            meta={
                "width": self.base_map.width,
                "height": self.base_map.height,
                "num_days": self.match_days,
                "steps_per_day": self.steps_per_day,
                "fuel_limits": fuel_limits,
                "busy_threshold": self.congestion_threshold,
                "jammed_threshold": self.jam_threshold,
            },
            teams=replay_teams,
            board={
                "terrain_grid": [int(t) for t in self.base_map.terrain_grid],
                "spots": board_spots,
            },
            days=replay_days,
            final_ranking=final_ranking,
        )

        return results, match_replay
