# Design Specification: Time Budgeting & Two-Phase Fail-Safe Architecture

**Project:** Procon-2026 HEXUDON AI Grandmaster System  
**Date:** 2026-09-04 (Hardened v2.1)  
**Status:** Approved with Expert Auditor Refinements  
**Author:** Solution Architect & Lead Technical Auditor  

---

## 1. Executive Summary & Problem Context

In the NAPROCK 18th International Programming Contest (HEXUDON section), match servers impose strict per-day response deadlines ($T_{\text{limit}}$, typically between 1.0s and 3.0s). Failing to submit a valid set of actions within the deadline results in a disqualified/empty turn (zero score for the day).

Furthermore, the official competition statement explicitly dictates two critical rules:
1. **Rule on Re-submissions (Page 7, Note 5 & 6):**  
   *"Việc gửi lại được phép trong thời hạn... Câu trả lời hợp lệ cuối cùng được chấp nhận sẽ được áp dụng."* (Re-submissions within the deadline are permitted. The last accepted valid answer applies).  
   *Note 5 warns against flooding the server with excessive requests.* Therefore, our architecture restricts the system to **strictly at most 2 successful plan submissions accepted per day** (1 initial Safety Lock + at most 1 optional Overwrite). Transport-level network retries for a dropped packet do not consume this logical quota.
2. **Scoring Hierarchy (Page 7, Criterion 4):**  
   If teams tie on unique franchise chains and total udons, the team with the lowest cumulative response time wins.

This design introduces a hardened **Smart Two-Phase Submission & Adaptive Time Budgeting Architecture** that guarantees:
- **Zero TLE Risk (100% Turn Safety):** Phase 1 produces and submits an initial valid plan immediately ($\le 2.0\text{ ms}$ on $32\times 32$, $\le 0.8\text{ ms}$ on standard maps), locking in an accepted turn.
- **Criterion 4 Domination:** On days where Phase 1 satisfies 100% of daily target chains, execution terminates immediately, locking in sub-millisecond response latency.
- **Deep Optimization on Hard Scenarios:** If target chains are unmet and sufficient time remains ($> 500\text{ ms}$), Phase 2 launches a daemon background worker with cooperative watchdog checks at every iteration.

---

## 2. Hardened Architecture & Component Specifications

```
┌────────────────────────────────────────────────────────────────────────┐
│                        PROCON OFFICIAL MATCH SERVER                    │
└──────────────────┬─────────────────────────────────▲───────────────────┘
                   │ 1. GET /matches/{id}            │ 2. POST /action
                   ▼                                 │    (Max 2 Accepted Plans)
┌────────────────────────────────────────────────────┴───────────────────┐
│              ProconHTTPClient (http_client.py / client.py)             │
│  - TimeBudgetManager: RTT tracking, half-RTT offset, SafeDeadline      │
│  - MatchStateCache: Local snapshot backup for network recovery         │
│  - Pre-Flight Sanity Validator: Guarantees 0% 400 Bad Request          │
└──────────────────┬─────────────────────────────────▲───────────────────┘
                   │ Request State                   │ Validated Actions
                   ▼                                 │
┌────────────────────────────────────────────────────┴───────────────────┐
│           TwoPhaseOrchestrator (solver/two_phase_orchestrator.py)      │
│  - Phase 1: Hungarian MCMF + Flying Rendezvous (≤ 2.0 ms execution)    │
│  - DailyGoalEvaluator: High-precision rule-compliant chain tracking    │
│  - WatchdogTimer: Cooperative cancellation event token                 │
│  - Phase 2 Worker: Daemon thread with mandatory per-iteration checks   │
└────────────────────────────────────────────────────────────────────────┘
```

---

## 3. Detailed Architectural Refinements

### 3.1 Unification of Phase 1 Timing & Benchmarks
- **Pure Compute Budget:**
  * Small/Medium Maps ($8\times 8$ to $16\times 16$): $\le 1.0\text{ ms}$ (typically $0.4 - 0.7\text{ ms}$).
  * Maximum Map Size ($32\times 32$ with 8 agents, 30 spots): $\le 2.0\text{ ms}$.
- **Network Egress:** Initial submission HTTP call occurs within $2.0\text{ ms}$ of receiving map state.
- **Criterion 4 Impact:** Because response times are summed across days, an average day latency of $\approx 1 - 3\text{ ms}$ provides a massive 1,000x advantage over opponents submitting in $1.5 - 2.0\text{ seconds}$.

### 3.2 Cold-Start RTT Initialization & Conservative Prior
- At startup, before any match requests are executed:
  * `measured_rtt_ms` is initialized with a **conservative prior: `initial_rtt_prior_ms = 100.0 ms`**.
  * During the pre-match handshake (`GET /matches/{id}` and `POST /matches/{id}/agents`), the actual HTTP Round-Trip Time is measured and primes the Exponential Moving Average (EMA).
- **EMA Formula:**
  $$\text{RTT}_{k} = \alpha \cdot \text{RTT}_{\text{sample}} + (1 - \alpha) \cdot \text{RTT}_{k-1} \quad (\alpha = 0.3)$$
- This guarantees Day 1 calculations never underestimate network latency or eat into the safety margin.

### 3.3 Server $t_0$ Clock Synchronization & Half-RTT Latency Offset
- Match servers start counting the turn deadline when the server state is generated or when the server dispatches the payload.
- To account for the incoming transmission lag of `GET /matches/{id}`:
  * The client estimates the one-way transit delay as:
    $$\Delta t_{\text{transit}} \approx \frac{\text{RTT}}{2}$$
  * The effective start timestamp relative to server clock is calibrated as:
    $$t_{0, \text{calibrated}} = t_{\text{client\_receive}} - \Delta t_{\text{transit}}$$
  * If the server payload provides a `server_timestamp` or `turn_start_timestamp`, the client calculates clock skew $\delta = t_{\text{client}} - t_{\text{server}}$ and uses server-referenced timestamps directly.
- **Safe Deadline Formula:**
  $$\text{SafeDeadline} = t_{0, \text{calibrated}} + T_{\text{server\_timeout}} - \frac{\text{SafetyMargin (300 ms)} + \text{RTT}}{1000.0}$$

### 3.4 Worker Loop Cooperative Interruption & Granularity Control
- To guarantee worker threads never hang inside long C/NumPy calls:
  1. **Thread Configuration:** The Phase 2 worker thread is strictly instantiated with `daemon=True`.
  2. **Mandatory Check Granularity:** The search loop (MCTS rollout / local search swap) must check `stop_event.is_set()` **at least once every single iteration**. No single atomic iteration is permitted to run longer than **`5.0 ms`**.
  3. **Non-blocking Timeout:** When the watchdog triggers `stop_event.set()`, caller allows a maximum join grace period of `timeout=0.08s`. If worker has not exited, caller proceeds immediately with `Plan_1` submission. Because `daemon=True`, the thread will not block process exit or next day execution.

### 3.5 High-Fidelity `DailyGoalEvaluator`
- Early-exit must never trigger on flawed assumptions.
- `DailyGoalEvaluator` uses the exact domain logic from `core/simulator.py` (which has 100% test coverage against official competition invariants):
  * Verifies origin-cell step and fuel costs.
  * Verifies Udon stock independence and daily reset rules.
  * Simulates fleet collision-free movements.
- **Conservative Threshold:** Early exit ONLY triggers if:
  $$\text{ChainsCollected}(\text{Plan}_1) == \text{TotalAvailableUnvisitedChains}(\text{Map})$$
  If even a single reachable chain is uncollected, Phase 2 is flagged as necessary (if time budget permits).

### 3.6 Strict Definition of Two-Submission Limit vs Network Retries
- **Semantic/Application-Level Definition:**  
  The limit of 2 applies strictly to **logical action plans successfully accepted by the server (`HTTP 200 OK`)**, NOT to physical HTTP attempt counts caused by network drops:
  1. **Phase 1 (Safety Lock):** The client attempts to deliver `Plan_1`. If a transient network glitch or timeout occurs, the transport layer retries up to 3 times with exponential backoff ($50\text{ ms} \to 150\text{ ms} \to 300\text{ ms}$). All retries count towards completing the **1st accepted submission**.
  2. **Phase 2 (Optional Overwrite):** Only if Phase 1 was confirmed (`HTTP 200 OK`) AND a strictly superior plan was discovered, the client initiates the **2nd accepted submission**. It also possesses its own transport retry budget (up to 2 retries).
  3. **State Machine Invariant:** At most **two `HTTP 200 OK` action responses** are ever solicited per day, ensuring 100% compliance with Note 5's anti-flooding rule while completely shielding the system from packet-loss disqualification.

---

## 4. End-to-End Data Flow Sequence

```mermaid
sequenceDiagram
    autonumber
    participant Server as Procon Official Match Server
    participant Client as ProconHTTPClient
    participant Orch as TwoPhaseOrchestrator
    participant Watchdog as WatchdogTimer
    participant Worker as Phase 2 Worker Thread (daemon=True)

    Server->>Client: GET /matches/{id} -> State (Day d, Map, Spots, RoadStates, Agents)
    Note over Client: Calibrate t0 with Half-RTT offset<br/>Start High-Res Clock
    
    %% Phase 1 Safety Lock
    Client->>Orch: compute_phase_1(engine)
    Note over Orch: Hungarian MCMF + Flying Rendezvous (<= 2.0 ms)
    Orch-->>Client: Plan_1
    Client->>Server: 1st Logical POST /action (Plan_1) [With Transport Retries if lag]
    Server-->>Client: 200 OK (Safety Lock Confirmed!)

    %% Goal Evaluation
    Client->>Orch: evaluate_daily_goal(Plan_1, engine)
    alt 100% Available Target Chains Collected in Plan_1
        Note over Client: Early Exit: Day d complete.<br/>Lock in ~1ms response latency (Criterion 4 Win).
    else Chains Missing AND Remaining Budget >= 500 ms
        Client->>Watchdog: Start Watchdog Timer (SafeDeadline)
        Client->>Worker: Launch Phase 2 Worker(stop_event, daemon=True)
        Note over Worker: Iterations check stop_event every <= 5ms
        
        alt Worker finds Plan_2 > Plan_1 before deadline
            Worker-->>Client: Plan_2 (Strictly Higher Score)
            Client->>Server: 2nd Logical POST /action (Plan_2) [Final Overwrite]
            Server-->>Client: 200 OK (Final Plan Adopted)
        else Watchdog expires before improvement
            Watchdog-->>Worker: stop_event.set() (Immediate Abort)
            Worker-->>Client: Aborted cleanly within <= 5 ms
            Note over Client: Zero additional POST sent.<br/>Plan_1 remains the official accepted submission.
        end
    end
```

---

## 5. Error Handling & Edge Cases

| Scenario | System Behavior | Mitigation & Invariant |
| :--- | :--- | :--- |
| **Phase 1 POST drops packet / timeouts** | Transport layer retries up to 3 times ($50 \to 150 \to 300\text{ ms}$). | Retries belong to Logical Submission #1. Once 200 OK is received, Phase 2 remains eligible if time permits. |
| **Server Timeout is very short ($\le 500\text{ ms}$)** | Phase 2 is automatically bypassed. | Phase 1 runs in $\le 2.0\text{ ms}$ and submits immediately. Zero risk of TLE. |
| **High Network Jitter ($\text{RTT} > 200\text{ ms}$)** | EMA adjusts `SafeDeadline` backward dynamically. | Buffer increases dynamically, leaving enough headroom for submission. |
| **Network Disconnection during Phase 2 Overwrite** | Catch exception, log warning, abort overwrite. | `Plan_1` was already confirmed by server; team avoids disqualification and keeps valid score. |
| **Worker Thread Stalls in Phase 2** | Watchdog fires, `stop_event.set()` called. Search checks event every $\le 5\text{ ms}$. | Non-blocking join (`timeout=0.08s`). Thread has `daemon=True`, preventing process hang. |
| **Client or Server Restarts Mid-Match** | `MatchStateCache` reads latest local state snapshot. | Resumes state instantly from `.cache/match_{id}_day_{d}.json` without re-requesting history. |
| **Invalid Action Generated** | Pre-flight validator catches violation before HTTP call. | Fallbacks to safe `WAIT` action, preventing HTTP 400 Bad Request. |

---

## 6. Testing & Verification Strategy

### 6.1 Unit Tests (`tests/test_two_phase_fail_safe.py`)
1. `test_time_budget_calculation_with_half_rtt`: Validates `SafeDeadline` with cold-start 100ms prior and half-RTT server time adjustment.
2. `test_phase_1_latency_bounds`: Benchmarks Phase 1 on $8\times 8$, $16\times 16$, and $32\times 32$ maps, asserting compute time $\le 2.0\text{ ms}$.
3. `test_daily_goal_evaluator_fidelity`: Cross-verifies evaluator output against `SimulationEngine` ground-truth scores.
4. `test_watchdog_thread_cooperative_abort`: Verifies daemon worker exits in $\le 5.0\text{ ms}$ upon `stop_event.set()` without zombie processes.
5. `test_strict_two_logical_submission_limit`: Verifies that at most 2 successful plan submissions are dispatched per day, and retries do not decrement the Phase 2 quota.
6. `test_preflight_validator_bounds`: Tests rejecting out-of-bounds steps, pond entries, and negative fuel.
7. `test_match_cache_serialization`: Verifies JSON caching and recovery under simulated network disconnect.

### 6.2 Integration Tests
- Run 8-team simulation with `mock_server/multi_team_engine.py` with injected artificial 50 ms network lag and strict 1.0s timeout.
- Assert: **0% TLE**, **100% valid turns**, average latency $< 5\text{ ms}$ for early-exit days.

---

## 7. Implementation Plan Checklist

1. [ ] Create `core/time_budget.py` (`TimeBudgetManager` with EMA RTT, half-RTT offset, safe deadline).
2. [ ] Create `core/match_cache.py` (`MatchStateCache` with pre-flight validator).
3. [ ] Create `solver/two_phase_orchestrator.py` (`TwoPhaseOrchestrator`, `DailyGoalEvaluator`, `WatchdogTimer`, daemon worker).
4. [ ] Integrate into `client.py` and `http_client.py` with logical submission state machine.
5. [ ] Write unit test suite in `tests/test_two_phase_fail_safe.py`.
6. [ ] Execute automated benchmark verification via `tools/execute_benchmark.py`.
