# Unified Package A + B + C Master Optimization Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement the complete Tier 1 (Package A: 2D Fuel-Constrained A*, Exact Discrete Simulation with Synchronized Pre-Flight Disqualification, Topological 1-Median Role Allocator, Compliant Arena Bots), Tier 2 (Package B: Phase 1 Multi-Stop Unlock & 2D A* Routing, Phase 2 Actual Patrol Fuel & Dynamic Refuel Intercept Re-Sync), and Tier 3 (Package C: Full Multi-Day Live Match Loop, State-Stepped MCTS Rollout, Offline Training Pipeline Fix) optimizations, advancing the test suite from 127 to 141 passing tests.

**Architecture:** We upgrade the core pathfinding and simulation layer first so every downstream solver and bot operates on exact origin-cell step/fuel rules and discrete arrival timing ($t + S$). Next, we unlock multi-stop fuel-constrained routing in Phase 1 and synchronize actual patrol fuel and refuel vehicle intercepts in Phase 2 Anytime Local Search. Finally, we wire the end-to-end multi-day HTTP live match loop, state-stepped MCTS evaluation, and offline training sample collector.

**Tech Stack:** Python 3.12, PyTorch, FastAPI, httpx, pytest.

**Spec:** `docs/superpowers/specs/2026-11-02-unified-package-abc-master-optimization-design.md`

## Global Constraints

- Movement step duration $S \in \{1, 2, 3, 4\}$ and fuel cost $F \in \{1, 2\}$ depend exclusively on the **origin cell** being left, never on the destination cell.
- Patrol vehicles arriving at step $t + S$ trigger Udon collection and co-location refueling at step $t + S$ upon arrival.
- Pre-flight validation must simulate all fleet vehicles in lockstep across $t \in [0, \text{max\_steps}]$ so mid-day co-location refueling is respected before checking fuel starvation.
- Phase 1 execution latency (`TwoPhaseOrchestrator.run_phase_1`) must remain $< 2.5\text{ ms}$ on $16 \times 16$ and $\le 3.5\text{ ms}$ on $32 \times 32$ maps.
- All 127 existing tests plus 14 new tests (**141 total tests**) must pass with 0 regressions.

---

## File Structure Mapping

- **Modify:** `solver/pathfinding.py` — Add `max_fuel: Optional[int] = None` with fast 1D check + 2D Pareto `(cell_id, fuel_used)` A* fallback.
- **Create:** `tests/test_2d_constrained_astar.py` — 3 unit tests for 2D Fuel-Constrained A*.
- **Modify:** `solver/fleet_role_allocator.py` — Replace Euclidean centroid heuristic with Per-Agent Single-Source BFS 1-Median topological distance summation.
- **Create:** `tests/test_fleet_role_allocator_topo.py` — 2 unit tests for topological BFS role allocation around `POND` obstacles.
- **Modify:** `mock_server/bots/greedy_bot.py`, `mock_server/bots/astar_bot.py`, `mock_server/bots/saboteur_bot.py`, `mock_server/bots/random_walk_bot.py`, `mock_server/bots/apex_clone_bot.py`, `tests/test_arena_bots.py` — Enforce $\sum S_i \le \text{steps}$ and patrol fuel limits across all mock bots.
- **Modify:** `core/match_cache.py`, `mock_server/multi_team_engine.py`, `mock_server/tournament.py` — Enforce discrete arrival timing ($t + S$), accurate road traffic stops during transit, and strict day disqualification (`DISQUALIFIED_DAY`) on invalid plans.
- **Create:** `tests/test_strict_engine_simulation.py` — 4 unit tests verifying arrival latency, day disqualification, road traffic stop counting, and synchronized rendezvous validation.
- **Modify:** `solver/flying_rendezvous.py`, `solver/mcmf_vrp_optimizer.py`, `solver/anytime_local_search.py`, `solver/two_phase_orchestrator.py` — Unlock multi-stop Phase 1 with 2D A* fuel bounds, enforce actual `patrol.fuel` in Phase 2 mutations, and re-synchronize `REFUEL` plans via `plan_dynamic_intercepts`.
- **Modify:** `http_client.py`, `solver/mcts_engine.py`, `solver/apex_champion_solver.py`, `train_offline_ai.py` — Complete `play_live_match()` multi-day loop, step MCTS leaf evaluations + full-day `PLAN_OMEGA_MCTS` expansion, and replace removed `LNSSolver` with `ApexChampionSolver`.
- **Create:** `tests/test_package_bc_optimizations.py` — 5 unit/integration tests covering Tier 2 (Package B) and Tier 3 (Package C).

---

### Task 1: 2D Pareto Fuel-Constrained A* (`solver/pathfinding.py`)

**Files:**
- Modify: `solver/pathfinding.py:1-64`
- Create: `tests/test_2d_constrained_astar.py`

**Interfaces:**
- Produces: `find_shortest_path_a_star(game_map: GameMap, start_cell: int, goal_cell: int, max_steps: Optional[int] = None, max_fuel: Optional[int] = None) -> Optional[List[int]]`

- [ ] **Step 1: Write the failing test in `tests/test_2d_constrained_astar.py`**

```python
import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap
from solver.pathfinding import find_shortest_path_a_star


def test_road_vs_plain_fuel_constrained():
    """
    Dual-route map (8x8):
    Start at cell 0 (0,0), Goal at cell 2 (2,0).
    - Direct route via cell 1: cell 0 and cell 1 are ROAD (SMOOTH: 1 step, 2 fuel each).
      Wait: leaving cell 0 if cell 0 is PLAIN (2 steps, 1 fuel):
      Let's make cell 0 PLAIN (2 steps, 1 fuel).
      From cell 0 (0,0), neighbors are cell 1 (1,0) and cell 8 (0,1).
      Route A (via cell 1 -> cell 2): cell 1 is ROAD (SMOOTH: 1 step, 2 fuel).
        Total cost 0 -> 1 -> 2:
        - Leave 0 (PLAIN): 2 steps, 1 fuel
        - Leave 1 (ROAD): 1 step, 2 fuel
        Total = 3 steps, 3 fuel.
      Route B (via cell 8 -> cell 9 -> cell 2):
        Wait: from (0,1) [cell 8, odd row], neighbors include (1,0) [1] and (1,1) [9].
        From (1,0) [cell 1], if cell 1 is ROAD, let's check (0,1) [cell 8] -> (1,1) [cell 9] -> (2,0) [cell 2]:
        In odd-r: (1,1) [cell 9, odd row] has upper-right neighbor (1+1, 1-1) = (2,0) [cell 2]!
        So 0 -> 8 -> 9 -> 2 is a valid 3-hop path:
        - Leave 0 (PLAIN): 2 steps, 1 fuel
        - Leave 8 (PLAIN): 2 steps, 1 fuel
        - Leave 9 (PLAIN): 2 steps, 1 fuel
        Total = 6 steps, 3 fuel.
      To make Route A cost 4 fuel and 2 steps, set cell 0 = ROAD (1 step, 2 fuel) and cell 1 = ROAD (1 step, 2 fuel):
      Wait: if cell 0 is PLAIN (2 steps, 1 fuel), let's make goal cell 3 (3,0):
      Route A (Road): 0 -> 1 -> 2 -> 3 where 1 and 2 are ROAD (SMOOTH: 1 step, 2 fuel):
        - Leave 0 (PLAIN): 2s, 1f
        - Leave 1 (ROAD): 1s, 2f
        - Leave 2 (ROAD): 1s, 2f
        Total Route A = 4 steps, 5 fuel.
      Route B (Plain): 0 -> 8 -> 9 -> 10 -> 3 where 8, 9, 10 are PLAIN (2s, 1f):
        (0,0)[0] -> (0,1)[8] -> (1,1)[9] -> (2,1)[10] -> (3,0)[3] (since (2,1) odd row has upper-right (3,0)[3]):
        - Leave 0 (PLAIN): 2s, 1f
        - Leave 8 (PLAIN): 2s, 1f
        - Leave 9 (PLAIN): 2s, 1f
        - Leave 10 (PLAIN): 2s, 1f
        Total Route B = 8 steps, 4 fuel.
    """
    w, h = 8, 8
    grid = [TerrainType.POND] * (w * h)
    # Enable Route A: 0 -> 1 -> 2 -> 3
    grid[0] = TerrainType.PLAIN
    grid[1] = TerrainType.ROAD
    grid[2] = TerrainType.ROAD
    grid[3] = TerrainType.PLAIN
    # Enable Route B: 0 -> 8 -> 9 -> 10 -> 3
    grid[8] = TerrainType.PLAIN
    grid[9] = TerrainType.PLAIN
    grid[10] = TerrainType.PLAIN

    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    # With plenty of fuel (max_fuel=10), A* selects faster Road Route A (4 steps, 5 fuel)
    path_fast = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=3, max_steps=20, max_fuel=10)
    assert path_fast == [0, 1, 2, 3]

    # With tight fuel (max_fuel=4), Route A (5 fuel) is infeasible; A* selects Plain Route B (8 steps, 4 fuel)
    path_fuel_safe = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=3, max_steps=20, max_fuel=4)
    assert path_fuel_safe == [0, 8, 9, 10, 3]


def test_unsolvable_fuel_returns_none():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    # Moving from 0 to 3 takes at least 3 hops = 3 fuel on Plain. With max_fuel=2, must return None.
    path = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=3, max_steps=20, max_fuel=2)
    assert path is None


def test_backward_compatible_1d():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[1] = TerrainType.ROAD
    grid[2] = TerrainType.ROAD
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    path_1d = find_shortest_path_a_star(game_map, start_cell=0, goal_cell=3, max_steps=20)
    path_2d_unconstrained = find_shortest_path_a_star(
        game_map, start_cell=0, goal_cell=3, max_steps=20, max_fuel=None
    )
    assert path_1d == path_2d_unconstrained
    assert path_1d == [0, 1, 2, 3]
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_2d_constrained_astar.py -v`
Expected: FAIL with `TypeError: find_shortest_path_a_star() got an unexpected keyword argument 'max_fuel'`

- [ ] **Step 3: Implement 2D Pareto Fuel-Constrained A* in `solver/pathfinding.py`**

```python
import heapq
from typing import Optional, List, Dict
from core.map import GameMap
from core.coordinates import cell_id_to_xy, get_neighbors, hex_distance
from core.terrain import TerrainType


def _find_1d_a_star(
    game_map: GameMap,
    start_cell: int,
    goal_cell: int,
    max_steps: Optional[int] = None,
) -> Optional[List[int]]:
    w = game_map.width
    h = game_map.height
    terrain = game_map.terrain_grid

    gx, gy = cell_id_to_xy(goal_cell, w)
    sx, sy = cell_id_to_xy(start_cell, w)
    start_h = hex_distance(sx, sy, gx, gy)

    frontier = [(start_h, 0, start_cell)]
    visited_costs = {start_cell: 0}
    came_from = {}

    while frontier:
        f, cost, curr = heapq.heappop(frontier)

        if curr == goal_cell:
            path = [curr]
            while curr in came_from:
                curr = came_from[curr]
                path.append(curr)
            path.reverse()
            return path

        if cost > visited_costs.get(curr, float("inf")):
            continue

        if max_steps is not None and cost >= max_steps:
            continue

        curr_cost = game_map.get_movement_cost(curr).steps
        cx, cy = cell_id_to_xy(curr, w)

        for nx, ny in get_neighbors(cx, cy, w, h):
            nid = ny * w + nx
            if terrain[nid] == TerrainType.POND:
                continue

            new_cost = cost + curr_cost
            if max_steps is not None and new_cost > max_steps:
                continue

            if new_cost < visited_costs.get(nid, float("inf")):
                visited_costs[nid] = new_cost
                came_from[nid] = curr
                nh = hex_distance(nx, ny, gx, gy)
                heapq.heappush(frontier, (new_cost + nh, new_cost, nid))

    return None


def find_shortest_path_a_star(
    game_map: GameMap,
    start_cell: int,
    goal_cell: int,
    max_steps: Optional[int] = None,
    max_fuel: Optional[int] = None,
) -> Optional[List[int]]:
    if start_cell == goal_cell:
        return [start_cell]

    if max_fuel is not None and max_fuel <= 0:
        return None

    # Fast path: run 1D step-optimal A* first
    path_1d = _find_1d_a_star(game_map, start_cell, goal_cell, max_steps=max_steps)
    if max_fuel is None or path_1d is None:
        return path_1d

    # Check if the 1D shortest-step path already satisfies max_fuel
    fuel_1d = sum(game_map.get_movement_cost(c).fuel for c in path_1d[:-1])
    if fuel_1d <= max_fuel:
        return path_1d

    # 2D Pareto Resource-Constrained A*: state = (cell_id, fuel_used)
    w = game_map.width
    h = game_map.height
    terrain = game_map.terrain_grid

    gx, gy = cell_id_to_xy(goal_cell, w)
    sx, sy = cell_id_to_xy(start_cell, w)
    start_h = hex_distance(sx, sy, gx, gy)

    # best_steps[cell_id] maps fuel_used -> min_steps
    best_steps: Dict[int, Dict[int, int]] = {start_cell: {0: 0}}
    # Priority queue: (f_score, steps_so_far, fuel_so_far, curr_cell, path)
    frontier = [(start_h, 0, 0, start_cell, [start_cell])]

    while frontier:
        f_score, steps_so_far, fuel_so_far, curr, path = heapq.heappop(frontier)

        if curr == goal_cell:
            return path

        cell_front = best_steps.get(curr)
        if cell_front is not None:
            # Check if dominated by an existing state with <= fuel and < steps
            if steps_so_far > cell_front.get(fuel_so_far, 999999):
                continue

        cost_obj = game_map.get_movement_cost(curr)
        step_c = cost_obj.steps
        fuel_c = cost_obj.fuel

        new_steps = steps_so_far + step_c
        new_fuel = fuel_so_far + fuel_c

        if max_steps is not None and new_steps > max_steps:
            continue
        if new_fuel > max_fuel:
            continue

        cx, cy = cell_id_to_xy(curr, w)
        for nx, ny in get_neighbors(cx, cy, w, h):
            nid = ny * w + nx
            if terrain[nid] == TerrainType.POND:
                continue

            nid_front = best_steps.get(nid)
            if nid_front is not None:
                # Pareto dominance check: any f_prev <= new_fuel with s_prev <= new_steps?
                dominated = any(
                    f_prev <= new_fuel and s_prev <= new_steps
                    for f_prev, s_prev in nid_front.items()
                )
                if dominated:
                    continue
                nid_front[new_fuel] = new_steps
            else:
                best_steps[nid] = {new_fuel: new_steps}

            nh = hex_distance(nx, ny, gx, gy)
            if max_steps is not None and new_steps + nh > max_steps:
                continue

            heapq.heappush(
                frontier,
                (new_steps + nh, new_steps, new_fuel, nid, path + [nid]),
            )

    return None
```

- [ ] **Step 4: Run test to verify it passes**

Run: `python -m pytest tests/test_2d_constrained_astar.py -v`
Expected: `3 passed`

- [ ] **Step 5: Commit**

```bash
git add solver/pathfinding.py tests/test_2d_constrained_astar.py
git commit -m "feat(pathfinding): implement 2D Pareto fuel-constrained A* with fast 1D fallback"
```

---

### Task 2: Hex-Topological 1-Median Fleet Role Allocator (`solver/fleet_role_allocator.py`)

**Files:**
- Modify: `solver/fleet_role_allocator.py:1-78`
- Create: `tests/test_fleet_role_allocator_topo.py`

**Interfaces:**
- Produces: `allocate_fleet_roles(game_map: GameMap, agent_starting_cells: Dict[int, int]) -> Dict[int, AgentType]`

- [ ] **Step 1: Write the failing tests in `tests/test_fleet_role_allocator_topo.py`**

```python
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType
from solver.fleet_role_allocator import allocate_fleet_roles


def test_lake_obstacle_avoids_euclidean_trap():
    """
    On a 10x10 map, Udon spots are at (5, 5) [cell 55] and (6, 5) [cell 56].
    Agent 0 is at (4, 5) [cell 54] — Euclidean distance 1.0, but completely walled off
    on its right side by a vertical POND barrier so it must detour all the way around!
    Agent 1 is at (5, 7) [cell 75] — Euclidean distance 2.0, with an unobstructed direct path (2 hops).
    Topological BFS 1-Median must select Agent 1 as REFUEL instead of the Euclidean-trapped Agent 0.
    """
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)

    # Create a POND wall separating column 4 from column 5 across rows 1..8
    for r in range(1, 9):
        grid[r * w + 4] = TerrainType.POND

    # Place Agent 0 at (3, 5) [cell 53], just left of the POND wall
    # Place Udon spots at (5, 5) [cell 55] and (6, 5) [cell 56], just right of the POND wall
    # Place Agent 1 at (7, 5) [cell 57], unobstructed 2 hops from cell 55 and 1 hop from cell 56
    # Wait: Euclidean centroid of spots (5,5) and (5,5) -> let's use a single spot at (5, 5) [cell 55]:
    # Agent 0 at (3, 5) [cell 53]: Euclidean distance to (5,5) is 2.0, but blocked by POND wall at col 4!
    # Agent 1 at (8, 5) [cell 58]: Euclidean distance to (5,5) is 3.0, unobstructed (3 hops)!
    # Agent 2 at (0, 0) [cell 0]: far corner.
    spots = {
        55: UdonSpot(spot_id=0, cell_id=55, chain_id=0, max_stock=3, current_stock=3),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    starting_cells = {
        0: 53,  # (3, 5): Euclidean dist = 2.0, topological BFS dist = 9+ steps around wall
        1: 58,  # (8, 5): Euclidean dist = 3.0, topological BFS dist = 3 steps direct
        2: 0,   # (0, 0): far corner
    }

    roles = allocate_fleet_roles(game_map, starting_cells)
    assert roles[1] == AgentType.REFUEL
    assert roles[0] == AgentType.PATROL
    assert roles[2] == AgentType.PATROL


def test_exact_1_median_centrality():
    """
    Verifies that role allocation sorts agents by exact sum of BFS topological step distances
    to all Udon spots.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        3: UdonSpot(spot_id=1, cell_id=3, chain_id=1, max_stock=2, current_stock=2),
        10: UdonSpot(spot_id=2, cell_id=10, chain_id=2, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # Cell 2 is adjacent to 1, 3, and 10 (distance 1 to each -> sum = 3)
    starting_cells = {
        10: 63,  # bottom-right corner
        20: 2,   # exact 1-median
        30: 56,  # bottom-left corner
    }
    roles = allocate_fleet_roles(game_map, starting_cells)
    assert roles[20] == AgentType.REFUEL
    assert roles[10] == AgentType.PATROL
    assert roles[30] == AgentType.PATROL
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_fleet_role_allocator_topo.py -v`
Expected: FAIL on `test_lake_obstacle_avoids_euclidean_trap` (`AssertionError: assert <AgentType.PATROL: 0> == <AgentType.REFUEL: 1>`)

- [ ] **Step 3: Implement Per-Agent Single-Source BFS 1-Median in `solver/fleet_role_allocator.py`**

```python
"""
Fleet Role Allocator for Procon-2026 HEXUDON.
Computes mathematically optimal fleet role assignments (PATROL vs REFUEL)
prior to match start, considering:
1. Map dimensions (width x height) and cell connectivity.
2. Total agent fleet size (3 to 8 agents).
3. Hex-topological 1-median centrality via Single-Source BFS (avoiding POND obstacles).
"""
from collections import deque
from typing import Dict, List, Tuple
from core.map import GameMap
from core.agent import AgentType, AgentState
from core.terrain import TerrainType
from core.coordinates import cell_id_to_xy, hex_distance


def determine_optimal_refuel_count(width: int, height: int, num_agents: int) -> int:
    """
    Determines how many refuel cars to field:
    - 3 or 4 agents: exactly 1 refuel car.
    - 5 or 6 agents: 1 refuel car on small/medium maps, 2 on large maps (> 400 cells).
    - 7 or 8 agents: exactly 2 refuel cars.
    """
    if num_agents <= 4:
        return 1
    elif num_agents in (5, 6):
        total_cells = width * height
        return 2 if total_cells > 400 else 1
    else:
        return 2


def _bfs_topological_distances(game_map: GameMap, start_cell: int) -> Dict[int, int]:
    """
    Runs a Single-Source BFS over passable hex cells from start_cell.
    Returns a dictionary mapping cell_id -> shortest topological hop distance.
    """
    terrain = game_map.terrain_grid
    dist: Dict[int, int] = {start_cell: 0}
    queue = deque([start_cell])

    while queue:
        curr = queue.popleft()
        d = dist[curr]
        for nbr in game_map.get_neighbors(curr):
            if terrain[nbr] != TerrainType.POND and nbr not in dist:
                dist[nbr] = d + 1
                queue.append(nbr)

    return dist


def allocate_fleet_roles(
    game_map: GameMap,
    agent_starting_cells: Dict[int, int],  # agent_id -> starting_cell_id
) -> Dict[int, AgentType]:
    """
    Allocates PATROL and REFUEL roles to agents using exact 1-median topological
    BFS distance summation across all Udon spots.
    """
    num_agents = len(agent_starting_cells)
    if num_agents == 0:
        return {}

    num_refuels = determine_optimal_refuel_count(game_map.width, game_map.height, num_agents)
    spots = list(game_map.spots.values())
    center_x = game_map.width / 2.0
    center_y = game_map.height / 2.0

    agent_centrality: List[Tuple[float, float, int]] = []
    for agent_id, cell_id in agent_starting_cells.items():
        ax, ay = cell_id_to_xy(cell_id, game_map.width)
        center_tiebreak = ((ax - center_x) ** 2 + (ay - center_y) ** 2) ** 0.5

        if spots:
            topo_dists = _bfs_topological_distances(game_map, cell_id)
            total_topo_dist = sum(topo_dists.get(s.cell_id, 999999) for s in spots)
        else:
            total_topo_dist = center_tiebreak

        agent_centrality.append((float(total_topo_dist), center_tiebreak, agent_id))

    agent_centrality.sort(key=lambda x: (x[0], x[1], x[2]))
    refuel_ids = {agent_centrality[i][2] for i in range(min(num_refuels, num_agents))}

    roles: Dict[int, AgentType] = {}
    for agent_id in agent_starting_cells:
        roles[agent_id] = AgentType.REFUEL if agent_id in refuel_ids else AgentType.PATROL

    return roles
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest tests/test_fleet_role_allocator_topo.py tests/test_audit_enhancements.py -v`
Expected: All pass.

- [ ] **Step 5: Commit**

```bash
git add solver/fleet_role_allocator.py tests/test_fleet_role_allocator_topo.py
git commit -m "feat(role_allocator): implement topological BFS 1-median centrality"
```

---

### Task 3: Step-Compliant Arena Bots & Discrete Tick Simulation Engine (`mock_server/bots/`, `core/match_cache.py`, `mock_server/multi_team_engine.py`, `mock_server/tournament.py`)

**Files:**
- Modify: `mock_server/bots/greedy_bot.py`
- Modify: `mock_server/bots/astar_bot.py`
- Modify: `mock_server/bots/saboteur_bot.py`
- Modify: `mock_server/bots/random_walk_bot.py`
- Modify: `mock_server/bots/apex_clone_bot.py`
- Modify: `tests/test_arena_bots.py`
- Modify: `core/match_cache.py`
- Modify: `mock_server/multi_team_engine.py`
- Modify: `mock_server/tournament.py`
- Create: `tests/test_strict_engine_simulation.py`

**Interfaces:**
- Produces: Compliant bot plans satisfying `PreFlightValidator.validate_actions`, discrete arrival timing at $t + S$, and `DISQUALIFIED_DAY` enforcement in `MultiTeamSimulationEngine`.

- [ ] **Step 1: Write the failing tests in `tests/test_strict_engine_simulation.py`**

```python
import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.match_cache import PreFlightValidator
from mock_server.multi_team_engine import MultiTeamSimulationEngine


class StaticPlanBot:
    def __init__(self, plan):
        self.plan = plan

    def plan_day(self, engine):
        return self.plan


def test_movement_latency_delay():
    """
    An agent leaving PLAIN (2 steps) at t=0 remains at origin cell during t=0 and t=1,
    and arrives at destination cell at t=2 (recorded in tick t=2).
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=10, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    teams_agents = {
        "TeamA": {0: AgentState(0, AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)},
    }
    plan = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),  # 2 steps: t=0..2
            AgentAction(AgentActionType.WAIT, wait_steps=2),      # 2 steps: t=2..4
        ]
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=1, steps_per_day=[4])
    results, replay = engine.run_match_with_replay({"TeamA": StaticPlanBot(plan)})

    ticks = replay.days[0]["ticks"]
    # At t=0 and t=1, agent is still in transit leaving cell 0
    assert ticks[0]["teams"]["TeamA"]["agents"][0]["cell_id"] == 0
    assert ticks[1]["teams"]["TeamA"]["agents"][0]["cell_id"] == 0
    # At t=2, agent has arrived at cell 1 and collected the Udon
    assert ticks[2]["teams"]["TeamA"]["agents"][0]["cell_id"] == 1
    assert ticks[2]["teams"]["TeamA"]["total_udons"] == 1
    assert results[0]["total_udons"] == 1


def test_strict_disqualification_exceeded_steps():
    """
    Submitting a plan with cumulative steps = 32 > 30 results in DISQUALIFIED_DAY,
    replaces all actions with stationary WAIT, and yields 0 points.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=10, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    teams_agents = {
        "Cheater": {0: AgentState(0, AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)},
    }
    # Move 0 -> 1 (2 steps) + Wait 30 steps = 32 steps > max_steps=30
    invalid_plan = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.WAIT, wait_steps=30),
        ]
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=1, steps_per_day=[30])
    results, replay = engine.run_match_with_replay({"Cheater": StaticPlanBot(invalid_plan)})

    assert results[0]["total_udons"] == 0
    assert results[0]["unique_chains"] == 0
    assert 1 in engine.disqualified_days["Cheater"]


def test_traffic_stops_accurate_count():
    """
    Verifies that road cells record traffic stops strictly equal to the number of steps
    an agent occupies the road cell (waiting or departing).
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[0] = TerrainType.ROAD
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots={})
    teams_agents = {
        "TeamA": {0: AgentState(0, AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999)},
    }
    # At cell 0 (ROAD, SMOOTH = 1 step):
    # Wait 3 steps on cell 0 (t=0,1,2), then MOVE 0->1 at t=3 (takes 1 step at t=3, arrives at 1 at t=4),
    # then Wait 1 step on cell 1 (PLAIN, t=4).
    # Total ticks on road cell 0 = 4 ticks (t=0, 1, 2, 3).
    plan = {
        0: [
            AgentAction(AgentActionType.WAIT, wait_steps=3),
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.WAIT, wait_steps=1),
        ]
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=1, steps_per_day=[5])
    engine.run_match({"TeamA": StaticPlanBot(plan)})

    assert engine.traffic_tracker.daily_cell_stops[1][0] == 4


def test_synchronized_team_validation_preserves_rendezvous():
    """
    Verifies that a patrol car executing a 14-fuel trajectory across 30 steps passes
    validation because it shares a cell with a tanker mid-route.
    """
    w, h = 8, 8
    grid = [TerrainType.ROAD] * (w * h)  # Each move on SMOOTH road costs 1 step, 2 fuel
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    # Patrol starts at 0 with 4 fuel (can only make 2 road moves = 4 fuel before starving)
    # Refuel starts at 1, moves to 2 (1 step), and waits at 2 so Patrol meets it at cell 2 at t=2!
    agents = {
        0: AgentState(0, AgentType.PATROL, cell_id=0, fuel=4, max_fuel=12),
        1: AgentState(1, AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }
    # Patrol moves: 0->1 (t=0..1, fuel 4->2), 1->2 (t=1..2, fuel 2->0, arrives at 2 at t=2 -> refueled to 12!),
    # then 2->3->4->5->6->7 (5 more moves = 10 fuel, remaining fuel = 2). Total fuel used = 14 > 12!
    actions = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.MOVE, target_cell_id=2),
            AgentAction(AgentActionType.MOVE, target_cell_id=3),
            AgentAction(AgentActionType.MOVE, target_cell_id=4),
            AgentAction(AgentActionType.MOVE, target_cell_id=5),
            AgentAction(AgentActionType.MOVE, target_cell_id=6),
            AgentAction(AgentActionType.MOVE, target_cell_id=7),
        ],
        1: [
            AgentAction(AgentActionType.MOVE, target_cell_id=2),  # arrives at 2 at t=1
            AgentAction(AgentActionType.WAIT, wait_steps=6),      # stays at 2 through t=7
        ],
    }
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, actions, max_steps=10)
    assert valid is True, f"Expected valid synchronized rendezvous, got: {msg}"
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_strict_engine_simulation.py -v`
Expected: FAIL on `test_movement_latency_delay`, `test_strict_disqualification_exceeded_steps`, and `test_traffic_stops_accurate_count`.

- [ ] **Step 3: Update Mock Bots, `PreFlightValidator`, `MultiTeamSimulationEngine`, and `tournament.py`**

1. Update `mock_server/bots/greedy_bot.py`:
```python
from collections import deque
from typing import Dict, List, Optional
from core.map import GameMap
from core.coordinates import cell_id_to_xy, hex_distance
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState, TerrainType
from mock_server.bots.base_bot import BaseArenaBot


class GreedyCollectorBot(BaseArenaBot):
    """
    GreedyCollectorBot:
    Finds the nearest accessible Udon spot and moves towards it using BFS,
    strictly respecting terrain step costs and patrol fuel limits.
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
        active_spots = [cid for cid, s in game_map.spots.items() if s.current_stock > 0]

        for aid, agent in agents.items():
            actions: List[AgentAction] = []
            curr = agent.cell_id
            curr_fuel = agent.fuel
            used_steps = 0

            target = None
            if active_spots:
                target = min(active_spots, key=lambda s: self._dist(game_map, curr, s))

            path = self._bfs(game_map, curr, target) if target is not None else []
            for next_cell in path:
                cost = game_map.get_movement_cost(curr)
                if used_steps + cost.steps > steps:
                    break
                if agent.agent_type == AgentType.PATROL and curr_fuel < cost.fuel:
                    break
                actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
                used_steps += cost.steps
                if agent.agent_type == AgentType.PATROL:
                    curr_fuel -= cost.fuel
                curr = next_cell

            while used_steps < steps:
                actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
                used_steps += 1

            plan[aid] = actions
        return plan

    def _dist(self, game_map: GameMap, c1: int, c2: int) -> int:
        x1, y1 = cell_id_to_xy(c1, game_map.width)
        x2, y2 = cell_id_to_xy(c2, game_map.width)
        return hex_distance(x1, y1, x2, y2)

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

2. Update `mock_server/bots/astar_bot.py`:
```python
from typing import Dict, List
from core.map import GameMap
from core.coordinates import cell_id_to_xy, hex_distance
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState, TerrainType
from solver.pathfinding import find_shortest_path_a_star
from mock_server.bots.base_bot import BaseArenaBot


class AStarHeuristicBot(BaseArenaBot):
    """
    AStarHeuristicBot:
    Balances collecting Udon with dynamic fuel reserve management based on
    actual distance to the nearest refuel car, respecting step and fuel limits.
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
        refuel_agents = [a for a in agents.values() if a.agent_type == AgentType.REFUEL]

        for aid, agent in agents.items():
            actions: List[AgentAction] = []
            curr = agent.cell_id
            curr_fuel = agent.fuel
            used_steps = 0

            dist_to_refuel = (
                min(self._dist(game_map, curr, r.cell_id) for r in refuel_agents)
                if refuel_agents else 0
            )
            dynamic_reserve = dist_to_refuel * 2 + 2

            target = None
            if agent.agent_type == AgentType.PATROL and agent.fuel <= dynamic_reserve and refuel_agents:
                target = min(refuel_agents, key=lambda r: self._dist(game_map, curr, r.cell_id)).cell_id
            else:
                spots = [cid for cid, s in game_map.spots.items() if s.current_stock > 0]
                if spots:
                    target = min(spots, key=lambda s: self._dist(game_map, curr, s))
                elif refuel_agents:
                    target = refuel_agents[0].cell_id

            path = []
            if target is not None and target != curr:
                max_f = curr_fuel if agent.agent_type == AgentType.PATROL else None
                full_path = find_shortest_path_a_star(game_map, curr, target, max_steps=steps, max_fuel=max_f)
                if full_path is None:
                    full_path = find_shortest_path_a_star(game_map, curr, target)
                if full_path and len(full_path) > 1:
                    path = full_path[1:]

            for next_cell in path:
                cost = game_map.get_movement_cost(curr)
                if used_steps + cost.steps > steps:
                    break
                if agent.agent_type == AgentType.PATROL and curr_fuel < cost.fuel:
                    break
                actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
                used_steps += cost.steps
                if agent.agent_type == AgentType.PATROL:
                    curr_fuel -= cost.fuel
                curr = next_cell

            while used_steps < steps:
                actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
                used_steps += 1

            plan[aid] = actions
        return plan

    def _dist(self, game_map: GameMap, c1: int, c2: int) -> int:
        x1, y1 = cell_id_to_xy(c1, game_map.width)
        x2, y2 = cell_id_to_xy(c2, game_map.width)
        return hex_distance(x1, y1, x2, y2)
```

3. Update `mock_server/bots/saboteur_bot.py`:
```python
from typing import Dict, List
from core.map import GameMap
from core.coordinates import cell_id_to_xy, hex_distance
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState, TerrainType
from solver.pathfinding import find_shortest_path_a_star
from mock_server.bots.base_bot import BaseArenaBot


class SaboteurBot(BaseArenaBot):
    """
    SaboteurBot:
    Day 1: Dispatches Refuel cars (infinite fuel) to linger on road chokepoints
    to trigger JAM (4 steps) on Day 2+.
    Day 2+: Harvests Udons while rivals are trapped in traffic.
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
            curr = agent.cell_id
            curr_fuel = agent.fuel
            used_steps = 0

            if day == 1 and agent.agent_type == AgentType.REFUEL and road_cells:
                target_road = road_cells[aid % len(road_cells)]
                path = []
                if target_road != curr:
                    full_path = find_shortest_path_a_star(game_map, curr, target_road)
                    if full_path and len(full_path) > 1:
                        path = full_path[1:]

                for next_cell in path:
                    cost = game_map.get_movement_cost(curr)
                    if used_steps + cost.steps > steps:
                        break
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
                    used_steps += cost.steps
                    curr = next_cell

                while used_steps < steps:
                    actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
                    used_steps += 1
            else:
                spots = [cid for cid, s in game_map.spots.items() if s.current_stock > 0]
                target = None
                if spots:
                    target = min(spots, key=lambda s: self._dist(game_map, curr, s))
                path = []
                if target is not None and target != curr:
                    max_f = curr_fuel if agent.agent_type == AgentType.PATROL else None
                    full_path = find_shortest_path_a_star(game_map, curr, target, max_steps=steps, max_fuel=max_f)
                    if full_path is None:
                        full_path = find_shortest_path_a_star(game_map, curr, target)
                    if full_path and len(full_path) > 1:
                        path = full_path[1:]

                for next_cell in path:
                    cost = game_map.get_movement_cost(curr)
                    if used_steps + cost.steps > steps:
                        break
                    if agent.agent_type == AgentType.PATROL and curr_fuel < cost.fuel:
                        break
                    actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
                    used_steps += cost.steps
                    if agent.agent_type == AgentType.PATROL:
                        curr_fuel -= cost.fuel
                    curr = next_cell

                while used_steps < steps:
                    actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
                    used_steps += 1

            plan[aid] = actions
        return plan

    def _dist(self, game_map: GameMap, c1: int, c2: int) -> int:
        x1, y1 = cell_id_to_xy(c1, game_map.width)
        x2, y2 = cell_id_to_xy(c2, game_map.width)
        return hex_distance(x1, y1, x2, y2)
```

4. Update `mock_server/bots/random_walk_bot.py`:
```python
import random
from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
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
            curr_fuel = agent.fuel
            used_steps = 0
            agent_actions: List[AgentAction] = []

            while used_steps < steps:
                cost = game_map.get_movement_cost(curr_cell)
                neighbors = [
                    nbr for nbr in game_map.get_neighbors(curr_cell)
                    if game_map.terrain_grid[nbr] != TerrainType.POND
                ]
                can_move = (
                    bool(neighbors)
                    and (used_steps + cost.steps <= steps)
                    and (agent.agent_type == AgentType.REFUEL or curr_fuel >= cost.fuel)
                )
                if can_move and rng.random() > 0.2:
                    next_cell = rng.choice(neighbors)
                    agent_actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=next_cell))
                    used_steps += cost.steps
                    if agent.agent_type == AgentType.PATROL:
                        curr_fuel -= cost.fuel
                    curr_cell = next_cell
                else:
                    agent_actions.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
                    used_steps += 1
            plan[agent_id] = agent_actions
        return plan
```

5. Update `mock_server/bots/apex_clone_bot.py`:
```python
from typing import Dict, List
from core.map import GameMap
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from core.terrain import RoadState
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from mock_server.bots.base_bot import BaseArenaBot


class ApexCloneBot(BaseArenaBot):
    """
    ApexCloneBot:
    Mirror match using ApexChampionSolver with bounded computation budget.
    """
    def __init__(
        self,
        name: str = "ApexClone",
        mode: TacticalPlanMode = TacticalPlanMode.PLAN_ALPHA_BLITZ,
        seed: int = 42,
    ):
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
        raw_plan = self.solver.plan_day(mock_engine)

        padded_plan: Dict[int, List[AgentAction]] = {}
        for aid, agent in agents.items():
            acts = list(raw_plan.get(aid, []))
            valid_acts: List[AgentAction] = []
            curr_cell = agent.cell_id
            curr_fuel = agent.fuel
            used_steps = 0

            for act in acts:
                if act.action_type == AgentActionType.WAIT:
                    w = act.wait_steps if act.wait_steps > 0 else 1
                    if used_steps + w <= steps:
                        valid_acts.append(AgentAction(AgentActionType.WAIT, None, wait_steps=w))
                        used_steps += w
                    else:
                        break
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    cost = game_map.get_movement_cost(curr_cell)
                    if used_steps + cost.steps > steps:
                        break
                    if agent.agent_type == AgentType.PATROL and curr_fuel < cost.fuel:
                        break
                    valid_acts.append(act)
                    used_steps += cost.steps
                    if agent.agent_type == AgentType.PATROL:
                        curr_fuel -= cost.fuel
                    curr_cell = act.target_cell_id

            while used_steps < steps:
                valid_acts.append(AgentAction(action_type=AgentActionType.WAIT, target_cell_id=None, wait_steps=1))
                used_steps += 1

            padded_plan[aid] = valid_acts
        return padded_plan
```

6. Update `tests/test_arena_bots.py` to assert `1 <= len(plan[aid]) <= 10` and `PreFlightValidator` compliance:
```python
# In tests/test_arena_bots.py:
# Replace `assert len(plan1[1]) == 10` with `assert 1 <= len(plan1[1]) <= 10`
# and iterate `for step in range(len(plan1[aid])):`
```

7. Update `core/match_cache.py` (`PreFlightValidator.validate_actions`) so arrivals occur at `t == busy_until` (`t + S`) across `t in range(max_steps + 1)`:
```python
        fleet_state = {
            aid: {
                "cell_id": a.cell_id,
                "fuel": a.fuel,
                "max_fuel": a.max_fuel,
                "agent_type": a.agent_type,
                "busy_until": 0,
                "pending_target": None,
                "act_idx": 0,
            }
            for aid, a in agents.items()
        }

        refuel_states = [st for st in fleet_state.values() if st["agent_type"] == AgentType.REFUEL]
        patrol_states = [st for st in fleet_state.values() if st["agent_type"] == AgentType.PATROL]

        def apply_co_location_refueling():
            if not refuel_states:
                return
            refuel_cells = {st["cell_id"] for st in refuel_states}
            for st in patrol_states:
                if st["cell_id"] in refuel_cells:
                    st["fuel"] = st["max_fuel"]

        for t in range(max_steps + 1):
            # 1. Process arrivals completing at tick t
            for st in fleet_state.values():
                if st["pending_target"] is not None and st["busy_until"] <= t:
                    st["cell_id"] = st["pending_target"]
                    st["pending_target"] = None

            # 2. Apply dynamic refueling upon arrival / co-location at tick t
            apply_co_location_refueling()

            if t == max_steps:
                break

            # 3. Dispatch next action for idle agents at tick t
            for aid, st in fleet_state.items():
                act_list = actions.get(aid, [])
                if st["act_idx"] < len(act_list) and st["busy_until"] <= t:
                    act = act_list[st["act_idx"]]
                    st["act_idx"] += 1

                    if act.action_type == AgentActionType.WAIT:
                        w = act.wait_steps
                        if t + w > max_steps:
                            return False, f"Agent {aid}: Exceeded max_steps ({t + w} > {max_steps})"
                        st["busy_until"] = t + w

                    elif act.action_type == AgentActionType.MOVE:
                        target = act.target_cell_id
                        if target not in game_map.get_neighbors(st["cell_id"]):
                            return False, f"Agent {aid}: Target {target} not adjacent to {st['cell_id']}"

                        if game_map.terrain_grid[target] == TerrainType.POND:
                            return False, f"Agent {aid}: Cannot move into POND at cell {target}"

                        cost = game_map.get_movement_cost(st["cell_id"])
                        if t + cost.steps > max_steps:
                            return False, f"Agent {aid}: Steps exceeded ({t + cost.steps} > {max_steps})"

                        if st["agent_type"] == AgentType.PATROL:
                            if st["fuel"] < cost.fuel:
                                return False, f"Agent {aid}: Insufficient fuel ({st['fuel']} < {cost.fuel})"
                            st["fuel"] -= cost.fuel

                        st["pending_target"] = target
                        st["busy_until"] = t + cost.steps
```

8. Update `mock_server/multi_team_engine.py` to validate each team's plan via `PreFlightValidator.validate_actions` (marking `self.disqualified_days[team_id].add(day)` and substituting stationary `WAIT` on violation) and simulate discrete arrival timing ($t + S$) with end-of-day final arrival processing at $t = \text{max\_day\_steps}$. Also update `mock_server/tournament.py` to use `PreFlightValidator` and discrete step simulation.

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest tests/test_strict_engine_simulation.py tests/test_arena_bots.py tests/test_arena_engine.py tests/test_multi_team.py tests/test_tournament.py -v`
Expected: All pass.

- [ ] **Step 5: Commit**

```bash
git add mock_server/bots/ core/match_cache.py mock_server/multi_team_engine.py mock_server/tournament.py tests/test_arena_bots.py tests/test_strict_engine_simulation.py
git commit -m "feat(simulation): implement discrete arrival tick engine, strict day disqualification, and compliant bots"
```

---

### Task 4: Package B — Phase 1 Multi-Stop Unlock + 2D A* & Phase 2 Actual Fuel + Refuel Re-Sync (`solver/flying_rendezvous.py`, `solver/mcmf_vrp_optimizer.py`, `solver/anytime_local_search.py`, `solver/two_phase_orchestrator.py`)

**Files:**
- Modify: `solver/flying_rendezvous.py:106-123`
- Modify: `solver/mcmf_vrp_optimizer.py:105-215`
- Modify: `solver/anytime_local_search.py:284-445`
- Modify: `solver/two_phase_orchestrator.py:122-225`
- Create: `tests/test_package_bc_optimizations.py`

**Interfaces:**
- Produces: Multi-stop Phase 1 with 2D fuel-constrained A*, Phase 2 per-patrol fuel enforcement, and Phase 2 dynamic refuel intercept re-synchronization.

- [ ] **Step 1: Write the failing tests for Package B in `tests/test_package_bc_optimizations.py`**

```python
import time
import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from core.match_cache import PreFlightValidator
from solver.two_phase_orchestrator import TwoPhaseOrchestrator, DailyGoalEvaluator
from solver.anytime_local_search import AnytimeLocalSearchOptimizer, precompute_distance_matrix


def test_phase_1_multi_stop_unlocked_and_fuel_constrained():
    """
    Verifies TwoPhaseOrchestrator.run_phase_1 defaults to multi-stop chaining (visiting >= 2 spots
    when steps and fuel allow) and uses 2D fuel-constrained A* to route around high-fuel roads.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        3: UdonSpot(spot_id=2, cell_id=3, chain_id=2, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[20])

    orch = TwoPhaseOrchestrator()
    plan_1 = orch.run_phase_1(engine)

    _, chains, udons = DailyGoalEvaluator.evaluate(engine, plan_1)
    assert chains == 3
    assert udons == 3


def test_phase_2_respects_actual_patrol_fuel_and_resyncs_refuel():
    """
    Verifies AnytimeLocalSearchOptimizer respects patrol.fuel < 12 on Day 2+
    and TwoPhaseOrchestrator.run_phase_2 re-synchronizes REFUEL vehicle trajectories.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        3: UdonSpot(spot_id=2, cell_id=3, chain_id=2, max_stock=2, current_stock=2),
        4: UdonSpot(spot_id=3, cell_id=4, chain_id=3, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)

    # Patrol starts Day 2 with only 2 fuel (can visit 1, 2 at most without refuel)
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12)
    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=8, fuel=100, max_fuel=100)
    agents = {0: patrol, 1: refuel}
    engine = SimulationEngine(game_map, agents, match_days=2, steps_per_day=[20, 20])
    engine.current_day = 2

    # Base plan has Patrol waiting at 0 and Refuel waiting at 8
    base_plan = {
        0: [AgentAction(AgentActionType.WAIT, wait_steps=1)],
        1: [AgentAction(AgentActionType.WAIT, wait_steps=1)],
    }

    orch = TwoPhaseOrchestrator()
    improved = orch.run_phase_2(engine, time_budget_sec=0.08, base_plan=base_plan)
    assert improved is not None

    # Validate improved plan with PreFlightValidator (must not exceed patrol's 2 fuel unless refueled)
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, improved, max_steps=20)
    assert valid is True, f"Phase 2 produced invalid plan: {msg}"

    # Verify refuel car was re-synchronized to move towards patrol's trajectory (not left at WAIT(1))
    refuel_moves = [a for a in improved[1] if a.action_type == AgentActionType.MOVE]
    assert len(refuel_moves) >= 1
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_package_bc_optimizations.py -v`
Expected: FAIL (`assert chains == 3` fails because `max_stops_per_patrol=1` caps `chains` at 2, and `test_phase_2_respects_actual_patrol_fuel_and_resyncs_refuel` fails because `improved` uses up to 12 fuel when `patrol.fuel == 2`).

- [ ] **Step 3: Implement Package B in `solver/flying_rendezvous.py`, `solver/mcmf_vrp_optimizer.py`, `solver/anytime_local_search.py`, and `solver/two_phase_orchestrator.py`**

1. In `solver/flying_rendezvous.py:107-115`:
   Pass `max_steps=max_steps - curr_step, max_fuel=curr_fuel` to `find_shortest_path_a_star`, and set `pair_key = (curr_cell, s.cell_id, curr_fuel)`.
2. In `solver/mcmf_vrp_optimizer.py:107, 198`:
   Pass `max_steps=max_steps, max_fuel=p.fuel` (and `max_steps=rem_steps, max_fuel=rem_fuel` in step 4) to `find_shortest_path_a_star`.
3. In `solver/anytime_local_search.py`:
   - Update `try_cross_patrol_rebalance` to accept `patrol_max_fuels: Optional[Dict[int, int]] = None`:
     ```python
     def try_cross_patrol_rebalance(
         tours: Dict[int, List[int]],
         dist_matrix: Dict[Tuple[int, int], PathEntry],
         max_steps: int,
         max_fuel: int = 12,
         patrol_max_fuels: Optional[Dict[int, int]] = None,
     ) -> Optional[Tuple[int, int, List[int], List[int]]]:
     ```
     Inside `try_cross_patrol_rebalance`, use `d_max_fuel = patrol_max_fuels.get(donor_id, max_fuel) if patrol_max_fuels else max_fuel` and `r_max_fuel = patrol_max_fuels.get(receiver_id, max_fuel) if patrol_max_fuels else max_fuel`.
   - Inside `AnytimeLocalSearchOptimizer.optimize`:
     Compute `patrol_fuels = {p.agent_id: p.fuel for p in local_patrols}` and pass `max_fuel=patrol_fuels.get(chosen_pid, 12)` into `try_two_opt_swap` and `try_insert_spot`, and `patrol_max_fuels=patrol_fuels` into `try_cross_patrol_rebalance`.
4. In `solver/two_phase_orchestrator.py`:
   - Change `run_phase_1(self, engine: SimulationEngine, max_stops_per_patrol: Optional[int] = None)` default from `1` to `None` (or `3` so latency stays $< 1.5\text{ ms}$ on $32 \times 32$ maps while visiting multiple stops!).
   - In `run_phase_2`: when `improved is not None`, re-synchronize refuel cars using `plan_dynamic_intercepts`:
     ```python
     if improved is not None:
         from solver.dynamic_intercept_planner import plan_dynamic_intercepts
         full_cand = dict(base_plan)
         full_cand.update(improved)
         refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]
         if refuels:
             refuel_plans = plan_dynamic_intercepts(
                 game_map=engine.game_map,
                 refuels=refuels,
                 patrols=patrols,
                 patrol_plans=full_cand,
                 max_steps=max_steps,
             )
             full_cand.update(refuel_plans)
         extended = CrossDayPositioner.extend_daily_plans(
             game_map=engine.game_map,
             agents=engine.agents,
             current_day=engine.current_day,
             match_days=engine.match_days,
             steps_per_day=engine.steps_per_day,
             base_plans=full_cand,
         )
         improved_plan_container[0] = extended
     ```

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest tests/test_package_bc_optimizations.py tests/test_two_phase_fail_safe.py tests/test_anytime_local_search.py -v`
Expected: All pass, including `test_phase_1_latency_bounds`.

- [ ] **Step 5: Commit**

```bash
git add solver/flying_rendezvous.py solver/mcmf_vrp_optimizer.py solver/anytime_local_search.py solver/two_phase_orchestrator.py tests/test_package_bc_optimizations.py
git commit -m "feat(solver): unlock multi-stop Phase 1 with 2D A* and sync patrol fuel/refuel in Phase 2"
```

---

### Task 5: Package C — Full Multi-Day Live Match Loop, MCTS State-Stepped Rollout & Offline Training Fix (`http_client.py`, `solver/mcts_engine.py`, `solver/apex_champion_solver.py`, `train_offline_ai.py`)

**Files:**
- Modify: `http_client.py:314-320`
- Modify: `solver/mcts_engine.py:107-153`
- Modify: `solver/apex_champion_solver.py:84-90`
- Modify: `train_offline_ai.py:20-35`
- Modify: `tests/test_package_bc_optimizations.py`

**Interfaces:**
- Produces: `ProconHTTPClient.play_live_match() -> dict`, state-stepped `HexudonMCTSEngine.run_mcts_search`, multi-step `PLAN_OMEGA_MCTS` in `ApexChampionSolver`, and working `collect_training_samples` in `train_offline_ai.py`.

- [ ] **Step 1: Add the 3 failing tests for Package C to `tests/test_package_bc_optimizations.py`**

```python
from unittest.mock import patch, MagicMock
import httpx
from http_client import ProconHTTPClient, MatchConnectionConfig
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from train_offline_ai import collect_training_samples


def test_http_client_play_live_match_full_lifecycle(tmp_path):
    """
    Verifies ProconHTTPClient.play_live_match() executes role declaration
    and iterates through all match days end-to-end.
    """
    config = MatchConnectionConfig(
        server_url="http://127.0.0.1:8080",
        token="live_token",
        match_id=7,
        timeout_sec=0.3,
    )
    http_client = ProconHTTPClient(config=config, cache_dir=str(tmp_path))

    match_payload = {
        "match_id": 7,
        "width": 8,
        "height": 8,
        "terrain_grid": [0] * 64,
        "spots": [
            {"spot_id": 0, "cell_id": 1, "chain_id": 0, "max_stock": 2, "current_stock": 2},
            {"spot_id": 1, "cell_id": 2, "chain_id": 1, "max_stock": 2, "current_stock": 2},
        ],
        "agents": [
            {"agent_id": 0, "cell_id": 0, "fuel": 12, "max_fuel": 12},
            {"agent_id": 1, "cell_id": 8, "fuel": 100, "max_fuel": 100},
        ],
        "match_days": 2,
        "steps_per_day": [10, 10],
        "response_time_sec": 0.25,
    }

    mock_get_resp = MagicMock(spec=httpx.Response)
    mock_get_resp.status_code = 200
    mock_get_resp.json.return_value = match_payload
    mock_get_resp.raise_for_status.return_value = None

    mock_post_resp = MagicMock(spec=httpx.Response)
    mock_post_resp.status_code = 200
    mock_post_resp.json.return_value = {"status": "ok"}
    mock_post_resp.raise_for_status.return_value = None

    with patch.object(http_client.session, "get", return_value=mock_get_resp) as mock_get, \
         patch.object(http_client.session, "post", return_value=mock_post_resp) as mock_post:
        summary = http_client.play_live_match()

    assert summary["match_id"] == 7
    assert summary["match_days"] == 2
    assert len(summary["roles_declared"]) == 2
    assert len(summary["daily_results"]) == 2
    assert summary["daily_results"][0]["status"] == "SUCCESS"
    assert summary["daily_results"][1]["status"] == "SUCCESS"
    assert mock_get.call_count >= 2
    assert mock_post.call_count >= 3  # 1 role declaration + at least 1 action submission per day


def test_omega_mcts_generates_multi_step_valid_plan():
    """
    Verifies ApexChampionSolver(TacticalPlanMode.PLAN_OMEGA_MCTS) generates a full-day
    multi-step trajectory that passes PreFlightValidator.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=8, fuel=100, max_fuel=100),
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[12])

    solver = ApexChampionSolver(TacticalPlanMode.PLAN_OMEGA_MCTS)
    solver.mcts_engine.num_simulations = 4
    plan = solver.plan_day(engine)

    valid, msg = PreFlightValidator.validate_actions(game_map, agents, plan, max_steps=12)
    assert valid is True, f"PLAN_OMEGA_MCTS generated invalid plan: {msg}"
    assert len(plan[0]) >= 2


def test_train_offline_ai_collect_samples():
    """
    Verifies collect_training_samples in train_offline_ai.py runs cleanly without LNSSolver error.
    """
    samples = collect_training_samples(num_episodes=2)
    assert len(samples) >= 4
    state_tensor, action_label, val_target = samples[0]
    assert state_tensor.shape[0] == 12
    assert 0 <= action_label <= 6
    assert -1.0 <= val_target <= 1.0
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_package_bc_optimizations.py -v`
Expected: FAIL with `ModuleNotFoundError: No module named 'solver.lns_solver'` when importing `train_offline_ai`.

- [ ] **Step 3: Implement Package C in `train_offline_ai.py`, `http_client.py`, `solver/mcts_engine.py`, and `solver/apex_champion_solver.py`**

1. In `train_offline_ai.py:25-31`:
   Replace `from solver.lns_solver import LNSSolver` and `solver = LNSSolver(time_budget_sec=0.05)` with:
   ```python
   from solver.apex_champion_solver import ApexChampionSolver

   def collect_training_samples(num_episodes: int = 20) -> list[tuple[torch.Tensor, int, float]]:
       print(f"[*] Generating training data from {num_episodes} self-play episodes...")
       samples = []
       solver = ApexChampionSolver()
   ```
2. In `http_client.py:314-320`:
   Implement full multi-day `play_live_match()`:
   ```python
    def play_live_match(self) -> Dict[str, Any]:
        """Full automated multi-day live match execution loop."""
        print(f"📡 Connecting to Procon Server at {self.config.server_url} (Match ID: {self.config.match_id})...")
        match_info = self.fetch_match_info()
        print("✅ Match configuration received successfully!")

        roles_declared = []
        if "terrain_grid" in match_info and "agents" in match_info:
            roles_declared = self.procon_client.declare_initial_agent_roles(match_info)
            try:
                self.declare_agents(roles_declared)
            except Exception:
                pass
            self.procon_client.load_from_server_json(match_info)

        match_days = int(
            match_info.get(
                "match_days",
                self.procon_client.engine.match_days if self.procon_client.engine else 1,
            )
        )
        daily_results: List[Dict[str, Any]] = []

        for day in range(1, match_days + 1):
            day_state = match_info if day == 1 else None
            if day > 1:
                try:
                    day_state = self.fetch_match_info()
                    if (
                        day_state is not None
                        and "terrain_grid" in day_state
                        and self.procon_client.engine is not None
                    ):
                        prev_chains = set(self.procon_client.engine.all_collected_chains)
                        prev_daily_sum = self.procon_client.engine.daily_unique_chains_sum
                        prev_udons = self.procon_client.engine.total_udons_collected
                        self.procon_client.load_from_server_json(day_state)
                        self.procon_client.engine.all_collected_chains = prev_chains
                        self.procon_client.engine.daily_unique_chains_sum = prev_daily_sum
                        self.procon_client.engine.total_udons_collected = prev_udons
                        self.procon_client.engine.current_day = day
                except Exception:
                    day_state = self.procon_client.latest_payload

            if self.procon_client.engine is not None:
                self.procon_client.engine.current_day = day

            res = self.play_turn_two_phase(day=day, match_state=day_state)
            daily_results.append(res)

        return {
            "match_id": self.config.match_id,
            "match_days": match_days,
            "roles_declared": roles_declared,
            "daily_results": daily_results,
        }
   ```
3. In `solver/mcts_engine.py:107-153`:
   Update `run_mcts_search` so each simulation selects a child action `act_cell`, steps a lightweight state clone (`sim_engine`) to `act_cell` (updating cell, fuel, and Udon spot bonus), expands the leaf node, and backs up `leaf_value + immediate_bonus`. Then select each agent's first move using the highest-scored MCTS child / neighbor heuristic while respecting fuel and step bounds.
4. In `solver/apex_champion_solver.py:84-90`:
   When `self.mode == TacticalPlanMode.PLAN_OMEGA_MCTS`, obtain the MCTS opening step `step_actions = self.mcts_engine.run_mcts_search(engine)`, apply the valid opening step to a cloned state, and extend the remaining steps of the day using `plan_multi_flying_rendezvous` so every agent executes a complete multi-step daily trajectory.

- [ ] **Step 4: Run full test suite to verify 141 passing tests**

Run: `python -m pytest -v`
Expected: `141 passed`

- [ ] **Step 5: Commit**

```bash
git add train_offline_ai.py http_client.py solver/mcts_engine.py solver/apex_champion_solver.py tests/test_package_bc_optimizations.py
git commit -m "feat(live_client,mcts): complete multi-day live match loop, multi-step MCTS rollout, and offline trainer"
```
