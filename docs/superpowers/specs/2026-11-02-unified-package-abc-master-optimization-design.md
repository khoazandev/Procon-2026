# Design Specification: Unified Package A + B + C — Exact Simulation, Solver Power Unlock & Full Live Match Lifecycle

**Document ID:** `SPEC-2026-11-02-PKG-ABC`  
**Date:** 2026-11-02  
**Status:** Validated & Ready for Review  
**Target Subsystems:**
- **Tier 1 (Package A):** `mock_server/multi_team_engine.py`, `mock_server/tournament.py`, `core/match_cache.py`, `solver/pathfinding.py`, `solver/fleet_role_allocator.py`, `mock_server/bots/`
- **Tier 2 (Package B):** `solver/two_phase_orchestrator.py`, `solver/flying_rendezvous.py`, `solver/mcmf_vrp_optimizer.py`, `solver/anytime_local_search.py`
- **Tier 3 (Package C):** `http_client.py`, `solver/mcts_engine.py`, `solver/apex_champion_solver.py`, `train_offline_ai.py`

---

## 1. Executive Summary & Audit Findings

A full-repository architectural and algorithmic audit of **Procon-2026 HEXUDON** (`127 passed` baseline tests) identified 9 correctness defects and optimization bottlenecks across three tiers:

### Tier 1 — Package A: Foundational Correctness & Exact Simulation
1. **Multi-Team Simulation Desynchronization:** `MultiTeamSimulationEngine.run_match` and `run_head_to_head_match` execute `acts[step]` (1 action per clock tick) instead of respecting origin-cell step latency $S \in \{1, 2, 3, 4\}$, and do not enforce day disqualification (`DISQUALIFIED_DAY`) when a team's plan violates rules.
2. **1D Step-Only Pathfinding:** `find_shortest_path_a_star` ignores fuel constraints (`max_fuel`), routing low-fuel patrol vehicles onto `ROAD (SMOOTH)` cells (1 step, 2 fuel) instead of fuel-feasible `PLAIN` paths (2 steps, 1 fuel).
3. **Euclidean Role Allocation Trap:** `allocate_fleet_roles` computes Euclidean distance on raw `(x, y)` coordinates and ignores `POND` lake obstacles rather than computing exact hex-topological 1-median centrality via BFS.
4. **Non-Compliant Mock Bots:** `GreedyCollectorBot`, `AStarHeuristicBot`, `SaboteurBot`, `RandomWalkBot`, and `ApexCloneBot` emit `len(actions) == steps` without summing terrain movement step costs $\sum S_i \le \text{max\_steps}$ or checking patrol fuel.

### Tier 2 — Package B: Phase 1 Multi-Stop Unlock & Phase 2 Fuel/Refuel Synchronization
5. **Phase 1 Artificial Single-Stop Cap & 1D A* Starvation:** `TwoPhaseOrchestrator.run_phase_1` defaults to `max_stops_per_patrol: int = 1`, restricting every patrol vehicle to at most 1 Udon spot in the Safety Lock plan before `CrossDayPositioner` runs. Furthermore, `plan_multi_flying_rendezvous` and `solve_mcmf_vrp_daily_plan` call 1D A* without `max_fuel`, missing valid plain-terrain routes when fuel is tight.
6. **Phase 2 Hardcoded `max_fuel = 12` & Desynchronized Refuel Fleet:**
   - `AnytimeLocalSearchOptimizer` hardcodes `max_fuel = 12` in `try_two_opt_swap`, `try_insert_spot`, and `try_cross_patrol_rebalance` instead of using each patrol vehicle's actual starting fuel `patrol.fuel` on Day $d \ge 2$.
   - When Phase 2 mutates patrol tours in `TwoPhaseOrchestrator.run_phase_2`, it updates patrol plans in-place without re-running `plan_dynamic_intercepts` for the `REFUEL` vehicles, leaving tankers routed to stale Phase 1 waypoints.

### Tier 3 — Package C: End-to-End Live Match Loop, MCTS Rollout & Training Pipeline Cleanup
7. **Incomplete `play_live_match()` Loop:** `ProconHTTPClient.play_live_match()` only calls `fetch_match_info()` and returns without declaring agent roles or executing the multi-day `play_turn_two_phase(day)` loop.
8. **Static MCTS Evaluation & 1-Step Truncation in `PLAN_OMEGA_MCTS`:** `HexudonMCTSEngine.run_mcts_search` evaluates the unchanged root `engine` at every leaf and ignores the MCTS tree when selecting actions; `ApexChampionSolver` in `PLAN_OMEGA_MCTS` returns only a single action per agent instead of a full daily trajectory.
9. **Broken Import in `train_offline_ai.py`:** `train_offline_ai.py` imports `from solver.lns_solver import LNSSolver` (removed during earlier cleanup), raising `ModuleNotFoundError`.

---

## 2. Architecture & Component Specifications

```mermaid
flowchart TD
    subgraph Tier 1: Package A - Exact Simulation & 2D A*
        A1[Synchronized PreFlightValidator] --> A2[Discrete Event Tick Loop t=0..max_steps]
        A3[2D Pareto Fuel-Constrained A*]
        A4[Topological BFS 1-Median Role Allocator]
        A5[Step/Fuel-Compliant Arena Bots]
    end

    subgraph Tier 2: Package B - Phase 1 & Phase 2 Optimization
        B1[Phase 1: max_stops_per_patrol=None + 2D A* Routing] --> B2[Safety Lock Plan < 20ms]
        B2 --> B3[Phase 2: Anytime Local Search with Actual patrol.fuel]
        B3 --> B4[Re-Sync Refuel Fleet via plan_dynamic_intercepts]
        B4 --> B5[CrossDayPositioner End-of-Day Staging]
    end

    subgraph Tier 3: Package C - Live Match & MCTS/Training
        C1[ProconHTTPClient.play_live_match Full Multi-Day Loop]
        C2[HexudonMCTSEngine State-Stepped Rollout + Full-Day Trajectory]
        C3[train_offline_ai.py -> ApexChampionSolver]
    end

    A3 --> B1
    A1 --> B5
    B5 --> C1
```

---

### 2.1 Tier 1 (Package A): Foundational Correctness & Exact Simulation

#### 2.1.1 Discrete Event Arrival Timing & Team-Wide Pre-Flight Disqualification (`mock_server/multi_team_engine.py`, `mock_server/tournament.py`, `core/match_cache.py`)
1. **Team-Wide Pre-Flight Validation:**
   - Before simulating Day $d$, each team's plan is validated via `PreFlightValidator.validate_actions(engine.game_map, engine.agents, plan, max_day_steps)`.
   - If validation fails, the team is marked `disqualified_days[team_id].add(day)` and its daily plan is replaced with stationary waits: `{aid: [AgentAction(AgentActionType.WAIT, wait_steps=max_day_steps)] for aid in engine.agents}`.
2. **Discrete Event Tick Loop ($t = 0 \dots \text{max\_day\_steps}$):**
   - Each agent tracks `act_idx`, `busy_until_step`, and `pending_target_cell`.
   - **Phase 1 — Arrival (at tick $t$):** If `t == busy_until_step` and `pending_target_cell is not None`:
     - `agent.cell_id = pending_target_cell`
     - `pending_target_cell = None`
     - If `agent.agent_type == AgentType.PATROL` and `agent.cell_id in game_map.spots`: collect 1 Udon portion if unvisited today by this agent and `spot.current_stock > 0`.
   - **Phase 2 — Co-Location Refueling (at tick $t$):**
     - Any `PATROL` agent occupying the same `cell_id` as any `REFUEL` agent (with `pending_target_cell is None` or sharing the cell at step $t$) has `agent.fuel = agent.max_fuel` restored immediately.
   - **Phase 3 — Action Dispatch (if $t < \text{max\_day\_steps}$ and `t >= busy_until_step`):**
     - Pop next `act = acts[act_idx]`.
     - If `WAIT`: `busy_until_step = t + act.wait_steps`.
     - If `MOVE`:
       - `cost = game_map.get_movement_cost(agent.cell_id)` (Origin Cell Cost Rule).
       - If `PATROL`: `agent.fuel -= cost.fuel`.
       - `busy_until_step = t + cost.steps`.
       - `pending_target_cell = act.target_cell_id`.
   - **Phase 4 — Traffic Recording (if $t < \text{max\_day\_steps}$):**
     - Every agent whose `agent.cell_id` is a `ROAD` cell at tick $t$ records 1 stop in `traffic_tracker.record_stop(day, team_id, agent.cell_id, steps=1)`.

#### 2.1.2 2D Resource-Constrained A* (`solver/pathfinding.py`)
```python
def find_shortest_path_a_star(
    game_map: GameMap,
    start_cell: int,
    goal_cell: int,
    max_steps: Optional[int] = None,
    max_fuel: Optional[int] = None,
) -> Optional[List[int]]:
```
- When `max_fuel is None`: executes standard 1D A* in $O(V \log V)$.
- When `max_fuel is not None`: searches state space `(cell_id, fuel_used)` ordered by `(steps_so_far + hex_distance(u, goal), steps_so_far, fuel_so_far, u)` with Pareto dominance table `best_steps[u][f]`. A candidate state `(u, new_steps, new_fuel)` is pruned if any `f_prev <= new_fuel` has `best_steps[u][f_prev] <= new_steps`.

#### 2.1.3 Hex-Topological 1-Median Fleet Role Allocation (`solver/fleet_role_allocator.py`)
- For each agent starting cell $S_i$, runs a Single-Source BFS over passable cells (`terrain != POND`) to compute exact shortest topological step distances $\text{dist}_{\text{topo}}(S_i, k)$ to all Udon spots $k$.
- Ranks agents ascending by $\text{Centrality}(S_i) = \sum_{k \in \text{Spots}} \text{dist}_{\text{topo}}(S_i, k)$ (breaking ties by Euclidean distance to map center and `agent_id`), assigning the top `num_refuels` agents as `AgentType.REFUEL` and the remainder as `AgentType.PATROL`.

#### 2.1.4 Step- and Fuel-Compliant Mock Bots (`mock_server/bots/`)
- `GreedyCollectorBot`, `AStarHeuristicBot`, `SaboteurBot`, `RandomWalkBot`, and `ApexCloneBot` accumulate `used_steps += cost.steps` and `curr_fuel -= cost.fuel` per action, never exceeding `steps` (`max_day_steps`) or available patrol fuel.

---

### 2.2 Tier 2 (Package B): Phase 1 Multi-Stop Unlock & Phase 2 Fuel/Refuel Synchronization

#### 2.2.1 Phase 1 Multi-Stop Unlock & 2D Constrained A* Integration (`solver/two_phase_orchestrator.py`, `solver/flying_rendezvous.py`, `solver/mcmf_vrp_optimizer.py`)
1. In `TwoPhaseOrchestrator.run_phase_1(self, engine: SimulationEngine, max_stops_per_patrol: Optional[int] = None)`:
   - Change the default parameter from `max_stops_per_patrol: int = 1` to `max_stops_per_patrol: Optional[int] = None`, allowing Phase 1 patrol vehicles to chain multiple Udon spots within `max_steps` and `curr_fuel`.
2. In `plan_multi_flying_rendezvous` (`solver/flying_rendezvous.py`) and `solve_mcmf_vrp_daily_plan` (`solver/mcmf_vrp_optimizer.py`):
   - Pass `max_steps= max_steps - curr_step, max_fuel=curr_fuel` into `find_shortest_path_a_star(...)` for patrol vehicles so that Phase 1 automatically discovers fuel-saving `PLAIN` routes whenever `ROAD` routes would exceed remaining patrol fuel.

#### 2.2.2 Phase 2 Actual Patrol Fuel Enforcement & Refuel Fleet Re-Synchronization (`solver/anytime_local_search.py`, `solver/two_phase_orchestrator.py`)
1. **Per-Patrol Fuel Limit in `AnytimeLocalSearchOptimizer` (`solver/anytime_local_search.py`):**
   - Update `try_cross_patrol_rebalance` to accept an optional `patrol_max_fuels: Optional[Dict[int, int]] = None` (defaulting to `max_fuel` if not provided).
   - Inside `AnytimeLocalSearchOptimizer.optimize`:
     - Construct `patrol_fuels = {p.agent_id: p.fuel for p in local_patrols}`.
     - Pass `max_fuel=patrol_fuels[chosen_pid]` to `try_two_opt_swap` and `try_insert_spot`.
     - Pass `patrol_max_fuels=patrol_fuels` to `try_cross_patrol_rebalance`.
2. **Dynamic Refuel Intercept Re-Synchronization in `TwoPhaseOrchestrator.run_phase_2` (`solver/two_phase_orchestrator.py`):**
   - When `optimizer.optimize(...)` returns an improved patrol plan dictionary `improved`:
     - Update `full_cand = dict(base_plan); full_cand.update(improved)`.
     - Extract `refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]`.
     - If `refuels` is non-empty, call `refuel_plans = plan_dynamic_intercepts(game_map=engine.game_map, refuels=refuels, patrols=patrols, patrol_plans=full_cand, max_steps=max_steps)` and update `full_cand.update(refuel_plans)`.
     - Pass `full_cand` into `CrossDayPositioner.extend_daily_plans(...)`.

---

### 2.3 Tier 3 (Package C): Live Match Lifecycle, MCTS Multi-Step Rollout & Training Pipeline Cleanup

#### 2.3.1 Full Multi-Day Live Match Loop (`http_client.py`)
- Upgrade `ProconHTTPClient.play_live_match(self) -> Dict[str, Any]`:
  1. Fetch initial match configuration: `match_info = self.fetch_match_info()`.
  2. Compute optimal fleet roles via `roles = self.procon_client.declare_initial_agent_roles(match_info)` and submit via `self.declare_agents(roles)` (gracefully catching HTTP errors if the server pre-assigns roles).
  3. Initialize internal engine: `self.procon_client.load_from_server_json(match_info)`.
  4. Determine `match_days = match_info.get("match_days", self.procon_client.engine.match_days)`.
  5. Loop `for day in range(1, match_days + 1)`:
     - If `day > 1`, attempt `day_state = self.fetch_match_info()` and call `self.procon_client.load_from_server_json(day_state)` while preserving `all_collected_chains` and `daily_unique_chains_sum`, setting `self.procon_client.engine.current_day = day`.
     - Execute `day_res = self.play_turn_two_phase(day=day, match_state=day_state)`.
     - Append `day_res` to `daily_results`.
  6. Return `{"match_id": self.config.match_id, "match_days": match_days, "roles_declared": roles, "daily_results": daily_results}`.

#### 2.3.2 State-Stepped MCTS Search & Full-Day Trajectory (`solver/mcts_engine.py`, `solver/apex_champion_solver.py`)
- In `HexudonMCTSEngine.run_mcts_search(self, engine: SimulationEngine)`:
  - When expanding and evaluating a child action `target_cell` for `primary_aid`, clone a lightweight state, move `primary_aid` to `target_cell` (collecting Udon if present and updating fuel/steps), and evaluate with `self.evaluate_state_and_priors(sim_engine)` combined with domain reward bonus so child nodes receive distinct, meaningful values.
  - Select the root child with the highest `(visit_count, mean_value)` for `primary_aid`.
- In `ApexChampionSolver.plan_day`:
  - When `self.mode == TacticalPlanMode.PLAN_OMEGA_MCTS`:
    - Run `mcts_first_step = self.mcts_engine.run_mcts_search(engine)` to obtain the MCTS-guided opening step, and combine/extend it with `plan_multi_flying_rendezvous` so every agent executes a full, valid multi-step daily trajectory (`<= max_steps`) rather than terminating after 1 step.

#### 2.3.3 Offline Training Script Cleanup (`train_offline_ai.py`)
- Replace `from solver.lns_solver import LNSSolver` and `solver = LNSSolver(time_budget_sec=0.05)` with `from solver.apex_champion_solver import ApexChampionSolver` and `solver = ApexChampionSolver()`.

---

## 3. Verification & Test Suite Lineage (`127` $\to$ `141` Tests)

| Milestone | Scope | Cumulative Tests | Test Files |
|---|---|---|---|
| **Baseline (M0–M7)** | Core Engine, Two-Phase Fail-Safe, Cross-Day Positioner, MCMF, Dynamic Intercept, Phase 2 Local Search, Live HTTP Egress | **127** | Existing 29 test files |
| **Tier 1 (Package A)** | 2D Constrained A*, Strict Discrete Simulation, Topological Role Allocator, Compliant Bots | **136** (+9) | `tests/test_2d_constrained_astar.py` (+3)<br>`tests/test_strict_engine_simulation.py` (+4)<br>`tests/test_fleet_role_allocator_topo.py` (+2) |
| **Tier 2 & 3 (Package B & C)** | Phase 1 Multi-Stop + 2D A*, Phase 2 Actual Fuel & Refuel Re-Sync, Live Match Loop, MCTS Multi-Step, Offline AI Trainer | **141** (+5) | `tests/test_package_bc_optimizations.py` (+5) |

### Detailed New Tests in `tests/test_package_bc_optimizations.py` (5 Tests):
1. `test_phase_1_multi_stop_unlocked_and_fuel_constrained`: Verifies `TwoPhaseOrchestrator.run_phase_1` visits multiple Udon spots in a single day by default (`max_stops_per_patrol=None`) and routes around high-fuel roads using 2D A*.
2. `test_phase_2_respects_actual_patrol_fuel_and_resyncs_refuel`: Verifies `AnytimeLocalSearchOptimizer` does not generate tours exceeding `patrol.fuel < 12` on Day 2+, and `TwoPhaseOrchestrator.run_phase_2` re-synchronizes `REFUEL` vehicle trajectories via `plan_dynamic_intercepts`.
3. `test_http_client_play_live_match_full_lifecycle`: Verifies `ProconHTTPClient.play_live_match()` executes role declaration and all match days end-to-end against a mocked HTTP transport.
4. `test_omega_mcts_generates_multi_step_valid_plan`: Verifies `ApexChampionSolver(TacticalPlanMode.PLAN_OMEGA_MCTS)` produces a valid multi-step plan passing `PreFlightValidator`.
5. `test_train_offline_ai_collect_samples`: Verifies `collect_training_samples(num_episodes=2)` in `train_offline_ai.py` executes cleanly without `ModuleNotFoundError`.
