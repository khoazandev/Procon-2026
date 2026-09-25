# Grandmaster Arena Studio & Opponents Bot Ecosystem Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a tournament-grade practice arena ecosystem for HEXUDON Procon 2026, featuring a diverse 5-bot opponent pool, a deterministic multi-team simulation engine with Replay JSON serialization, and a high-performance multi-canvas e-sports visualizer studio with timeline scrubber and smooth lerp interpolation.

**Architecture:** 
1. **Bot & Engine Core (`mock_server/bots/`, `mock_server/multi_team_engine.py`)**: Abstract `BaseArenaBot` with seed isolation powering `RandomWalkBot`, `GreedyCollectorBot`, `SaboteurBot`, `AStarHeuristicBot` (dynamic fuel reserve), and `ApexCloneBot` (budget-capped MCTS).
2. **Replay & API Layer (`mock_server/replay_manager.py`, `visualizer/app.py`)**: Schema versioned (`1.0.0`) JSON serializer/parser with backward compatibility, collision-free co-location recording, and export/import endpoints.
3. **Multi-Canvas Visualizer (`visualizer/static/`)**: 3-layer stacked canvas architecture (`bgCanvas`, `trafficCanvas`, `hudCanvas`) eliminating render bottlenecks, coupled with 60 FPS lerp interpolation, timeline scrubber, and async drag-and-drop replay import.

**Tech Stack:** Python 3.12, FastAPI, Uvicorn, PyTest, Vanilla HTML5 Canvas (3-layer stacking), Modern CSS/JS (ES6+).

**Spec:** `docs/superpowers/specs/2026-09-25-grandmaster-arena-studio-design.md`

## Global Constraints

- Python 3.12 syntax with strict type annotations (`typing.Dict`, `typing.List`, `typing.Optional`, `typing.Tuple`, `typing.Set`, `typing.Any`).
- Strict adherence to the 6 Invariant Rules of HEXUDON (Odd-r coordinates, Origin Cell Cost Rule, Traffic accumulation, Stock independence, Instant Co-location Refueling, 4-tier Lexicographical Ranking).
- Collision-Free Co-location: Multiple agents (friendly or opponent) may occupy the same cell without collision penalty.
- Determinism: With the same `match_seed`, simulation runs must produce bit-for-bit identical results and replay files.
- Visualizer Performance: Multi-canvas architecture must maintain 60 FPS on $32 \times 32$ maps with zero UI thread blocking during JSON loading.
- Simulation Performance: 8-team, 4-day, 25-step match on $32 \times 32$ map must complete in $< 1.5$ seconds.
- Zero Regressions: All existing 78 tests across the test suite must continue to pass 100%.

---

### Task 1: Bot Pool Core & Deterministic RandomWalkBot

**Files:**
- Create: `mock_server/bots/__init__.py`
- Create: `mock_server/bots/base_bot.py`
- Create: `mock_server/bots/random_walk_bot.py`
- Test: `tests/test_arena_bots.py`

**Interfaces:**
- Consumes: `core.map.GameMap`, `core.agent.AgentState`, `core.agent.AgentAction`, `core.terrain.RoadState`
- Produces: `BaseArenaBot` abstract class and `RandomWalkBot(BaseArenaBot)`
  - `RandomWalkBot.plan_day(game_map, agents, day, steps, day_road_states, opponent_positions) -> Dict[int, List[AgentAction]]`
  - Uses `random.Random(self.seed + day * 1000 + agent_id)` for seed isolation.

- [ ] **Step 1: Write failing tests for BaseArenaBot and RandomWalkBot**

```python
# In tests/test_arena_bots.py
import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap
from core.agent import AgentType, AgentState, AgentActionType
from mock_server.bots.random_walk_bot import RandomWalkBot

def test_random_walk_bot_valid_moves_and_determinism():
    terrain = [TerrainType.PLAIN] * 64
    terrain[9] = TerrainType.POND  # Obstacle
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=8, fuel=12),
    }
    
    bot1 = RandomWalkBot(name="Random_1", seed=42)
    plan1 = bot1.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    
    # Check plan structure
    assert 1 in plan1 and 2 in plan1
    assert len(plan1[1]) == 10
    assert len(plan1[2]) == 10
    
    # Determinism check: same seed produces identical plan
    bot2 = RandomWalkBot(name="Random_2", seed=42)
    plan2 = bot2.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    for aid in [1, 2]:
        for step in range(10):
            assert plan1[aid][step].action_type == plan2[aid][step].action_type
            assert plan1[aid][step].target_cell == plan2[aid][step].target_cell
```

- [ ] **Step 2: Run pytest to verify the tests fail**
Run: `python -m pytest tests/test_arena_bots.py -v`
Expected: FAIL with `ModuleNotFoundError: No module named 'mock_server.bots'`

- [ ] **Step 3: Implement BaseArenaBot and RandomWalkBot**

```python
# In mock_server/bots/base_bot.py
from abc import ABC, abstractmethod
from typing import Dict, List, Any
from core.map import GameMap
from core.agent import AgentState, AgentAction
from core.terrain import RoadState

class BaseArenaBot(ABC):
    def __init__(self, name: str, seed: int = 42):
        self.name = name
        self.seed = seed

    @abstractmethod
    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        pass
```

```python
# In mock_server/bots/random_walk_bot.py
import random
from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType
from core.terrain import RoadState, TerrainType
from mock_server.bots.base_bot import BaseArenaBot

class RandomWalkBot(BaseArenaBot):
    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        plan: Dict[int, List[AgentAction]] = {}
        for agent_id, agent in agents.items():
            rng = random.Random(self.seed + day * 1000 + agent_id)
            curr_cell = agent.cell_id
            agent_actions: List[AgentAction] = []
            
            for _ in range(steps):
                neighbors = [
                    nbr for nbr in game_map.get_neighbors(curr_cell)
                    if game_map.terrain_grid[nbr] != TerrainType.POND
                ]
                if neighbors and rng.random() > 0.2:
                    next_cell = rng.choice(neighbors)
                    agent_actions.append(AgentAction(AgentActionType.MOVE, next_cell))
                    curr_cell = next_cell
                else:
                    agent_actions.append(AgentAction(AgentActionType.WAIT, None))
            plan[agent_id] = agent_actions
        return plan
```

Create `mock_server/bots/__init__.py`:
```python
from mock_server.bots.base_bot import BaseArenaBot
from mock_server.bots.random_walk_bot import RandomWalkBot
```

- [ ] **Step 4: Run test to verify it passes**
Run: `python -m pytest tests/test_arena_bots.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add mock_server/bots/ tests/test_arena_bots.py
git commit -m "feat: implement BaseArenaBot and deterministic RandomWalkBot"
```

---

### Task 2: Advanced Opponent Bots (`GreedyCollectorBot`, `SaboteurBot`, `AStarHeuristicBot`, `ApexCloneBot`)

**Files:**
- Create: `mock_server/bots/greedy_bot.py`
- Create: `mock_server/bots/saboteur_bot.py`
- Create: `mock_server/bots/astar_bot.py`
- Create: `mock_server/bots/apex_clone_bot.py`
- Modify: `mock_server/bots/__init__.py`
- Modify: `tests/test_arena_bots.py`

**Interfaces:**
- `GreedyCollectorBot`: navigates to nearest available udon spot via BFS.
- `SaboteurBot`: lingers on high-centrality road chokepoints on Day 1 to trigger `JAM` on Day 2.
- `AStarHeuristicBot`: A* pathfinding with dynamic fuel reserve calculation based on distance to nearest refuel car.
- `ApexCloneBot`: wraps `ApexChampionSolver` with bounded computation budget.

- [ ] **Step 1: Write failing tests for advanced bots**

```python
# Append to tests/test_arena_bots.py
from mock_server.bots.greedy_bot import GreedyCollectorBot
from mock_server.bots.saboteur_bot import SaboteurBot
from mock_server.bots.astar_bot import AStarHeuristicBot
from mock_server.bots.apex_clone_bot import ApexCloneBot
from core.map import UdonSpot

def test_greedy_collector_bot_targets_spots():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        15: UdonSpot(spot_id=1, cell_id=15, chain_id=101, max_stock=5, current_stock=5)
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12)}
    
    bot = GreedyCollectorBot(name="Greedy")
    plan = bot.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    assert len(plan[1]) == 10
    # First action should move towards cell 15
    assert plan[1][0].action_type == AgentActionType.MOVE

def test_astar_heuristic_bot_dynamic_fuel_recharge():
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    # Patrol far away with low fuel
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=63, fuel=2),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=0, fuel=12),
    }
    bot = AStarHeuristicBot(name="AStar")
    plan = bot.plan_day(game_map, agents, day=1, steps=10, day_road_states={}, opponent_positions={})
    # Patrol must seek rendezvous with refuel car
    assert plan[1][0].action_type == AgentActionType.MOVE
```

- [ ] **Step 2: Run pytest to verify the tests fail**
Run: `python -m pytest tests/test_arena_bots.py -v`
Expected: FAIL with `ModuleNotFoundError` for new bots.

- [ ] **Step 3: Implement GreedyCollectorBot, SaboteurBot, AStarHeuristicBot, ApexCloneBot**

```python
# In mock_server/bots/greedy_bot.py
from collections import deque
from typing import Dict, List, Optional
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState, TerrainType
from mock_server.bots.base_bot import BaseArenaBot

class GreedyCollectorBot(BaseArenaBot):
    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        plan: Dict[int, List[AgentAction]] = {}
        active_spots = [cid for cid, s in game_map.spots.items() if s.current_stock > 0]

        for aid, agent in agents.items():
            actions: List[AgentAction] = []
            curr = agent.cell_id
            
            # Find closest target
            target = None
            if active_spots:
                target = min(active_spots, key=lambda s: game_map.get_distance(curr, s))
            
            # BFS path
            path = self._bfs(game_map, curr, target) if target is not None else []
            step_idx = 0
            while len(actions) < steps:
                if step_idx < len(path):
                    actions.append(AgentAction(AgentActionType.MOVE, path[step_idx]))
                    step_idx += 1
                else:
                    actions.append(AgentAction(AgentActionType.WAIT, None))
            plan[aid] = actions
        return plan

    def _bfs(self, game_map: GameMap, start: int, target: int) -> List[int]:
        if start == target:
            return []
        queue = deque([(start, [])])
        visited = {start}
        while queue:
            node, path = queue.popleft()
            for nbr in game_map.get_neighbors(node):
                if nbr not in visited and game_map.terrain_grid[nbr] != TerrainType.POND:
                    visited.add(nbr)
                    new_path = path + [nbr]
                    if nbr == target:
                        return new_path
                    queue.append((nbr, new_path))
        return []
```

```python
# In mock_server/bots/astar_bot.py
from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState, TerrainType
from solver.pathfinding import hex_a_star
from mock_server.bots.base_bot import BaseArenaBot

class AStarHeuristicBot(BaseArenaBot):
    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        plan: Dict[int, List[AgentAction]] = {}
        refuel_agents = [a for a in agents.values() if a.agent_type == AgentType.REFUEL]

        for aid, agent in agents.items():
            actions: List[AgentAction] = []
            curr = agent.cell_id

            # Dynamic fuel reserve calculation
            dist_to_refuel = (
                min(game_map.get_distance(curr, r.cell_id) for r in refuel_agents)
                if refuel_agents else 0
            )
            dynamic_reserve = dist_to_refuel * 2 + 2

            if agent.agent_type == AgentType.PATROL and agent.fuel <= dynamic_reserve and refuel_agents:
                # Target nearest refuel car
                target = min(refuel_agents, key=lambda r: game_map.get_distance(curr, r.cell_id)).cell_id
            else:
                # Target nearest udon spot
                spots = [cid for cid, s in game_map.spots.items() if s.current_stock > 0]
                target = min(spots, key=lambda s: game_map.get_distance(curr, s)) if spots else None

            path = hex_a_star(game_map, curr, target, day_road_states) if target is not None else []
            step_idx = 0
            while len(actions) < steps:
                if step_idx < len(path):
                    actions.append(AgentAction(AgentActionType.MOVE, path[step_idx]))
                    step_idx += 1
                else:
                    actions.append(AgentAction(AgentActionType.WAIT, None))
            plan[aid] = actions
        return plan
```

```python
# In mock_server/bots/saboteur_bot.py
from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState, TerrainType
from solver.pathfinding import hex_a_star
from mock_server.bots.base_bot import BaseArenaBot

class SaboteurBot(BaseArenaBot):
    """
    Day 1: Dispatches refuel cars to occupy bottleneck road chokepoints.
    Day 2+: Harvests Udons while opponents struggle with JAM roads.
    """
    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        plan: Dict[int, List[AgentAction]] = {}
        road_cells = [cid for cid, t in enumerate(game_map.terrain_grid) if t == TerrainType.ROAD]

        for aid, agent in agents.items():
            actions: List[AgentAction] = []
            if day == 1 and agent.agent_type == AgentType.REFUEL and road_cells:
                # Target a prominent road cell and linger
                target_road = road_cells[aid % len(road_cells)]
                path = hex_a_star(game_map, agent.cell_id, target_road, day_road_states)
                for p in path[:steps]:
                    actions.append(AgentAction(AgentActionType.MOVE, p))
                while len(actions) < steps:
                    actions.append(AgentAction(AgentActionType.WAIT, None))
            else:
                # Standard collection
                spots = [cid for cid, s in game_map.spots.items() if s.current_stock > 0]
                target = min(spots, key=lambda s: game_map.get_distance(agent.cell_id, s)) if spots else None
                path = hex_a_star(game_map, agent.cell_id, target, day_road_states) if target is not None else []
                for p in path[:steps]:
                    actions.append(AgentAction(AgentActionType.MOVE, p))
                while len(actions) < steps:
                    actions.append(AgentAction(AgentActionType.WAIT, None))
            plan[aid] = actions
        return plan
```

```python
# In mock_server/bots/apex_clone_bot.py
from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction
from core.terrain import RoadState
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from mock_server.bots.base_bot import BaseArenaBot

class ApexCloneBot(BaseArenaBot):
    """
    Mirror match using ApexChampionSolver with bounded computation budget.
    """
    def __init__(self, name: str = "ApexClone", mode: TacticalPlanMode = TacticalPlanMode.PLAN_ALPHA_BLITZ, seed: int = 42):
        super().__init__(name=name, seed=seed)
        self.solver = ApexChampionSolver(mode=mode)

    def plan_day(
        self,
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day: int,
        steps: int,
        day_road_states: Dict[int, RoadState],
        opponent_positions: Dict[str, Dict[int, int]],
    ) -> Dict[int, List[AgentAction]]:
        from core.simulator import SimulationEngine
        mock_engine = SimulationEngine(
            game_map=game_map,
            agents=agents,
            match_days=day,
            steps_per_day=[steps] * day,
        )
        mock_engine.current_day = day
        return self.solver.plan_day(mock_engine)
```

Export all bots in `mock_server/bots/__init__.py`.

- [ ] **Step 4: Run pytest to verify all bot tests pass**
Run: `python -m pytest tests/test_arena_bots.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add mock_server/bots/ tests/test_arena_bots.py
git commit -m "feat: implement Greedy, AStar, Saboteur, and ApexClone opponent bots"
```

---

### Task 3: MatchReplay Data Structure & JSON Schema Validation

**Files:**
- Create: `mock_server/replay_manager.py`
- Test: `tests/test_replay_manager.py`

**Interfaces:**
- Consumes: `mock_server.multi_team_engine.MultiTeamSimulationEngine`, match execution records
- Produces: `MatchReplay` dataclass, `ReplayManager.export_json(replay, filepath)`, `ReplayManager.load_json(filepath_or_str)` with `schema_version` validation.

- [ ] **Step 1: Write failing test for ReplayManager serialization and loading**

```python
# In tests/test_replay_manager.py
import pytest
import json
from mock_server.replay_manager import MatchReplay, ReplayManager

def test_replay_serialization_and_validation():
    sample_data = {
        "schema_version": "1.0.0",
        "match_id": "test_match_001",
        "match_seed": 42,
        "meta": {
            "width": 8, "height": 8, "num_days": 2, "steps_per_day": [10, 10],
            "fuel_limits": 12, "busy_threshold": 3.0, "jammed_threshold": 6.0
        },
        "board": {
            "terrain_grid": [0] * 64,
            "spots": [{"spot_id": 1, "cell_id": 10, "chain_id": 101, "max_stock": 5}]
        },
        "teams": [
            {"team_id": "TeamA", "color": "#38bdf8", "bot_type": "ApexChampionSolver"},
            {"team_id": "TeamB", "color": "#f87171", "bot_type": "GreedyCollectorBot"}
        ],
        "days": [],
        "final_ranking": [{"rank": 1, "team_id": "TeamA", "total_unique_chains": 1, "daily_chains_sum": 1, "total_udons": 5, "total_response_time_ms": 1.2}]
    }
    
    # Load and validate
    replay = ReplayManager.from_dict(sample_data)
    assert replay.match_id == "test_match_001"
    assert replay.schema_version == "1.0.0"
    
    # Export back to dict and json string
    serialized = ReplayManager.to_dict(replay)
    assert serialized["match_id"] == "test_match_001"
    
    # Invalid schema check
    invalid_data = sample_data.copy()
    invalid_data.pop("schema_version")
    with pytest.raises(ValueError, match="Missing or unsupported schema_version"):
        ReplayManager.from_dict(invalid_data)
```

- [ ] **Step 2: Run pytest to verify test fails**
Run: `python -m pytest tests/test_replay_manager.py -v`
Expected: FAIL with `ModuleNotFoundError: No module named 'mock_server.replay_manager'`

- [ ] **Step 3: Implement ReplayManager**

```python
# In mock_server/replay_manager.py
import json
from dataclasses import dataclass, field, asdict
from typing import Dict, List, Any, Optional

SUPPORTED_SCHEMA_VERSIONS = {"1.0.0"}

@dataclass
class MatchReplay:
    schema_version: str
    match_id: str
    match_seed: int
    meta: Dict[str, Any]
    board: Dict[str, Any]
    teams: List[Dict[str, Any]]
    days: List[Dict[str, Any]]
    final_ranking: List[Dict[str, Any]]

class ReplayManager:
    @staticmethod
    def from_dict(data: Dict[str, Any]) -> MatchReplay:
        version = data.get("schema_version")
        if version not in SUPPORTED_SCHEMA_VERSIONS:
            raise ValueError(f"Missing or unsupported schema_version: {version}")
        return MatchReplay(
            schema_version=version,
            match_id=data["match_id"],
            match_seed=data.get("match_seed", 42),
            meta=data["meta"],
            board=data["board"],
            teams=data["teams"],
            days=data.get("days", []),
            final_ranking=data.get("final_ranking", []),
        )

    @staticmethod
    def to_dict(replay: MatchReplay) -> Dict[str, Any]:
        return asdict(replay)

    @staticmethod
    def export_json(replay: MatchReplay, filepath: str):
        with open(filepath, "w", encoding="utf-8") as f:
            json.dump(ReplayManager.to_dict(replay), f, indent=2)

    @staticmethod
    def load_json(filepath: str) -> MatchReplay:
        with open(filepath, "r", encoding="utf-8") as f:
            return ReplayManager.from_dict(json.load(f))
```

- [ ] **Step 4: Run pytest to verify it passes**
Run: `python -m pytest tests/test_replay_manager.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add mock_server/replay_manager.py tests/test_replay_manager.py
git commit -m "feat: implement MatchReplay data structure and ReplayManager schema validator"
```

---

### Task 4: Multi-Team Arena Engine Hardening & Determinism

**Files:**
- Modify: `mock_server/multi_team_engine.py`
- Test: `tests/test_arena_engine.py`

**Interfaces:**
- Updates `MultiTeamSimulationEngine`:
  - Records step-by-step ticks into `MatchReplay` structure.
  - Supports collision-free co-location (multiple agents in same cell).
  - Guarantees 100% determinism with fixed seeds.
  - Generates official lexicographical tie-break leaderboard.

- [ ] **Step 1: Write failing tests for MultiTeamSimulationEngine determinism, co-location, and performance**

```python
# In tests/test_arena_engine.py
import pytest
import time
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from mock_server.bots.random_walk_bot import RandomWalkBot
from mock_server.bots.greedy_bot import GreedyCollectorBot

def test_engine_colocation_no_collision():
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    # Both TeamA and TeamB spawn at cell 0
    teams_agents = {
        "TeamA": {1: AgentState(1, AgentType.PATROL, cell_id=0, fuel=12)},
        "TeamB": {1: AgentState(1, AgentType.PATROL, cell_id=0, fuel=12)},
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=1, steps_per_day=[5])
    bots = {"TeamA": RandomWalkBot("BotA", seed=10), "TeamB": RandomWalkBot("BotB", seed=20)}
    results, replay = engine.run_match(bots)
    assert len(results) == 2
    assert replay.schema_version == "1.0.0"

def test_engine_determinism_same_seed():
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    teams_agents = {
        "TeamA": {1: AgentState(1, AgentType.PATROL, cell_id=0, fuel=12)},
        "TeamB": {1: AgentState(1, AgentType.REFUEL, cell_id=7, fuel=12)},
    }
    # Run 1
    engine1 = MultiTeamSimulationEngine(game_map, teams_agents, match_days=2, steps_per_day=[5, 5])
    bots1 = {"TeamA": RandomWalkBot("BotA", seed=42), "TeamB": GreedyCollectorBot("BotB", seed=42)}
    res1, rep1 = engine1.run_match(bots1)
    
    # Run 2
    engine2 = MultiTeamSimulationEngine(game_map, teams_agents, match_days=2, steps_per_day=[5, 5])
    bots2 = {"TeamA": RandomWalkBot("BotA", seed=42), "TeamB": GreedyCollectorBot("BotB", seed=42)}
    res2, rep2 = engine2.run_match(bots2)
    
    assert res1 == res2
    assert len(rep1.days) == len(rep2.days)

def test_benchmark_performance_large_map():
    terrain = [TerrainType.PLAIN] * 1024  # 32x32
    game_map = GameMap(width=32, height=32, terrain_grid=terrain, spots={})
    teams_agents = {
        f"Team_{i}": {1: AgentState(1, AgentType.PATROL, cell_id=i * 10, fuel=12)}
        for i in range(8)
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=4, steps_per_day=[25, 25, 25, 25])
    bots = {f"Team_{i}": GreedyCollectorBot(f"Bot_{i}") for i in range(8)}
    
    t0 = time.time()
    results, _ = engine.run_match(bots)
    elapsed = time.time() - t0
    assert elapsed < 1.5, f"Simulation took {elapsed:.2f}s, expected < 1.5s"
```

- [ ] **Step 2: Run pytest to verify test fails**
Run: `python -m pytest tests/test_arena_engine.py -v`
Expected: FAIL because `run_match` currently only returns a leaderboard, not `(results, replay)`.

- [ ] **Step 3: Update MultiTeamSimulationEngine to build MatchReplay and ensure determinism**

Update `mock_server/multi_team_engine.py` to record detailed day ticks:
- Add `match_seed` parameter (default 42).
- Capture step-by-step positions, fuel, actions, traffic stops, and udon portions.
- Return `(leaderboard, match_replay)` tuple.

- [ ] **Step 4: Run pytest to verify tests pass**
Run: `python -m pytest tests/test_arena_engine.py -v`
Expected: PASS (all 3 tests pass, including the < 1.5s performance benchmark).

- [ ] **Step 5: Commit**
```bash
git add mock_server/multi_team_engine.py tests/test_arena_engine.py
git commit -m "feat: harden MultiTeamSimulationEngine with replay recording, determinism, and benchmark"
```

---

### Task 5: Server API Expansion (`visualizer/app.py`)

**Files:**
- Modify: `visualizer/app.py`
- Test: `tests/test_arena_api.py`

**Interfaces:**
- Adds API endpoints:
  - `POST /api/match/create`: accepts custom bots pool selection (e.g. Greedy, Saboteur, Apex, Random), returns `match_id` and complete `MatchReplay`.
  - `GET /api/match/replay/{match_id}`: retrieves cached replay.
  - `POST /api/replay/import`: validates uploaded Replay JSON and caches it for visualizer.

- [ ] **Step 1: Write failing test for new visualizer API endpoints**

```python
# In tests/test_arena_api.py
import pytest
from fastapi.testclient import TestClient
from visualizer.app import app

client = TestClient(app)

def test_api_status_includes_bot_pool():
    resp = client.get("/api/status")
    assert resp.status_code == 200
    data = resp.json()
    assert "available_bots" in data
    assert "greedy_collector" in data["available_bots"]
    assert "saboteur" in data["available_bots"]

def test_api_match_create_and_replay_export():
    req_payload = {
        "width": 8, "height": 8, "num_agents": 2, "num_chains": 2, "num_spots": 4,
        "num_days": 2, "steps_per_day": 10, "seed": 42,
        "teams": [
            {"name": "TeamApex", "bot_key": "apex_alpha_blitz"},
            {"name": "TeamGreedy", "bot_key": "greedy_collector"}
        ]
    }
    resp = client.post("/api/match/create", json=req_payload)
    assert resp.status_code == 200
    match_data = resp.json()
    assert "match_id" in match_data
    assert "replay" in match_data
    assert match_data["replay"]["schema_version"] == "1.0.0"
```

- [ ] **Step 2: Run pytest to verify test fails**
Run: `python -m pytest tests/test_arena_api.py -v`
Expected: FAIL.

- [ ] **Step 3: Implement new endpoints in `visualizer/app.py`**
- Register bot factories: `AVAILABLE_BOTS` dict mapping keys to `(name, factory_fn)`.
- Update `CreateMatchRequest` with `bot_key`.
- In `api_create_match`, instantiate the requested bots, run `MultiTeamSimulationEngine.run_match(bots)`, cache the resulting `MatchReplay`, and return `{ "match_id": match_id, "replay": replay_dict }`.
- Add `api_import_replay(payload: dict)`.

- [ ] **Step 4: Run pytest to verify tests pass**
Run: `python -m pytest tests/test_arena_api.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add visualizer/app.py tests/test_arena_api.py
git commit -m "feat: expand visualizer API with bot pool selection and replay import/export"
```

---

### Task 6: Multi-Canvas Stacking & Layered Rendering Architecture

**Files:**
- Create: `visualizer/static/canvas_renderer.js`
- Modify: `visualizer/static/index.html`
- Modify: `visualizer/static/style.css`

**Interfaces:**
- Stacks 3 canvas elements:
  - `<canvas id="bgCanvas">`: Terrain grid, hex boundaries, static udon spot locations. Rendered once on board load.
  - `<canvas id="trafficCanvas">`: Dynamic road colors (`SMOOTH`, `CONGESTED`, `JAM`). Rendered once per match day.
  - `<canvas id="hudCanvas">`: 60 FPS requestAnimationFrame loop: vehicle lerp motion, fuel gauges, breadcrumb dashed lines, and rendezvous pulse glow.
- Exposes `HexRenderer` class with `init(container, width, height)`, `renderStatic(board)`, `renderTraffic(roadStates)`, `renderDynamic(agents, alpha)`.

- [ ] **Step 1: Create `canvas_renderer.js` with HexRenderer**
Implement hex math functions (`axialToPixel`, `cubeDistance`), offscreen caching, and layered rendering routines.

- [ ] **Step 2: Update `index.html` to include stacked canvas layout**
Replace single `<canvas id="hexCanvas">` with container:
```html
<div class="canvas-viewport" id="viewport">
  <canvas id="bgCanvas"></canvas>
  <canvas id="trafficCanvas"></canvas>
  <canvas id="hudCanvas"></canvas>
</div>
```

- [ ] **Step 3: Update `style.css` with CSS absolute positioning**
```css
.canvas-viewport {
  position: relative;
  width: 100%;
  height: 600px;
  overflow: hidden;
  background: #0f172a;
}
.canvas-viewport canvas {
  position: absolute;
  top: 0;
  left: 0;
  width: 100%;
  height: 100%;
}
#bgCanvas { z-index: 1; }
#trafficCanvas { z-index: 2; }
#hudCanvas { z-index: 3; }
```

- [ ] **Step 4: Manual/Browser test via FastAPI test client**
Verify static files are served properly with status 200 via `client.get("/static/canvas_renderer.js")`.

- [ ] **Step 5: Commit**
```bash
git add visualizer/static/
git commit -m "feat: implement 3-layer stacked canvas rendering architecture for 60 FPS performance"
```

---

### Task 7: Visualizer Timeline Playback, Tactics Controls & Drag-Drop Replay

**Files:**
- Modify: `visualizer/static/visualizer.js`
- Modify: `visualizer/static/index.html`
- Modify: `visualizer/static/style.css`

**Interfaces:**
- Playback controls:
  - Play / Pause button (`Spacebar` hotkey).
  - Step Forward / Step Backward (`ArrowRight` / `ArrowLeft`).
  - Timeline Scrubber slider: smooth tick seeking with instant lerp sync.
  - Speed buttons: `0.5x`, `1x`, `2x`, `5x`, `10x`.
- Live Tactics HUD:
  - Real-time Leaderboard with ranking indicators (🥇, 🥈, 🥉).
  - Rendezvous pulse animation when Patrol and Refuel cars occupy same hex.
  - Low fuel warning badge when fuel $\le 2$.
- Drag-and-Drop Replay Importer:
  - Listens to `dragover` / `drop` on window.
  - Reads file via `FileReader.readAsText`.
  - Validates `schema_version == "1.0.0"`; alerts via Toast on error.
  - Immediately loads and plays imported replay.

- [ ] **Step 1: Update `visualizer.js` with PlaybackManager and DragDropHandler**
Implement state machine: `isPlaying`, `currentDay`, `currentStep`, `playbackSpeed`, `lerpAlpha`.
Implement `requestAnimationFrame` update loop.
Implement drag-drop event listeners with schema validation.

- [ ] **Step 2: Update `index.html` with Timeline Bar and Controls**
Add timeline slider, playback control buttons, speed selector, and file upload button.

- [ ] **Step 3: Update `style.css` for modern e-sports aesthetic**
Add neon glow badges, animated pulse keyframes, and sleek slider styling.

- [ ] **Step 4: Verify static assets delivery and API test**
Run pytest on `test_visualizer_api.py` and `test_arena_api.py`.

- [ ] **Step 5: Commit**
```bash
git add visualizer/static/
git commit -m "feat: complete visualizer studio timeline playback, tactics overlays, and drag-and-drop replay"
```

---

### Task 8: End-to-End System Verification & Benchmark Regression

**Files:**
- Modify: `run_arena.py`
- Create: `tests/test_full_arena_integration.py`

**Interfaces:**
- End-to-end integration:
  - CLI `python run_arena.py --mode studio` or `--mode benchmark`.
  - Runs full 8-team tournament, exports `replay.json`, verifies zero assertion errors.
  - Verifies all 78+ existing tests pass.

- [ ] **Step 1: Write integration test `tests/test_full_arena_integration.py`**
Test end-to-end flow: generate map $\rightarrow$ init bots $\rightarrow$ run multi-team engine $\rightarrow$ verify replay export $\rightarrow$ verify replay reload $\rightarrow$ check ranking correctness.

- [ ] **Step 2: Run all tests across the repository**
Run: `python -m pytest tests/ -v`
Expected: 100% tests PASS (no regressions on core engine, solver, or weapons).

- [ ] **Step 3: Commit and update documentation**
```bash
git add tests/ run_arena.py README.md
git commit -m "feat: finalize Grandmaster Arena Studio end-to-end integration and verification"
```
