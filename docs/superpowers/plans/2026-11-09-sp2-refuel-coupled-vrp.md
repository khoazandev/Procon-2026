# SP2: Refuel-Coupled VRP & Multi-Day Fuel Conservation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Raise the solver's official-map benchmark performance from the 61.1% ceiling baseline toward the 80%+ finalist tier by fixing fleet role allocation, dynamic `max_fuel` refueling intercepts (including stationary end-of-tour rescue and post-refuel continuation), multi-day fuel conservation in Phase 1 and Phase 2 SA, and the Phase 2 watchdog post-processing truncation bug.

**Architecture:** Keep the two-phase pipeline (`ApexChampionSolver` Phase 1 + `AnytimeLocalSearchOptimizer` Phase 2) and canonical `simulate_day` validator, while eliminating hardcoded `fuel=12 / chain_radius=2 / max_stops=3` assumptions. `plan_dynamic_intercepts` scales fuel deficit by `patrol.max_fuel` and intercepts stationary patrols at `meet_step = max(end_step, arrival_step) <= max_steps`; `flying_rendezvous` and `TwoPhaseOrchestrator` pad any needed wait to `meet_step` and continue hunting with a full tank; `AnytimeLocalSearchOptimizer` conserves next-day fuel reserve on Days `1..D-1` and reheats across long time budgets.

**Tech Stack:** Python 3.12 (stdlib only), pytest.

**Spec:** `docs/superpowers/specs/2026-11-09-sp2-refuel-coupled-vrp-design.md`

## Global Constraints

- Zero new dependencies; pure Python stdlib in `solver/` (`AGENTS.md` ponytail rules).
- Every generated plan must pass `PreFlightValidator.validate_actions` / `simulate_day(..., strict=True)` (`invalid_days == 0` across all 18 official maps).
- Official ranking order: `(all_time_chains, daily_unique_chains_sum, total_udons, -response_time_ms)`.
- Every task ends with `python -m pytest -q` passing and a git commit.

---

## File Structure

| File | Responsibility | Task |
|---|---|---|
| `solver/fleet_role_allocator.py` | 1 REFUEL for `<= 6` agents, 2 REFUEL for `>= 7` agents | 1 |
| `solver/dynamic_intercept_planner.py` | `max_fuel`-scaled deficit, stationary terminal intercept at `max(end_step, arrival_step)` | 2 |
| `solver/flying_rendezvous.py` | Unchained multi-stop greedy hunting, fuel reserve on Days `1..D-1`, post-intercept continuation | 3 |
| `solver/cross_day_positioner.py` | Dynamic `max_fuel` rendezvous threshold, multi-patrol refuel chaining, 40% fuel reserve in forward staging | 4 |
| `solver/anytime_local_search.py` | Multi-day fuel reserve penalty on Days `1..D-1`, multi-restart reheating, priority chain mutation | 5 |
| `solver/two_phase_orchestrator.py` | Remove `max_stops=3` default cap, immediate SA fallback commit, adaptive post-proc reserve, post-intercept continuation | 6 |

---

### Task 1: Fleet Role Allocator (`4P + 1R` on 5-agent 24×24 maps)

**Files:**
- Modify: `solver/fleet_role_allocator.py:17-31`
- Modify: `tests/test_audit_enhancements.py:16-25`

**Interfaces:**
- Produces: `determine_optimal_refuel_count(width: int, height: int, num_agents: int) -> int` returning `1` when `num_agents <= 6` and `2` when `num_agents >= 7`.

- [ ] **Step 1: Update the unit test in `tests/test_audit_enhancements.py`**

```python
def test_fleet_role_allocator_sizes():
    # 4 agents (16x16) -> 1 refuel (3P + 1R)
    assert determine_optimal_refuel_count(width=16, height=16, num_agents=4) == 1
    # 5 agents (24x24 semi-final) -> 1 refuel (4P + 1R)
    assert determine_optimal_refuel_count(width=24, height=24, num_agents=5) == 1
    # 6 agents -> 1 refuel (5P + 1R)
    assert determine_optimal_refuel_count(width=32, height=32, num_agents=6) == 1
    # 7 agents (32x32 final) -> 2 refuels (5P + 2R)
    assert determine_optimal_refuel_count(width=32, height=32, num_agents=7) == 2
    # 8 agents -> 2 refuels
    assert determine_optimal_refuel_count(width=16, height=16, num_agents=8) == 2
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_audit_enhancements.py::test_fleet_role_allocator_sizes -v`
Expected: FAIL on `width=24, height=24, num_agents=5` (returns 2 instead of 1).

- [ ] **Step 3: Implement in `solver/fleet_role_allocator.py`**

```python
def determine_optimal_refuel_count(width: int, height: int, num_agents: int) -> int:
    """1 refuel car for up to 6 agents (3P+1R on 16x16, 4P+1R on 24x24); 2 for 7+ agents (5P+2R on 32x32)."""
    return 1 if num_agents <= 6 else 2
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest -q`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add solver/fleet_role_allocator.py tests/test_audit_enhancements.py
git commit -m "feat(solver): allocate 1 refuel car for <=6 agents (4P+1R on 24x24)"
```

---

### Task 2: Dynamic `max_fuel` Intercept & Stationary Terminal Rescue (`solver/dynamic_intercept_planner.py`)

**Files:**
- Modify: `solver/dynamic_intercept_planner.py:68-215`
- Modify: `tests/test_dynamic_intercept.py`

**Interfaces:**
- Produces: `find_optimal_waypoint_intercept(game_map, r_cell, r_step, waypoints, max_steps, max_fuel=12) -> Optional[Tuple[PatrolWaypoint, List[int], int]]` where the returned `PatrolWaypoint.step` is the actual `meet_step` (`max(wp.step, arrival_step)` when intercepting a stationary patrol at its terminal cell).

- [ ] **Step 1: Add test for stationary stranded patrol rescue and high-`max_fuel` scaling in `tests/test_dynamic_intercept.py`**

```python
def test_stationary_stranded_patrol_rescued_on_large_fuel_map():
    """
    A patrol with fuel=2 / max_fuel=80 waits at cell 5 for 1 step (plan ends at step 1 < max_steps=30).
    Refuel car is 3 moves (6 steps) away at cell 0.
    Refuel car must intercept the stationary patrol at cell 5 at step 6 (without requiring wp.step >= 6 in raw trajectory).
    """
    w, h = 8, 8
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h))
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=3, fuel=2, max_fuel=80)
    refuel = AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=0, fuel=80, max_fuel=80)
    patrol_plans = {1: [AgentAction(AgentActionType.WAIT, wait_steps=1)]}

    refuel_plans = plan_dynamic_intercepts(game_map, [refuel], [patrol], patrol_plans, max_steps=20)
    sim = SimulationEngine(game_map, {0: refuel, 1: patrol}, match_days=1, steps_per_day=[20])
    sim.simulate_day_discrete({0: refuel_plans[0], 1: patrol_plans[1]}, max_day_steps=20)
    assert sim.agents[1].fuel == 80
```

- [ ] **Step 2: Run test to verify behavior**

Run: `python -m pytest tests/test_dynamic_intercept.py -v`

- [ ] **Step 3: Implement `max_fuel`-aware and stationary-terminal intercept in `solver/dynamic_intercept_planner.py`**

Update `find_optimal_waypoint_intercept` and `plan_dynamic_intercepts`:
- Pass `max_fuel=patrol_dict[pid].max_fuel` into `find_optimal_waypoint_intercept`.
- Skip early waypoints where `wp.rem_fuel > int(max_fuel * 0.75)` unless it is the terminal waypoint and `wp.rem_fuel < max_fuel`.
- For the terminal waypoint `wp_last = waypoints[-1]`, allow arrival up to `max_steps` (`time_available = max_steps - r_step`), because the patrol stays at `wp_last.cell_id` from `wp_last.step` through `max_steps` unless reassigned. When `arrival_step > wp_last.step`, the effective meeting waypoint is `PatrolWaypoint(cell_id=wp_last.cell_id, step=arrival_step, rem_fuel=wp_last.rem_fuel)` with `slack = 0`.
- Compute `fuel_deficit = max(0, max_fuel - wp.rem_fuel)`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest -q`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add solver/dynamic_intercept_planner.py tests/test_dynamic_intercept.py
git commit -m "feat(intercept): scale fuel deficit by max_fuel and intercept stationary patrols"
```

---

### Task 3: Unchain Phase 1 Hunting, Fuel Reserve & Post-Intercept Continuation (`solver/flying_rendezvous.py`)

**Files:**
- Modify: `solver/flying_rendezvous.py:93-283`
- Modify: `tests/test_deep_system_audit_fixes.py`

**Interfaces:**
- Consumes: `plan_dynamic_intercepts` from `solver/dynamic_intercept_planner.py`.
- Produces: `plan_multi_flying_rendezvous(game_map, refuels, patrols, max_steps, all_collected_chains=None, current_day=1, match_days=1, max_stops_per_patrol=None, chain_radius=None) -> dict[int, list[AgentAction]]`

- [ ] **Step 1: Add test for multi-stop Phase 1 hunting beyond 2 hexes and post-refuel wait+continuation in `tests/test_deep_system_audit_fixes.py`**

```python
def test_phase1_hunts_beyond_radius_2_and_waits_for_midday_refuel():
    w, h = 16, 16
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots={
        4: UdonSpot(spot_id=0, cell_id=4, chain_id=0, max_stock=2, current_stock=2),
        9: UdonSpot(spot_id=1, cell_id=9, chain_id=1, max_stock=2, current_stock=2),
        14: UdonSpot(spot_id=2, cell_id=14, chain_id=2, max_stock=2, current_stock=2),
    })
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=40, max_fuel=40)
    plans = plan_multi_flying_rendezvous(game_map, [], [patrol], max_steps=40, current_day=1, match_days=1)
    targets = [a.target_cell_id for a in plans[0] if a.action_type == AgentActionType.MOVE]
    assert 4 in targets and 9 in targets and 14 in targets
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_deep_system_audit_fixes.py::test_phase1_hunts_beyond_radius_2_and_waits_for_midday_refuel -v`
Expected: FAIL because `chain_radius=2` stops after cell 4.

- [ ] **Step 3: Implement unchained hunting, fuel reserve, and post-intercept wait+continuation in `solver/flying_rendezvous.py`**

- Change `chain_radius: Optional[int] = None` in `hunt_spots_from`; only apply `if stops_count >= 1 and chain_radius is not None and d > chain_radius: continue`.
- On non-final days (`lookahead_on`), define `reserve_fuel = max(4, int(p.max_fuel * 0.35))` when `p.max_fuel >= 20` else `0`. When a candidate spot has `is_all_time == 0 and is_team == 0` (duplicate chain today), skip it if `curr_fuel - d < reserve_fuel` so patrols don't waste fuel on duplicate chains on Days `1..D-1`.
- Increase `top_k = 3` in A* candidate evaluation and deduct `best_steps * 50.0` (exact step cost instead of raw hex distance `d`) when picking the best candidate among `top_k`.
- In Section 3 (`Post-Intercept Continuation`):
  - Check any patrol where `end_fuel <= int(p.max_fuel * 0.65)` and `end_step + 2 <= max_steps`.
  - Find the earliest step `meet_step >= end_step` (`meet_step + 2 <= max_steps`) where a refuel car is at `end_cell`.
  - If found: if `meet_step > end_step`, append `AgentAction(AgentActionType.WAIT, wait_steps=meet_step - end_step)` to `all_agent_plans[p.agent_id]` so the patrol stays at `end_cell` until `meet_step`, then call `hunt_spots_from(p, end_cell, p.max_fuel, meet_step, visited_spots_this_day, stops_count, chain_radius=None)` and append `extra_actions`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest -q`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add solver/flying_rendezvous.py tests/test_deep_system_audit_fixes.py
git commit -m "feat(phase1): unchain multi-stop hunting, reserve fuel, and wait-then-continue on refuel"
```

---

### Task 4: Dynamic `max_fuel` Thresholds & Fuel Reserve in `CrossDayPositioner` (`solver/cross_day_positioner.py`)

**Files:**
- Modify: `solver/cross_day_positioner.py:248-329, 502-626`
- Modify: `tests/test_cross_day_positioner.py`

**Interfaces:**
- Produces: `CrossDayPositioner.extend_daily_plans(...)` with dynamic `low_fuel_limit = max(low_fuel_threshold, int(agent.max_fuel * 0.45))` for refuel rendezvous and `reserve_fuel = max(2, int(p_max_fuel * 0.40))` in `_plan_forward_staging`.

- [ ] **Step 1: Add test in `tests/test_cross_day_positioner.py` verifying forward staging preserves 40% fuel on large tanks**

```python
def test_forward_staging_preserves_fuel_reserve_on_large_tank():
    terrain = [TerrainType.PLAIN] * 256
    spots = {255: UdonSpot(spot_id=1, cell_id=255, chain_id=99, max_stock=3, current_stock=3)}
    game_map = GameMap(width=16, height=16, terrain_grid=terrain, spots=spots)
    # Patrol has 20/40 fuel and 30 rem_steps at cell 0; reserve should be 16 (40% of 40)
    p_term = AgentTerminalState(end_cell=0, rem_fuel=20, used_steps=10, rem_steps=30, visited_spots=set())
    moves = CrossDayPositioner._plan_forward_staging(game_map, p_term, {99}, max_fuel=40)
    # Each plain move costs 1 fuel -> at most 4 moves so rem_fuel >= 16
    assert 1 <= len(moves) <= 4
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_cross_day_positioner.py::test_forward_staging_preserves_fuel_reserve_on_large_tank -v`

- [ ] **Step 3: Implement dynamic reserve and multi-patrol refuel rendezvous in `solver/cross_day_positioner.py`**

- Update `_plan_forward_staging(game_map, p_term, next_day_chains, max_fuel: int = 12)`:
  - Compute `reserve_fuel = max(2, int(max_fuel * 0.40))` when `max_fuel >= 20` else `2`.
  - Require `p_term.rem_fuel > reserve_fuel` and stop adding moves when `(rem_fuel - cost.fuel) < reserve_fuel`.
- In `extend_daily_plans`:
  - Define per-agent low fuel threshold `low_limit(aid) = max(low_fuel_threshold, int(agents[aid].max_fuel * 0.45))`.
  - Use `low_limit(aid)` for `has_low_fuel_patrol` and `low_fuel_pids` in Priority 1 (`_plan_refuel_rendezvous`).
  - Pass `max_fuel=agents[pid].max_fuel` to `_plan_forward_staging`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest -q`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add solver/cross_day_positioner.py tests/test_cross_day_positioner.py
git commit -m "feat(positioner): preserve 40% fuel reserve in forward staging and scale refuel threshold"
```

---

### Task 5: Multi-Day Fuel Conservation, Multi-Restart Reheating & Priority Chain Mutation in Phase 2 SA (`solver/anytime_local_search.py`)

**Files:**
- Modify: `solver/anytime_local_search.py:245-505`
- Modify: `tests/test_anytime_local_search.py`

**Interfaces:**
- Produces: `AnytimeLocalSearchOptimizer(game_map, all_collected_chains, dist_matrix, t0_scale=None, seed=42, current_day=1, match_days=1)`

- [ ] **Step 1: Add test in `tests/test_anytime_local_search.py` verifying Phase 2 conserves fuel on non-final days vs duplicate-chain udons**

```python
def test_sa_conserves_fuel_on_non_final_day_against_duplicate_chains():
    import time
    w, h = 16, 16
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots={
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=1, max_stock=2, current_stock=2),
        15: UdonSpot(spot_id=1, cell_id=15, chain_id=1, max_stock=2, current_stock=2),  # same chain 1, far away
    })
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=20, max_fuel=40)
    base_plan = {0: [AgentAction(AgentActionType.MOVE, target_cell_id=1), AgentAction(AgentActionType.MOVE, target_cell_id=2)]}
    dm = precompute_distance_matrix(game_map, [0, 2, 15])
    # On Day 1 of 5, patrol has 20/40 fuel; visiting cell 2 takes 2 fuel (leaving 18 >= reserve 14).
    # Visiting cell 15 (duplicate chain 1) would burn 13 more fuel (leaving 5 < reserve 14) for 0 new chains.
    opt_d1 = AnytimeLocalSearchOptimizer(game_map, {1}, dm, current_day=1, match_days=5)
    res_d1 = opt_d1.optimize([patrol], base_plan, max_steps=40, deadline=time.perf_counter() + 0.05)
    assert res_d1 is None  # refuses to burn reserve fuel for duplicate chain on Day 1
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_anytime_local_search.py::test_sa_conserves_fuel_on_non_final_day_against_duplicate_chains -v`

- [ ] **Step 3: Implement multi-day fuel conservation, reheating, and chain-aware mutations in `solver/anytime_local_search.py`**

- Add `current_day: int = 1, match_days: int = 1` to `AnytimeLocalSearchOptimizer.__init__`.
- In `_anneal`:
  - Compute per-patrol reserve requirement on non-final days (`self.current_day < self.match_days`):
    `reserves = {p.agent_id: min(p.fuel // 2, int(p.max_fuel * 0.35)) if p.max_fuel >= 20 else 0 for p in patrols}` (and `0` for all patrols when `self.current_day >= self.match_days`).
  - When `any(reserves.values())`: a tour configuration `ts` also tracks `healthy = sum(1 for pid, t in ts.items() if fuels[pid] - evaluate_tour_cost(t, dm)[1] >= reserves[pid])` (or enforces `fuel <= fuels[pid] - reserves[pid]` once all reachable daily chains are covered). Specifically: in `energy(sc)` and acceptance, rank `(all_time_chains, daily_chains, healthy_patrols, udons, -steps)` so SA will gladly dip into reserve fuel to gain `+1` `all_time_chain` or `+1` `daily_chain`, but will NOT sacrifice `healthy_patrols` just to gain `+1` duplicate-chain `udon` on Days `1..D-1`!
  - In the final acceptance guard on Days `1..D-1`: if `exact_cand[:2] == exact_base[:2]` (same `all_time_chains` and `daily_chains`) and `cand_healthy < base_healthy`, reject the overwrite so we don't trade tomorrow's tank for duplicate udons today.
  - Add reheating: track `stag = 0`; when `stag >= 3500`, reset `cur = {pid: list(t) for pid, t in best.items()}`, `cur_score = best_score`, `cur_E = energy(best_score)`, `stag = 0`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest -q`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add solver/anytime_local_search.py tests/test_anytime_local_search.py
git commit -m "feat(phase2): conserve multi-day fuel reserve on non-final days and reheat SA"
```

---

### Task 6: Fix Phase 2 Watchdog Truncation & Orchestrator Integration (`solver/two_phase_orchestrator.py`)

**Files:**
- Modify: `solver/two_phase_orchestrator.py:112-214`
- Modify: `client.py:180-190`
- Modify: `tests/test_two_phase_fail_safe.py`

**Interfaces:**
- Produces: `TwoPhaseOrchestrator.run_phase_1(engine, max_stops_per_patrol=None)` (no default cap of 3) and `TwoPhaseOrchestrator.run_phase_2(...)` (immediate commit of `improved` before post-processing + adaptive `post_proc_reserve` + monotonicity check).

- [ ] **Step 1: Add regression test on `final_m1` in `tests/test_two_phase_fail_safe.py`**

```python
def test_phase2_does_not_drop_result_on_final_m1():
    import json, pathlib
    from core.wire import parse_config, build_agents
    from solver.fleet_role_allocator import allocate_fleet_roles
    from client import ProconClient
    from core.simulator import SimulationEngine

    cfg = json.loads(pathlib.Path("official/jp/maps/final_m1.json").read_text(encoding="utf-8"))
    gm, starts, params = parse_config(cfg)
    roles = allocate_fleet_roles(gm, dict(enumerate(starts)))
    kinds = [int(roles[i]) for i in range(len(starts))]
    client = ProconClient()
    client.engine = SimulationEngine(gm, build_agents(starts, kinds, params.fuel_limit), len(params.day_steps), params.day_steps)
    _, p1, m1 = client.compute_phase_1()
    _, p2, m2 = client.compute_phase_2(p1, time_budget_sec=0.5)
    final_chains = m2["chains_count"]
    assert final_chains >= 15, f"Expected >= 15 chains on final_m1 Day 1, got {final_chains}"
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_two_phase_fail_safe.py::test_phase2_does_not_drop_result_on_final_m1 -v`

- [ ] **Step 3: Implement in `solver/two_phase_orchestrator.py` and `client.py`**

- In `TwoPhaseOrchestrator.run_phase_1`:
  - Pass `max_stops_per_patrol=max_stops_per_patrol` directly (removing `3 if max_stops_per_patrol is None else max_stops_per_patrol`).
- In `TwoPhaseOrchestrator.run_phase_2`:
  - Pass `current_day=engine.current_day, match_days=engine.match_days` to `AnytimeLocalSearchOptimizer`.
  - Compute adaptive `post_proc_reserve`:
    ```python
    default_reserve = min(0.25, max(0.02, time_budget_sec * 0.25)) if time_budget_sec >= 0.08 else (0.015 if time_budget_sec >= 0.04 else 0.0)
    post_proc_reserve = max(default_reserve, post_proc_reserve_sec or 0.0)
    ```
  - Immediately upon `if improved is not None:`:
    ```python
    full_cand = dict(base_plan)
    full_cand.update(improved)
    improved_plan_container[0] = full_cand
    ```
  - Then run `plan_dynamic_intercepts` and `CrossDayPositioner.extend_daily_plans` and update `improved_plan_container[0] = extended` if `DailyGoalEvaluator.score(engine, extended) >= DailyGoalEvaluator.score(engine, full_cand)`.

- [ ] **Step 4: Run full test suite, official benchmark, and JP server E2E**

Run:
1. `python -m pytest -q`
2. `python tools/bench_official.py --out .bench/sp2_after.json`
3. `python tools/bench_paired.py .bench/official_baseline.json .bench/sp2_after.json`
4. `python tools/jp_e2e.py`

- [ ] **Step 5: Commit**

```bash
git add solver/two_phase_orchestrator.py client.py tests/test_two_phase_fail_safe.py .bench/sp2_after.json
git commit -m "feat(orchestrator): fix Phase 2 post-proc truncation and uncap Phase 1 stops"
```
