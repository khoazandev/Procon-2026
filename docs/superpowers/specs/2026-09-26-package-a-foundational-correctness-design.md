# Design Specification: Package A - Foundational Correctness & Exact Simulation

**Document ID:** `SPEC-2026-09-26-PKG-A`  
**Author:** 30-Year Competitive Programming Grandmaster & Antigravity Pair  
**Status:** Validated & Ready for Review  
**Date:** 2026-09-26  
**Target Subsystem:** `mock_server`, `solver/pathfinding.py`, `solver/fleet_role_allocator.py`, `mock_server/bots`  

---

## 1. Executive Summary & Problem Statement

In NAPROCK International Programming Contest / KOSEN Procon 2026 (HEXUDON), winning margins are decided by lexicographical criteria where a single invalid action disqualifies a team for the entire day. Deep inspection of the existing codebase revealed critical discrepancies between the official competition rules (`Đề thi Procon_Tiếng Việt.pdf`) and the local simulation/pathfinding implementations:

1. **Simulation Desynchronization & Silent Truncation:** In `mock_server/multi_team_engine.py`, actions were executed as `acts[step]`, where `step` is the global integer clock tick. An action requiring 2 steps (e.g. leaving a Plain cell) was consumed in 1 tick, distorting traffic stops, agent arrival times, and Udon collection. Furthermore, excess actions were silently skipped rather than penalized.
2. **1D Step-Only Pathfinding:** `solver/pathfinding.py:find_shortest_path_a_star` searches strictly for minimum step duration, completely ignoring fuel consumption. On Road cells (`SMOOTH`), cost is 1 step but 2 fuel. On Plain cells, cost is 2 steps but 1 fuel. A patrol car with limited fuel can be routed into fuel starvation by 1D A* even when a feasible route on Plain exists.
3. **Distorted Euclidean Role Allocation:** `solver/fleet_role_allocator.py` assigns Refuel vs Patrol roles using Euclidean coordinates on an odd-r hex grid and ignores lake (`POND`) obstacles, resulting in suboptimal tanker placement.
4. **Non-Compliant Mock Bots:** Mock bots in `mock_server/bots/` generated raw arrays of length `steps` without accounting for terrain step costs, violating the strict competition rule: $\sum S_i \le \text{max\_steps}$.

**Package A** resolves all four foundational defects, establishing an exact, bug-free, competition-compliant foundation.

---

## 2. Mathematical Invariants & Official Rules

1. **The Origin Cell Cost Rule:**
   - Movement step duration and fuel consumption depend exclusively on the cell the agent is **leaving** (`origin cell`):
     - Leaving `PLAIN`: 2 steps, 1 fuel.
     - Leaving `MOUNTAIN`: 3 steps, 2 fuel.
     - Leaving `ROAD (SMOOTH)`: 1 step, 2 fuel.
     - Leaving `ROAD (CONGESTED)`: 2 steps, 2 fuel.
     - Leaving `ROAD (JAM)`: 4 steps, 2 fuel.
     - `POND`: Impassable (obstacle).
2. **Discrete Event Arrival Timing:**
   - When an agent at cell $u$ receives a `MOVE` instruction to cell $v$ at step $t$ requiring $S$ steps and $F$ fuel:
     - Fuel $F$ is deducted immediately at step $t$.
     - The agent remains at cell $u$ for steps $t, t+1, \dots, t+S-1$.
     - The agent arrives at cell $v$ at step $t+S$.
     - Udon collection and Co-Location Refueling trigger at step $t+S$ upon arrival.
     - The agent's next action begins at step $t+S$.
3. **Strict Validation & Penalty Policy:**
   - A day's plan is `INVALID` if:
     - Any target cell is not an adjacent hex neighbor or is a `POND`.
     - An agent attempts to move with insufficient fuel ($F > \text{agent.fuel}$).
     - The cumulative step duration exceeds the day's limit: $\sum S_i > \text{max\_day\_steps}$.
   - Under Strict Mode, an `INVALID` plan results in day disqualification: all fleet actions for that day are replaced with stationary `WAIT`, and 0 new udons/chains are awarded.

---

## 3. Subsystem Architectural Designs

```mermaid
flowchart TD
    subgraph Plan Intake & Strict Validation
        A[Receive Day Plans from All Teams] --> B{Pre-Execution Validator}
        B -- Invalid: Steps > Max or Pond or No Fuel --> C[Mark DISQUALIFIED_DAY & Replace with Stationary WAIT]
        B -- Valid --> D[Initialize Action Queues & Busy States]
    end

    subgraph Discrete Tick Simulation
        D --> E[Step Loop: t = 0 to max_steps - 1]
        E --> F[Process Arrivals at step t]
        F --> G[Trigger Udon Collection & Co-Location Refueling]
        G --> H[Dispatch Next Actions for Idle Agents]
        H --> I[Update busy_until = t + S & Deduct Fuel]
        I --> J[Record Road Traffic Stops at step t]
        J --> E
    end

    subgraph 2D Constrained A*
        K[2D A* Query: start, goal, max_steps, max_fuel] --> L{max_fuel is None?}
        L -- Yes --> M[Ultra-fast 1D A*]
        L -- No --> N[State Space: cell_id x fuel_used]
        N --> O[Pareto Dominance Pruning: s' <= s and f' <= f]
        O --> P[Return Optimal Steps Path with fuel <= max_fuel]
    end
```

### 3.1 Subsystem 1: Discrete Action-Queue Simulation & Strict Validation (`mock_server/multi_team_engine.py`)

#### Data Structures per Agent:
```python
@dataclass
class AgentRuntimeState:
    agent_id: int
    cell_id: int
    fuel: int
    max_fuel: int
    agent_type: AgentType
    busy_until_step: int = 0
    pending_target_cell: Optional[int] = None
    action_queue: List[AgentAction] = field(default_factory=list)
```

#### Verification Pipeline in `run_match()`:
Before entering the tick loop for `day`:
1. For each team, evaluate `day_plans[team_id]`:
   - Simulate action queue locally using `PreFlightValidator.validate_actions`.
   - If invalid:
     - Record `team_disqualified_days[team_id].append(day)`.
     - Log explicit warning: `[DISQUALIFIED] Team {team_id} Day {day}: {reason}`.
     - Replace `day_plans[team_id]` with stationary `WAIT` for all agents across `max_day_steps`.
2. Initialize `AgentRuntimeState` for all fleet agents.

#### Discrete Tick Loop ($t = 0 \dots \text{max\_steps} - 1$):
1. **Arrival Phase:**
   - For each agent where `t == busy_until_step` and `pending_target_cell is not None`:
     - Update `agent.cell_id = pending_target_cell`.
     - `pending_target_cell = None`.
2. **Collection & Refuel Phase:**
   - For all patrol agents arriving at Udon spots: if unvisited today and `current_stock > 0`, decrement stock, record chains and udons.
   - For all patrol agents co-located with any refuel car at step $t$: restore fuel to `max_fuel`.
3. **Dispatch Phase:**
   - For each agent where `t >= busy_until_step` and `action_queue` is not empty:
     - Pop `act = action_queue.pop(0)`.
     - If `act.type == WAIT`:
       - `busy_until_step = t + act.wait_steps`.
     - If `act.type == MOVE`:
       - Cost $S, F = \text{game\_map.get\_movement\_cost}(agent.cell\_id)$.
       - `agent.fuel -= F`.
       - `busy_until_step = t + S`.
       - `pending_target_cell = act.target_cell_id`.
4. **Traffic Recording Phase:**
   - For every agent occupying a `ROAD` cell at tick $t$ (either waiting or departing from origin cell during transit):
     - `traffic_tracker.record_stop(day, team_id, cell_id, steps=1)`.

---

### 3.2 Subsystem 2: 2D Resource-Constrained A* (`solver/pathfinding.py`)

#### Interface:
```python
def find_shortest_path_a_star(
    game_map: GameMap,
    start_cell: int,
    goal_cell: int,
    max_steps: Optional[int] = None,
    max_fuel: Optional[int] = None,
) -> Optional[List[int]]:
```

#### Algorithm Details:
- If `max_fuel is None`: Executes current 1D A* directly, preserving sub-millisecond execution for unconstrained searches and refuel vehicles.
- If `max_fuel is not None`:
  - **State Representation:** `(cell_id, fuel_used)`.
  - **Heuristic:** $h(u) = \text{hex\_distance}(u, \text{goal})$. Admissible because minimum step cost on any terrain is 1.
  - **Priority Queue:** Elements are `(f_score, steps_so_far, fuel_so_far, u, path)`.
  - **Pareto Dominance Table:** `best_steps[u][f]` stores the minimum step duration to reach cell $u$ using exactly $f$ fuel.
    - **Dominance Check:** When considering state $(u, s, f)$:
      If $\exists f' \le f$ such that `best_steps[u][f'] <= s`, discard state $(u, s, f)$ (strictly dominated).
    - If not dominated, update `best_steps[u][f] = s`.
  - **Termination:** The first state popping `goal_cell` with $s \le \text{max\_steps}$ and $f \le \text{max\_fuel}$ is mathematically guaranteed to be the minimum-step path among all fuel-feasible paths.
  - **Complexity:** $V \le 1024, F \le 12 \implies \le 12,288$ labels. Execution time $\le 1.5$ ms in Python.

---

### 3.3 Subsystem 3: Hex-Topological Fleet Role Allocation (`solver/fleet_role_allocator.py`)

#### Algorithmic Procedure:
1. **Passable Hex Grid Multi-Source BFS:**
   - Run BFS from all Udon spots simultaneously on passable terrain (excluding `POND`).
   - For every cell $c$, obtain $D_{\text{topo}}(c, \text{Udon})$: the shortest path steps to the nearest Udon spot.
2. **Topological Centrality Evaluation:**
   - For each starting cell $S_i$ of agent $i$:
     $$\text{Centrality}(S_i) = \sum_{k \in \text{Spots}} \text{dist}_{\text{topo}}(S_i, k)$$
   - Avoids Euclidean distortion and lake severance. Agents isolated by water bodies receive accurately penalized scores.
3. **Role Assignment:**
   - Sort starting cells ascending by $\text{Centrality}(S_i)$.
   - Assign the top `num_refuels` agents as `AgentType.REFUEL`.
   - Assign remaining agents as `AgentType.PATROL`.

---

### 3.4 Subsystem 4: Mock Bots Compliance (`mock_server/bots/`)

Update `GreedyCollectorBot`, `RandomWalkBot`, `AStarHeuristicBot`, `SaboteurBot`, and `ApexCloneBot`:
- Replace raw loop `while len(actions) < steps:` with:
  ```python
  used_steps = 0
  curr_cell = agent.cell_id
  curr_fuel = agent.fuel

  for target in path:
      cost = game_map.get_movement_cost(curr_cell)
      if used_steps + cost.steps > max_steps:
          break
      if agent.agent_type == AgentType.PATROL and curr_fuel < cost.fuel:
          break
      actions.append(AgentAction(action_type=AgentActionType.MOVE, target_cell_id=target))
      used_steps += cost.steps
      if agent.agent_type == AgentType.PATROL:
          curr_fuel -= cost.fuel
      curr_cell = target

  if not actions:
      actions.append(AgentAction(action_type=AgentActionType.WAIT, wait_steps=1))
  ```
- Ensures all benchmark participants produce 100% legal, non-disqualified submissions under Strict Mode.

---

## 4. Verification & Testing Strategy

### Unit Tests to Create:
1. `tests/test_2d_constrained_astar.py`:
   - `test_road_vs_plain_fuel_constrained()`: When fuel is 2, path chooses 2 Plain cells (4 steps, 2 fuel) over 2 Road cells (2 steps, 4 fuel).
   - `test_unsolvable_fuel_returns_none()`: Returns `None` when goal is unreachable within fuel limit.
   - `test_backward_compatible_1d()`: `max_fuel=None` matches 1D A* results.
2. `tests/test_strict_engine_simulation.py`:
   - `test_movement_latency_delay()`: Agent leaving Plain at $t=0$ stays at cell $u$ during $t=0, 1$, and arrives at $t=2$.
   - `test_strict_disqualification_exceeded_steps()`: Submitting a plan with 32 steps when `max_steps=30` marks the team as disqualified and zeroed out for that day.
   - `test_traffic_stops_accurate_count()`: Verifies road cells record stops corresponding to actual transit duration.
3. `tests/test_fleet_role_allocator_topo.py`:
   - `test_lake_obstacle_avoids_euclidean_trap()`: Agent visually close across a lake is not chosen over an agent with unobstructed path.
4. **Full Regression Suite:**
   - Execute `python -m pytest` across all existing 127 tests to verify 0 regressions.

---

## 5. Risk Assessment & Mitigations

| Risk | Impact | Mitigation Strategy |
|---|---|---|
| 2D A* overhead slowing down MCMF / Local Search | Medium | Default `max_fuel=None` retains $O(V \log V)$ 1D A*. 2D A* runs only when patrol fuel is constrained ($\le 12$). |
| Existing arena tests failing due to strict disqualification | High | Update mock bots first to obey step limits so test assertions continue to receive valid mock outputs. |
| Co-location refueling timing mismatch | High | Explicit discrete event order: arrival at $t+S$ immediately evaluates co-location before next action dispatch. |
