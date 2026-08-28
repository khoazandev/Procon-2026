import time
from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction, AgentState
from core.map import GameMap
from core.terrain import TerrainType
from solver.invincible_solver import InvincibleStochasticFastSolver
from solver.supreme_solver import SupremeAdaptiveSolver
from solver.evolutionary_optimizer import StrategyGenome, ParameterizedEvolutionarySolver

class AdaptiveLiveTournamentSolver:
    """
    Adaptive Live Tournament Solver:
    - Real-time Terrain Classifier: Selects the optimal solver paradigm based on map topography.
    - Mid-Match Live Resync: Capable of planning from any mid-day state or unexpected server snapshot.
    """
    def __init__(self, genome_path: str = "models/invincible_champion_genome.json"):
        self.invincible_solver = InvincibleStochasticFastSolver(time_budget_sec=0.01)
        self.supreme_solver = SupremeAdaptiveSolver(time_budget_sec=0.02)
        
        # Also load the genetically evolved solver as the core baseline
        try:
            genome = StrategyGenome.from_json(genome_path)
            self.genome_solver = ParameterizedEvolutionarySolver(genome)
        except Exception:
            self.genome_solver = None

    def plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]:
        # 1. Classify Map Topography
        game_map = engine.game_map
        total_cells = game_map.width * game_map.height
        
        mountain_count = sum(1 for t in game_map.terrain_grid if t == TerrainType.MOUNTAIN)
        pond_count = sum(1 for t in game_map.terrain_grid if t == TerrainType.POND)
        obstacle_ratio = (mountain_count + pond_count) / total_cells

        # 2. Select Optimal Solver Architecture
        if obstacle_ratio > 0.25:
            # Rugged / Chokepoint Map: Supreme Adaptive Plain-First Range Mode
            return self.supreme_solver.plan_day(engine)
        elif self.genome_solver is not None:
            # Balanced Evolved Genetic Champion Mode
            return self.genome_solver.plan_day(engine)
        else:
            # Open Megacity High-Diversity Mode
            return self.invincible_solver.plan_day(engine)

    def plan_from_midday_snapshot(
        self,
        game_map: GameMap,
        current_agents: dict[int, AgentState],
        remaining_steps_today: int,
        current_day: int = 1,
        match_days: int = 5,
    ) -> dict[int, list[AgentAction]]:
        """
        Emergency live replanning in case of server drops or mid-match resynchronization.
        """
        mock_steps = [remaining_steps_today] + [30] * (match_days - current_day)
        engine = SimulationEngine(
            game_map=game_map,
            agents=current_agents,
            match_days=len(mock_steps),
            steps_per_day=mock_steps,
        )
        return self.plan_day(engine)
