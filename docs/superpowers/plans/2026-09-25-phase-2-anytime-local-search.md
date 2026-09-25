# Phase 2 Anytime Local Search & 2-Opt Tour Optimization Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build and integrate the Phase 2 Anytime Local Search Engine (`solver/anytime_local_search.py`) into `TwoPhaseOrchestrator` to exploit the remaining ~1.6s idle CPU window, applying precomputed $O(1)$ distance cache, 2-Opt edge swaps, unvisited spot insertions, and cross-patrol load rebalancing with strict lexicographical monotonicity and zero TLE risk.

**Architecture:** A cooperative anytime optimization engine that runs on deep-copied fleet states in an isolated thread or inner loop. It precomputes an all-pairs distance matrix ($33 \times 33$) once at the start of the day in $< 8\text{ ms}$, performs thousands of $O(1)$ route mutation evaluations, yields the GIL every $\approx 1\text{ ms}$ via `time.sleep(0)`, halts within $\le 0.1\text{ ms}$ via direct timestamp check `time.perf_counter() >= deadline`, and publishes an improved plan atomically under a `threading.Lock()` for at most ONE final overwrite request at $t \approx \text{deadline}$.

**Tech Stack:** Python 3.12, Hexagonal odd-r pathfinding (A*/BFS), threading, dataclasses, pytest.

**Spec:** [`docs/superpowers/specs/2026-09-25-phase-2-anytime-local-search-design.md`](file:///C:/Users/Lenovo/Desktop/Procon-2026/docs/superpowers/specs/2026-09-25-phase-2-anytime-local-search-design.md)

## Global Constraints

- **Odd-r Hexagonal Coordinates:** All coordinates are `(x, y)` in odd-r layout; steps cost 1 fuel on `SMOOTH`, 2 fuel on `CONGESTED`, forbidden on `JAM` / `OBSTACLE`.
- **Intra-Day Static Road State Invariant:** Cell road states (`SMOOTH`, `CONGESTED`, `JAM`) are reported in the daily turn payload and remain strictly static and immutable throughout all steps of that single match day.
- **Node Set Size:** $K \le N_{\text{own\_patrols}} + N_{\text{udon\_spots}} \le 8 + 25 = 33$ nodes.
- **Lexicographical Monotonicity Priority:** $(\text{Chains}, \text{DailySum}, \text{Udons}, -\text{TotalSteps})$. An overwrite is only published if $\text{Score}(\text{Plan}_{cand}) >_{\text{lex}} \text{Score}(\text{Plan}_{base})$.
- **Anti-Flood Rate Limiting:** Exactly $\le 2$ HTTP POST submissions per day (1 Phase 1 Safety Lock + at most 1 Phase 2 Overwrite near deadline).
- **Zero-TLE Guarantee:** Direct inner loop check `time.perf_counter() >= deadline` on every iteration, exiting in $\le 0.1\text{ ms}$.
- **Baseline Test Suite:** All 109 existing tests must pass on every commit; target after Phase 2 is 115 tests passing 100%.

---

### Task 1: Precomputed Distance Matrix & PathEntry Dataclass

**Files:**
- Create: `solver/anytime_local_search.py`
- Create: `tests/test_anytime_local_search.py`

**Interfaces:**
- Consumes: `GameMap` from `core/map.py`, `find_shortest_path_a_star` from `solver/pathfinding.py`
- Produces:
  ```python
  @dataclass(frozen=True)
  class PathEntry:
      steps: int
      fuel: int
      path: List[int]

  def precompute_distance_matrix(
      game_map: GameMap,
      nodes: List[int],
  ) -> Dict[Tuple[int, int], PathEntry]: ...
  ```

- [ ] **Step 1: Write the failing test**
  Create `tests/test_anytime_local_search.py` with test `test_distance_matrix_precomputation`:
  - Build an 8x8 `GameMap` with some roads and 3 Udon spots.
  - Call `precompute_distance_matrix(game_map, nodes)`.
  - Assert entries for every pair $(u, v)$ exist.
  - Assert $(u, u)$ has `steps=0, fuel=0, path=[u]`.
  - Assert $(u, v)$ steps and fuel match direct `find_shortest_path_a_star`.

- [ ] **Step 2: Run it to make sure it fails**
  Run `python -m pytest tests/test_anytime_local_search.py` and confirm `ModuleNotFoundError: No module named 'solver.anytime_local_search'`.

- [ ] **Step 3: Implement minimal code to make test pass**
  In `solver/anytime_local_search.py`:
  - Define `PathEntry` dataclass.
  - Implement `precompute_distance_matrix`: loop through each source node $u \in nodes$, run BFS / A* to all target nodes $v \in nodes$, store `PathEntry(steps=len(path)-1, fuel=fuel_cost, path=path)`.

- [ ] **Step 4: Run the tests and make sure they pass**
  Run `python -m pytest tests/test_anytime_local_search.py` and confirm `test_distance_matrix_precomputation` passes.

- [ ] **Step 5: Commit**
  `git add solver/anytime_local_search.py tests/test_anytime_local_search.py; git commit -m "feat(solver): implement precomputed all-pairs distance matrix cache"`

---

### Task 2: Tour Representation, Route Reconstruction & Strict Monotonicity Gate

**Files:**
- Modify: `solver/anytime_local_search.py`
- Modify: `tests/test_anytime_local_search.py`

**Interfaces:**
- Consumes: `PathEntry`, `GameMap`, `AgentAction`, `AgentActionType`, `AgentState`, `dist_matrix`
- Produces:
  ```python
  def evaluate_tour_cost(
      tour: List[int],
      dist_matrix: Dict[Tuple[int, int], PathEntry],
  ) -> Tuple[int, int]: ...  # (total_steps, total_fuel)

  def reconstruct_plan_from_tour(
      agent_id: int,
      tour: List[int],
      dist_matrix: Dict[Tuple[int, int], PathEntry],
      game_map: GameMap,
      max_steps: int,
  ) -> List[AgentAction]: ...

  def evaluate_team_score(
      plans: Dict[int, List[AgentAction]],
      patrols: List[AgentState],
      game_map: GameMap,
      all_collected_chains: Set[int],
  ) -> Tuple[int, int, int, int]: ...  # (chains, daily_sum, udons, -total_steps)

  def is_strictly_better_score(
      cand_score: Tuple[int, int, int, int],
      base_score: Tuple[int, int, int, int],
  ) -> bool: ...
  ```

- [ ] **Step 1: Write the failing test**
  In `tests/test_anytime_local_search.py`, add `test_strict_monotonicity`:
  - Test `is_strictly_better_score`:
    - `(5, 7, 12, -40) > (4, 10, 20, -10)` -> True (higher chains dominates).
    - `(5, 8, 12, -40) > (5, 7, 20, -10)` -> True (higher daily_sum dominates).
    - `(5, 7, 13, -40) > (5, 7, 12, -10)` -> True (higher udons dominates).
    - `(5, 7, 12, -35) > (5, 7, 12, -40)` -> True (fewer steps dominates).
    - `(5, 7, 11, -20) > (5, 7, 12, -40)` -> False (buggy mutation that saved 20 steps but dropped 1 udon is strictly rejected!).
  - Test `evaluate_tour_cost` and `reconstruct_plan_from_tour`.

- [ ] **Step 2: Run it to make sure it fails**
  Run `python -m pytest tests/test_anytime_local_search.py -k test_strict_monotonicity` and confirm failure.

- [ ] **Step 3: Implement minimal code to make test pass**
  In `solver/anytime_local_search.py`:
  - Implement `evaluate_tour_cost`: sums steps and fuel from `dist_matrix[(tour[i], tour[i+1])]`.
  - Implement `reconstruct_plan_from_tour`: concatenates paths between consecutive tour nodes, converts moves into `AgentAction(MOVE, cell_id)`, and appends `AgentAction(COLLECT)` at each spot cell if steps remain.
  - Implement `evaluate_team_score`: simulates movements, tracks visited spot chains, daily chain sum, harvested udon count, and total step count.
  - Implement `is_strictly_better_score(cand, base)`: returns `cand > base` using Python's standard tuple lexicographical comparison.

- [ ] **Step 4: Run the tests and make sure they pass**
  Run `python -m pytest tests/test_anytime_local_search.py` and confirm all tests pass.

- [ ] **Step 5: Commit**
  `git add solver/anytime_local_search.py tests/test_anytime_local_search.py; git commit -m "feat(solver): add tour reconstruction and strict lexicographical monotonicity gate"`

---

### Task 3: Local Search Operators (Spot Insertion, 2-Opt Swap, Cross-Patrol Rebalance)

**Files:**
- Modify: `solver/anytime_local_search.py`
- Modify: `tests/test_anytime_local_search.py`

**Interfaces:**
- Consumes: Tours `Dict[int, List[int]]`, `dist_matrix`, `GameMap`, `all_collected_chains`
- Produces:
  ```python
  def try_insert_spot(
      tour: List[int],
      spot_cell: int,
      dist_matrix: Dict[Tuple[int, int], PathEntry],
      max_steps: int,
      max_fuel: int = 12,
  ) -> Optional[List[int]]: ...

  def try_two_opt_swap(
      tour: List[int],
      dist_matrix: Dict[Tuple[int, int], PathEntry],
      max_fuel: int = 12,
  ) -> Optional[List[int]]: ...

  def try_cross_patrol_rebalance(
      tours: Dict[int, List[int]],
      dist_matrix: Dict[Tuple[int, int], PathEntry],
      max_steps: int,
      max_fuel: int = 12,
  ) -> Optional[Tuple[int, int, List[int], List[int]]]: ...
  ```

- [ ] **Step 1: Write the failing tests**
  In `tests/test_anytime_local_search.py`, add:
  1. `test_spot_insertion_captures_unvisited_chain`: Given a tour $[S_0, S_1]$ with remaining steps, inserting spot $S_{new}$ produces valid tour $[S_0, S_{new}, S_1]$ within step/fuel limits.
  2. `test_two_opt_swap_untangles_zigzag`: Given a zigzag tour $[S_0, S_1, S_2, S_3]$ with crossing edges, 2-opt untangles it and produces a tour with strictly lower step cost.
  3. `test_cross_patrol_rebalance_validity`: Given patrol $P_A$ with 3 spots and patrol $P_B$ with 0 spots, rebalancing relocates a spot to $P_B$ while satisfying fuel and step limits for both.

- [ ] **Step 2: Run them to make sure they fail**
  Run `python -m pytest tests/test_anytime_local_search.py -k "test_spot_insertion or test_two_opt or test_cross_patrol"` and confirm failures.

- [ ] **Step 3: Implement minimal code to make tests pass**
  In `solver/anytime_local_search.py`:
  - `try_insert_spot`: tests all possible insertion indices $1 \le k \le len(tour)$, uses $O(1)$ distance lookups to compute delta steps and delta fuel; returns best insertion if $\le max\_steps$ and $\le max\_fuel$.
  - `try_two_opt_swap`: iterates through all pairs $1 \le i < j < len(tour)$, reverses sub-tour $tour[i:j+1]$, checks if new steps $<$ old steps and new fuel $\le max\_fuel$; returns improved tour.
  - `try_cross_patrol_rebalance`: identifies busy patrol $P_{busy}$ and idle patrol $P_{idle}$, tries moving each spot from $P_{busy}$ into $P_{idle}$'s tour; returns `(busy_id, idle_id, new_busy_tour, new_idle_tour)` if valid.

- [ ] **Step 4: Run the tests and make sure they pass**
  Run `python -m pytest tests/test_anytime_local_search.py` and confirm all 5 unit tests pass.

- [ ] **Step 5: Commit**
  `git add solver/anytime_local_search.py tests/test_anytime_local_search.py; git commit -m "feat(solver): implement spot insertion, 2-opt swap, and cross-patrol rebalance operators"`

---

### Task 4: Anytime Optimization Engine Loop & Time-Paced GIL Yielding

**Files:**
- Modify: `solver/anytime_local_search.py`
- Modify: `tests/test_anytime_local_search.py`

**Interfaces:**
- Consumes: `patrols: List[AgentState]`, `base_plans: Dict[int, List[AgentAction]]`, `max_steps: int`, `deadline: float`, `stop_event: threading.Event`
- Produces:
  ```python
  class AnytimeLocalSearchOptimizer:
      def __init__(
          self,
          game_map: GameMap,
          all_collected_chains: Set[int],
          dist_matrix: Dict[Tuple[int, int], PathEntry],
      ): ...

      def optimize(
          self,
          patrols: List[AgentState],
          base_plans: Dict[int, List[AgentAction]],
          max_steps: int,
          deadline: float,
          stop_event: threading.Event,
      ) -> Optional[Dict[int, List[AgentAction]]]: ...
  ```

- [ ] **Step 1: Write the failing test**
  In `tests/test_anytime_local_search.py`, add `test_watchdog_cooperative_cutoff_real_latency`:
  - Set `deadline = time.perf_counter() + 0.05` (50ms).
  - Call `optimizer.optimize(...)` with a deep-copied game state.
  - Record `exit_time = time.perf_counter()`.
  - Assert `exit_time - deadline < 0.005` (exits within $\le 5\text{ ms}$ of deadline).
  - Assert result is either `None` or strictly better than `base_plans`.

- [ ] **Step 2: Run it to make sure it fails**
  Run `python -m pytest tests/test_anytime_local_search.py -k test_watchdog_cooperative_cutoff_real_latency` and confirm failure.

- [ ] **Step 3: Implement minimal code to make test pass**
  In `solver/anytime_local_search.py`:
  - Implement `AnytimeLocalSearchOptimizer`:
    - Deep-copies input patrols and plans.
    - Extracts initial tours from `base_plans`.
    - Inner loop:
      - Direct guard: `if time.perf_counter() >= deadline or stop_event.is_set(): break`.
      - Time-paced GIL yield: `if time.perf_counter() - last_yield >= 0.001: time.sleep(0); last_yield = time.perf_counter()`.
      - Randomly/heuristically selects an operator (Insertion, 2-Opt, Rebalance).
      - If an operator finds a valid mutation, reconstruct candidate plans.
      - Calls `_publish_if_strictly_better`: if candidate strictly beats base score, update `best_plan` and `best_score`.
    - Returns `best_plan` if strictly better than base plan, else `None`.

- [ ] **Step 4: Run the tests and make sure they pass**
  Run `python -m pytest tests/test_anytime_local_search.py` and confirm all 6 unit tests pass.

- [ ] **Step 5: Commit**
  `git add solver/anytime_local_search.py tests/test_anytime_local_search.py; git commit -m "feat(solver): complete AnytimeLocalSearchOptimizer with direct cutoff and GIL yielding"`

---

### Task 5: TwoPhaseOrchestrator Integration & Rate-Limited Overwrite Egress

**Files:**
- Modify: `solver/two_phase_orchestrator.py`
- Modify: `tests/test_two_phase_fail_safe.py`

**Interfaces:**
- Consumes: `AnytimeLocalSearchOptimizer`, `precompute_distance_matrix`
- Produces: Seamless Phase 2 anytime local search in `TwoPhaseOrchestrator.run_phase_2`

- [ ] **Step 1: Write the failing test**
  In `tests/test_two_phase_fail_safe.py`, add `test_two_phase_orchestrator_runs_anytime_local_search`:
  - Run `orchestrator.run_phase_1(engine)` to get `base_plan`.
  - Run `orchestrator.run_phase_2(engine, time_budget_sec=0.1, base_plan=base_plan)`.
  - Assert that Phase 2 returns either `None` or a valid plan with $\text{Score} \ge \text{Score}_{base}$.
  - Assert no exceptions and clean shutdown within 105ms.

- [ ] **Step 2: Run it to make sure it fails**
  Run `python -m pytest tests/test_two_phase_fail_safe.py -k test_two_phase_orchestrator_runs_anytime_local_search` and confirm failure.

- [ ] **Step 3: Implement minimal code to make test pass**
  In `solver/two_phase_orchestrator.py`:
  - Precompute distance matrix on the static daily map:
    ```python
    nodes = [p.current_cell for p in patrols] + list(engine.game_map.spots.keys())
    dist_matrix = precompute_distance_matrix(engine.game_map, nodes)
    ```
  - Instantiate `AnytimeLocalSearchOptimizer(engine.game_map, engine.all_collected_chains, dist_matrix)`.
  - Set `deadline = time.perf_counter() + time_budget_sec`.
  - Launch optimizer in `worker_thread` with `stop_event` and `deadline`.
  - When `deadline` is reached, join thread with timeout $0.02\text{s}$ and return `improved_plan_container[0]`.

- [ ] **Step 4: Run the full test suite and make sure all 115 tests pass**
  Run `python -m pytest` and confirm:
  - All 109 legacy tests PASS.
  - All 6 new unit tests PASS.
  - Total: **115 passed 100%**.

- [ ] **Step 5: Commit**
  `git add solver/two_phase_orchestrator.py tests/test_two_phase_fail_safe.py; git commit -m "feat(orchestrator): integrate AnytimeLocalSearchOptimizer into Phase 2 execution"`

---

### Task 6: 100-Seed Tournament Benchmark & Performance Regression Verification

**Files:**
- Benchmark execution: `tools/simulate_tournament.py`

- [ ] **Step 1: Run 100-seed benchmark**
  Run: `python tools/simulate_tournament.py --seeds 100`
  Verify:
  - Win rate $\ge 98.0\%$.
  - Total unique chains harvested $\ge 5.60 / 6.0$.
  - Zero TLE occurrences across all 100 seeds.
  - Zero invalid action errors.

- [ ] **Step 2: Document benchmark results and commit**
  Commit benchmark logs and results.
