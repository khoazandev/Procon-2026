# Architectural Design: Phase 2 Anytime Local Search & 2-Opt Tour Optimization

**Date:** 2026-09-25  
**Topic:** Real-Time Tour Optimization in Phase 2 Cooperative Daemon Thread  
**Target File:** `solver/anytime_local_search.py`  
**Integration Target:** `solver/two_phase_orchestrator.py` & `client.py`  
**Test Suite:** `tests/test_anytime_local_search.py`  
**Verified Repository Baseline:** 109 passing tests (Milestone 1, 2, 3.1, 3.2) $\to$ Target: 115 passing tests

---

## 1. Executive Summary & Problem Context

In NAPROCK 18th International Programming Contest / KOSEN Procon 2026 HEXUDON, the contest server allows up to **2.0 seconds (2,000 ms)** per competition day for an AI agent to calculate and submit its daily fleet actions (`POST /matches/{id}/plan`). Furthermore, the server allows **plan overwrites** during this window, provided the client does not flood the server.

Currently, our system features a **Two-Phase Architecture**:
- **Phase 1 (Safety Lock):** Produces a valid, high-performing Hungarian MCMF VRP + Spatio-Temporal Intercept plan in **$\approx 50 - 70\text{ ms}$**, immediately locking in an accepted turn to guarantee zero risk of Time Limit Exceeded (TLE).
- **Phase 2 (Current Gap):** From $70\text{ ms}$ until the $2,000\text{ ms}$ deadline, there is an idle time window of **$\approx 1.6 - 1.9\text{ seconds}$** during which the CPU is unused.

This design specifies the **Phase 2 Anytime Local Search Engine** (`solver/anytime_local_search.py`), a cooperative anytime optimization engine that continuously refines the Phase 1 base plan during the remaining time window. It precomputes an all-pairs distance matrix, applies **2-Opt Edge Swaps**, **Unvisited Spot Insertions**, and **Cross-Patrol Load Rebalancing** in memory, and submits strictly at most **ONE single overwrite request** before the deadline if a strictly superior plan is found.

---

## 2. Architectural Blueprint & Component Overview

```
                      Match Turn Started (Day D, Step Budget S)
                                        │
                                        ▼
                  ┌───────────────────────────────────────────┐
                  │ Phase 1: Hungarian MCMF VRP + Intercept   │
                  │   - Fast execution: < 70 ms               │
                  │   - Egress: Submit Safety Lock to Server  │
                  │   - Records RTT_sample, updates RTT_EMA   │
                  └─────────────────────┬─────────────────────┘
                                        │
                                        ▼
                  ┌───────────────────────────────────────────┐
                  │ Compute Canonical Time Budget & Deadline  │
                  │   - TimeBudgetSec = 2.0 - (RTT + Buffer)  │
                  │   - Precompute All-Pairs Distance Matrix  │
                  │   - Deepcopy state for thread isolation   │
                  └─────────────────────┬─────────────────────┘
                                        │
                                        ▼
                  ┌───────────────────────────────────────────┐
                  │ Launch Anytime Local Search Loop          │
                  │   - Inner loop checks: perf_counter() < DL│
                  │   - Operators: 2-Opt, Insertion, Rebalance│
                  │   - Memory-only atomic best-so-far update │
                  └─────────────────────┬─────────────────────┘
                                        │
                                        ▼
        ┌───────────────────────────────────────────────────────────────┐
        │ Final Egress Decision Gate (At Cutoff - Strictly <= 1 Overwrite):│
        │   - If improved_plan found: SUBMIT SINGLE OVERWRITE REQUEST   │
        │   - Else: MAINTAIN PHASE 1 BASE PLAN (Zero Extra Request)     │
        └───────────────────────────────────────────────────────────────┘
```

---

## 3. Canonical Time Budgeting, RTT & Server Rate-Limiting Policy

### 3.1. Single Canonical Time Budget Formula
To eliminate any ambiguity across modules, the Phase 2 time budget is calculated via a single canonical formula:
$$\text{TimeBudgetSec} = \max\left(0.0, \text{server\_timeout\_sec} - \frac{\text{RTT}_{\text{EMA}} + \text{SafetyBufferMs}}{1000.0}\right)$$

Where:
- `server_timeout_sec`: Configurable, defaults to $2.0\text{ s}$ ($2000.0\text{ ms}$).
- `SafetyBufferMs`: Safety margin for socket transmission and OS scheduling, fixed at $300.0\text{ ms}$.
- `initial_rtt_prior_ms`: Day 1 conservative cold-start prior, fixed at $100.0\text{ ms}$ (defined in `core/time_budget.py`).
- **Day 1 Canonical Budget:**
  $$\text{TimeBudgetSec} = 2.0 - \frac{100.0 + 300.0}{1000.0} = 1.60\text{ seconds}$$

### 3.2. Dynamic RTT EMA Updating & Underestimation Prevention
1. **Measurement:** When the server returns HTTP 200 for Phase 1 submission at timestamp $t_{resp}$, sample RTT is:
   $$\text{RTT}_{\text{sample}} = (t_{resp} - t_{send}) \times 1000.0\text{ ms}$$
2. **Exponential Smoothing:** Updated with smoothing factor $\alpha = 0.3$:
   $$\text{RTT}_{\text{EMA}} \leftarrow 0.7 \cdot \text{RTT}_{\text{EMA}} + 0.3 \cdot \text{RTT}_{\text{sample}}$$
3. **Conservative Clamping:**
   $$\text{RTT}_{\text{EMA}} \ge 50.0\text{ ms}$$
   If network latency spikes, $\text{TimeBudgetSec}$ automatically shrinks, guaranteeing the overwrite is never dispatched late.

### 3.3. Strict Server Rate-Limiting & Anti-Flood Protocol
- **Strictly At Most 2 Server Submissions Per Day:**
  - **Submission 1 (Safety Lock):** Dispatched immediately after Phase 1 finishes ($t \approx 0.05\text{s}$).
  - **Submission 2 (Optional Overwrite):** Dispatched **exactly once** at the end of the Phase 2 search window ($t \approx \text{deadline}$). Note that $\text{SafetyBufferMs}$ is already deducted when computing $\text{TimeBudgetSec}$ and setting the search deadline, so dispatch triggers directly when the search window reaches `deadline`. This ensures the remaining safety buffer is purely reserved for network transmission and OS scheduling without being double-deducted.
- **Zero In-Loop Submissions:** The anytime worker loop operates **purely in-memory**. It updates an internal `best_so_far` plan without firing any network requests. Only when the search terminates does the client send at most one final overwrite.

---

## 4. GIL Immunity, Thread Isolation & Precomputed Distance Matrix

### 4.1. GIL-Immune Cooperative Search Loop
To eliminate Python GIL contention and guarantee instantaneous responsiveness:
1. **Direct Timestamp Guard:** The inner search loop checks `time.perf_counter() >= deadline` directly on **every single iteration**. It does not rely on cross-thread timer interrupts to break the loop.
2. **Time-Paced GIL Yielding:** In addition to iteration counters, the worker tracks elapsed time and calls `time.sleep(0)` every $\approx 1.0\text{ ms}$ (`perf_counter() - last_yield >= 0.001` or every 100 iterations), ensuring the main thread and socket I/O handlers are never starved regardless of tour complexity.
3. **Sub-millisecond Exit:** Because each iteration executes $O(1)$ table lookups (see 4.2), an iteration takes $< 0.01\text{ ms}$, ensuring the loop breaks within $\le 0.1\text{ ms}$ of reaching the deadline.

### 4.2. Precomputed All-Pairs Distance & Path Matrix ($O(1)$ Evaluation)
Calling `find_shortest_path_a_star` repeatedly during 2,000 iterations would cost tens of thousands of A* calls. Instead, the engine precomputes all pairwise shortest paths once before launching the loop:
- **Intra-Day Static Road State Invariant:** Per NAPROCK official rules, cell road states (`SMOOTH`, `CONGESTED`, `JAM`) are reported in the daily match turn payload and **remain strictly static and immutable throughout all steps of that single match day** (road states only update overnight between match days based on cumulative traffic volume). Therefore, precomputing the distance matrix once at the start of Day $D$ provides 100% exact ground-truth step and fuel costs for all intra-day route mutations.
- **Node Set:** All active fleet patrol starting cells $\cup$ all active Udon spot cells ($K \le N_{\text{own\_patrols}} + N_{\text{udon\_spots}} \le 8 + 25 = 33$ nodes, where $N_{\text{own\_patrols}}$ is our team's active fleet size).
- **Matrix Dimensions:** $33 \times 33 = 1089$ entries.
- **Precomputation Cost:** $\le 8\text{ ms}$ on $32\times 32$ maps.
- **Data Stored per Entry $(u, v)$:**
  ```python
  @dataclass(frozen=True)
  class PathEntry:
      steps: int
      fuel: int
      path: List[int]
  ```
- **Lookup Complexity:** During 2-Opt and spot insertion, calculating path steps and fuel costs is an instant $O(1)$ dictionary lookup.

### 4.3. Deep Copy & Thread Isolation
- The worker thread operates on an isolated deep-copy of the game state:
  `worker_patrols = copy.deepcopy(patrols)`
  `worker_plans = copy.deepcopy(base_plans)`
- The shared container `improved_plan_holder = [None]` is updated under a `threading.Lock()`.
- The main thread only reads the published plan when the worker finishes, preventing torn reads.

---

## 5. Detailed Subsystem Specifications

### 5.1. Anytime Local Search Engine (`solver/anytime_local_search.py`)

```python
class AnytimeLocalSearchOptimizer:
    def __init__(
        self,
        game_map: GameMap,
        all_collected_chains: Set[int],
        dist_matrix: Dict[Tuple[int, int], PathEntry],
    ):
        self.game_map = game_map
        self.all_collected_chains = all_collected_chains
        self.dist_matrix = dist_matrix

    def optimize(
        self,
        patrols: List[AgentState],
        base_plans: Dict[int, List[AgentAction]],
        max_steps: int,
        deadline: float,
        stop_event: threading.Event,
    ) -> Optional[Dict[int, List[AgentAction]]]:
        ...
```

### 5.2. Tour Representation
Each patrol's itinerary is represented as:
$$\text{Tour} = [S_0, S_1, ..., S_m]$$
Where $S_0$ is the patrol's starting cell, and $S_1, ..., S_m$ are visited Udon spot cells.
Total steps: $\sum_{k=0}^{m-1} \text{dist\_matrix}[S_k, S_{k+1}].steps$  
Total fuel: $\sum_{k=0}^{m-1} \text{dist\_matrix}[S_k, S_{k+1}].fuel$

### 5.3. Three Local Search Operators

#### Operator 1: Unvisited Spot Insertion (`try_insert_spot`)
- Candidates: Spots with `current_stock > 0` not yet in the team's tours.
- Priority:
  1. $is\_all\_time\_new$ ($+10,000$)
  2. $is\_daily\_new$ ($+3,000$)
  3. $stock$ ($+50$)
- Test insertion into Patrol $P$'s tour at position $k$:
  - Extra steps: $\text{dist}(S_{k-1}, S_{new}) + \text{dist}(S_{new}, S_k) - \text{dist}(S_{k-1}, S_k)$
  - Extra fuel: $\text{fuel}(S_{k-1}, S_{new}) + \text{fuel}(S_{new}, S_k) - \text{fuel}(S_{k-1}, S_k)$
  - Accept if new total steps $\le max\_steps$ and new total fuel $\le 12$.

#### Operator 2: 2-Opt Edge Swap (`try_two_opt_swap`)
- For a tour with $\ge 3$ spots $[S_0, S_1, ..., S_m]$:
- Choose $1 \le i < j \le m$.
- Reverse sub-tour between $i$ and $j$.
- Calculate new steps via $O(1)$ matrix lookup.
- If new steps $<$ current steps and fuel $\le 12$, accept immediately.

#### Operator 3: Cross-Patrol Load Rebalancing (`try_cross_patrol_rebalance`)
- Transfer a spot $S_{target}$ from overloaded patrol $P_A$ to underloaded patrol $P_B$.
- Constraints:
  1. $P_B$ has capacity: $P_B.\text{steps} + \text{insert\_cost}(P_B, S_{target}) \le max\_steps$.
  2. $P_B$ fuel: $P_B.\text{fuel} + \text{insert\_fuel}(P_B, S_{target}) \le 12$.
  3. Net team score $(\text{Chains}, \text{DailySum}, \text{Udons}, -\text{TotalSteps})$ strictly increases.

### 5.4. Global Plan Acceptance Criterion & Strict Monotonicity Gate (`_publish_if_strictly_better`)
Even if individual operators accept candidate route mutations locally, the engine enforces a **global monotonic egress gate** before publishing the candidate plan to `improved_plan_holder`:

$$\text{TeamScore}(\text{Plan}) = \left(\text{Chains}(\text{Plan}), \text{DailySum}(\text{Plan}), \text{Udons}(\text{Plan}), -\text{TotalSteps}(\text{Plan})\right)$$

The method `_publish_if_strictly_better(candidate_plans: Dict[int, List[AgentAction]], base_plans: Dict[int, List[AgentAction]]) -> bool` executes:
1. Evaluates team outcome of `candidate_plans` against `base_plans` using the canonical NAPROCK lexicographical tuple.
2. Compares lexicographically:
   $$\text{TeamScore}(\text{Plan}_{\text{cand}}) >_{\text{lex}} \text{TeamScore}(\text{Plan}_{\text{base}})$$
   - Priority 1: More unique all-time chains ($\text{Chains}_{\text{cand}} > \text{Chains}_{\text{base}}$).
   - Priority 2: Higher daily chain sum ($\text{DailySum}_{\text{cand}} > \text{DailySum}_{\text{base}}$).
   - Priority 3: Higher total udons harvested ($\text{Udons}_{\text{cand}} > \text{Udons}_{\text{base}}$).
   - Priority 4: Lower total steps consumed ($-\text{Steps}_{\text{cand}} > -\text{Steps}_{\text{base}}$, i.e., $\text{Steps}_{\text{cand}} < \text{Steps}_{\text{base}}$).
3. **Publication Guarantee:**
   - If $\text{TeamScore}(\text{Plan}_{\text{cand}}) >_{\text{lex}} \text{TeamScore}(\text{Plan}_{\text{base}})$, `improved_plan_holder` is atomically updated under `threading.Lock()`.
   - Otherwise, `improved_plan_holder` remains `None`, and the orchestrator maintains the Phase 1 base plan without dispatching an overwrite.
   - Any theoretical mutation that saves steps but inadvertently drops an Udon is strictly rejected by the higher precedence of `Udons` over $-\text{Steps}$.

---

## 6. Verification & Testing Strategy

### 6.1. Unit Tests (`tests/test_anytime_local_search.py`)
1. `test_distance_matrix_precomputation`: Verifies $O(1)$ lookup table accuracy matches A*.
2. `test_spot_insertion_captures_unvisited_chain`: Verifies Operator 1 inserts an unvisited spot into route.
3. `test_two_opt_swap_untangles_zigzag`: Verifies Operator 2 reduces step cost on crossing routes.
4. `test_cross_patrol_rebalance_validity`: Verifies Operator 3 transfers spot without violating fuel limits.
5. `test_strict_monotonicity`: Verifies candidate mutations decreasing score are rejected.
6. `test_watchdog_cooperative_cutoff_real_latency`: Measures empirical exit latency from deadline trigger ($\le 5\text{ ms}$).

### 6.2. Test Suite Lineage & Regression Verification
- **Verified Test Count History:**
  - Initial baseline: 78 tests.
  - Fail-safe time-budgeting: +15 tests (93 tests).
  - Cross-day positioning: +10 tests (103 tests).
  - Team-aware MCMF: +2 tests (105 tests).
  - Dynamic mid-day intercept: +4 tests (109 tests).
  - **Phase 2 Anytime Local Search: +6 tests $\to$ Target: 115 tests passing 100%.**
- **100-Seed Benchmark Verification:** Run `python tools/benchmark_100_seeds.py` to confirm $\ge 98\%$ win rate and verify higher average Udon harvesting.
