# Architectural Design: Live Client Sequential Two-Step Egress Pipeline

**Date:** 2026-09-26  
**Topic:** Live Match Protocol Hardening: Immediate Safety Lock Dispatch & Anytime Overwrite  
**Target Files:** `client.py`, `http_client.py`  
**Test Suites:** `tests/test_client.py`, `tests/test_http_client.py`, `tests/test_two_phase_fail_safe.py`  
**Verified Repository Baseline:** 116 passing tests $\to$ Target: 120 passing tests  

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
                           │    (Submit Plan 1 Immediately)   │                               │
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
        Note: Removed the 'all_met' early exit trap. Phase 2 always runs if budget >= 0.50s.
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

### 3.2. Sequential Dispatch Pipeline (`http_client.py`)

`ProconHTTPClient.play_turn_two_phase(day: int, match_state: Optional[dict] = None) -> dict` is refactored into a strict 5-stage sequential workflow:

1. **State Ingestion & Local Snapshotting:**
   - Save state payload to `MatchStateCache`.
   - Ensure `SimulationEngine` is loaded with current road states and agent locations.

2. **Stage 1 (Immediate Safety Lock Computation):**
   - Start day timer: `self.procon_client.time_budget.start_day()`.
   - Calculate Phase 1: `plan1_json, base_plan, meta1 = self.procon_client.compute_phase_1()`.

3. **Stage 2 (Immediate Physical Submission):**
   - Submit Plan 1 to server:
     `plan1_res = self.submit_day_action(day, plan1_json, max_retries=3)`
   - Server returns HTTP 200 OK.
   - `submit_day_action()` measures socket response latency and automatically records `RTT_sample` into `TimeBudgetManager`.
   - **Guarantee:** Safety Lock is confirmed on server at $t \le 100\text{ ms}$.

4. **Stage 3 (Dynamic Time Budget Recalibration & Phase 2 Search):**
   - Query dynamic remaining budget from `TimeBudgetManager`:
     `remaining_budget = self.procon_client.time_budget.get_remaining_budget()`
   - If `remaining_budget >= 0.50s` and `daily_logical_submissions < 2`:
     `plan2_json, improved_plan, meta2 = self.procon_client.compute_phase_2(base_plan, remaining_budget)`

5. **Stage 4 (Single Overwrite Dispatch at Deadline):**
   - If `plan2_json is not None`:
     `plan2_res = self.submit_day_action(day, plan2_json, max_retries=self.config.retry_attempts)`
   - Strictly at most 2 successful submissions per day.

---

## 4. Rate-Limiting & Anti-Flood Guarantees

| Metric | Specification | Enforcement Mechanism |
| :--- | :--- | :--- |
| **Max Submissions / Day** | Exactly $\le 2$ | Tracked in `daily_logical_submissions[day]`; blocked at transport gate |
| **Submission 1 Timing** | $t \le 100\text{ ms}$ | Dispatched immediately after `compute_phase_1()` returns |
| **Submission 2 Timing** | $t \approx \text{deadline}$ | Dispatched once at the end of the Anytime search window |
| **Network Retries** | Up to 3 transport retries | Handled at HTTP layer; failed attempts do NOT consume logical quota |
| **Monotonicity Rule** | Overwrite must strictly beat base | Enforced via `is_strictly_better_score()` and `PreFlightValidator` |

---

## 5. Verification & Testing Strategy

### 5.1. Unit Tests (`tests/test_client.py`)
1. `test_client_compute_phase_1_fast`: Confirms `compute_phase_1()` executes in $< 50\text{ ms}$ and outputs valid JSON.
2. `test_client_compute_phase_2_without_early_exit`: Verifies Phase 2 executes and optimizes Udon harvesting even when Phase 1 captures 100% of chains.

### 5.2. Integration Tests (`tests/test_http_client.py`)
3. `test_http_client_sequential_safety_lock_order`: Using a mock HTTP server, records timestamps of POST requests. Verifies Plan 1 POST is sent before Phase 2 computation starts ($t_1 \ll t_2$).
4. `test_http_client_rate_limit_hard_cap`: Verifies that attempting a 3rd submission returns status `BLOCKED`.

### 5.3. Full Suite Regression Verification
- All 116 existing unit tests must continue to pass 100% (`python -m pytest`).
- Target after Phase 2 egress hardening: **120 tests passing 100%**.
