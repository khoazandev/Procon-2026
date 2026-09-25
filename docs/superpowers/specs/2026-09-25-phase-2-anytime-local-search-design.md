# Architectural Design: Phase 2 Anytime Local Search & 2-Opt Tour Optimization

**Date:** 2026-09-25  
**Topic:** Real-Time Tour Optimization in Phase 2 Cooperative Daemon Thread  
**Target File:** `solver/anytime_local_search.py`  
**Integration Target:** `solver/two_phase_orchestrator.py` & `client.py`  
**Test Suite:** `tests/test_anytime_local_search.py`

---

## 1. Executive Summary & Problem Context

In NAPROCK 18th International Programming Contest / KOSEN Procon 2026 HEXUDON, the contest server allows up to **2.0 seconds (2,000 ms)** per competition day for an AI agent to calculate and submit its daily fleet actions (`POST /matches/{id}/plan`). Furthermore, the server allows **plan overwrites** during this window, provided the client does not flood the server.

Currently, our system features a **Two-Phase Architecture**:
- **Phase 1 (Safety Lock):** Produces a valid, high-performing Hungarian MCMF VRP + Spatio-Temporal Intercept plan in **$\approx 50 - 70\text{ ms}$**, immediately locking in an accepted turn to guarantee zero risk of Time Limit Exceeded (TLE).
- **Phase 2 (Current Gap):** From $70\text{ ms}$ until the $2,000\text{ ms}$ deadline, there is an idle time window of **$\approx 1.8 - 1.9\text{ seconds}$** during which the CPU is unused.

This design specifies the **Phase 2 Anytime Local Search Engine** (`solver/anytime_local_search.py`), a cooperative anytime optimization engine that continuously refines the Phase 1 base plan during the remaining 1.8 seconds. It iteratively applies **2-Opt Edge Swaps**, **Unvisited Spot Insertions**, and **Cross-Patrol Load Rebalancing** to discover strictly superior tours (higher unique chains and extra Udon bowls) and submits a superior overwrite plan before the deadline.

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
                  └─────────────────────┬─────────────────────┘
                                        │
                                        ▼
                  ┌───────────────────────────────────────────┐
                  │ Launch Phase 2 Anytime Local Search       │
                  │   - Spawns background worker thread       │
                  │   - Bounded by Cooperative WatchdogTimer  │
                  │   - Budget: min(1.8s, ServerTimeout - RTT)│
                  └─────────────────────┬─────────────────────┘
                                        │
                    ┌───────────────────┴───────────────────┐
                    ▼                                       ▼
    ┌───────────────────────────────┐       ┌───────────────────────────────┐
    │     WatchdogTimer (Main)      │       │     Anytime Worker Loop       │
    │  - Counts down to deadline    │       │  1. Spot Insertion Heuristic  │
    │  - Fires stop_event at cutoff │       │  2. 2-Opt Edge Swap           │
    │                               │       │  3. Cross-Patrol Rebalance    │
    │                               │       │  4. Monotonic Evaluation Gate │
    └───────────────┬───────────────┘       └───────────────┬───────────────┘
                    │                                       │
                    │               stop_event.set()        │
                    ├───────────────────────────────────────┤
                    │                                       │
                    ▼                                       ▼
        ┌───────────────────────────────────────────────────────────────┐
        │ Egress Decision Gate:                                         │
        │   - If improved_plan found: SUBMIT OVERWRITE PLAN             │
        │   - Else: MAINTAIN PHASE 1 BASE PLAN (Zero Risk)              │
        └───────────────────────────────────────────────────────────────┘
```

---

## 3. Detailed Subsystem Specifications

### 3.1. Anytime Local Search Engine (`solver/anytime_local_search.py`)

The class `AnytimeLocalSearchOptimizer` encapsulates the anytime local search loop.

```python
class AnytimeLocalSearchOptimizer:
    def __init__(self, game_map: GameMap, all_collected_chains: Set[int]):
        self.game_map = game_map
        self.all_collected_chains = all_collected_chains

    def optimize(
        self,
        patrols: List[AgentState],
        base_plans: Dict[int, List[AgentAction]],
        max_steps: int,
        stop_event: threading.Event,
        max_iterations: int = 2000,
    ) -> Optional[Dict[int, List[AgentAction]]]:
        ...
```

#### Core Data Structure: Patrol Tour Model
Rather than mutating raw `AgentAction` arrays directly, the optimizer abstracts each patrol's route into a sequence of visited spots:
- `Tour = [spot_id_1, spot_id_2, ..., spot_id_k]`
- Route reconstruction: A helper converts `Tour` back into deterministic shortest-path `List[AgentAction]` using `find_shortest_path_a_star`, respecting origin-cell terrain costs and patrol fuel limits (12).

### 3.2. Three Local Search Neighborhood Operators

#### Operator 1: Unvisited Spot Insertion (`try_insert_spot`)
- **Objective:** Harvest additional Udon bowls and capture unvisited franchise chains without adding extra days.
- **Mechanism:**
  1. Identify candidate spots with `current_stock > 0` not yet in the team's current daily plan.
  2. Prioritize candidate spots by:
     - Priority 1: Uncollected all-time franchise chains (`chain_id not in all_collected_chains`).
     - Priority 2: Uncollected daily chains (`chain_id not in daily_chains`).
     - Priority 3: Spots with highest remaining stock.
  3. For each patrol $P$ and each insertion position $i$ in its tour:
     - Check feasibility: Path step cost $\le$ remaining steps, fuel cost $\le$ available fuel.
     - If feasible, calculate delta score. Accept insertion if delta score is positive.

#### Operator 2: 2-Opt Edge Swap (`try_two_opt_swap`)
- **Objective:** Eliminate path crossings and detours within a single patrol's tour, freeing up steps and fuel.
- **Mechanism:**
  1. For a patrol tour with $\ge 3$ spots $[S_0, S_1, ..., S_n]$:
  2. Select indices $i < j$. Reverse the sub-tour between $i$ and $j$:
     $$[S_0, ..., S_i, S_j, S_{j-1}, ..., S_{i+1}, S_{j+1}, ..., S_n]$$
  3. Recompute path steps. If the reversed sub-tour reduces total step cost while remaining fuel-valid, accept the 2-Opt swap immediately.
  4. The saved steps immediately increase remaining budget, enabling Operator 1 to insert additional spots.

#### Operator 3: Cross-Patrol Load Rebalancing (`try_cross_patrol_rebalance`)
- **Objective:** Transfer spots from fuel-exhausted/step-constrained patrols to underutilized patrols.
- **Mechanism:**
  1. Identify an overloaded patrol $P_{busy}$ (remaining steps $< 3$ or fuel $< 2$).
  2. Identify an underloaded patrol $P_{idle}$ (remaining steps $\ge 6$ and fuel $\ge 4$).
  3. Attempt to relocate the furthest spot from $P_{busy}$ into $P_{idle}$'s tour.
  4. Accept if both tours remain strictly valid and total team score does not decrease.

---

## 4. Evaluation Function & Monotonicity Invariants

### 4.1. Lexicographical Score Tuple
In strict alignment with NAPROCK / KOSEN Procon official rules:
$$\text{Score}(Plan) = (\text{Total Unique Chains}, \text{Daily Chains Sum}, \text{Total Udons}, -\text{Total Steps Used})$$

### 4.2. Acceptance Criterion
A candidate plan $Plan_{cand}$ is accepted if and only if:
$$\text{Score}(Plan_{cand}) > \text{Score}(Plan_{current})$$

This guarantees **strict monotonic improvement**: Phase 2 can NEVER regress below the quality of the Phase 1 base plan.

---

## 5. Thread Safety, Cooperative Watchdog & Latency Bounds

1. **Watchdog Cutoff:**
   `TwoPhaseOrchestrator` schedules `WatchdogTimer(deadline, stop_event)`.
   - Budget calculation:
     $$\text{TimeBudget} = \text{server\_timeout\_sec} - \frac{\text{RTT}_{EMA} + \text{SafetyBuffer}}{1000}$$
     For standard $2.0\text{s}$ timeout with $100\text{ms}$ RTT and $300\text{ms}$ buffer, $\text{TimeBudget} \approx 1.60\text{s}$.
2. **Cooperative Interruption:**
   The search loop checks `stop_event.is_set()` on every iteration ($\approx 0.5\text{ ms}$ interval).
   When `stop_event` is set, the loop terminates cleanly within $< 1.0\text{ ms}$ and returns the best plan found so far.
3. **Daemon Worker:**
   The background thread is set to `daemon=True`, preventing thread leakage or hanging process shutdowns.

---

## 6. Verification & Testing Strategy

### 6.1. Unit Tests (`tests/test_anytime_local_search.py`)
1. `test_spot_insertion_captures_unvisited_chain`: Verifies Operator 1 inserts an unvisited spot and increases chain count.
2. `test_two_opt_swap_reduces_step_cost`: Verifies Operator 2 untangles a zigzag route and saves steps.
3. `test_cross_patrol_rebalance`: Verifies Operator 3 transfers a spot between patrols.
4. `test_strict_monotonicity`: Verifies the optimizer rejects candidate mutations that decrease score.
5. `test_watchdog_cooperative_cutoff`: Verifies the search loop terminates cleanly within $\le 5\text{ ms}$ of `stop_event.set()`.

### 6.2. Tournament Integration & Regression Verification
1. Full test suite verification: Run `python -m pytest` ensuring all 109 existing tests pass without regressions.
2. 100-Seed Monte Carlo Tournament: Run `python tools/benchmark_100_seeds.py` to confirm win rate $\ge 98\%$ and verify higher average Udon harvesting.
