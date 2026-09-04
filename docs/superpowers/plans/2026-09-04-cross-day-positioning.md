# Cross-Day Strategic Positioning & End-of-Day Rendezvous Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement the Cross-Day Strategic Positioning & End-of-Day Rendezvous Engine to convert idle steps at the end of each day into strategic value: instant 12/12 fuel replenishment via co-location rendezvous for low-fuel patrols, forward staging adjacent to Day $d+1$ target Udon chains for high-fuel patrols, centroid repositioning for refuel cars, and greedy stock scavenging on the final day.

**Architecture:** A modular two-stage post-processing pipeline comprising `MultiDayChainPartitioner` (spatial partitioning of chains across $D$ days) and `CrossDayPositioner` (trajectory simulation, fleet role clustering, hybrid fuel-aware rendezvous/staging, and final-day stock scavenging), seamlessly integrated into `TwoPhaseOrchestrator` and validated by `PreFlightValidator`.

**Tech Stack:** Python 3.12, `dataclasses`, `typing`, `pytest`, Procon Domain Core (`core.simulator`, `core.map`, `core.agent`, `core.match_cache`).

**Spec:** `docs/superpowers/specs/2026-09-04-cross-day-positioning-design.md`

## Global Constraints

- Python 3.12 syntax with strict type annotations (`typing.Dict`, `typing.List`, `typing.Optional`, `typing.Tuple`, `typing.Set`).
- Strict adherence to the Origin Cell Cost Rule: steps and fuel costs depend exclusively on the cell being left (`game_map.get_movement_cost(curr_cell)`), never the destination cell.
- Patrol fuel must never drop below 0; agents must never step into `POND` cells.
- Multi-Fleet Generality: Must handle any fleet mix (1..3 Refuel cars + 2..7 Patrol cars).
- Latency Bound: Extension execution must complete in $\le 0.5\text{ ms}$ on $8\times 8$ maps and $\le 1.5\text{ ms}$ on $32\times 32$ maps.
- Zero Regressions: All existing 78 tests across the test suite must continue to pass 100%.

---

### Task 1: MultiDayChainPartitioner

**Files:**
- Create: `solver/multi_day_planner.py`
- Test: `tests/test_cross_day_positioner.py`

**Interfaces:**
- Consumes: `core.map.GameMap`, `core.map.cell_id_to_xy`, `core.map.get_distance_cube`
- Produces: `MultiDayChainPartitioner.partition_chains(game_map: GameMap, match_days: int) -> Dict[int, Set[int]]`
  - Returns a dictionary mapping day index ($1 \dots D$) to a set of assigned `chain_id`s.
  - Guarantees $\bigcup_{d=1}^D \text{Chains}_d = \text{All Distinct Chains on Map}$.
  - Balances chain counts evenly across all match days.

- [ ] **Step 1: Write the failing test for MultiDayChainPartitioner**

```python
# In tests/test_cross_day_positioner.py
import pytest
from core.map import GameMap, TerrainType, UdonSpot
from solver.multi_day_planner import MultiDayChainPartitioner

def test_multi_day_chain_partitioner_even_distribution():
    # Create an 8x8 map with 6 distinct chains
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        10: UdonSpot(spot_id=1, cell_id=10, chain_id=101, max_stock=5, current_stock=5),
        20: UdonSpot(spot_id=2, cell_id=20, chain_id=102, max_stock=5, current_stock=5),
        30: UdonSpot(spot_id=3, cell_id=30, chain_id=103, max_stock=5, current_stock=5),
        40: UdonSpot(spot_id=4, cell_id=40, chain_id=104, max_stock=5, current_stock=5),
        50: UdonSpot(spot_id=5, cell_id=50, chain_id=105, max_stock=5, current_stock=5),
        60: UdonSpot(spot_id=6, cell_id=60, chain_id=106, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    
    partition = MultiDayChainPartitioner.partition_chains(game_map, match_days=3)
    assert len(partition) == 3
    assert all(d in partition for d in [1, 2, 3])
    
    all_assigned = set()
    for d, chains in partition.items():
        assert len(chains) == 2  # 6 chains / 3 days = 2 per day
        all_assigned.update(chains)
        
    assert all_assigned == {101, 102, 103, 104, 105, 106}

def test_multi_day_chain_partitioner_single_day():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        10: UdonSpot(spot_id=1, cell_id=10, chain_id=101, max_stock=5, current_stock=5),
        20: UdonSpot(spot_id=2, cell_id=20, chain_id=102, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    partition = MultiDayChainPartitioner.partition_chains(game_map, match_days=1)
    assert partition == {1: {101, 102}}
```

- [ ] **Step 2: Run pytest to verify the tests fail**
Run `python -m pytest tests/test_cross_day_positioner.py` and verify it fails with `ModuleNotFoundError: No module named 'solver.multi_day_planner'`.

- [ ] **Step 3: Implement MultiDayChainPartitioner in solver/multi_day_planner.py**

```python
"""
Multi-Day Chain Partitioner.
Spatially partitions distinct franchise chains across D competition days.
"""
from typing import Dict, Set, List
from core.map import GameMap, cell_id_to_xy, get_distance_cube


class MultiDayChainPartitioner:
    @staticmethod
    def partition_chains(game_map: GameMap, match_days: int) -> Dict[int, Set[int]]:
        """
        Partitions all available franchise chains across match_days.
        Sorts chains by distance from map center to balance travel accessibility,
        distributing chains evenly so each day has roughly len(chains) / match_days targets.
        """
        if match_days <= 0:
            match_days = 1

        chains_to_spots: Dict[int, List[int]] = {}
        for spot in game_map.spots.values():
            chains_to_spots.setdefault(spot.chain_id, []).append(spot.cell_id)

        distinct_chains = list(chains_to_spots.keys())
        if not distinct_chains:
            return {d: set() for d in range(1, match_days + 1)}

        center_x = game_map.width // 2
        center_y = game_map.height // 2

        # Sort chains by minimum distance of any of its spots to map center
        def chain_center_distance(chain_id: int) -> float:
            cells = chains_to_spots[chain_id]
            dists = []
            for cid in cells:
                cx, cy = cell_id_to_xy(cid, game_map.width)
                dists.append(get_distance_cube(cx, cy, center_x, center_y))
            return min(dists) if dists else 999.0

        sorted_chains = sorted(distinct_chains, key=chain_center_distance)

        # Distribute into match_days bins
        partition: Dict[int, Set[int]] = {d: set() for d in range(1, match_days + 1)}
        for idx, chain_id in enumerate(sorted_chains):
            day_idx = (idx % match_days) + 1
            partition[day_idx].add(chain_id)

        return partition
```

- [ ] **Step 4: Run pytest to verify tests pass**
Run `python -m pytest tests/test_cross_day_positioner.py` and verify all tests pass.

- [ ] **Step 5: Commit git**
`git add solver/multi_day_planner.py tests/test_cross_day_positioner.py`
`git commit -m "feat: add MultiDayChainPartitioner for spatial chain scheduling"`

---

### Task 2: CrossDayPositioner Base Simulation & Fleet Clustering

**Files:**
- Create: `solver/cross_day_positioner.py`
- Modify: `tests/test_cross_day_positioner.py`

**Interfaces:**
- Consumes: `core.map.GameMap`, `core.agent.AgentState`, `core.agent.AgentAction`, `core.agent.AgentType`
- Produces:
  * `AgentTerminalState` dataclass: `(end_cell: int, rem_fuel: int, used_steps: int, rem_steps: int, visited_spots: set)`
  * `CrossDayPositioner._simulate_agent_trajectory(game_map, agent, actions, max_steps) -> AgentTerminalState`
  * `CrossDayPositioner._cluster_patrols_to_refuels(game_map, patrols_terminal, refuels_terminal) -> Dict[int, List[int]]`

- [ ] **Step 1: Write failing tests for Trajectory Simulation & Fleet Clustering**

```python
# In tests/test_cross_day_positioner.py
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from solver.cross_day_positioner import CrossDayPositioner, AgentTerminalState

def test_cross_day_positioner_simulate_trajectory():
    terrain = [TerrainType.PLAIN] * 64  # Plain: 2 steps, 1 fuel
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    agent = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    
    # 2 moves: cell 0 -> 1 -> 2
    actions = [
        AgentAction(AgentActionType.MOVE, target_cell_id=1),
        AgentAction(AgentActionType.MOVE, target_cell_id=2),
    ]
    term = CrossDayPositioner._simulate_agent_trajectory(game_map, agent, actions, max_steps=20)
    assert term.end_cell == 2
    assert term.used_steps == 4    # 2 moves * 2 steps
    assert term.rem_steps == 16   # 20 - 4
    assert term.rem_fuel == 10    # 12 - 2

def test_cross_day_positioner_fleet_clustering():
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    
    # 2 Refuels at cell 0 and cell 63
    # 3 Patrols: P1 at cell 1 (near R0), P2 at cell 2 (near R0), P3 at cell 62 (near R63)
    refuel_terms = {
        10: AgentTerminalState(end_cell=0, rem_fuel=999, used_steps=0, rem_steps=20, visited_spots=set()),
        11: AgentTerminalState(end_cell=63, rem_fuel=999, used_steps=0, rem_steps=20, visited_spots=set()),
    }
    patrol_terms = {
        1: AgentTerminalState(end_cell=1, rem_fuel=10, used_steps=2, rem_steps=18, visited_spots=set()),
        2: AgentTerminalState(end_cell=2, rem_fuel=10, used_steps=4, rem_steps=16, visited_spots=set()),
        3: AgentTerminalState(end_cell=62, rem_fuel=10, used_steps=2, rem_steps=18, visited_spots=set()),
    }
    
    clustering = CrossDayPositioner._cluster_patrols_to_refuels(game_map, patrol_terms, refuel_terms)
    assert 1 in clustering[10]
    assert 2 in clustering[10]
    assert 3 in clustering[11]
```

- [ ] **Step 2: Run pytest to verify the tests fail**
Run `python -m pytest tests/test_cross_day_positioner.py` and verify failure with `ModuleNotFoundError: No module named 'solver.cross_day_positioner'`.

- [ ] **Step 3: Implement AgentTerminalState and trajectory simulation & clustering in solver/cross_day_positioner.py**

```python
"""
Cross-Day Strategic Positioning & End-of-Day Rendezvous Engine.
"""
from dataclasses import dataclass
from typing import Dict, List, Set, Optional, Tuple
from core.map import GameMap, cell_id_to_xy, get_distance_cube
from core.agent import AgentState, AgentAction, AgentActionType, AgentType
from solver.pathfinding import find_shortest_path_a_star


@dataclass
class AgentTerminalState:
    end_cell: int
    rem_fuel: int
    used_steps: int
    rem_steps: int
    visited_spots: Set[int]


class CrossDayPositioner:
    @staticmethod
    def _simulate_agent_trajectory(
        game_map: GameMap,
        agent: AgentState,
        actions: List[AgentAction],
        max_steps: int,
    ) -> AgentTerminalState:
        curr_cell = agent.cell_id
        curr_fuel = agent.fuel
        used_steps = 0
        visited_spots = set()

        for act in actions:
            if used_steps >= max_steps:
                break
            if act.action_type == AgentActionType.WAIT:
                used_steps += act.wait_steps
            elif act.action_type == AgentActionType.MOVE:
                if act.target_cell_id is None:
                    continue
                cost = game_map.get_movement_cost(curr_cell)
                if used_steps + cost.steps > max_steps:
                    break
                if agent.agent_type == AgentType.PATROL:
                    if curr_fuel < cost.fuel:
                        break
                    curr_fuel -= cost.fuel
                used_steps += cost.steps
                curr_cell = act.target_cell_id
                if curr_cell in game_map.spots:
                    visited_spots.add(game_map.spots[curr_cell].spot_id)

        rem_steps = max(0, max_steps - used_steps)
        return AgentTerminalState(
            end_cell=curr_cell,
            rem_fuel=curr_fuel,
            used_steps=used_steps,
            rem_steps=rem_steps,
            visited_spots=visited_spots,
        )

    @staticmethod
    def _cluster_patrols_to_refuels(
        game_map: GameMap,
        patrol_terms: Dict[int, AgentTerminalState],
        refuel_terms: Dict[int, AgentTerminalState],
    ) -> Dict[int, List[int]]:
        """Partitions each patrol to the nearest refuel car based on terminal cell distance."""
        clustering: Dict[int, List[int]] = {r_id: [] for r_id in refuel_terms}
        if not refuel_terms:
            return clustering

        for p_id, p_term in patrol_terms.items():
            best_r_id = None
            best_dist = float("inf")
            px, py = cell_id_to_xy(p_term.end_cell, game_map.width)
            for r_id, r_term in refuel_terms.items():
                rx, ry = cell_id_to_xy(r_term.end_cell, game_map.width)
                d = get_distance_cube(px, py, rx, ry)
                if d < best_dist:
                    best_dist = d
                    best_r_id = r_id
            if best_r_id is not None:
                clustering[best_r_id].append(p_id)

        return clustering
```

- [ ] **Step 4: Run pytest to verify tests pass**
Run `python -m pytest tests/test_cross_day_positioner.py` and verify all tests pass.

- [ ] **Step 5: Commit git**
`git add solver/cross_day_positioner.py tests/test_cross_day_positioner.py`
`git commit -m "feat: add trajectory simulation and fleet clustering in CrossDayPositioner"`

---

### Task 3: Hybrid Strategic Positioning (Rendezvous, Staging & Centroid) for Days $1 \le d < D$

**Files:**
- Modify: `solver/cross_day_positioner.py`
- Modify: `tests/test_cross_day_positioner.py`

**Interfaces:**
- Consumes: `find_shortest_path_a_star`, `AgentTerminalState`
- Produces:
  * `CrossDayPositioner._plan_end_of_day_rendezvous(...) -> Tuple[List[AgentAction], List[AgentAction]]`
  * `CrossDayPositioner._plan_forward_staging(...) -> List[AgentAction]`
  * `CrossDayPositioner._plan_refuel_centroid_staging(...) -> List[AgentAction]`

- [ ] **Step 1: Write failing tests for Rendezvous, Forward Staging, and Centroid Staging**

```python
# In tests/test_cross_day_positioner.py
def test_cross_day_rendezvous_low_fuel_patrol():
    # Patrol has 2 fuel remaining, Refuel has 10 steps remaining
    # Path is 3 cells: Plain -> Plain -> Plain (each 2 steps)
    terrain = [TerrainType.PLAIN] * 64
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots={})
    
    p_term = AgentTerminalState(end_cell=10, rem_fuel=2, used_steps=10, rem_steps=10, visited_spots=set())
    r_term = AgentTerminalState(end_cell=13, rem_fuel=999, used_steps=10, rem_steps=10, visited_spots=set())
    
    p_moves, r_moves = CrossDayPositioner._plan_end_of_day_rendezvous(game_map, p_term, r_term)
    # Refuel should navigate towards Patrol to meet
    assert len(r_moves) > 0 or len(p_moves) > 0

def test_cross_day_forward_staging_high_fuel_patrol():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        25: UdonSpot(spot_id=1, cell_id=25, chain_id=102, max_stock=5, current_stock=5)
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    
    # Patrol has 8 fuel and 10 steps remaining at cell 20; target chain 102 at cell 25
    p_term = AgentTerminalState(end_cell=20, rem_fuel=8, used_steps=10, rem_steps=10, visited_spots=set())
    target_chains = {102}
    
    moves = CrossDayPositioner._plan_forward_staging(game_map, p_term, target_chains)
    assert len(moves) > 0
    # Last action moves closer or to cell 25
    assert moves[-1].action_type == AgentActionType.MOVE
```

- [ ] **Step 2: Run pytest to verify tests fail**
Run `python -m pytest tests/test_cross_day_positioner.py` and verify failure.

- [ ] **Step 3: Implement Rendezvous, Forward Staging, and Centroid Staging in solver/cross_day_positioner.py**

Implement:
1. `_plan_end_of_day_rendezvous`:
   - Compute shortest path from Refuel to Patrol.
   - Refuel walks towards Patrol along shortest path while steps permit.
   - If Patrol also has leftover steps and $\text{rem\_fuel} > 2$, Patrol can move 1 step towards Refuel to meet halfway.
   - Ensures origin cell cost is strictly adhered to.
2. `_plan_forward_staging`:
   - For high-fuel Patrol ($\ge 5$ fuel), find nearest spot belonging to tomorrow's target chains.
   - Walk towards that spot while `used_steps + cost.steps <= rem_steps` and `curr_fuel - cost.fuel >= 2` (preserve safety margin).
3. `_plan_refuel_centroid_staging`:
   - Calculate centroid coordinate $(q_{\text{avg}}, r_{\text{avg}})$ of assigned patrols' terminal cells.
   - Find nearest valid cell on map to that centroid.
   - Move Refuel towards that cell using remaining steps.

- [ ] **Step 4: Run pytest to verify tests pass**
Run `python -m pytest tests/test_cross_day_positioner.py` and verify all tests pass.

- [ ] **Step 5: Commit git**
`git add solver/cross_day_positioner.py tests/test_cross_day_positioner.py`
`git commit -m "feat: implement rendezvous, forward staging, and centroid positioning"`

---

### Task 4: Final-Day Greedy Stock Scavenger and Main Extension Loop

**Files:**
- Modify: `solver/cross_day_positioner.py`
- Modify: `tests/test_cross_day_positioner.py`

**Interfaces:**
- Consumes: `AgentTerminalState`, `GameMap`
- Produces:
  * `CrossDayPositioner._plan_final_day_scavenger(...) -> List[AgentAction]`
  * `CrossDayPositioner.extend_daily_plans(game_map, agents, current_day, match_days, steps_per_day, base_plans, target_chains_by_day) -> Dict[int, List[AgentAction]]`

- [ ] **Step 1: Write failing tests for Final-Day Scavenger and full extend_daily_plans**

```python
# In tests/test_cross_day_positioner.py
def test_cross_day_final_day_scavenger():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        12: UdonSpot(spot_id=1, cell_id=12, chain_id=101, max_stock=5, current_stock=3)
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    
    # Day 3 of 3 (Final Day). Patrol at cell 10 with 6 fuel and 10 steps left
    p_term = AgentTerminalState(end_cell=10, rem_fuel=6, used_steps=10, rem_steps=10, visited_spots=set())
    moves = CrossDayPositioner._plan_final_day_scavenger(game_map, p_term)
    assert len(moves) > 0
    # Reaches cell 12 to eat remaining stock
    assert any(m.target_cell_id == 12 for m in moves)

def test_cross_day_positioner_full_extension_pipeline():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        20: UdonSpot(spot_id=1, cell_id=20, chain_id=101, max_stock=5, current_stock=5),
        40: UdonSpot(spot_id=2, cell_id=40, chain_id=102, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=7, fuel=999, max_fuel=999),
    }
    base_plans = {
        1: [AgentAction(AgentActionType.MOVE, target_cell_id=1)],
        2: [AgentAction(AgentActionType.WAIT, wait_steps=2)],
    }
    extended = CrossDayPositioner.extend_daily_plans(
        game_map=game_map,
        agents=agents,
        current_day=1,
        match_days=2,
        steps_per_day=[20, 20],
        base_plans=base_plans,
    )
    assert len(extended[1]) >= len(base_plans[1])
    assert len(extended[2]) >= len(base_plans[2])
```

- [ ] **Step 2: Run pytest to verify tests fail**
Run `python -m pytest tests/test_cross_day_positioner.py` and verify failure.

- [ ] **Step 3: Implement _plan_final_day_scavenger and extend_daily_plans in solver/cross_day_positioner.py**

Implement:
1. `_plan_final_day_scavenger`:
   - Identify all spots on map with `current_stock > 0`.
   - Iteratively find the closest spot reachable with remaining steps and fuel.
   - Append moves, decrement simulated steps & fuel, repeat until no reachable spots remain.
2. `extend_daily_plans`:
   - Compute `target_chains_by_day` if not provided via `MultiDayChainPartitioner`.
   - Simulate terminal states for all agents.
   - Cluster patrols to refuels.
   - Branch:
     * If `current_day == match_days`: apply `_plan_final_day_scavenger` for patrols with remaining steps.
     * If `current_day < match_days`:
       - For patrols with `rem_fuel <= 4`: apply `_plan_end_of_day_rendezvous`.
       - For patrols with `rem_fuel >= 5`: apply `_plan_forward_staging`.
       - For refuels not committed to rendezvous: apply `_plan_refuel_centroid_staging`.
   - Combine `base_plans` with extension actions.
   - Validate through `PreFlightValidator` before returning; if validation fails, safely fallback to `base_plans`.

- [ ] **Step 4: Run pytest to verify tests pass**
Run `python -m pytest tests/test_cross_day_positioner.py` and verify all tests pass.

- [ ] **Step 5: Commit git**
`git add solver/cross_day_positioner.py tests/test_cross_day_positioner.py`
`git commit -m "feat: add final-day scavenger and extend_daily_plans orchestration"`

---

### Task 5: Integration with TwoPhaseOrchestrator and PreFlightValidator

**Files:**
- Modify: `solver/two_phase_orchestrator.py`
- Modify: `tests/test_cross_day_positioner.py`
- Modify: `tests/test_two_phase_fail_safe.py`

**Interfaces:**
- Consumes: `CrossDayPositioner.extend_daily_plans`, `MultiDayChainPartitioner`
- Modifies: `TwoPhaseOrchestrator.run_phase_1`, `TwoPhaseOrchestrator.run_phase_2`

- [ ] **Step 1: Write integration tests in tests/test_cross_day_positioner.py**

```python
# In tests/test_cross_day_positioner.py
from solver.two_phase_orchestrator import TwoPhaseOrchestrator
from core.simulator import SimulationEngine

def test_two_phase_orchestrator_integrates_cross_day_positioning():
    terrain = [TerrainType.PLAIN] * 64
    spots = {
        10: UdonSpot(spot_id=1, cell_id=10, chain_id=101, max_stock=5, current_stock=5),
        50: UdonSpot(spot_id=2, cell_id=50, chain_id=102, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=8, height=8, terrain_grid=terrain, spots=spots)
    agents = {
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999),
    }
    engine = SimulationEngine(game_map, agents, match_days=2, steps_per_day=[30, 30])
    
    orchestrator = TwoPhaseOrchestrator()
    plan1 = orchestrator.run_phase_1(engine)
    
    # Verify plan1 contains valid actions and passes PreFlightValidator
    from core.match_cache import PreFlightValidator
    valid, err = PreFlightValidator.validate_actions(game_map, agents, plan1, max_steps=30)
    assert valid, f"Validation failed: {err}"
```

- [ ] **Step 2: Run pytest to verify behavior before modification**
Run `python -m pytest tests/test_cross_day_positioner.py`.

- [ ] **Step 3: Modify solver/two_phase_orchestrator.py to wire CrossDayPositioner**

In `TwoPhaseOrchestrator.run_phase_1`:
```python
base_plan = self.fast_solver.plan_day(engine)
# Extend plan with CrossDayPositioner
extended_plan = CrossDayPositioner.extend_daily_plans(
    game_map=engine.game_map,
    agents=engine.agents,
    current_day=engine.current_day,
    match_days=engine.match_days,
    steps_per_day=engine.steps_per_day,
    base_plans=base_plan,
)
return extended_plan
```

In `TwoPhaseOrchestrator.run_phase_2`:
Ensure candidate plans found in Phase 2 are also extended via `CrossDayPositioner.extend_daily_plans`.

- [ ] **Step 4: Run full test suite**
Run `python -m pytest tests/` to confirm zero regressions across all test modules.

- [ ] **Step 5: Commit git**
`git add solver/two_phase_orchestrator.py tests/test_cross_day_positioner.py`
`git commit -m "feat: integrate CrossDayPositioner into TwoPhaseOrchestrator Phase 1 & 2"`

---

### Task 6: End-to-End Latency Benchmark & Multi-Day Simulation Verification

**Files:**
- Modify: `tests/test_cross_day_positioner.py`

**Interfaces:**
- Consumes: `tools/execute_benchmark.py`, `pytest`
- Produces: Benchmark report and verified 100% test pass rate

- [ ] **Step 1: Write end-to-end benchmark and multi-day match simulation tests**

```python
# In tests/test_cross_day_positioner.py
import time

def test_cross_day_positioner_latency_bounds_32x32():
    # Benchmark on maximum 32x32 map with 8 agents and 30 spots
    terrain = [TerrainType.PLAIN] * 1024
    spots = {
        i * 30: UdonSpot(spot_id=i, cell_id=i * 30, chain_id=100 + (i % 10), max_stock=5, current_stock=5)
        for i in range(1, 31)
    }
    game_map = GameMap(width=32, height=32, terrain_grid=terrain, spots=spots)
    agents = {
        i: AgentState(
            agent_id=i,
            agent_type=AgentType.REFUEL if i <= 2 else AgentType.PATROL,
            cell_id=i * 50,
            fuel=999 if i <= 2 else 12,
            max_fuel=999 if i <= 2 else 12,
        )
        for i in range(1, 9)
    }
    base_plans = {i: [AgentAction(AgentActionType.MOVE, target_cell_id=i * 50 + 1)] for i in range(1, 9)}
    
    t0 = time.perf_counter()
    extended = CrossDayPositioner.extend_daily_plans(
        game_map=game_map,
        agents=agents,
        current_day=1,
        match_days=3,
        steps_per_day=[30, 30, 30],
        base_plans=base_plans,
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    assert elapsed_ms < 2.0, f"Latency {elapsed_ms:.2f}ms exceeds 2.0ms threshold on 32x32 map"
```

- [ ] **Step 2: Run pytest to verify all tests in tests/test_cross_day_positioner.py pass**
Run `python -m pytest tests/test_cross_day_positioner.py -v`.

- [ ] **Step 3: Run the full test suite**
Run `python -m pytest tests/ -v` to ensure 100% pass rate with zero regressions.

- [ ] **Step 4: Execute standalone microsecond benchmark**
Run:
`python tools/execute_benchmark.py "from solver.cross_day_positioner import CrossDayPositioner" --runs 5`

- [ ] **Step 5: Commit git**
`git add tests/test_cross_day_positioner.py`
`git commit -m "test: add latency bounds and multi-day match verification for CrossDayPositioner"`
