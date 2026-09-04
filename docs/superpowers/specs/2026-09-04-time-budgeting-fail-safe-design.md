# Design Specification: Time Budgeting & Two-Phase Fail-Safe Architecture

**Project:** Procon-2026 HEXUDON AI Grandmaster System  
**Date:** 2026-09-04  
**Status:** Approved  
**Author:** Solution Architect & Lead Technical Auditor  

---

## 1. Executive Summary & Problem Context

In the NAPROCK 18th International Programming Contest (HEXUDON section), match servers impose strict per-day response deadlines ($T_{\text{limit}}$, typically between 1.0s and 3.0s). Failing to submit a valid set of actions within the deadline results in a disqualified/empty turn (zero score for the day). Furthermore, the official scoring hierarchy defines **Criterion 4 as the cumulative response time in milliseconds**: if teams tie on unique franchise chains and total udons, the team with the lowest cumulative response time wins.

This design introduces a **Smart Two-Phase Submission & Adaptive Time Budgeting Architecture** that guarantees:
1. **Zero TLE Risk (100% Submission Safety):** Phase 1 produces and submits an initial valid, highly competitive plan within $< 1.0\text{ ms}$, creating an immediate safety lock.
2. **Criterion 4 Domination:** On days where Phase 1 satisfies 100% of daily target chains, execution terminates immediately, locking in sub-millisecond response latency.
3. **Deep Optimization on Hard Scenarios:** If target chains are unmet and sufficient time remains ($> 500\text{ ms}$), Phase 2 launches a background worker (MCTS/ALNS) with a cooperative Watchdog Timer that aborts cleanly before the deadline to submit an improved plan.

---

## 2. Architecture & Component Decomposition

The system is decomposed into three isolated, decoupled components:

```
┌────────────────────────────────────────────────────────────────────────┐
│                        PROCON OFFICIAL MATCH SERVER                    │
└──────────────────┬─────────────────────────────────▲───────────────────┘
                   │ 1. GET /matches/{id}            │ 2. POST /action
                   ▼                                 │    (Phase 1 / Phase 2)
┌────────────────────────────────────────────────────┴───────────────────┐
│              ProconHTTPClient (http_client.py / client.py)             │
│  - TimeBudgetManager: Tracks RTT latency, deadline, remaining budget   │
│  - MatchStateCache: Local snapshot backup for network recovery         │
│  - Pre-Flight Sanity Validator: Guarantees 0% 400 Bad Request          │
└──────────────────┬─────────────────────────────────▲───────────────────┘
                   │ Request State                   │ Validated Actions
                   ▼                                 │
┌────────────────────────────────────────────────────┴───────────────────┐
│           TwoPhaseOrchestrator (solver/two_phase_orchestrator.py)      │
│  - Phase 1: Hungarian MCMF + Flying Rendezvous (< 1 ms execution)      │
│  - DailyGoalEvaluator: Evaluates chain collection percentage           │
│  - WatchdogTimer: Cooperative cancellation event token                 │
│  - Phase 2 Worker: Deep Search / Lookahead Optimizer                   │
└────────────────────────────────────────────────────────────────────────┘
```

### Component Details

### 2.1 `TimeBudgetManager`
- **Location:** `core/time_budget.py` (integrated into `client.py` and `http_client.py`).
- **Inputs:**
  - `server_timeout_sec`: Configured via server response payload (`response_time_sec`) or CLI `--timeout` (default: 2.0s).
  - `measured_rtt_ms`: Exponential moving average (EMA) of HTTP Round-Trip Time from previous requests ($\alpha = 0.3$).
  - `safety_buffer_ms`: Hardcoded safety buffer (default: 300 ms).
- **Calculations:**
  $$\text{SafeDeadline} = t_0 + T_{\text{server}} - \frac{\text{safety\_buffer\_ms} + \text{measured\_rtt\_ms}}{1000.0}$$
  $$\text{BudgetForPhase2} = \text{SafeDeadline} - \text{time.perf\_counter}()$$
- **Decision Rule:** Phase 2 is only triggered if $\text{BudgetForPhase2} \ge 0.50\text{ seconds}$.

### 2.2 `TwoPhaseOrchestrator`
- **Location:** `solver/two_phase_orchestrator.py`.
- **Phase 1 Execution (`compute_phase_1`):**
  - Executes `ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ)`.
  - Runs Hungarian $O(N^2 M)$ MCMF + Multi-Fleet Flying Rendezvous.
  - Runtime: $\le 1.0\text{ ms}$ pure compute time.
  - Returns `Plan_1`.
- **Daily Goal Evaluator (`evaluate_daily_goal`):**
  - Identifies target franchise chains for the day.
  - Simulates `Plan_1` locally to measure predicted collected chains.
  - If `predicted_chains >= target_chains`: flags `early_exit = True`.
- **Phase 2 Execution (`compute_phase_2_with_watchdog`):**
  - Spawns background worker thread with `threading.Event(stop_signal)`.
  - Runs MCTS lookahead or local search.
  - Checks `stop_signal.is_set()` in the inner search loop.
  - Watchdog timer triggers `stop_signal.set()` when `SafeDeadline` is reached.
  - Compares `score(Plan_2)` vs `score(Plan_1)`. If `Plan_2` scores strictly higher, returns `Plan_2`; otherwise returns `None`.

### 2.3 `MatchStateCache` & Network Fault Tolerance
- **Location:** `core/match_cache.py`.
- **Snapshots:** Serializes received state to `.cache/match_{match_id}_day_{day}.json`.
- **Recovery:** On reconnection after network drop, resumes from the latest cached state.
- **Pre-flight Validator:** Validates:
  1. $0 \le \text{used\_steps} \le \text{steps\_per\_day}[d-1]$.
  2. Patrol remaining fuel $\ge 0$ at every step.
  3. No transitions into `TerrainType.POND`.

---

## 3. Data Flow & Protocol Execution Sequence

```mermaid
sequenceDiagram
    autonumber
    participant Server as Procon Official Match Server
    participant Client as ProconHTTPClient
    participant Orch as TwoPhaseOrchestrator
    participant Watchdog as WatchdogTimer
    participant Worker as Phase 2 Worker Thread

    Server->>Client: GET /matches/{id} -> State (Day d, Map, Spots, RoadStates, Agents)
    Note over Client: Start High-Res Clock t0 = time.perf_counter()
    
    %% Phase 1 Safety Lock
    Client->>Orch: compute_phase_1(engine)
    Note over Orch: Hungarian MCMF + Flying Rendezvous (< 1 ms)
    Orch-->>Client: Plan_1
    Client->>Server: POST /action (Plan_1)
    Server-->>Client: 200 OK (Safety Lock Confirmed!)

    %% Goal Evaluation
    Client->>Orch: evaluate_daily_goal(Plan_1, engine)
    alt 100% Target Chains Collected in Plan_1
        Note over Client: Early Exit: Terminate Day d immediately.<br/>Lock in ~1ms response latency (Criterion 4 Win).
    else Chains Missing AND Remaining Budget >= 500 ms
        Client->>Watchdog: Start Watchdog Timer (expires at SafeDeadline)
        Client->>Worker: Launch Phase 2 Search(stop_event)
        
        alt Worker finds Plan_2 > Plan_1 before deadline
            Worker-->>Client: Plan_2 (Higher Score)
            Client->>Server: POST /action (Plan_2) [Overwrite]
            Server-->>Client: 200 OK (Final Plan Adopted)
        else Watchdog expires before improvement
            Watchdog-->>Worker: stop_event.set() (Cooperative Abort)
            Worker-->>Client: Aborted cleanly
            Note over Client: No overwrite sent.<br/>Plan_1 remains the official accepted submission.
        end
    end
```

---

## 4. Error Handling & Edge Cases

| Scenario | Behavior | Mitigation |
| :--- | :--- | :--- |
| **Server Timeout is very short ($\le 500\text{ ms}$)** | Phase 2 is automatically bypassed. | Phase 1 runs in 0.72 ms and submits immediately. Zero risk of TLE. |
| **High Network Jitter ($\text{RTT} > 200\text{ ms}$)** | EMA adjusts `SafeDeadline` backward. | Buffer increases dynamically, leaving enough time for submission. |
| **Network Disconnection on POST Plan_2** | Catch exception, log warning. | `Plan_1` was already confirmed by server; match remains 100% valid. |
| **Worker Thread Stalls in Phase 2** | Watchdog fires, `stop_event` stops loop. | Timeout on `thread.join(timeout=0.05)` ensures caller never blocks. |
| **Invalid Action Generated** | Pre-flight validator catches before HTTP call. | Fallbacks to safe `WAIT` action, preventing HTTP 400 Bad Request. |

---

## 5. Testing & Verification Strategy

### 5.1 Unit Tests (`tests/test_two_phase_fail_safe.py`)
1. `test_time_budget_calculation`: Verifies deadline calculation with varying RTTs and safety buffers.
2. `test_phase_1_latency`: Enforces that Phase 1 takes $< 2.0\text{ ms}$ across $8\times 8$ to $32\times 32$ maps.
3. `test_daily_goal_evaluator`: Confirms early termination when all target chains are satisfied.
4. `test_watchdog_cooperative_abort`: Tests that a simulated long-running task terminates cleanly on watchdog expiry.
5. `test_preflight_validator`: Verifies validation against pond cells and negative fuel states.
6. `test_match_cache_serialization`: Verifies JSON caching and recovery under simulated client restart.

### 5.2 Integration Tests
- Run 8-team simulation with `mock_server/multi_team_engine.py` with injected artificial 50 ms network lag and strict 1.0s timeout.
- Assert: **0% TLE**, **100% valid turns**, average latency $< 5\text{ ms}$ for easy days.

---

## 6. Implementation Checklist

1. [ ] Create `core/time_budget.py` (`TimeBudgetManager`).
2. [ ] Create `core/match_cache.py` (`MatchStateCache`).
3. [ ] Create `solver/two_phase_orchestrator.py` (`TwoPhaseOrchestrator`, `DailyGoalEvaluator`, `WatchdogTimer`).
4. [ ] Integrate into `client.py` and `http_client.py`.
5. [ ] Write unit test suite in `tests/test_two_phase_fail_safe.py`.
6. [ ] Execute automated benchmark verification via `tools/execute_benchmark.py`.
