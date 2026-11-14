# Bi-Level Tanker-Schedule Portfolio & Bitmask Two-Leg VRP Solver — Design Spec

- **Date**: 2026-11-14
- **Status**: Drafted for User Review
- **Target Scope**: Solve multi-day patrol fuel collapse, unlock pre-refuel free-fuel Udon harvesting, prevent self-inflicted road jamming, and provide a zero-collision multi-CLI development & offline VN benchmark workflow (`Q1..Q5` + 18 official JP maps).

---

## 1. Problem Statement & Empirical Diagnosis

Offline benchmarking on the 5 active Procon Vietnam `Practice` maps (`Q1..Q5`: `32x32`, 5 agents = `4 PATROL + 1 REFUEL`, 32 spots across 32 unique chains, `stocks = 5` per spot, 10 days, ceiling = `320` daily chains/map = `1600` total) and the 18 official Procon Japan maps (`76.4%` mean ceiling) identified four structural bottlenecks in the existing solver:

| Bottleneck | Observed Symptom | Root Cause in Existing Solver |
|---|---|---|
| **1. Simultaneous Multi-Patrol Fuel Collapse** | VN `Q1` drops to `23/32` (D7) & `20/32` (D8); `Q3`/`Q5` end Day 1 with 3 patrols at `<=12` fuel; JP `final_m1` drops on Day 6. | 4 patrols covering 32 chains burn `~110` fuel/day; 1 tanker refueling only 1 patrol/day restores `<=90` fuel/day (net deficit `-20`/day). Sustaining 10 days requires **2–3 patrol refuels per tanker per day**. |
| **2. Refuel-Blind SA & 1-to-1 EOD Pairing** | SA leaves low-fuel patrols idle or under-routed; EOD tanker only rescues 1 patrol. | `anytime_local_search.py` only splits patrols that Phase 1 accidentally refueled, and `cross_day_positioner.py` breaks after pairing 1 patrol per tanker at end of day. |
| **3. Unharvested Pre-Refuel Free Fuel (`-335` Udons Gap)** | VN `Q2` (`435` vs `509`), `Q3` (`378` vs `470`), `Q5` (`364` vs `432`) lose tie-breaker #3 (`total_udons`). | Fuel burned *before* a guaranteed mid-day or EOD tanker encounter resets to `max_fuel` at zero cross-day cost, yet SA still penalizes fuel burn via `floor_f` and avoids fast `SMOOTH ROAD` / multi-stock detours. |
| **4. Self-Inflicted Road Jamming & Step-Blind Role Selection** | VN `Q1` (`players=1, busy=1, jam=2`) jams `56..70` road cells/day vs Top 1's `30..46`; `Q5` picks sub-optimal tanker spawn. | Solver ignores own previous-day road stays relative to `jammed_threshold * players`, and `fleet_role_allocator.py` uses unweighted hex hops instead of terrain step costs. |

---

## 2. File Isolation & Dual-CLI Collaboration Architecture

To allow two autonomous CLIs to research and develop concurrently in the same repository without merge or file-write conflicts, **zero existing solver files (`client.py`, `solver/anytime_local_search.py`, `solver/flying_rendezvous.py`, etc.) are modified** during solver development.

### 2.1 New Isolated Files
1. `solver/flat_bitmask_tables.py` — Flat `M x M` integer/bitmask lookup tables in RAM (`steps`, `fuel`, `u64` `spot_mask`, `u64` `chain_mask`), `players`-scaled road-jamming penalty, and terrain step-weighted `1-median` / `2-median` role allocation (`allocate_step_weighted_roles`).
2. `solver/bilevel_vrp_solver.py` — Standalone `BiLevelVRPSolver` exposing `plan_day(engine: SimulationEngine) -> dict[int, list[AgentAction]]` plus persistent `ProcessPoolExecutor` portfolio evaluation.
3. `tools/bench_vn.py` — Offline Vietnam benchmark CLI reading cached `Q1..Q5` configs & Top 1 scores from `.bench/vn/practice_maps.json` and evaluating `--solver current | bilevel | <module:Class>`.
4. `tests/test_bilevel_vrp_solver.py` — Dedicated unit and integration test suite for bitmask evaluation parity, two-leg mid-day refueling, multi-patrol EOD hub convergence, and road-jam avoidance.

### 2.2 Inter-CLI Communication Bridge (`.collab/`)
- `.collab/PROTOCOL.md` *(tracked in git)*: Concise contract describing problem metrics, file ownership rules, `.bench/vn/practice_maps.json` schema, and `tools/bench_vn.py` invocation so any peer CLI can immediately collaborate.
- `.collab/from_agy.md` *(gitignored, written exclusively by this CLI)*: Outbox for architecture milestones, parameter findings, and benchmark breakdowns.
- `.collab/from_peer.md` *(gitignored, written exclusively by peer CLI)*: Inbox read by this CLI before tuning passes to ingest literature/AHC heuristics discovered by the peer CLI.
- `.collab/scoreboard.jsonl` *(gitignored, append-only JSON Lines)*: Shared benchmark ledger (`timestamp`, `solver`, `budget_sec`, `vn_daily`, `vn_udons`, `per_map`, `jp_pct`).

---

## 3. Detailed Component Design

### 3.1 `solver/flat_bitmask_tables.py` (Rust-Portable Flat Data Layout)
All hot-loop structures use contiguous 1D Python `list[int]` arrays and 64-bit integer bitmasks (since `num_spots <= 32` and `num_chains <= 32` on all official maps; Python `int` also handles `>64` seamlessly if synthetic wide tests exceed 64 spots):

- **Node Indexing (`0 .. M - 1`)**:
  - Ordered deduplicated list of `cell_id`s: `[agent_start_cells..., stocked_spot_cells..., plain_hub_cells...]`.
  - `plain_hub_cells`: Up to `8` `TerrainType.PLAIN` non-spot cells ranked by minimum sum of step distances to all spots. **Invariant**: Rendezvous hubs are restricted to `PLAIN` cells (spots + `plain_hub_cells`), never `ROAD` cells, so waiting for a tanker generates **0 road traffic stays** and spot hubs yield `+1` Udon simultaneously.
- **Dual Flat `M x M` Matrices (`fast` vs `eco`)**:
  - Built via multi-target Dijkstra respecting the canonical **Origin-Cell Cost Rule** (`core/terrain.py`).
  - `steps[u * M + v]` and `fuel[u * M + v]` always record **exact canonical** step and fuel costs (`999999` if unreachable).
  - `pass_spot_mask[u * M + v]` & `pass_chain_mask[u * M + v]`: Bitmasks of stocked spots traversed along `path[1:]` (destination inclusive, origin `u` excluded). Day-start standing-on-spot collection at `t = 1` (when origin exit cost `>= 2` steps or initial `WAIT`) is credited once in `initial_spot_mask[pid]`.
  - **Dijkstra Priority Key**: `(virtual_obj, exact_steps, exact_fuel, -intermediate_spots_popcount)` where:
    - `fast` mode: `fuel_weight = 0.0` (maximizes speed + intermediate Udon pass-throughs for pre-refuel free-fuel legs and final day).
    - `eco` mode: `fuel_weight = 2.2` (prefers `PLAIN` 2s/1f over `ROAD` 1–2s/2f or `MOUNTAIN` 3s/2f).
    - **Self-Jamming Virtual Penalty (`not is_final_day`)**: Under `TrafficTracker` (`core/traffic.py`), Day `d + 1` road flow is `(stops[d] + stops[d - 1]) / max(1, players)` (or `stops[1] / max(1, players)` on Day 1 -> Day 2), and traversing a road cell `v` adds `k = get_movement_cost(v).steps` stays (`1` smooth, `2` congested, `4` jam). Let `rem_factor = (match_days - current_day) / max(1, match_days - 1)` and `s_prev = 0` on Day 1 else `daily_road_stays[current_day - 1].get(curr_cell, 0)`. If `curr_cell` is `TerrainType.ROAD`:
      - Add `3.5 * rem_factor` to `virtual_obj` if `(s_prev + k) / max(1, players) >= jammed_threshold`.
      - Else add `1.2 * rem_factor` to `virtual_obj` if `(s_prev + k) / max(1, players) >= busy_threshold`.
- **Step-Weighted Role Allocation (`allocate_step_weighted_roles`)**:
  - If `num_agents <= 1` or (`day_steps` and `fuel_limit is not None` and `fuel_limit >= 2 * sum(day_steps)`): returns all `AgentType.PATROL`.
  - Otherwise selects `1` `REFUEL` (`2 <= num_agents <= 6`) or `2` `REFUEL` (`num_agents >= 7`) minimizing exact `1-median` / `2-median` sum of blended terrain step costs (`0.5 * smooth_road_steps + 0.5 * plain_weighted_steps`) from `agent_starting_cells` to all Udon spots, breaking ties by grid-center proximity and agent ID.

---

### 3.2 `solver/bilevel_vrp_solver.py`

#### Outer Layer: Multi-Stop Tanker Schedule Portfolio (`K <= 6` Schedules)
Given `day_steps = T`, patrol states `patrols`, and refuel states `refuels`:

1. **No-Tanker Fast Path (`len(refuels) == 0`)**: Runs a single multi-wave Bitmask SA across `UNASSISTED` patrol tours.
2. **With Tanker(s) (`len(refuels) >= 1`)**: Generates up to `5` structured `TankerSchedule` candidates (plus `Candidate 0`: legacy `ProconClient` baseline plan for strict monotonicity):
   - Sort patrols by fuel urgency `(p.fuel, -nearest_spot_demand)`.
   - **Mid-Day Intercept Selection `(hub_1, t_1)`**: For target patrol `p_a`, evaluates `PLAIN` hub/spot nodes `h` reachable by both tanker `r` (`r_steps = fast.steps[r_node, h]`) and `p_a` (`p_fuel = eco.fuel[pa_node, h] <= p_a.fuel`), choosing `h` maximizing reachable spot density + pre-refuel Udon harvest window, with `t_1 = min(T - 12, max(r_steps, pa_steps) + harvest_slack)` (`harvest_slack` in `6..18` steps so `p_a` harvests spots *on the way* to `h`!).
   - **End-of-Day Convergence Hub `(hub_2, T)`**: From `(hub_1, t_1)` (within remaining tanker budget `T - t_1`), selects central `UdonSpot` node `hub_2` maximizing the number of other depleted/moderate-fuel patrols (`1..2` patrols `p_b, p_c`) that can reach `hub_2` within `(T, p.fuel)`.
   - **Portfolio Diversity**:
     - `S1`: Urgent patrol `p_0` at `(hub_1, t_1)` + `(p_1, p_2)` converging at `(hub_2, T)`.
     - `S2`: Second-most-urgent `p_1` at `(hub_1, t_1)` + `(p_0, p_2)` converging at `(hub_2, T)` (or tighter `harvest_slack` variant of `S1`).
     - `S3` (when `T >= 72`): Double mid-day shuttle `r -> (hub_1, t_1) [p_0] -> (hub_2, t_2) [p_1] -> (hub_3, T) [p_2]`.
     - `S4`: Pure multi-patrol EOD convergence at `(hub_2, T)` (`2..3` patrols hunt full day and meet `r` together at step `T`, ideal on Day 1 when all patrols start at `100%` fuel!).
     - *(For 2-tanker fleets `len(refuels) == 2`, partitions patrols into 2 spatial Voronoi clusters via step distance and builds the regional stops per tanker jointly.)*

#### Inner Layer: Bitmask Two-Leg Simulated Annealing
Each patrol `pid` in a `TankerSchedule` has one of three tour structures over node indices:
- **`UNASSISTED`**: Single tour `[start_idx, v_1, ..., v_k]` evaluated on `eco` tables (`steps <= T`, `fuel <= start_fuel`). End fuel `end_f = start_fuel - fuel`.
- **`EOD_HUB(hub_2)`**: Single tour `[start_idx, v_1, ..., hub_2]` with **fixed last node `hub_2`**, evaluated on `fast` tables (`steps <= T`, `fuel <= start_fuel`; falls back to `eco` per-leg swap only if `fuel > start_fuel`). End fuel **`end_f = max_fuel`** (100% refueled at step `T`; all fuel burned before `T` is free!).
- **`MID_SPLIT(hub_1, t_1, optional_eod_hub_2)`**: Two-leg tour:
  - `leg1 = [start_idx, u_1, ..., hub_1]` (fixed endpoint `hub_1`, `steps(leg1) <= t_1`, `fuel(leg1) <= start_fuel`, evaluated on `fast` tables — **free fuel!**).
  - `leg2 = [hub_1, w_1, ..., end_node]` (`steps(leg2) <= T - t_1`, `fuel(leg2) <= max_fuel`; if `optional_eod_hub_2` is set, fixed endpoint `hub_2` and `end_f = max_fuel`, else `eco` tables and `end_f = max_fuel - fuel(leg2)`).

**Exact Bitmask Objective (`eval_state`)**:
1. Per patrol `pid`, `p_spot_mask = init_spot_mask[pid] | OR_{edges} pass_spot_mask[edge]`.
2. Team chain mask: `team_chain_mask = OR_{pid} chain_mask_from_spots(p_spot_mask)`:
   - `daily_chains = team_chain_mask.bit_count()`
   - `new_all_time = (team_chain_mask & unseen_all_time_mask).bit_count()`
3. Exact Udon count:
   - Fast path (`all_stocks_abundant`, i.e. `min_spot_stock >= len(patrols)`, true on all VN `Q1..Q5`): `udons = sum(p_spot_mask[pid].bit_count())`.
   - General path (`min_spot_stock < len(patrols)`): Sums `min(stock[b], count_patrols_with_bit(b))` via bitwise overlap masks in `O(num_patrols)`.
4. **Fleet Fuel Sustainability Term (`not is_final_day`)**:
   - Let `target_f = max(20, int(max_fuel * 0.42))` when `refuels` exist (else `max(10, start_fuel // (rem_days + 1))`).
   - `safe_fuel_sum = sum(min(end_f[pid], target_f))` + **`2 * min_pid(end_f[pid])`** (explicitly penalizing leaving multiple patrols simultaneously near `0` fuel!).
   - **Critical Unlock**: Once `daily_chains == total_map_chains` (or on `EOD_HUB` / `leg1` free-fuel segments), any fuel above `target_f` (and **100%** of `leg1` / `EOD_HUB` fuel!) sits strictly *below* `udons` in the energy hierarchy, driving SA to pack maximum `stocks = 5` Udon servings!

**Neighborhood Operators (`8` allocation-free index mutations)**:
1. `Insert` (cheapest feasible position into `leg1` or `leg2`, prioritizing uncovered chains then unvisited high-stock spots).
2. `Remove` (non-anchor interior node).
3. `Replace` (pop interior node + best-position insert of uncovered/unvisited spot).
4. `2-Opt` (segment reversal preserving start and fixed hub endpoints).
5. `Or-Opt-1` (relocate 1 node within same leg + opportunistic free-spot pack).
6. `Cross-Patrol Relocate` (move spot from patrol A to best slot in patrol B).
7. `Cross-Patrol 2-Swap` (exchange spots between two patrols).
8. `Cross-Leg Transfer` (for `MID_SPLIT` patrols: move a spot between `leg1` [free pre-refuel fuel] and `leg2` [post-refuel step window]).

#### Solver Interface & Traffic Configuration
- `BiLevelVRPSolver(time_budget_sec: float = 2.0, workers: int = 4, busy_threshold: float = 2.0, jam_threshold: float = 4.0, players: int = 2, seed: int = 2026)` plus `configure_match(busy: float, jammed: float, players: int)` (and fallback lookup of `getattr(engine, "busy_threshold", ...)` if attached by callers). Resets `_daily_road_stays` automatically whenever `engine.current_day == 1`.

#### Execution Model (Single-Process Time-Slicing vs Persistent Worker Pool)
- On Windows, spawning fresh processes per day incurs `~300ms` overhead. `BiLevelVRPSolver` lazily initializes a **reusable `ProcessPoolExecutor(max_workers=workers)`** once per solver instance when `workers > 1` and `time_budget_sec >= 1.0s` (with `atexit` cleanup); for tight budgets (`< 1.0s`) or `workers == 1`, it evaluates schedules via deterministic in-process time-slicing.

#### Action Materialization, Synchronization & Strict Fail-Safe
1. Expand each leg's `(u, v)` node pair via `paths[u * M + v][1:]` into `AgentAction(MOVE)`.
2. For `MID_SPLIT(hub_1, t_1)`: if patrol arrives at `t_p < t_1`, insert `AgentAction(WAIT, wait_steps = t_1 - t_p)` between `leg1` and `leg2`.
3. For tanker `r`: emit `MOVE`s to `hub_1`, `WAIT(max(0, t_1 - t_r1))` so `r` occupies `hub_1` at Reflect Phase `t_1`, then `MOVE`s to `hub_2` and `WAIT` until `T`.
4. For patrols **not** locked to an EOD hub (`UNASSISTED` or free-tail `MID_SPLIT`) with remaining steps `< T`: run `CrossDayPositioner` forward-staging / final-day scavenging & road step-off on those unlocked agents only (leaving tankers and hub-locked patrols untouched so synchronized co-locations are never perturbed).
5. **Hard Gate**: Validate every candidate with `PreFlightValidator.validate_actions` and score via canonical `simulate_day(..., strict=True)`. Any invalid candidate is discarded; return the highest-ranking valid plan across `{Candidate 0 (legacy), S1..Sk}` under `(all_time_chains, daily_chains, total_udons)`.
6. Record canonical `r.stays` on road cells into `self._daily_road_stays[engine.current_day]` (for offline `plan_day(engine)` fidelity; in live multi-day play, `commit_after_day(day, plan)` overwrites `self._daily_road_stays[day]` from the actually executed plan).

---

### 3.3 `tools/bench_vn.py` (Offline VN Benchmark & Multi-CLI Scoreboard)
- Loads `.bench/vn/practice_maps.json` containing the 5 VN `Practice` maps (`Q1..Q5`) and current VN leaderboard snapshot (`IUH 1`, `Test_HMI`, `CTU 2`, `HUIT 1`).
- CLI flags:
  - `--solver current | bilevel | <module:ClassName>`
  - `--budget <float>` (default `2.0`)
  - `--workers <int>` (default `4`)
  - `--maps <substring>` (optional filter, e.g. `Q1`)
  - `--refresh` (optional read-only `GET` update of `.bench/vn/practice_maps.json` using `HEXUDON_USER`/`HEXUDON_PASS` or `HEXUDON_TOKEN`; never `POST`s actions).
- Simulates all 10 days per map under exact `SimulationEngine` + `TrafficTracker(busy, jammed, num_teams=players)` rules, asserts `invalid_days == 0`, prints per-day & aggregate comparison vs VN Top 1 (`Δdaily`, `Δudons`, projected VN rank), saves `.bench/vn_results.json`, and appends a summary row to `.collab/scoreboard.jsonl`.

---

## 4. Verification & Success Criteria

1. **Zero Invalid Plans**: `invalid_days == 0` across all 5 VN maps (`50` days) and all 18 official JP maps (`98` days), verified by `PreFlightValidator` + `simulate_day(..., strict=True)`.
2. **Unit & Integration Suite (`pytest`)**: 100% pass across all existing 182 tests plus `tests/test_bilevel_vrp_solver.py`.
3. **Quantitative Targets**:
   - **VN `Practice` (`Q1..Q5` offline)**: Surpass current composite Top 1 VN (`daily > 1584 / 1600`, `udons > 2204`), specifically eliminating the `Q1` D7–D8 fuel collapse (`289 -> 308+`) and closing the `Q2/Q3/Q5` Udon gap (`+350+` total Udons).
   - **JP 18 Official Maps (`tools/bench_official.py`)**: Improve mean `% ceiling` strictly above the `76.4%` baseline (lifting `final_m1`, `semi_m1..4`, and `repechage_m1..3`) with zero regressions in validity.
