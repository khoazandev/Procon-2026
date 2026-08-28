"""
Official Tournament Client Bridge for Procon-2026 HEXUDON.
Loads the evolved Invincible Champion Genome and responds to match server requests in milliseconds.
"""
import os
import json
import time
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from solver.evolutionary_optimizer import StrategyGenome, ParameterizedEvolutionarySolver

class ProconClient:
    def __init__(self, genome_path: str = "models/invincible_champion_genome.json"):
        if os.path.exists(genome_path):
            self.genome = StrategyGenome.from_json(genome_path)
        else:
            self.genome = StrategyGenome(name="Default_Champion")
        
        self.solver = ParameterizedEvolutionarySolver(self.genome)
        self.engine: SimulationEngine | None = None

    def setup_match(
        self,
        game_map: GameMap,
        agents: dict[int, AgentState],
        match_days: int,
        steps_per_day: list[int],
    ):
        self.engine = SimulationEngine(
            game_map=game_map,
            agents=agents,
            match_days=match_days,
            steps_per_day=steps_per_day,
        )

    def load_from_server_json(self, payload: dict):
        """
        Parses standard Procon server JSON format into internal engine.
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

        agents = {}
        for a in payload.get("agents", []):
            agent = AgentState(
                agent_id=a["agent_id"],
                agent_type=AgentType(a["agent_type"]),
                cell_id=a["cell_id"],
                fuel=a["fuel"],
                max_fuel=a["max_fuel"],
            )
            agents[agent.agent_id] = agent

        match_days = payload.get("match_days", 5)
        steps_per_day = payload.get("steps_per_day", [30] * match_days)

        self.setup_match(game_map, agents, match_days, steps_per_day)

    def compute_day_actions(self) -> str:
        """
        Computes actions for the current day and returns JSON string for submission.
        """
        if self.engine is None:
            raise ValueError("Match has not been set up yet.")

        t0 = time.time()
        plan = self.solver.plan_day(self.engine)
        elapsed_ms = (time.time() - t0) * 1000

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
            "day": self.engine.current_day,
            "actions": formatted_actions,
            "computation_time_ms": elapsed_ms,
        }
        return json.dumps(response, indent=2)

if __name__ == "__main__":
    print("🏆 Procon-2026 HEXUDON Tournament Client Ready.")
    print("Usage: Import ProconClient and call client.load_from_server_json(payload)")
