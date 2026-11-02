import copy
import time
from typing import Dict, List, Any, Tuple, Optional
from core.terrain import TerrainType, RoadState
from core.map import GameMap
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.traffic import TrafficTracker
from core.simulator import SimulationEngine, MatchScore
from core.match_cache import PreFlightValidator
from mock_server.replay_manager import MatchReplay, ReplayManager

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

    def _collect_udon_if_present(self, engine: SimulationEngine, agent: AgentState):
        if agent.agent_type == AgentType.PATROL and agent.cell_id in engine.game_map.spots:
            spot = engine.game_map.spots[agent.cell_id]
            if spot.spot_id not in agent.daily_collected_spots and spot.current_stock > 0:
                spot.current_stock -= 1
                agent.daily_collected_spots.add(spot.spot_id)
                agent.daily_collected_chains.add(spot.chain_id)
                agent.collected_chains.add(spot.chain_id)
                engine.all_collected_chains.add(spot.chain_id)
                engine.total_udons_collected += 1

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
                        opponent_positions = {
                            t: {a.agent_id: a.cell_id for a in e.agents.values()}
                            for t, e in self.team_engines.items() if t != team_id
                        }
                        plan = solver.plan_day(
                            game_map=engine.game_map,
                            agents=engine.agents,
                            day=day,
                            steps=max_day_steps,
                            day_road_states=shared_road_states,
                            opponent_positions=opponent_positions,
                        )
                else:
                    plan = {}
                elapsed_ms = (time.time() - t0) * 1000
                engine.total_response_time_ms += elapsed_ms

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

            # Track per-agent runtime state for discrete event simulation
            team_runtime_state: dict[str, dict[int, dict[str, Any]]] = {
                team_id: {
                    aid: {
                        "act_idx": 0,
                        "busy_until_step": 0,
                        "pending_target_cell": None,
                        "current_action": AgentAction(AgentActionType.WAIT, None, wait_steps=1),
                    }
                    for aid in self.team_engines[team_id].agents
                }
                for team_id in self.team_ids
            }

            # 3. Simulate day step-by-step across all teams and record road stops
            for step in range(max_day_steps):
                step_traffic_stops: Dict[str, int] = {}
                step_teams_data: Dict[str, Any] = {}

                for team_id in self.team_ids:
                    engine = self.team_engines[team_id]
                    plan = day_plans.get(team_id, {})
                    rt_agents = team_runtime_state[team_id]

                    # Phase 1 (Arrival): Process arrivals completing at this step
                    for agent_id, agent in engine.agents.items():
                        rt = rt_agents[agent_id]
                        if rt["pending_target_cell"] is not None and step >= rt["busy_until_step"]:
                            agent.cell_id = rt["pending_target_cell"]
                            rt["pending_target_cell"] = None
                            self._collect_udon_if_present(engine, agent)

                    # Phase 2 (Co-Location Refueling): Refuel patrols co-located with refuel cars
                    engine.check_and_apply_refueling()

                    # Phase 3 (Dispatch): Dispatch next action for idle agents
                    agents_step_info = []
                    for agent_id, agent in engine.agents.items():
                        rt = rt_agents[agent_id]
                        acts = plan.get(agent_id, [])
                        if step >= rt["busy_until_step"]:
                            if rt["act_idx"] < len(acts):
                                act = acts[rt["act_idx"]]
                                rt["act_idx"] += 1
                                if act.action_type == AgentActionType.WAIT:
                                    w = act.wait_steps if act.wait_steps and act.wait_steps > 0 else 1
                                    rt["busy_until_step"] = step + w
                                    rt["current_action"] = act
                                elif act.action_type == AgentActionType.MOVE:
                                    cost = engine.game_map.get_movement_cost(agent.cell_id)
                                    if agent.agent_type == AgentType.PATROL:
                                        agent.fuel -= cost.fuel
                                    rt["busy_until_step"] = step + cost.steps
                                    rt["pending_target_cell"] = act.target_cell_id
                                    rt["current_action"] = act
                            else:
                                rt["busy_until_step"] = step + 1
                                rt["current_action"] = AgentAction(AgentActionType.WAIT, None, wait_steps=1)

                        agent.busy_until_step = rt["busy_until_step"]
                        cur_act = rt["current_action"]
                        agents_step_info.append({
                            "agent_id": agent.agent_id,
                            "type": "REFUEL" if agent.agent_type == AgentType.REFUEL else "PATROL",
                            "cell_id": agent.cell_id,
                            "fuel": agent.fuel,
                            "max_fuel": agent.max_fuel,
                            "action": "MOVE" if cur_act.action_type == AgentActionType.MOVE else "WAIT",
                            "target_cell_id": cur_act.target_cell_id,
                        })

                    # Phase 4 (Traffic Stops & Replay Snapshot): Record road stops for all agents of this team
                    for agent in engine.agents.values():
                        if agent.cell_id in self.road_cell_ids:
                            self.traffic_tracker.record_stop(
                                day=day,
                                team_id=team_id,
                                cell_id=agent.cell_id,
                                steps=1,
                            )
                            c_key = str(agent.cell_id)
                            step_traffic_stops[c_key] = step_traffic_stops.get(c_key, 0) + 1

                    score_snap = engine.calculate_scores()
                    step_teams_data[team_id] = {
                        "agents": agents_step_info,
                        "daily_chains": score_snap.daily_unique_chains_sum,
                        "total_chains": score_snap.unique_chains_total,
                        "total_udons": score_snap.total_udons,
                    }

                    engine.current_step += 1

                day_ticks.append({
                    "step": step,
                    "teams": step_teams_data,
                    "traffic_stops": step_traffic_stops,
                })

            # End-of-Day Final Arrival (step == max_day_steps)
            for team_id in self.team_ids:
                engine = self.team_engines[team_id]
                rt_agents = team_runtime_state[team_id]
                for agent_id, agent in engine.agents.items():
                    rt = rt_agents[agent_id]
                    if rt["pending_target_cell"] is not None and rt["busy_until_step"] <= max_day_steps:
                        agent.cell_id = rt["pending_target_cell"]
                        rt["pending_target_cell"] = None
                        self._collect_udon_if_present(engine, agent)
                engine.check_and_apply_refueling()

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

        match_replay = MatchReplay(
            schema_version="1.0.0",
            match_id=self.match_id,
            match_seed=self.match_seed,
            meta={
                "width": self.base_map.width,
                "height": self.base_map.height,
                "num_days": self.match_days,
                "steps_per_day": self.steps_per_day,
                "fuel_limits": 12,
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
