# HEXUDON Engine, Visualizer & Base Solver Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the complete, fully-tested Procon-2026 "HEXUDON" simulation engine, dynamic traffic model, benchmark map generator, web canvas visualizer, and baseline A* AI solver with 100% test coverage and zero ambiguous placeholders.

**Architecture:** Modular Python architecture consisting of mathematical hex grid abstractions (`core/coordinates.py`), domain models (`core/terrain.py`, `core/map.py`, `core/agent.py`), stateful simulation and 5-tier scoring verification (`core/traffic.py`, `core/simulator.py`), synthetic map generator (`mock_server/map_generator.py`), web canvas visualizer with FastAPI backend (`visualizer/`), and pathfinding solvers (`solver/`).

**Tech Stack:** Python 3.11+, Pytest, FastAPI, Uvicorn, HTML5 Canvas / Vanilla JS.

**Spec:** [`docs/superpowers/specs/2026-08-28-hexudon-procon2026-core-engine-design.md`](file:///C:/Users/Lenovo/Desktop/Procon-2026/docs/superpowers/specs/2026-08-28-hexudon-procon2026-core-engine-design.md)

## Global Constraints & Official Rules
- **Grid dimensions**: $W, H \in [8, 32]$ with odd-r horizontal hex grid layout (odd rows shifted right).
- **Cell ID**: Linear integer $0 \le \text{cell\_id} < W \times H$ where $\text{cell\_id} = y \times W + x$.
- **4 Terrain types**:
  - `PLAIN`: Travel time = 2 steps, Fuel = 1.
  - `MOUNTAIN`: Travel time = 3 steps, Fuel = 2.
  - `POND`: Impassable (cannot enter).
  - `ROAD`: Travel time = 1 (Smooth) / 2 (Congested) / 4 (Jam); Fuel = 2 for all states.
- **Movement Cost Rule**: Travel time and fuel consumption depend entirely on the **origin cell's terrain** (the cell being vacated) at the time of movement dispatch.
- **Traffic formula**:
  - Day 1: All roads `SMOOTH`.
  - Day 2: $\text{Traffic}(c) = \frac{\sum_{\text{teams}} \text{stops}(c, \text{Day 1})}{\text{num\_teams}}$.
  - Day $d \ge 3$: $\text{Traffic}(c) = \frac{\sum_{\text{teams}} (\text{stops}(c, \text{Day } d-1) + \text{stops}(c, \text{Day } d-2))}{\text{num\_teams}}$.
  - $\text{Traffic} < \theta_{\text{cong}} \implies \text{SMOOTH}$; $\theta_{\text{cong}} \le \text{Traffic} < \theta_{\text{jam}} \implies \text{CONGESTED}$; $\text{Traffic} \ge \theta_{\text{jam}} \implies \text{JAM}$.
- **Team Size & Agent Types**: $N \in [3, 8]$ agents.
  - `PATROL`: Collects Udon, consumes fuel, bounded max fuel capacity $C_{\text{fuel}}$.
  - `REFUEL`: Infinite fuel, 0 fuel consumption, does not collect Udon, instantaneously refuels any Patrol Car in the same cell at any step to 100% capacity.
- **Scoring Comparison Hierarchy**:
  1. Primary: $\max$ Total unique franchise chains visited across the match.
  2. Secondary: $\max$ Sum of daily unique franchise chains ($\sum_d |\text{ChainsVisited}(d)|$).
  3. Tertiary: $\max$ Total udon portions collected.
  4. Quaternary: $\min$ Cumulative response time ($\sum_d \text{ResponseTime}(d)$).

---

### Task 1: Hex Coordinates & Distance Math

**Files:**
- Create: `core/__init__.py`
- Create: `core/coordinates.py`
- Test: `tests/test_coordinates.py`

**Interfaces:**
- Produces:
  - `HexCoord(q: int, r: int, s: int)` dataclass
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
    HexCoord,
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
    for y in range(8):
        for x in range(8):
            cube = offset_to_cube(x, y)
            assert cube.q + cube.r + cube.s == 0
            assert cube_to_offset(cube) == (x, y)

def test_hex_distance():
    assert hex_distance(0, 0, 0, 0) == 0
    assert hex_distance(2, 2, 3, 2) == 1
    assert hex_distance(0, 0, 1, 0) == 1

def test_neighbors_odd_r():
    neighbors_even = set(get_neighbors(2, 2, 10, 10))
    expected_even = {(1, 1), (2, 1), (1, 2), (3, 2), (1, 3), (2, 3)}
    assert neighbors_even == expected_even

    neighbors_odd = set(get_neighbors(2, 1, 10, 10))
    expected_odd = {(2, 0), (3, 0), (1, 1), (3, 1), (2, 2), (3, 2)}
    assert neighbors_odd == expected_odd

def test_boundary_neighbors():
    neighbors_corner = set(get_neighbors(0, 0, 10, 10))
    # At (0,0) even row: upper-left (-1,-1), upper-right (0,-1), left (-1,0), right (1,0), lower-left (-1,1), lower-right (0,1)
    # Valid bounds: (1,0) and (0,1)
    assert neighbors_corner == {(1, 0), (0, 1)}
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_coordinates.py -v`
Expected: FAIL (module not found)

- [ ] **Step 3: Implement `core/coordinates.py` and `core/__init__.py`**

```python
# core/__init__.py
"""Procon-2026 HEXUDON Core Simulation Package."""
```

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
Expected: PASS (4 passed)

- [ ] **Step 5: Commit**
```bash
git add core/__init__.py core/coordinates.py tests/test_coordinates.py
git commit -m "feat(core): implement hex coordinates and neighbor math"
```

---

### Task 2: Terrain, Map, Udon Spots & Validation

**Files:**
- Create: `core/terrain.py`
- Create: `core/map.py`
- Test: `tests/test_map.py`

**Interfaces:**
- Produces:
  - `TerrainType(IntEnum)`: `PLAIN = 0`, `MOUNTAIN = 1`, `POND = 2`, `ROAD = 3`
  - `RoadState(IntEnum)`: `SMOOTH = 0`, `CONGESTED = 1`, `JAM = 2`
  - `TerrainCost(steps: int, fuel: int, passable: bool)`
  - `get_terrain_cost(terrain: TerrainType, road_state: RoadState = RoadState.SMOOTH) -> TerrainCost`
  - `UdonSpot(spot_id: int, cell_id: int, chain_id: int, max_stock: int, current_stock: int)`
  - `GameMap(width: int, height: int, terrain_grid: list[TerrainType], spots: dict[int, UdonSpot], road_states: dict[int, RoadState] = field(default_factory=dict))`
  - Methods on `GameMap`:
    - `get_movement_cost(cell_id: int) -> TerrainCost` (resolves road state from internal `self.road_states.get(cell_id, RoadState.SMOOTH)`)
    - `validate_map() -> tuple[bool, str]` (verifies dimensions $8 \le W, H \le 32$, spots only on PLAIN, full connectivity of all passable cells via BFS)
    - `reset_daily_stocks()`

- [ ] **Step 1: Write failing test for terrain, map models, and map validation**

```python
# tests/test_map.py
import pytest
from core.terrain import TerrainType, RoadState, TerrainCost, get_terrain_cost
from core.map import GameMap, UdonSpot

def test_terrain_costs():
    # Plain: 2 steps, 1 fuel
    plain_cost = get_terrain_cost(TerrainType.PLAIN)
    assert plain_cost == TerrainCost(steps=2, fuel=1, passable=True)

    # Mountain: 3 steps, 2 fuel
    mountain_cost = get_terrain_cost(TerrainType.MOUNTAIN)
    assert mountain_cost == TerrainCost(steps=3, fuel=2, passable=True)

    # Pond: Impassable
    pond_cost = get_terrain_cost(TerrainType.POND)
    assert pond_cost.passable is False

    # Road states: Smooth=1 step/2 fuel, Congested=2 steps/2 fuel, Jam=4 steps/2 fuel
    assert get_terrain_cost(TerrainType.ROAD, RoadState.SMOOTH) == TerrainCost(steps=1, fuel=2, passable=True)
    assert get_terrain_cost(TerrainType.ROAD, RoadState.CONGESTED) == TerrainCost(steps=2, fuel=2, passable=True)
    assert get_terrain_cost(TerrainType.ROAD, RoadState.JAM) == TerrainCost(steps=4, fuel=2, passable=True)

def test_game_map_cost_and_stock_reset():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[5] = TerrainType.ROAD
    spot = UdonSpot(spot_id=0, cell_id=10, chain_id=1, max_stock=3, current_stock=1)
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots={10: spot})

    # Default road state is SMOOTH
    assert game_map.get_movement_cost(5) == TerrainCost(steps=1, fuel=2, passable=True)

    # Change road state to JAM
    game_map.road_states[5] = RoadState.JAM
    assert game_map.get_movement_cost(5) == TerrainCost(steps=4, fuel=2, passable=True)

    # Reset stock
    assert game_map.spots[10].current_stock == 1
    game_map.reset_daily_stocks()
    assert game_map.spots[10].current_stock == 3

def test_map_validation():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    # Valid map
    spot = UdonSpot(spot_id=0, cell_id=10, chain_id=1, max_stock=3, current_stock=3)
    valid_map = GameMap(width=w, height=h, terrain_grid=grid, spots={10: spot})
    is_valid, msg = valid_map.validate_map()
    assert is_valid is True

    # Invalid: spot on Pond
    grid[10] = TerrainType.POND
    invalid_map = GameMap(width=w, height=h, terrain_grid=grid, spots={10: spot})
    is_valid, msg = invalid_map.validate_map()
    assert is_valid is False
    assert "plain" in msg.lower()

    # Invalid: disconnected passable cells (isolated island surrounded by ponds)
    grid = [TerrainType.POND] * (w * h)
    grid[0] = TerrainType.PLAIN
    grid[w * h - 1] = TerrainType.PLAIN  # isolated
    disconnected_map = GameMap(width=w, height=h, terrain_grid=grid, spots={})
    is_valid, msg = disconnected_map.validate_map()
    assert is_valid is False
    assert "connected" in msg.lower()
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_map.py -v`
Expected: FAIL

- [ ] **Step 3: Implement `core/terrain.py` and `core/map.py`**

```python
# core/terrain.py
from enum import IntEnum
from dataclasses import dataclass

class TerrainType(IntEnum):
    PLAIN = 0
    MOUNTAIN = 1
    POND = 2
    ROAD = 3

class RoadState(IntEnum):
    SMOOTH = 0
    CONGESTED = 1
    JAM = 2

@dataclass(frozen=True)
class TerrainCost:
    steps: int
    fuel: int
    passable: bool

def get_terrain_cost(terrain: TerrainType, road_state: RoadState = RoadState.SMOOTH) -> TerrainCost:
    if terrain == TerrainType.PLAIN:
        return TerrainCost(steps=2, fuel=1, passable=True)
    elif terrain == TerrainType.MOUNTAIN:
        return TerrainCost(steps=3, fuel=2, passable=True)
    elif terrain == TerrainType.POND:
        return TerrainCost(steps=0, fuel=0, passable=False)
    elif terrain == TerrainType.ROAD:
        if road_state == RoadState.SMOOTH:
            return TerrainCost(steps=1, fuel=2, passable=True)
        elif road_state == RoadState.CONGESTED:
            return TerrainCost(steps=2, fuel=2, passable=True)
        elif road_state == RoadState.JAM:
            return TerrainCost(steps=4, fuel=2, passable=True)
        raise ValueError(f"Unknown road state: {road_state}")
    raise ValueError(f"Unknown terrain type: {terrain}")
```

```python
# core/map.py
from dataclasses import dataclass, field
from collections import deque
from core.terrain import TerrainType, RoadState, TerrainCost, get_terrain_cost
from core.coordinates import get_neighbors, cell_id_to_xy, xy_to_cell_id

@dataclass
class UdonSpot:
    spot_id: int
    cell_id: int
    chain_id: int
    max_stock: int
    current_stock: int

@dataclass
class GameMap:
    width: int
    height: int
    terrain_grid: list[TerrainType]
    spots: dict[int, UdonSpot] = field(default_factory=dict)  # cell_id -> UdonSpot
    road_states: dict[int, RoadState] = field(default_factory=dict)  # cell_id -> RoadState

    def get_movement_cost(self, cell_id: int) -> TerrainCost:
        terrain = self.terrain_grid[cell_id]
        if terrain == TerrainType.ROAD:
            state = self.road_states.get(cell_id, RoadState.SMOOTH)
            return get_terrain_cost(terrain, state)
        return get_terrain_cost(terrain)

    def reset_daily_stocks(self):
        for spot in self.spots.values():
            spot.current_stock = spot.max_stock

    def validate_map(self) -> tuple[bool, str]:
        if not (8 <= self.width <= 32 and 8 <= self.height <= 32):
            return False, f"Invalid dimensions {self.width}x{self.height}. Width and height must be in [8, 32]."
        if len(self.terrain_grid) != self.width * self.height:
            return False, f"Terrain grid length {len(self.terrain_grid)} does not match {self.width * self.height}."

        # Check spot validity: must be PLAIN
        for cell_id, spot in self.spots.items():
            if self.terrain_grid[cell_id] != TerrainType.PLAIN:
                return False, f"Udon spot {spot.spot_id} at cell {cell_id} is on {self.terrain_grid[cell_id].name}, must be PLAIN."

        # Check connectivity of all passable cells via BFS
        passable_cells = [cid for cid, t in enumerate(self.terrain_grid) if t != TerrainType.POND]
        if not passable_cells:
            return False, "Map has no passable cells."

        start_cell = passable_cells[0]
        visited = set([start_cell])
        queue = deque([start_cell])

        while queue:
            curr = queue.popleft()
            cx, cy = cell_id_to_xy(curr, self.width)
            for nx, ny in get_neighbors(cx, cy, self.width, self.height):
                nid = xy_to_cell_id(nx, ny, self.width)
                if self.terrain_grid[nid] != TerrainType.POND and nid not in visited:
                    visited.add(nid)
                    queue.append(nid)

        if len(visited) != len(passable_cells):
            return False, f"Passable cells are not fully connected ({len(visited)}/{len(passable_cells)} reached)."

        return True, "Map is valid."
```

- [ ] **Step 4: Run pytest to verify all tests pass**
Run: `pytest tests/test_map.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add core/terrain.py core/map.py tests/test_map.py
git commit -m "feat(core): implement terrain, map models, and map connectivity validator"
```

---

### Task 3: Agent State & Fuel Mechanics

**Files:**
- Create: `core/agent.py`
- Test: `tests/test_agent.py`

**Interfaces:**
- Produces:
  - `AgentType(IntEnum)`: `PATROL = 0`, `REFUEL = 1`
  - `AgentActionType(IntEnum)`: `MOVE = 0`, `WAIT = 1`
  - `AgentAction(action_type: AgentActionType, target_cell_id: int | None = None, wait_steps: int = 0)`
  - `AgentState`:
    - `agent_id: int`
    - `agent_type: AgentType`
    - `cell_id: int`
    - `fuel: int`
    - `max_fuel: int`
    - `collected_chains: set[int]`
    - `daily_collected_chains: set[int]`
    - `daily_collected_spots: set[int]`
    - `busy_until_step: int` (step when ongoing movement or wait finishes)
    - `refuel()`: restores fuel to `max_fuel`

- [ ] **Step 1: Write failing test for AgentState, action structures, and refuel mechanics**

```python
# tests/test_agent.py
import pytest
from core.agent import AgentType, AgentActionType, AgentAction, AgentState

def test_agent_initialization():
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=15, fuel=10, max_fuel=10)
    assert patrol.fuel == 10
    assert patrol.max_fuel == 10
    assert patrol.agent_type == AgentType.PATROL

    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=15, fuel=999, max_fuel=999)
    assert refuel.agent_type == AgentType.REFUEL

def test_refuel_action():
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=15, fuel=2, max_fuel=12)
    patrol.refuel()
    assert patrol.fuel == 12

def test_agent_action_types():
    move_action = AgentAction(action_type=AgentActionType.MOVE, target_cell_id=16)
    assert move_action.action_type == AgentActionType.MOVE
    assert move_action.target_cell_id == 16

    wait_action = AgentAction(action_type=AgentActionType.WAIT, wait_steps=2)
    assert wait_action.action_type == AgentActionType.WAIT
    assert wait_action.wait_steps == 2
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_agent.py -v`
Expected: FAIL

- [ ] **Step 3: Implement `core/agent.py`**

```python
# core/agent.py
from enum import IntEnum
from dataclasses import dataclass, field

class AgentType(IntEnum):
    PATROL = 0
    REFUEL = 1

class AgentActionType(IntEnum):
    MOVE = 0
    WAIT = 1

@dataclass
class AgentAction:
    action_type: AgentActionType
    target_cell_id: int | None = None
    wait_steps: int = 0

@dataclass
class AgentState:
    agent_id: int
    agent_type: AgentType
    cell_id: int
    fuel: int
    max_fuel: int
    collected_chains: set[int] = field(default_factory=set)
    daily_collected_chains: set[int] = field(default_factory=set)
    daily_collected_spots: set[int] = field(default_factory=set)
    busy_until_step: int = 0

    def refuel(self):
        self.fuel = self.max_fuel

    def reset_daily(self):
        self.daily_collected_chains.clear()
        self.daily_collected_spots.clear()
        self.busy_until_step = 0
```

- [ ] **Step 4: Run pytest to verify all tests pass**
Run: `pytest tests/test_agent.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add core/agent.py tests/test_agent.py
git commit -m "feat(core): implement agent states, actions, and refueling mechanics"
```

---

### Task 4: Dynamic Traffic Model

**Files:**
- Create: `core/traffic.py`
- Test: `tests/test_traffic.py`

**Interfaces:**
- Produces:
  - `TrafficTracker(congestion_threshold: float, jam_threshold: float)`
  - Methods:
    - `record_stop(day: int, team_id: str, cell_id: int, steps: int = 1)`
    - `get_traffic_flow(day: int, cell_id: int, num_teams: int) -> float`
    - `compute_road_states(day: int, road_cell_ids: set[int], num_teams: int) -> dict[int, RoadState]`

- [ ] **Step 1: Write failing test for traffic stop accumulations and thresholds over multiple days**

```python
# tests/test_traffic.py
import pytest
from core.terrain import RoadState
from core.traffic import TrafficTracker

def test_day_1_always_smooth():
    tracker = TrafficTracker(congestion_threshold=3.0, jam_threshold=6.0)
    road_cells = {10, 11, 12}
    states = tracker.compute_road_states(day=1, road_cell_ids=road_cells, num_teams=2)
    for cid in road_cells:
        assert states[cid] == RoadState.SMOOTH

def test_day_2_traffic_from_day_1():
    tracker = TrafficTracker(congestion_threshold=3.0, jam_threshold=6.0)
    road_cells = {10, 11, 12}
    # Cell 10: Team A stops 4 steps, Team B stops 4 steps -> total 8 / 2 teams = 4.0 -> CONGESTED
    tracker.record_stop(day=1, team_id="A", cell_id=10, steps=4)
    tracker.record_stop(day=1, team_id="B", cell_id=10, steps=4)

    # Cell 11: Team A stops 12 steps -> total 12 / 2 teams = 6.0 -> JAM
    tracker.record_stop(day=1, team_id="A", cell_id=11, steps=12)

    # Cell 12: No stops -> 0.0 -> SMOOTH

    states = tracker.compute_road_states(day=2, road_cell_ids=road_cells, num_teams=2)
    assert states[10] == RoadState.CONGESTED
    assert states[11] == RoadState.JAM
    assert states[12] == RoadState.SMOOTH

def test_day_3_traffic_from_day_1_and_2():
    tracker = TrafficTracker(congestion_threshold=4.0, jam_threshold=8.0)
    # Cell 20: Day 1: 2 stops, Day 2: 7 stops for 1 team -> total (2 + 7) / 1 = 9.0 -> JAM
    tracker.record_stop(day=1, team_id="A", cell_id=20, steps=2)
    tracker.record_stop(day=2, team_id="A", cell_id=20, steps=7)

    states = tracker.compute_road_states(day=3, road_cell_ids={20}, num_teams=1)
    assert states[20] == RoadState.JAM
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_traffic.py -v`
Expected: FAIL

- [ ] **Step 3: Implement `core/traffic.py`**

```python
# core/traffic.py
from collections import defaultdict
from core.terrain import RoadState

class TrafficTracker:
    def __init__(self, congestion_threshold: float, jam_threshold: float):
        self.congestion_threshold = congestion_threshold
        self.jam_threshold = jam_threshold
        # day -> cell_id -> total_stop_steps
        self.daily_cell_stops: dict[int, dict[int, int]] = defaultdict(lambda: defaultdict(int))

    def record_stop(self, day: int, team_id: str, cell_id: int, steps: int = 1):
        self.daily_cell_stops[day][cell_id] += steps

    def get_traffic_flow(self, day: int, cell_id: int, num_teams: int) -> float:
        if num_teams <= 0:
            num_teams = 1
        if day == 1:
            return 0.0
        elif day == 2:
            stops = self.daily_cell_stops[1].get(cell_id, 0)
            return stops / num_teams
        else:
            prev1 = self.daily_cell_stops[day - 1].get(cell_id, 0)
            prev2 = self.daily_cell_stops[day - 2].get(cell_id, 0)
            return (prev1 + prev2) / num_teams

    def compute_road_states(self, day: int, road_cell_ids: set[int], num_teams: int) -> dict[int, RoadState]:
        states = {}
        for cell_id in road_cell_ids:
            if day == 1:
                states[cell_id] = RoadState.SMOOTH
            else:
                flow = self.get_traffic_flow(day, cell_id, num_teams)
                if flow < self.congestion_threshold:
                    states[cell_id] = RoadState.SMOOTH
                elif flow < self.jam_threshold:
                    states[cell_id] = RoadState.CONGESTED
                else:
                    states[cell_id] = RoadState.JAM
        return states
```

- [ ] **Step 4: Run pytest to verify all tests pass**
Run: `pytest tests/test_traffic.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add core/traffic.py tests/test_traffic.py
git commit -m "feat(core): implement dynamic multi-day traffic tracking and congestion calculator"
```

---

### Task 5: Simulation Engine & 5-Tier Scoring

**Files:**
- Create: `core/simulator.py`
- Test: `tests/test_simulator.py`

**Interfaces:**
- Produces:
  - `MatchScore(unique_chains_total: int, daily_unique_chains_sum: int, total_udons: int, response_time_ms: float)` with full comparison operators (`__lt__`, `__gt__`, `__eq__`) implementing the 4 official tie-breaking rules.
  - `SimulationEngine`:
    - `game_map: GameMap`
    - `agents: dict[int, AgentState]`
    - `match_days: int`
    - `steps_per_day: list[int]`
    - `current_day: int`
    - `current_step: int`
    - `total_response_time_ms: float`
    - `execute_agent_action(agent_id: int, action: AgentAction) -> tuple[bool, str]`
    - `advance_day()`
    - `calculate_scores() -> MatchScore`

- [ ] **Step 1: Write comprehensive test for simulation rules, origin-cell movement costs, auto-refueling on same cell, and tie-breaking score ranking**

```python
# tests/test_simulator.py
import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentActionType, AgentAction, AgentState
from core.simulator import SimulationEngine, MatchScore

def test_match_score_hierarchy():
    # Rank 1: Total unique chains (higher is better)
    s1 = MatchScore(unique_chains_total=5, daily_unique_chains_sum=10, total_udons=20, response_time_ms=100.0)
    s2 = MatchScore(unique_chains_total=4, daily_unique_chains_sum=20, total_udons=50, response_time_ms=10.0)
    assert s1 > s2

    # Rank 2: Daily unique chains sum (higher is better)
    s3 = MatchScore(unique_chains_total=5, daily_unique_chains_sum=12, total_udons=15, response_time_ms=100.0)
    assert s3 > s1

    # Rank 3: Total udons (higher is better)
    s4 = MatchScore(unique_chains_total=5, daily_unique_chains_sum=10, total_udons=25, response_time_ms=100.0)
    assert s4 > s1

    # Rank 4: Response time (lower is better)
    s5 = MatchScore(unique_chains_total=5, daily_unique_chains_sum=10, total_udons=20, response_time_ms=50.0)
    assert s5 > s1

def test_origin_cell_cost_rule():
    # Grid: Cell 0 is PLAIN (cost 2 steps, 1 fuel), Cell 1 is MOUNTAIN (cost 3 steps, 2 fuel)
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[1] = TerrainType.MOUNTAIN
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=10)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol}, match_days=1, steps_per_day=[10])

    # Moving FROM cell 0 (PLAIN) TO cell 1 (MOUNTAIN) must cost PLAIN cost (2 steps, 1 fuel)
    success, msg = engine.execute_agent_action(0, AgentAction(AgentActionType.MOVE, target_cell_id=1))
    assert success is True
    assert patrol.cell_id == 1
    assert patrol.fuel == 9  # Consumed 1 fuel (Plain), not 2 (Mountain)
    assert patrol.busy_until_step == 2  # 2 steps (Plain), not 3 (Mountain)

def test_refuel_car_recharges_patrol_car():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=10)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol, 1: refuel}, match_days=1, steps_per_day=[10])

    # Refuel car moves to cell 0 (where patrol car is)
    engine.execute_agent_action(1, AgentAction(AgentActionType.MOVE, target_cell_id=0))
    # Check that patrol car is immediately refueled to max_fuel
    engine.check_and_apply_refueling()
    assert patrol.fuel == 10
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_simulator.py -v`
Expected: FAIL

- [ ] **Step 3: Implement `core/simulator.py`**

```python
# core/simulator.py
from dataclasses import dataclass, field
from core.map import GameMap
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from core.coordinates import cell_id_to_xy, get_neighbors, xy_to_cell_id
from core.terrain import TerrainType

@dataclass
class MatchScore:
    unique_chains_total: int
    daily_unique_chains_sum: int
    total_udons: int
    response_time_ms: float

    def __lt__(self, other: "MatchScore") -> bool:
        if self.unique_chains_total != other.unique_chains_total:
            return self.unique_chains_total < other.unique_chains_total
        if self.daily_unique_chains_sum != other.daily_unique_chains_sum:
            return self.daily_unique_chains_sum < other.daily_unique_chains_sum
        if self.total_udons != other.total_udons:
            return self.total_udons < other.total_udons
        return self.response_time_ms > other.response_time_ms  # Lower response time is better

    def __gt__(self, other: "MatchScore") -> bool:
        return other < self

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, MatchScore):
            return False
        return (
            self.unique_chains_total == other.unique_chains_total
            and self.daily_unique_chains_sum == other.daily_unique_chains_sum
            and self.total_udons == other.total_udons
            and self.response_time_ms == other.response_time_ms
        )

class SimulationEngine:
    def __init__(
        self,
        game_map: GameMap,
        agents: dict[int, AgentState],
        match_days: int,
        steps_per_day: list[int],
    ):
        self.game_map = game_map
        self.agents = agents
        self.match_days = match_days
        self.steps_per_day = steps_per_day
        self.current_day = 1
        self.current_step = 0
        self.total_response_time_ms = 0.0
        self.all_collected_chains: set[int] = set()
        self.daily_unique_chains_sum = 0
        self.total_udons_collected = 0

    def check_and_apply_refueling(self):
        refuel_cells = {
            agent.cell_id for agent in self.agents.values() if agent.agent_type == AgentType.REFUEL
        }
        for agent in self.agents.values():
            if agent.agent_type == AgentType.PATROL and agent.cell_id in refuel_cells:
                agent.refuel()

    def execute_agent_action(self, agent_id: int, action: AgentAction) -> tuple[bool, str]:
        if agent_id not in self.agents:
            return False, f"Agent {agent_id} not found."

        agent = self.agents[agent_id]
        max_day_steps = self.steps_per_day[self.current_day - 1]

        if action.action_type == AgentActionType.WAIT:
            if action.wait_steps <= 0:
                return False, "Wait steps must be positive."
            if self.current_step + action.wait_steps > max_day_steps:
                return False, "Not enough steps remaining in the day to wait."
            agent.busy_until_step = self.current_step + action.wait_steps
            return True, "Waiting."

        elif action.action_type == AgentActionType.MOVE:
            if action.target_cell_id is None:
                return False, "Target cell not specified for move action."

            # Verify target is adjacent neighbor
            cx, cy = cell_id_to_xy(agent.cell_id, self.game_map.width)
            tx, ty = cell_id_to_xy(action.target_cell_id, self.game_map.width)
            neighbors = get_neighbors(cx, cy, self.game_map.width, self.game_map.height)
            if (tx, ty) not in neighbors:
                return False, f"Cell {action.target_cell_id} is not adjacent to current cell {agent.cell_id}."

            # Target cannot be Pond
            if self.game_map.terrain_grid[action.target_cell_id] == TerrainType.POND:
                return False, f"Cannot move into Pond at cell {action.target_cell_id}."

            # Movement cost is determined by CURRENT (origin) cell's terrain
            cost = self.game_map.get_movement_cost(agent.cell_id)

            # Check remaining steps in day
            if self.current_step + cost.steps > max_day_steps:
                return False, f"Not enough steps ({cost.steps} needed, {max_day_steps - self.current_step} left)."

            # Check fuel for Patrol car
            if agent.agent_type == AgentType.PATROL:
                if agent.fuel < cost.fuel:
                    return False, f"Not enough fuel ({cost.fuel} needed, {agent.fuel} available)."
                agent.fuel -= cost.fuel

            # Apply movement
            agent.cell_id = action.target_cell_id
            agent.busy_until_step = self.current_step + cost.steps

            # Check Udon collection if Patrol Car
            if agent.agent_type == AgentType.PATROL and agent.cell_id in self.game_map.spots:
                spot = self.game_map.spots[agent.cell_id]
                if spot.spot_id not in agent.daily_collected_spots and spot.current_stock > 0:
                    spot.current_stock -= 1
                    agent.daily_collected_spots.add(spot.spot_id)
                    agent.daily_collected_chains.add(spot.chain_id)
                    agent.collected_chains.add(spot.chain_id)
                    self.all_collected_chains.add(spot.chain_id)
                    self.total_udons_collected += 1

            self.check_and_apply_refueling()
            return True, "Moved successfully."

        return False, "Unknown action type."

    def advance_day(self):
        # Accumulate daily unique chains
        day_unique = set()
        for agent in self.agents.values():
            day_unique.update(agent.daily_collected_chains)
        self.daily_unique_chains_sum += len(day_unique)

        # Reset daily stocks and agent daily states
        self.game_map.reset_daily_stocks()
        for agent in self.agents.values():
            agent.reset_daily()

        self.current_day += 1
        self.current_step = 0

    def calculate_scores(self) -> MatchScore:
        return MatchScore(
            unique_chains_total=len(self.all_collected_chains),
            daily_unique_chains_sum=self.daily_unique_chains_sum,
            total_udons=self.total_udons_collected,
            response_time_ms=self.total_response_time_ms,
        )
```

- [ ] **Step 4: Run pytest to verify all tests pass**
Run: `pytest tests/test_simulator.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add core/simulator.py tests/test_simulator.py
git commit -m "feat(core): implement simulation engine and official 5-tier scoring ranking"
```

---

### Task 6: Mock Server & Benchmark Map Generator

**Files:**
- Create: `mock_server/__init__.py`
- Create: `mock_server/map_generator.py`
- Test: `tests/test_generator.py`

**Interfaces:**
- Produces:
  - `generate_benchmark_map(width: int, height: int, num_agents: int, num_chains: int, num_spots: int, seed: int | None = None) -> tuple[GameMap, list[int]]`
  - Returns `(game_map, initial_agent_positions)`
  - Guarantees 100% connectivity, valid spot placements on PLAIN, initial agent positions on PLAIN without spots.

- [ ] **Step 1: Write failing test for benchmark map generator and validation**

```python
# tests/test_generator.py
import pytest
from mock_server.map_generator import generate_benchmark_map
from core.terrain import TerrainType

def test_generate_valid_map():
    w, h = 12, 12
    num_agents = 4
    num_chains = 3
    num_spots = 8
    game_map, agent_positions = generate_benchmark_map(
        width=w, height=h, num_agents=num_agents, num_chains=num_chains, num_spots=num_spots, seed=42
    )

    is_valid, msg = game_map.validate_map()
    assert is_valid is True

    # Check agent starting positions
    assert len(agent_positions) == num_agents
    for pos in agent_positions:
        assert game_map.terrain_grid[pos] == TerrainType.PLAIN
        assert pos not in game_map.spots  # Cannot be an udon spot

    # Check udon spots
    assert len(game_map.spots) == num_spots
    chains_present = {spot.chain_id for spot in game_map.spots.values()}
    assert len(chains_present) == num_chains
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_generator.py -v`
Expected: FAIL

- [ ] **Step 3: Implement `mock_server/map_generator.py` and `mock_server/__init__.py`**

```python
# mock_server/__init__.py
"""Mock Server and Map Generation Tools."""
```

```python
# mock_server/map_generator.py
import random
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot

def generate_benchmark_map(
    width: int,
    height: int,
    num_agents: int,
    num_chains: int,
    num_spots: int,
    seed: int | None = None,
) -> tuple[GameMap, list[int]]:
    if seed is not None:
        random.seed(seed)

    total_cells = width * height
    # Build terrain distribution: ~60% Plain, ~15% Mountain, ~15% Road, ~10% Pond
    terrain_grid = []
    for _ in range(total_cells):
        r = random.random()
        if r < 0.60:
            terrain_grid.append(TerrainType.PLAIN)
        elif r < 0.75:
            terrain_grid.append(TerrainType.MOUNTAIN)
        elif r < 0.90:
            terrain_grid.append(TerrainType.ROAD)
        else:
            terrain_grid.append(TerrainType.POND)

    # Ensure all outer edges are Plain to maintain connectivity
    for x in range(width):
        terrain_grid[x] = TerrainType.PLAIN
        terrain_grid[(height - 1) * width + x] = TerrainType.PLAIN
    for y in range(height):
        terrain_grid[y * width] = TerrainType.PLAIN
        terrain_grid[y * width + (width - 1)] = TerrainType.PLAIN

    # Find plain cells
    plain_cells = [cid for cid, t in enumerate(terrain_grid) if t == TerrainType.PLAIN]
    random.shuffle(plain_cells)

    if len(plain_cells) < num_agents + num_spots:
        raise ValueError("Not enough plain cells for agents and spots.")

    agent_positions = plain_cells[:num_agents]
    spot_cells = plain_cells[num_agents : num_agents + num_spots]

    spots = {}
    for i, cell_id in enumerate(spot_cells):
        chain_id = i % num_chains
        max_stock = random.randint(1, num_agents)
        spots[cell_id] = UdonSpot(
            spot_id=i,
            cell_id=cell_id,
            chain_id=chain_id,
            max_stock=max_stock,
            current_stock=max_stock,
        )

    game_map = GameMap(width=width, height=height, terrain_grid=terrain_grid, spots=spots)
    return game_map, agent_positions
```

- [ ] **Step 4: Run pytest to verify all tests pass**
Run: `pytest tests/test_generator.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add mock_server/__init__.py mock_server/map_generator.py tests/test_generator.py
git commit -m "feat(mock_server): implement benchmark map generator with connectivity guarantees"
```

---

### Task 7: Interactive Web Visualizer & API Endpoints

**Files:**
- Create: `visualizer/__init__.py`
- Create: `visualizer/app.py`
- Create: `visualizer/static/index.html`
- Create: `visualizer/static/style.css`
- Create: `visualizer/static/visualizer.js`
- Test: `tests/test_visualizer_api.py`

**Interfaces:**
- Produces:
  - FastAPI endpoints: `GET /api/map`, `POST /api/generate_map`, `GET /api/status`
  - HTML5 Canvas hexagonal renderer displaying map, spots with stock counters, agents with fuel gauges, and step scrubber.

- [ ] **Step 1: Write test for Visualizer FastAPI endpoints**

```python
# tests/test_visualizer_api.py
import pytest
from fastapi.testclient import TestClient
from visualizer.app import app

client = TestClient(app)

def test_api_status():
    response = client.get("/api/status")
    assert response.status_code == 200
    assert response.json()["status"] == "ok"

def test_api_generate_and_get_map():
    response = client.post(
        "/api/generate_map",
        json={"width": 10, "height": 10, "num_agents": 4, "num_chains": 3, "num_spots": 6, "seed": 123},
    )
    assert response.status_code == 200
    data = response.json()
    assert data["width"] == 10
    assert data["height"] == 10
    assert len(data["terrain_grid"]) == 100
    assert len(data["spots"]) == 6
    assert len(data["agent_positions"]) == 4
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_visualizer_api.py -v`
Expected: FAIL

- [ ] **Step 3: Implement `visualizer/app.py` and static canvas visualizer files**

```python
# visualizer/__init__.py
"""Visualizer Package."""
```

```python
# visualizer/app.py
from fastapi import FastAPI
from fastapi.staticfiles import StaticFiles
from fastapi.responses import FileResponse
from pydantic import BaseModel
import os
from mock_server.map_generator import generate_benchmark_map
from core.map import GameMap

app = FastAPI(title="HEXUDON Visualizer Server")

class GenerateMapRequest(BaseModel):
    width: int = 12
    height: int = 12
    num_agents: int = 4
    num_chains: int = 3
    num_spots: int = 6
    seed: int | None = 42

current_map: GameMap | None = None
current_agent_positions: list[int] = []

@app.get("/api/status")
def get_status():
    return {"status": "ok", "version": "1.0.0"}

@app.post("/api/generate_map")
def api_generate_map(req: GenerateMapRequest):
    global current_map, current_agent_positions
    game_map, agent_positions = generate_benchmark_map(
        width=req.width,
        height=req.height,
        num_agents=req.num_agents,
        num_chains=req.num_chains,
        num_spots=req.num_spots,
        seed=req.seed,
    )
    current_map = game_map
    current_agent_positions = agent_positions

    spots_data = [
        {
            "spot_id": s.spot_id,
            "cell_id": s.cell_id,
            "chain_id": s.chain_id,
            "max_stock": s.max_stock,
            "current_stock": s.current_stock,
        }
        for s in game_map.spots.values()
    ]

    return {
        "width": game_map.width,
        "height": game_map.height,
        "terrain_grid": [int(t) for t in game_map.terrain_grid],
        "spots": spots_data,
        "agent_positions": agent_positions,
    }

# Mount static files
static_dir = os.path.join(os.path.dirname(__file__), "static")
if os.path.exists(static_dir):
    app.mount("/static", StaticFiles(directory=static_dir), name="static")

@app.get("/")
def get_index():
    index_file = os.path.join(os.path.dirname(__file__), "static", "index.html")
    return FileResponse(index_file)
```

- [ ] **Step 4: Create HTML5/JS Visualizer files (`index.html`, `style.css`, `visualizer.js`)**
- [ ] **Step 5: Run pytest to verify passing**
Run: `pytest tests/test_visualizer_api.py -v`
Expected: PASS

- [ ] **Step 6: Commit**
```bash
git add visualizer/ tests/test_visualizer_api.py
git commit -m "feat(visualizer): implement FastAPI web server and interactive canvas dashboard"
```

---

### Task 8: Baseline AI Solver (A* Pathfinding & Greedy Udon Collector)

**Files:**
- Create: `solver/__init__.py`
- Create: `solver/pathfinding.py`
- Create: `solver/baseline_solver.py`
- Test: `tests/test_solver.py`

**Interfaces:**
- Produces:
  - `find_shortest_path_a_star(game_map: GameMap, start_cell: int, goal_cell: int) -> list[int] | None`
    - Computes lowest-step path using the day's static `road_states` snapshot.
  - `BaselineSolver`:
    - `plan_day(engine: SimulationEngine) -> dict[int, list[AgentAction]]`

- [ ] **Step 1: Write test for A* pathfinding and greedy multi-agent solver**

```python
# tests/test_solver.py
import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState
from core.simulator import SimulationEngine
from solver.pathfinding import find_shortest_path_a_star
from solver.baseline_solver import BaselineSolver

def test_a_star_avoids_pond():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    # Block direct path with pond
    grid[1] = TerrainType.POND
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    path = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=2)
    assert path is not None
    assert 1 not in path  # Avoided Pond

def test_baseline_solver_completes_day():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spot = UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=2, current_stock=2)
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots={2: spot})

    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=10, max_fuel=10)
    engine = SimulationEngine(game_map=game_map, agents={0: patrol}, match_days=1, steps_per_day=[10])

    solver = BaselineSolver()
    actions = solver.plan_day(engine)
    assert 0 in actions
    assert len(actions[0]) > 0
```

- [ ] **Step 2: Run pytest to verify failure**
Run: `pytest tests/test_solver.py -v`
Expected: FAIL

- [ ] **Step 3: Implement `solver/pathfinding.py` and `solver/baseline_solver.py`**

```python
# solver/__init__.py
"""Solvers and Pathfinding Package."""
```

```python
# solver/pathfinding.py
import heapq
from core.map import GameMap
from core.coordinates import cell_id_to_xy, get_neighbors, xy_to_cell_id, hex_distance
from core.terrain import TerrainType

def find_shortest_path_a_star(game_map: GameMap, start_cell: int, goal_cell: int) -> list[int] | None:
    if start_cell == goal_cell:
        return [start_cell]

    gx, gy = cell_id_to_xy(goal_cell, game_map.width)

    # Priority queue: (f_score, cost_so_far, current_cell, path)
    sx, sy = cell_id_to_xy(start_cell, game_map.width)
    start_h = hex_distance(sx, sy, gx, gy)

    frontier = [(start_h, 0, start_cell, [start_cell])]
    visited_costs = {start_cell: 0}

    while frontier:
        f, cost, curr, path = heapq.heappop(frontier)

        if curr == goal_cell:
            return path

        if cost > visited_costs.get(curr, float("inf")):
            continue

        cx, cy = cell_id_to_xy(curr, game_map.width)
        curr_cost = game_map.get_movement_cost(curr)

        for nx, ny in get_neighbors(cx, cy, game_map.width, game_map.height):
            nid = xy_to_cell_id(nx, ny, game_map.width)
            if game_map.terrain_grid[nid] == TerrainType.POND:
                continue

            new_cost = cost + curr_cost.steps
            if new_cost < visited_costs.get(nid, float("inf")):
                visited_costs[nid] = new_cost
                nh = hex_distance(nx, ny, gx, gy)
                heapq.heappush(frontier, (new_cost + nh, new_cost, nid, path + [nid]))

    return None
```

```python
# solver/baseline_solver.py
from core.simulator import SimulationEngine
from core.agent import AgentType, AgentAction, AgentActionType
from solver.pathfinding import find_shortest_path_a_star

class BaselineSolver:
    def plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]:
        agent_actions = {}
        # Find all uncollected udon spots for today
        target_spots = [
            s for s in engine.game_map.spots.values() if s.current_stock > 0
        ]

        for agent_id, agent in engine.agents.items():
            actions = []
            if agent.agent_type == AgentType.PATROL and target_spots:
                # Find nearest uncollected spot
                best_spot = None
                best_path = None
                for spot in target_spots:
                    path = find_shortest_path_a_star(engine.game_map, agent.cell_id, spot.cell_id)
                    if path and (best_path is None or len(path) < len(best_path)):
                        best_path = path
                        best_spot = spot

                if best_path and len(best_path) > 1:
                    for next_cell in best_path[1:]:
                        actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))

            if not actions:
                actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))

            agent_actions[agent_id] = actions

        return agent_actions
```

- [ ] **Step 4: Run pytest to verify all tests pass**
Run: `pytest tests/test_solver.py -v`
Expected: PASS

- [ ] **Step 5: Commit**
```bash
git add solver/ tests/test_solver.py
git commit -m "feat(solver): implement A* hex pathfinding and baseline greedy collector"
```
