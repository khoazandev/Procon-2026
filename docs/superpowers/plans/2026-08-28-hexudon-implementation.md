# HEXUDON Engine, Visualizer & Base Solver Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the complete, fully-tested Procon-2026 "HEXUDON" simulation engine, dynamic traffic model, benchmark map generator, web canvas visualizer, and baseline A* AI solver.

**Architecture:** Modular Python architecture consisting of mathematical hex grid abstractions (`core/coordinates.py`), domain models (`core/map.py`, `core/terrain.py`, `core/agent.py`), stateful simulation and 5-tier scoring verification (`core/simulator.py`), interactive canvas visualizer (`visualizer/`), synthetic map generator (`mock_server/`), and pathfinding solvers (`solver/`).

**Tech Stack:** Python 3.11+, Pytest, FastAPI, Uvicorn, HTML5 Canvas / Vanilla JS.

**Spec:** [`docs/superpowers/specs/2026-08-28-hexudon-procon2026-core-engine-design.md`](file:///C:/Users/Lenovo/Desktop/Procon-2026/docs/superpowers/specs/2026-08-28-hexudon-procon2026-core-engine-design.md)

## Global Constraints
- Hex grid dimensions: $W, H \in [8, 32]$.
- Odd-r horizontal hex grid layout (odd rows shifted right).
- 4 Terrain types: Plain (cost: 2 steps, 1 fuel), Mountain (cost: 3 steps, 2 fuel), Pond (impassable), Road (Smooth: 1 step, 2 fuel; Congested: 2 steps, 2 fuel; Jam: 4 steps, 2 fuel).
- Movement step/fuel cost is determined by the **current cell's terrain** at movement dispatch time.
- Teams: 3 to 8 agents (Patrol Cars and Refueling Cars).
- Multi-day match duration: 4 to 10 days with step counts varying per day.
- Tie-breaking hierarchy: Unique match udon types > Sum of daily unique types > Total udon portions > Total response time.

---

### Task 1: Hex Coordinates & Distance Math

**Files:**
- Create: `core/__init__.py`
- Create: `core/coordinates.py`
- Test: `tests/test_coordinates.py`

**Interfaces:**
- Produces:
  - `HexCoord(q: int, r: int, s: int)` dataclass with distance calculation and neighbor offsets.
  - `offset_to_cube(x: int, y: int) -> HexCoord`
  - `cube_to_offset(coord: HexCoord) -> tuple[int, int]`
  - `get_neighbors(x: int, y: int, width: int, height: int) -> list[tuple[int, int]]`
  - `hex_distance(x1: int, y1: int, x2: int, y2: int) -> int`
  - `cell_id_to_xy(cell_id: int, width: int) -> tuple[int, int]`
  - `xy_to_cell_id(x: int, y: int, width: int) -> int`

- [ ] **Step 1: Write failing test for coordinate transformations and neighbors**

```python
# tests/test_coordinates.py
import pytest
from core.coordinates import (
    offset_to_cube,
    cube_to_offset,
    get_neighbors,
    hex_distance,
    cell_id_to_xy,
    xy_to_cell_id,
)

def test_cell_id_conversions():
    w, h = 10, 10
    assert xy_to_cell_id(0, 0, w) == 0
    assert xy_to_cell_id(9, 0, w) == 9
    assert xy_to_cell_id(0, 1, w) == 10
    assert xy_to_cell_id(9, 9, w) == 99
    assert cell_id_to_xy(55, w) == (5, 5)

def test_offset_cube_roundtrip():
    for y in range(5):
        for x in range(5):
            cube = offset_to_cube(x, y)
            assert cube.q + cube.r + cube.s == 0
            assert cube_to_offset(cube) == (x, y)

def test_hex_distance():
    # Distance to self is 0
    assert hex_distance(0, 0, 0, 0) == 0
    # Immediate neighbor in same row
    assert hex_distance(2, 2, 3, 2) == 1
    # Immediate neighbor in next row (odd-r layout)
    # At row 0 (even), (0, 0) neighbors are (1, 0), (0, 1), (-1, 0) invalid, etc.
    assert hex_distance(0, 0, 1, 0) == 1

def test_neighbors_odd_r():
    # Even row neighbors (e.g. y=2, x=2 on a 10x10 map)
    neighbors_even = set(get_neighbors(2, 2, 10, 10))
    expected_even = {(1, 1), (2, 1), (1, 2), (3, 2), (1, 3), (2, 3)}
    assert neighbors_even == expected_even

    # Odd row neighbors (e.g. y=1, x=2 on a 10x10 map)
    neighbors_odd = set(get_neighbors(2, 1, 10, 10))
    expected_odd = {(2, 0), (3, 0), (1, 1), (3, 1), (2, 2), (3, 2)}
    assert neighbors_odd == expected_odd
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_coordinates.py -v`

- [ ] **Step 3: Implement `core/coordinates.py` and `core/__init__.py`**

```python
# core/coordinates.py
from dataclasses import dataclass

@dataclass(frozen=True)
class HexCoord:
    q: int
    r: int
    s: int

    def __post_init__(self):
        if self.q + self.r + self.s != 0:
            raise ValueError(f"Invalid cube coordinates: {self.q} + {self.r} + {self.s} != 0")

    def distance_to(self, other: "HexCoord") -> int:
        return (abs(self.q - other.q) + abs(self.r - other.r) + abs(self.s - other.s)) // 2

def cell_id_to_xy(cell_id: int, width: int) -> tuple[int, int]:
    return (cell_id % width, cell_id // width)

def xy_to_cell_id(x: int, y: int, width: int) -> int:
    return y * width + x

def offset_to_cube(x: int, y: int) -> HexCoord:
    # "odd-r" layout: shoves odd rows right
    q = x - (y - (y & 1)) // 2
    r = y
    s = -q - r
    return HexCoord(q, r, s)

def cube_to_offset(coord: HexCoord) -> tuple[int, int]:
    col = coord.q + (coord.r - (coord.r & 1)) // 2
    row = coord.r
    return (col, row)

def hex_distance(x1: int, y1: int, x2: int, y2: int) -> int:
    c1 = offset_to_cube(x1, y1)
    c2 = offset_to_cube(x2, y2)
    return c1.distance_to(c2)

def get_neighbors(x: int, y: int, width: int, height: int) -> list[tuple[int, int]]:
    is_odd = (y & 1) == 1
    if is_odd:
        diffs = [
            (0, -1),   # Upper-left
            (1, -1),   # Upper-right
            (-1, 0),   # Left
            (1, 0),    # Right
            (0, 1),    # Lower-left
            (1, 1),    # Lower-right
        ]
    else:
        diffs = [
            (-1, -1),  # Upper-left
            (0, -1),   # Upper-right
            (-1, 0),   # Left
            (1, 0),    # Right
            (-1, 1),   # Lower-left
            (0, 1),    # Lower-right
        ]
    neighbors = []
    for dx, dy in diffs:
        nx, ny = x + dx, y + dy
        if 0 <= nx < width and 0 <= ny < height:
            neighbors.append((nx, ny))
    return neighbors
```

- [ ] **Step 4: Run pytest to verify all tests pass**
Run: `pytest tests/test_coordinates.py -v`

- [ ] **Step 5: Commit**
```bash
git add core/ coordinates.py tests/test_coordinates.py
git commit -m "feat(core): implement hex coordinates and distance logic"
```

---

### Task 2: Terrain, Map & Udon Spots

**Files:**
- Create: `core/terrain.py`
- Create: `core/map.py`
- Test: `tests/test_map.py`

**Interfaces:**
- Produces:
  - `TerrainType(Enum)`: `PLAIN`, `MOUNTAIN`, `POND`, `ROAD`
  - `RoadState(Enum)`: `SMOOTH`, `CONGESTED`, `JAM`
  - `TerrainCost(steps: int, fuel: int, passable: bool)`
  - `UdonSpot(spot_id: int, cell_id: int, chain_id: int, max_stock: int, current_stock: int)`
  - `GameMap(width: int, height: int, terrain_grid: list[TerrainType], spots: dict[int, UdonSpot], road_states: dict[int, RoadState])`
  - Method `GameMap.get_movement_cost(cell_id: int) -> TerrainCost`
  - Method `GameMap.reset_daily_stocks()`

- [ ] **Step 1: Write failing test for terrain and map data models**
- [ ] **Step 2: Run pytest to verify failure**
- [ ] **Step 3: Implement `core/terrain.py` and `core/map.py`**
- [ ] **Step 4: Run pytest to verify passing**
- [ ] **Step 5: Commit**

---

### Task 3: Agent State & Fuel Mechanics

**Files:**
- Create: `core/agent.py`
- Test: `tests/test_agent.py`

**Interfaces:**
- Produces:
  - `AgentType(Enum)`: `PATROL`, `REFUEL`
  - `AgentActionType(Enum)`: `MOVE`, `WAIT`
  - `AgentAction(action_type: AgentActionType, target_cell_id: int | None, steps: int = 0)`
  - `AgentState(agent_id: int, agent_type: AgentType, cell_id: int, fuel: int, max_fuel: int, collected_udons: set[int])`
  - Method `refuel_agent(patrol: AgentState)`

- [ ] **Step 1: Write failing test for agent types, fuel bounds, and refueling**
- [ ] **Step 2: Run pytest to verify failure**
- [ ] **Step 3: Implement `core/agent.py`**
- [ ] **Step 4: Run pytest to verify passing**
- [ ] **Step 5: Commit**

---

### Task 4: Dynamic Traffic Model

**Files:**
- Create: `core/traffic.py`
- Test: `tests/test_traffic.py`

**Interfaces:**
- Produces:
  - `TrafficTracker(width: int, height: int, congestion_threshold: float, jam_threshold: float)`
  - Method `record_day_stops(day: int, team_stops: dict[str, dict[int, int]])`
  - Method `compute_road_states(day: int, road_cell_ids: set[int], num_teams: int) -> dict[int, RoadState]`

- [ ] **Step 1: Write failing test for multi-day traffic stops and road state transitions**
- [ ] **Step 2: Run pytest to verify failure**
- [ ] **Step 3: Implement `core/traffic.py`**
- [ ] **Step 4: Run pytest to verify passing**
- [ ] **Step 5: Commit**

---

### Task 5: Simulation Engine & 5-Tier Scoring

**Files:**
- Create: `core/simulator.py`
- Test: `tests/test_simulator.py`

**Interfaces:**
- Produces:
  - `MatchConfig(days: int, steps_per_day: list[int], max_fuel: int, congestion_threshold: float, jam_threshold: float)`
  - `MatchScore(unique_chains_total: int, daily_unique_chains_sum: int, total_udons: int, response_time_ms: float)`
  - `SimulationEngine`:
    - `step(agent_commands: dict[int, AgentAction])`
    - `simulate_day(day: int, commands_timeline: list[dict[int, AgentAction]]) -> DayResult`
    - `calculate_scores() -> MatchScore`
    - `validate_move(agent_id: int, from_cell: int, to_cell: int) -> tuple[bool, str]`

- [ ] **Step 1: Write comprehensive test for 1-day & multi-day simulation and tie-breaking score checks**
- [ ] **Step 2: Run pytest to verify failure**
- [ ] **Step 3: Implement `core/simulator.py`**
- [ ] **Step 4: Run pytest to verify passing**
- [ ] **Step 5: Commit**

---

### Task 6: Mock Server & Benchmark Map Generator

**Files:**
- Create: `mock_server/__init__.py`
- Create: `mock_server/map_generator.py`
- Create: `mock_server/match_runner.py`
- Test: `tests/test_generator.py`

**Interfaces:**
- Produces:
  - `generate_random_map(width: int, height: int, num_agents: int, num_chains: int, num_spots: int) -> GameMap`
  - `export_map_to_json(game_map: GameMap, file_path: str)`
  - `load_map_from_json(file_path: str) -> GameMap`

- [ ] **Step 1: Write test verifying generated map connectivity, valid spot placement, and chain assignments**
- [ ] **Step 2: Run pytest to verify failure**
- [ ] **Step 3: Implement `mock_server/map_generator.py` and `mock_server/match_runner.py`**
- [ ] **Step 4: Run pytest to verify passing**
- [ ] **Step 5: Commit**

---

### Task 7: Interactive Web Visualizer

**Files:**
- Create: `visualizer/__init__.py`
- Create: `visualizer/app.py`
- Create: `visualizer/static/index.html`
- Create: `visualizer/static/style.css`
- Create: `visualizer/static/visualizer.js`

**Interfaces:**
- Produces:
  - FastAPI server serving `/api/map`, `/api/simulate`, and static UI files.
  - HTML5 Canvas renderer for hexagonal grid, terrains (Plain, Mountain, Pond, Road), Udon spots, agents, and replay timeline scrubber.

- [ ] **Step 1: Implement FastAPI server endpoints in `visualizer/app.py`**
- [ ] **Step 2: Implement UI layout and canvas drawing routines in `visualizer/static/`**
- [ ] **Step 3: Test local visualizer launch and match playback**
- [ ] **Step 4: Commit**

---

### Task 8: Baseline AI Solver (A* & Greedy Strategy)

**Files:**
- Create: `solver/__init__.py`
- Create: `solver/pathfinding.py`
- Create: `solver/baseline_solver.py`
- Test: `tests/test_solver.py`

**Interfaces:**
- Produces:
  - `find_shortest_path(game_map: GameMap, start_cell: int, goal_cell: int) -> list[int]`
  - `BaselineSolver.solve_day(day: int, state: SimulationEngine) -> list[dict[int, AgentAction]]`

- [ ] **Step 1: Write test for A* hex pathfinding avoiding ponds and minimizing step delays**
- [ ] **Step 2: Run pytest to verify failure**
- [ ] **Step 3: Implement `solver/pathfinding.py` and `solver/baseline_solver.py`**
- [ ] **Step 4: Run pytest to verify passing**
- [ ] **Step 5: Commit**
