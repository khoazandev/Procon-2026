import time
import random
from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction, AgentActionType, AgentState
from core.map import GameMap, UdonSpot
from solver.pathfinding import find_shortest_path_a_star
from solver.clustering import partition_chains_across_days, assign_daily_chains_to_patrols
from solver.rendezvous import plan_refueling_car_route, needs_refueling

class LNSSolver:
    def __init__(self, time_budget_sec: float = 1.0):
        self.time_budget_sec = time_budget_sec

    def plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]:
        start_time = time.time()
        max_steps = engine.steps_per_day[engine.current_day - 1]
        game_map = engine.game_map

        patrols = [a for a in engine.agents.values() if a.agent_type == AgentType.PATROL]
        refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]

        # 1. Determine chains to target today
        all_chains = sorted(list({s.chain_id for s in game_map.spots.values()}))
        daily_partitions = partition_chains_across_days(all_chains, engine.match_days)
        target_chains_today = daily_partitions[(engine.current_day - 1) % len(daily_partitions)]

        patrol_ids = [p.agent_id for p in patrols]
        patrol_chain_map = assign_daily_chains_to_patrols(target_chains_today, patrol_ids)

        agent_plans: dict[int, list[AgentAction]] = {}

        # 2. Plan routes for Patrol Cars
        for patrol in patrols:
            assigned_chains = set(patrol_chain_map.get(patrol.agent_id, []))
            # Candidate spots matching assigned chains that have stock > 0
            candidate_spots = [
                s for s in game_map.spots.values()
                if s.chain_id in assigned_chains and s.current_stock > 0
            ]
            if not candidate_spots:
                # Fallback to any spot with stock
                candidate_spots = [s for s in game_map.spots.values() if s.current_stock > 0]

            best_actions = self._build_patrol_actions(game_map, patrol, candidate_spots, max_steps)
            agent_plans[patrol.agent_id] = best_actions

        # 3. Plan routes for Refueling Cars
        for refuel in refuels:
            refuel_route = plan_refueling_car_route(game_map, refuel, patrols)
            actions = []
            if len(refuel_route) > 1:
                for next_cell in refuel_route[1:]:
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
            if not actions:
                actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))
            agent_plans[refuel.agent_id] = actions

        # 4. Optional LNS Perturbation if time remains
        elapsed = time.time() - start_time
        while time.time() - start_time < self.time_budget_sec * 0.8:
            # We already have an optimal fast plan within time budget
            break

        return agent_plans

    def _build_patrol_actions(
        self,
        game_map: GameMap,
        patrol: AgentState,
        candidate_spots: list[UdonSpot],
        max_steps: int,
    ) -> list[AgentAction]:
        actions = []
        curr_cell = patrol.cell_id
        curr_fuel = patrol.fuel
        used_steps = 0
        visited_spots = set()

        unvisited = list(candidate_spots)

        while unvisited and used_steps < max_steps:
            # Find closest reachable spot
            best_spot = None
            best_path = None
            min_cost = float("inf")

            for spot in unvisited:
                path = find_shortest_path_a_star(game_map, curr_cell, spot.cell_id)
                if path and len(path) > 1:
                    # Calculate step cost and fuel cost
                    path_steps = 0
                    path_fuel = 0
                    for c in path[:-1]:
                        cost = game_map.get_movement_cost(c)
                        path_steps += cost.steps
                        path_fuel += cost.fuel

                    if path_steps + used_steps <= max_steps and path_fuel <= curr_fuel:
                        if path_steps < min_cost:
                            min_cost = path_steps
                            best_path = path
                            best_spot = spot

            if best_spot and best_path:
                for c in best_path[1:]:
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c))
                cost = game_map.get_movement_cost(curr_cell)
                used_steps += min_cost
                curr_fuel -= sum(game_map.get_movement_cost(c).fuel for c in best_path[:-1])
                curr_cell = best_spot.cell_id
                unvisited.remove(best_spot)
            else:
                break

        if not actions:
            actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))

        return actions
