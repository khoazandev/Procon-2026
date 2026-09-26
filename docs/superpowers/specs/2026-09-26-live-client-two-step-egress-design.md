# Architectural Design: Live Client Sequential Two-Step Egress Pipeline

**Date:** 2026-09-26  
**Topic:** Live Match Protocol Hardening: Immediate Safety Lock Dispatch, Time-Bounded Retries & Anytime Overwrite  
**Target Files:** `client.py`, `http_client.py`  
**Test Suites:** `tests/test_client.py`, `tests/test_http_client.py`, `tests/test_two_phase_fail_safe.py`  
**Verified Repository Baseline:** 116 passing tests (Lineage: 78 baseline + 15 fail-safe + 10 positioner + 2 team-mcmf + 4 intercept + 6 anytime + 1 orchestrator) $\to$ Target: 121 passing tests  

---

## 1. Executive Summary & Root Cause Analysis

In competitive NAPROCK / KOSEN Procon 2026 HEXUDON tournaments, the contest server grants clients up to **2.0 seconds (2,000 ms)** per competition day to calculate and submit fleet actions (`POST /matches/{id}/action`). The contest server strictly enforces a hard timeout: any turn submission received after 2.0s results in **Time Limit Exceeded (TLE)**, immediate round forfeit, and zero points for that day.

To eliminate TLE risk, our system was designed with a **Two-Phase Architecture**:
- **Phase 1 (Safety Lock):** Produces a valid Hungarian MCMF VRP + Spatio-Temporal Intercept plan in **$\approx 30 - 50\text{ ms}$**.
- **Phase 2 (Anytime Local Search):** Runs during the remaining ~1.6s window to optimize tours (2-Opt swaps, spot insertions, load rebalancing).

### The Inverted Egress Defect
During a comprehensive architectural audit, a critical ordering defect was identified in `http_client.py` and `client.py`:
1. In `http_client.py:play_turn_two_phase()`, the client called `compute_day_two_phase()`.
2. `compute_day_two_phase()` executed Phase 1 **AND** Phase 2 synchronously inside a single blocking call (~1,650 ms total runtime).
3. `http_client.py` only submitted Plan 1 (Safety Lock) **AFTER** `compute_day_two_phase()` returned (at $t \approx 1,650\text{ ms}$).
4. **Impact:** Plan 1 was dispatched at $t \approx 1,650\text{ ms}$ rather than at $t \approx 50\text{ ms}$. If network jitter or TCP socket latency spiked on the LAN, the Safety Lock would arrive past 2.0s, forfeiting the match. The early safety guarantee was completely bypassed.

### The `early_exit` Optimization Trap
In `client.py:224`, `compute_day_two_phase()` evaluated whether Phase 1 achieved all available unique chains (`all_met == True`). If so, it flagged `early_exit = True` and completely aborted Phase 2.
- **Impact:** In the 32x32 championship arena, Phase 1 routinely captured 100% of available chains (8/8), but Phase 2 Anytime Local Search was able to optimize routes, harvest extra Udon bowls, and boost the Daily Chain Sum from 12 to 13. Aborting Phase 2 on `all_met` forfeit crucial lexicographical tie-breaker points.

This specification redesigns the egress architecture into an **Explicit Sequential Two-Step Egress Pipeline**, ensuring Plan 1 is physically received and locked on the server within $< 100\text{ ms}$, while Phase 2 dynamically utilizes empirical RTT to refine the plan until deadline.

---

## 2. Architectural Blueprint & Live Sequence

```
Time (ms)           ProconHTTPClient                ProconClient                   Contest Server
   t = 0.0 ms              │                                  │                               │
   (Match Payload Recv)    ├─── compute_phase_1() ───────────►│                               │
                           │                                  │ (MCMF + Intercept + Position) │
   t ≈ 30-50 ms            │◄── (plan1_json, base_plan) ──────┤                               │
   (Safety Lock Ready)     ├─── POST /matches/{id}/action ────────────────────────────────────►│
                           │    (Bounded Retry: <= 200ms)     │                               │
   t ≈ 50-70 ms            │◄── HTTP 200 OK (Safety Locked) ──────────────────────────────────┤
   (Empirical RTT Measured)│                                  │                               │
                           ├─── Record RTT sample into EMA    │                               │
                           │    Compute exact remaining budget│                               │
                           │    TimeBudget ≈ 1.60s            │                               │
                           ├─── compute_phase_2(base_plan) ──►│                               │
                           │                                  │ (Anytime Local Search 2-Opt)  │
                           │                                  │ (Checks perf_counter < DL)    │
   t ≈ 1,670 ms            │◄── (plan2_json if strictly better)                               │
   (Cutoff at Deadline)    ├─── POST /matches/{id}/action ────────────────────────────────────►│
                           │    (Submit Overwrite EXACTLY ONCE)                               │
   t ≈ 1,690 ms            │◄── HTTP 200 OK ──────────────────────────────────────────────────┤
   t = 2,000 ms (Server Match Day Cutoff)
```

---

## 3. Subsystem Specifications

### 3.1. `ProconClient` Interface Redesign (`client.py`)

The monolithic `compute_day_two_phase()` method is decomposed into two decoupled, testable methods, with a backward-compatible wrapper:

```python
class ProconClient:
    ...
    def compute_phase_1(self) -> Tuple[str, Dict[int, List[AgentAction]], Dict[str, Any]]:
        """
        Executes instant Phase 1 plan computation (< 50 ms):
        1. Runs orchestrator.run_phase_1(self.engine).
        2. Validates plan with PreFlightValidator.
        3. Formats plan1_json.
        4. Returns (plan1_json, base_plan, meta).
        """

    def compute_phase_2(
        self,
        base_plan: Dict[int, List[AgentAction]],
        time_budget_sec: float,
        deep_solver: Optional[Any] = None,
    ) -> Tuple[Optional[str], Optional[Dict[int, List[AgentAction]]], Dict[str, Any]]:
        """
        Executes Phase 2 Anytime Local Search optimization within remaining budget:
        1. Runs orchestrator.run_phase_2(self.engine, time_budget_sec, base_plan, deep_solver).
        2. Validates improved plan with PreFlightValidator.
        3. If strictly superior per NAPROCK lexicographical ranking:
           (Chains, DailySum, Udons, -TotalSteps), formats plan2_json.
        4. Returns (plan2_json, improved_plan, meta).
        Note: Removed the 'all_met' early exit trap. Phase 2 runs whenever time_budget_sec >= min_phase_2_budget_sec.
        """

    def compute_day_two_phase(
        self,
        server_timeout_sec: Optional[float] = None,
        deep_solver: Optional[Any] = None,
    ) -> Tuple[str, Optional[str], Dict[str, Any]]:
        """
        Backward-compatible synchronous wrapper for offline benchmarks and tests.
        Calls compute_phase_1(), then compute_phase_2().
        """
```

### 3.2. Sequential Dispatch Pipeline & Time-Bounded Retry (`http_client.py`)

`ProconHTTPClient.play_turn_two_phase(day: int, match_state: Optional[dict] = None) -> dict` is refactored into a strict 5-stage sequential workflow:

#### Stage 1: State Ingestion & Timer Start
- Save snapshot to `MatchStateCache`.
- Start day timer: `self.procon_client.time_budget.start_day()`.
- Calculate Phase 1: `plan1_json, base_plan, meta1 = self.procon_client.compute_phase_1()`.

#### Stage 2: Time-Bounded Safety Lock Dispatch (Zero-TLE Retry Protocol)
To prevent unconstrained socket timeouts from consuming the 2.0s match budget:
- **Total Safety Lock Retry Budget:** $\text{MaxRetryBudgetMs} = 200.0\text{ ms}$.
- **Per-Attempt Socket Timeout:** `p1_timeout_sec = 0.08\text{ s}$ (80 ms).
- **Inter-Attempt Delay:** Linear micro-sleep $10\text{ ms}$ (no exponential backoff).
- **Time Guard:** If $\text{elapsed} \ge \text{MaxRetryBudgetMs}$, abort further Phase 1 retries immediately.
- **Success:** Record sample RTT into `TimeBudgetManager` and proceed to Stage 3.
- **Fallback on Complete Phase 1 Failure:**
  - If all retries fail within 200ms, log `[CRITICAL] Safety Lock failed within 200ms retry budget`.
  - **Do NOT raise an unhandled exception or crash the process.**
  - Record failure in metadata: `plan1_result = {"status": "ERROR"}`.
  - Keep `daily_logical_submissions[day] = 0`.
  - Proceed to Stage 3 so Phase 2 can still attempt an emergency single submission at $t \approx 1,700\text{ ms}$ if LAN connectivity recovers.

#### Stage 3: Phase 2 Execution & Minimum Budget Justification
- Query dynamic remaining budget:
  `remaining_budget = self.procon_client.time_budget.get_remaining_budget()`
- **Fixed Overhead Breakdown:**
  - Distance matrix precomputation: $\le 8\text{ ms}$
  - Deepcopy of fleet state: $\approx 2\text{ ms}$
  - Thread creation & setup: $\approx 1\text{ ms}$
  - $\to$ **Total Fixed Setup Overhead:** $\approx 11\text{ ms}$.
- At $< 0.01\text{ ms}$ per mutation iteration, even $100\text{ ms}$ allows $> 8,000$ iterations!
- **Configurable Minimum Budget:** `min_phase_2_budget_sec: float = 0.15` (150 ms, configurable; replacing the arbitrary 0.50s hardcode).
- If `remaining_budget >= min_phase_2_budget_sec`:
  `plan2_json, improved_plan, meta2 = self.procon_client.compute_phase_2(base_plan, remaining_budget)`

#### Stage 4: Single Overwrite Dispatch at Deadline
- If `plan2_json is not None` and `daily_logical_submissions[day] < 2`:
  - Dispatched at $t \approx \text{deadline}$.
  - Transport timeout: `p2_timeout_sec = safety_buffer_ms / 1000.0` (0.30s).
  - Submit: `self.submit_day_action(day, plan2_json)`.

---

## 4. Rate-Limiting & Anti-Flood Guarantees

| Metric | Specification | Enforcement Mechanism |
| :--- | :--- | :--- |
| **Max Submissions / Day** | Exactly $\le 2$ | Tracked in `daily_logical_submissions[day]`; blocked at transport gate |
| **Submission 1 Timing** | $t \le 100\text{ ms}$ (max 200ms under network retry) | Dispatched immediately after `compute_phase_1()` returns |
| **Submission 2 Timing** | $t \approx \text{deadline}$ | Dispatched once at the end of the Anytime search window |
| **Phase 1 Retry Budget** | $\le 200\text{ ms}$ absolute ceiling | Inner loop checks `elapsed_ms >= 200.0`; per-attempt timeout 80ms |
| **Min Phase 2 Budget** | Configurable, default $0.15\text{ s}$ ($150\text{ ms}$) | Guaranteed $> 8,000$ iterations above the $11\text{ ms}$ fixed overhead |
| **Monotonicity Rule** | Overwrite must strictly beat base | Enforced via `is_strictly_better_score()` and `PreFlightValidator` |

---

## 5. Verification & Testing Strategy

### 5.1. Unit Tests (`tests/test_client.py`)
1. `test_client_compute_phase_1_fast`: Confirms `compute_phase_1()` executes in $< 50\text{ ms}$ and outputs valid JSON.
2. `test_client_compute_phase_2_without_early_exit`: Verifies Phase 2 executes and optimizes Udon harvesting even when Phase 1 captures 100% of chains.
3. `test_compute_day_two_phase_wrapper_equivalence`: Confirms the backward-compatible `compute_day_two_phase()` wrapper produces the identical tuple signature `(plan1_json, plan2_json, meta)` and preserves exact behavior for offline benchmark scripts (`tools/simulate_tournament.py`, `tools/benchmark_phase2_seeds.py`).

### 5.2. Integration Tests (`tests/test_http_client.py`)
4. `test_http_client_sequential_safety_lock_order`: Using a mock HTTP server, records timestamps of POST requests. Verifies Plan 1 POST is sent before Phase 2 computation starts ($t_1 \ll t_2$).
5. `test_http_client_safety_lock_retry_budget_and_timeout_bound`: Simulates continuous network timeouts and verifies that Phase 1 retries abort strictly within $\le 200\text{ ms}$ without crashing the client process.
6. `test_http_client_rate_limit_hard_cap`: Verifies that attempting a 3rd submission returns status `BLOCKED`.

### 5.3. Test Suite Lineage & Regression Verification
- **Verified Cumulative Lineage:**
  - Initial baseline: 78 tests.
  - Fail-safe time-budgeting (`test_two_phase_fail_safe.py`): +15 tests (93 tests).
  - Cross-day positioning (`test_cross_day_positioner.py`): +10 tests (103 tests).
  - Team-aware MCMF (`test_mcmf_vrp_team_aware.py`): +2 tests (105 tests).
  - Dynamic mid-day intercept (`test_dynamic_intercept.py`): +4 tests (109 tests).
  - Phase 2 Anytime Local Search unit tests (`test_anytime_local_search.py`): +6 tests (115 tests).
  - Phase 2 Orchestrator integration test (`test_two_phase_fail_safe.py:test_two_phase_orchestrator_runs_anytime_local_search`): +1 test (**Current Baseline: 116 tests PASS 100%**).
  - **Live Client Sequential Egress Hardening: +5 tests $\to$ Target: 121 tests passing 100%.**
