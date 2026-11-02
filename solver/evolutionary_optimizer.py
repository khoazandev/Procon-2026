import random
import copy
import json
from dataclasses import dataclass, asdict
from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction, AgentActionType, AgentState
from core.map import GameMap, UdonSpot
from core.terrain import TerrainType
from core.coordinates import cell_id_to_xy, hex_distance
from solver.pathfinding import find_shortest_path_a_star
from solver.clustering import partition_chains_across_days, assign_daily_chains_to_patrols
from solver.flying_rendezvous import plan_multi_flying_rendezvous, plan_flying_rendezvous

@dataclass
class StrategyGenome:
    name: str = "Root_Genome"
    generation: int = 0
    chain_priority_weight: float = 8000.0
    stock_harvest_weight: float = 60.0
    step_cost_penalty: float = 1.0
    fuel_penalty_weight: float = 1.5
    jitter_dispersion_rate: float = 0.20
    fuel_safety_margin: int = 2
    road_caution_factor: float = 1.0

    def mutate(self, new_name: str) -> "StrategyGenome":
        # Gaussian perturbation with bounds clipping
        return StrategyGenome(
            name=new_name,
            generation=self.generation + 1,
            chain_priority_weight=max(500.0, self.chain_priority_weight * random.uniform(0.85, 1.25)),
            stock_harvest_weight=max(10.0, self.stock_harvest_weight * random.uniform(0.80, 1.30)),
            step_cost_penalty=max(0.2, self.step_cost_penalty * random.uniform(0.85, 1.15)),
            fuel_penalty_weight=max(0.1, self.fuel_penalty_weight * random.uniform(0.80, 1.25)),
            jitter_dispersion_rate=min(0.45, max(0.05, self.jitter_dispersion_rate + random.uniform(-0.05, 0.08))),
            fuel_safety_margin=random.choice([1, 2, 3]),
            road_caution_factor=max(0.0, self.road_caution_factor * random.uniform(0.80, 1.25)),
        )

    def to_json(self, file_path: str):
        with open(file_path, "w", encoding="utf-8") as f:
            json.dump(asdict(self), f, indent=2)

    @classmethod
    def from_json(cls, file_path: str) -> "StrategyGenome":
        with open(file_path, "r", encoding="utf-8") as f:
            data = json.load(f)
        return cls(**data)

class ParameterizedEvolutionarySolver:
    """
    Genome-Driven Adaptive Solver for Procon-2026 HEXUDON.
    Executes routing based on genetically optimized utility weights.
    """
    def __init__(self, genome: StrategyGenome):
        self.genome = genome

    def plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]:
        max_steps = engine.steps_per_day[engine.current_day - 1]
        game_map = engine.game_map

        patrols = [a for a in engine.agents.values() if a.agent_type == AgentType.PATROL]
        refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]

        # 1. Multi-Day Chain Allocation
        all_chains = sorted(list({s.chain_id for s in game_map.spots.values()}))
        daily_partitions = partition_chains_across_days(all_chains, engine.match_days)
        target_chains_today = daily_partitions[(engine.current_day - 1) % len(daily_partitions)]

        patrol_ids = [p.agent_id for p in patrols]
        patrol_chain_map = assign_daily_chains_to_patrols(target_chains_today, patrol_ids)

        agent_plans: dict[int, list[AgentAction]] = {}
        team_daily_collected_chains = set()

        # 2. Plan Patrol Routes with Genetic Utility Function
        for patrol in patrols:
            assigned_chains = set(patrol_chain_map.get(patrol.agent_id, []))
            
            primary_spots = [
                s for s in game_map.spots.values()
                if s.chain_id in assigned_chains and s.chain_id not in team_daily_collected_chains and s.current_stock > 0
            ]
            secondary_spots = [
                s for s in game_map.spots.values()
                if s.chain_id not in team_daily_collected_chains and s.current_stock > 0 and s not in primary_spots
            ]
            tertiary_spots = [
                s for s in game_map.spots.values()
                if s.current_stock > 0 and s not in primary_spots and s not in secondary_spots
            ]
            tertiary_spots.sort(key=lambda s: s.current_stock, reverse=True)

            if random.random() < self.genome.jitter_dispersion_rate:
                random.shuffle(primary_spots)
                random.shuffle(secondary_spots)

            candidate_spots = primary_spots + secondary_spots + tertiary_spots
            actions, visited_chains = self._build_genome_patrol_actions(game_map, patrol, candidate_spots, max_steps)
            agent_plans[patrol.agent_id] = actions
            team_daily_collected_chains.update(visited_chains)

        # 3. Plan Refueling Cars
        if refuels:
            refuel_plans = plan_multi_flying_rendezvous(game_map, refuels, patrols, max_steps)
            for refuel in refuels:
                agent_plans[refuel.agent_id] = refuel_plans.get(
                    refuel.agent_id, [AgentAction(AgentActionType.WAIT, wait_steps=1)]
                )

        return agent_plans

    def _build_genome_patrol_actions(
        self,
        game_map: GameMap,
        patrol: AgentState,
        candidate_spots: list[UdonSpot],
        max_steps: int,
    ) -> tuple[list[AgentAction], set[int]]:
        actions = []
        visited_chains = set()
        curr_cell = patrol.cell_id
        curr_fuel = patrol.fuel
        used_steps = 0
        w = game_map.width

        unvisited = list(candidate_spots)
        path_cache: dict[tuple[int, int], list[int]] = {}

        while unvisited and used_steps < max_steps:
            best_spot = None
            best_path = None
            best_utility = -float("inf")
            best_steps = 0
            best_fuel = 0
            cx, cy = cell_id_to_xy(curr_cell, w)

            for spot in unvisited:
                sx, sy = cell_id_to_xy(spot.cell_id, w)
                d = hex_distance(cx, cy, sx, sy)
                if d > curr_fuel or used_steps + d > max_steps:
                    continue

                pair_key = (curr_cell, spot.cell_id)
                if pair_key not in path_cache:
                    path_cache[pair_key] = find_shortest_path_a_star(game_map, curr_cell, spot.cell_id)
                path = path_cache[pair_key]

                if path and len(path) > 1:
                    path_steps = 0
                    path_fuel = 0
                    for c in path[:-1]:
                        cost = game_map.get_movement_cost(c)
                        path_steps += cost.steps
                        path_fuel += cost.fuel

                    if path_steps + used_steps <= max_steps and path_fuel <= curr_fuel:
                        is_new_chain = spot.chain_id not in visited_chains and spot.chain_id not in patrol.daily_collected_chains
                        chain_reward = self.genome.chain_priority_weight if is_new_chain else 0.0
                        stock_reward = spot.current_stock * self.genome.stock_harvest_weight
                        step_penalty = path_steps * self.genome.step_cost_penalty
                        fuel_penalty = path_fuel * self.genome.fuel_penalty_weight

                        utility = chain_reward + stock_reward - step_penalty - fuel_penalty

                        if utility > best_utility:
                            best_utility = utility
                            best_path = path
                            best_spot = spot
                            best_steps = path_steps
                            best_fuel = path_fuel

            if best_spot and best_path:
                for c in best_path[1:]:
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=c))
                used_steps += best_steps
                curr_fuel -= best_fuel
                curr_cell = best_spot.cell_id
                visited_chains.add(best_spot.chain_id)
                unvisited.remove(best_spot)
            else:
                break

        if not actions:
            actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))

        return actions, visited_chains
