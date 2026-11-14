# Bi-Level Tanker-Schedule Portfolio & Bitmask Two-Leg VRP Solver Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a Rust-portable flat-array/bitmask multi-stop tanker portfolio + two-leg Simulated Annealing solver (`BiLevelVRPSolver`) and offline VN benchmark suite (`tools/bench_vn.py`) that surpasses VN Top 1 (`> 1584/1600 daily chains, > 2204 udons`) across `Q1..Q5` and improves the 18 official JP maps (`> 76.4%` mean ceiling) with `0` invalid days.

**Architecture:** Precomputes contiguous 1D `M x M` step/fuel/bitmask tables (`fast` for free pre-refuel/final-day legs and `eco` for unassisted fuel-conserving legs) with `PLAIN`-only rendezvous hubs and 2-day sliding-window road-jam virtual penalties (`solver/flat_bitmask_tables.py`). An outer portfolio generates diverse `1..3`-stop tanker schedules (`1..2` mid-day intercepts + multi-patrol EOD hub convergence) while an inner allocation-free 8-operator Simulated Annealing engine optimizes two-leg patrol tours under exact `u64`/`int` bitmask popcount objectives, validated strictly through `PreFlightValidator` and `simulate_day(..., strict=True)` (`solver/bilevel_vrp_solver.py`).

**Tech Stack:** Python 3.11+ standard library only (`heapq`, `math`, `random`, `time`, `concurrent.futures`, `dataclasses`, `json`, `argparse`), `pytest` for verification.

**Spec:** `docs/superpowers/specs/2026-11-14-bilevel-bitmask-vrp-design.md`

## Global Constraints

- **Zero Modification of Existing Baseline Solver Files:** Do NOT edit `client.py`, `solver/anytime_local_search.py`, `solver/flying_rendezvous.py`, `solver/cross_day_positioner.py`, `solver/fleet_role_allocator.py`, `core/*`, or `tools/bench_official.py`.
- **Dual-CLI Git Safety:** A second CLI is concurrently active in `ASSUMPTIONS.md`, `build_native.ps1`, `docs_analysis/`, `fast_core/`, and `solver_exact/`. **NEVER** run `git add -A`, `git add .`, `git checkout -- .`, or `git clean`. Stage explicit file paths owned by this plan only.
- **VN Server Read-Only Boundary:** Never send `POST` actions, role declarations, or resets to `https://hexudon.hairbui76.id.vn`, and never hardcode or commit credentials/tokens.
- **Canonical Hex & Step Rules:** Even-r hex grid (`y % 2 == 0` shifted right), origin-cell movement cost (`PLAIN=(2s,1f)`, `MOUNTAIN=(3s,2f)`, `ROAD=(1/2/4s, 2f)`, `POND=impassable`), Q6 Reflect order (`fuel -> move -> udon -> refuel -> traffic`), `invalid_days == 0` enforced via `PreFlightValidator.validate_actions` + `simulate_day(..., strict=True)`.
- **Rust-Portable Flat Data Layout:** Hot-loop lookup tables use flat 1D `list[int]` (`u * M + v`) and integer bitmasks (`bit_count()`) with zero per-iteration heap allocations of dicts/sets in `eval_state`.

---

## File Structure

- **Create:** `solver/flat_bitmask_tables.py` — Flat `M x M` (`fast` + `eco`) shortest-path + intermediate-spot bitmask precomputation, `PLAIN` hub selection, 2-day `TrafficTracker` self-jamming penalty, and `allocate_step_weighted_roles`.
- **Create:** `solver/bilevel_vrp_solver.py` — `TankerSchedule` portfolio generator (`1..3` tanker stops, `1..2` tankers), 8-operator Two-Leg Bitmask SA, synchronized action materializer, unlocked-patrol overnight spot/plain finisher, persistent worker pool + time-sliced runner, and strict `BiLevelVRPSolver`.
- **Create:** `tools/bench_vn.py` — Offline VN Practice (`Q1..Q5`) + optional JP 18-map comparator CLI reading `.bench/vn/practice_maps.json`, writing `.bench/vn_results.json`, and appending `.collab/scoreboard.jsonl`.
- **Create:** `tests/test_bilevel_vrp_solver.py` — Comprehensive TDD suite covering flat bitmask parity, role allocation, two-leg mid-day + multi-patrol EOD refueling, road-jam avoidance, and `bench_vn` harness execution.

---

### Task 1: Flat Bitmask Lookup Tables & Step-Weighted Role Allocator

**Files:**
- Create: `solver/flat_bitmask_tables.py`
- Create: `tests/test_bilevel_vrp_solver.py`

**Interfaces:**
- Consumes:
  - `core.map.GameMap`, `core.terrain.TerrainType`, `core.terrain.RoadState`
  - `core.agent.AgentState`, `core.agent.AgentType`
  - `core.coordinates.cell_id_to_xy`
  - `solver.fleet_role_allocator.determine_optimal_refuel_count`
- Produces:
  - `INF_COST: int = 999_999`
  - `@dataclass class FlatModeMatrix`: `size: int`, `steps: list[int]`, `fuel: list[int]`, `pass_spot_mask: list[int]`, `pass_chain_mask: list[int]`, `paths: list[tuple[int, ...]]`
  - `@dataclass class DayBitmaskContext`:
    - `num_nodes: int`, `node_cells: list[int]`, `cell_to_node: dict[int, int]`
    - `spot_node_indices: list[int]`, `hub_node_indices: list[int]`
    - `num_spots: int`, `num_chains: int`, `all_chains_mask: int`, `unseen_chains_mask: int`
    - `spot_bit_to_chain_bit: list[int]`, `spot_stocks: list[int]`, `all_stocks_abundant: bool`
    - `node_own_spot_bit: list[int]`, `node_own_chain_bit: list[int]`
    - `fast: FlatModeMatrix`, `eco: FlatModeMatrix`, `tanker: FlatModeMatrix`
    - `chain_mask_from_spot_mask(self, spot_mask: int) -> int`
  - `build_day_bitmask_context(game_map: GameMap, agents: dict[int, AgentState], all_collected_chains: set[int], *, current_day: int = 1, match_days: int = 10, prev_day_road_stays: dict[int, int] | None = None, busy_threshold: float = 2.0, jam_threshold: float = 4.0, players: int = 2, max_plain_hubs: int = 8) -> DayBitmaskContext`
  - `allocate_step_weighted_roles(game_map: GameMap, agent_starting_cells: dict[int, int], day_steps: list[int] | None = None, fuel_limit: int | None = None) -> dict[int, AgentType]`

- [ ] **Step 1: Write failing unit tests for `flat_bitmask_tables.py` in `tests/test_bilevel_vrp_solver.py`**

```python
from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.map import GameMap, UdonSpot
from core.simulator import pad_plan, simulate_day
from core.terrain import RoadState, TerrainType
from solver.flat_bitmask_tables import (
    INF_COST,
    allocate_step_weighted_roles,
    build_day_bitmask_context,
)


def _make_corridor_map() -> GameMap:
    # 6x4 map: row 1 is ROAD, row 2 is PLAIN, row 0 has spots on PLAIN
    terrain = [TerrainType.PLAIN] * (6 * 4)
    for x in range(6):
        terrain[1 * 6 + x] = TerrainType.ROAD
    terrain[2 * 6 + 3] = TerrainType.MOUNTAIN
    terrain[3 * 6 + 2] = TerrainType.POND
    spots = {
        0 * 6 + 1: UdonSpot(spot_id=0, cell_id=1, chain_id=10, max_stock=5, current_stock=5),
        0 * 6 + 4: UdonSpot(spot_id=1, cell_id=4, chain_id=20, max_stock=5, current_stock=5),
        2 * 6 + 5: UdonSpot(spot_id=2, cell_id=17, chain_id=10, max_stock=2, current_stock=2),
    }
    road_states = {1 * 6 + x: RoadState.SMOOTH for x in range(6)}
    return GameMap(width=6, height=4, terrain_grid=terrain, spots=spots, road_states=road_states)


def test_flat_matrix_exact_parity_with_simulator():
    gm = _make_corridor_map()
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=12, fuel=40, max_fuel=40),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=13, fuel=40, max_fuel=40),
    }
    ctx = build_day_bitmask_context(gm, agents, all_collected_chains={10}, current_day=1, match_days=5)
    assert all(gm.terrain_grid[ ctx.node_cells[h] ] == TerrainType.PLAIN for h in ctx.hub_node_indices)

    u = ctx.cell_to_node[12]
    for v in ctx.spot_node_indices:
        for mat in (ctx.fast, ctx.eco):
            idx = u * ctx.num_nodes + v
            steps = mat.steps[idx]
            fuel = mat.fuel[idx]
            path = mat.paths[idx]
            assert steps < INF_COST
            acts = [AgentAction(AgentActionType.MOVE, target_cell_id=c) for c in path[1:]]
            plan = pad_plan(gm, agents, {0: acts, 1: []}, day_steps=steps)
            res = simulate_day(gm, agents, plan, day_steps=steps, strict=True)
            assert res.valid, res.error
            assert res.cells[0] == ctx.node_cells[v]
            assert 40 - res.fuels[0] == fuel
            spot_mask = mat.pass_spot_mask[idx]
            assert spot_mask.bit_count() == len(res.collected[0])
            chain_mask = ctx.chain_mask_from_spot_mask(spot_mask)
            assert chain_mask.bit_count() == len(res.chains)


def test_self_jam_penalty_prefers_plain_when_road_near_jam():
    terrain = [TerrainType.PLAIN] * (5 * 3)
    # Row 0: start (0,0)->(4,0) via row 0 ROAD vs row 1 PLAIN
    for x in range(1, 4):
        terrain[x] = TerrainType.ROAD
    spots = {4: UdonSpot(spot_id=0, cell_id=4, chain_id=1, max_stock=3, current_stock=3)}
    road_states = {x: RoadState.CONGESTED for x in range(1, 4)}
    gm = GameMap(width=5, height=3, terrain_grid=terrain, spots=spots, road_states=road_states)
    agents = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=50, max_fuel=50)}
    ctx = build_day_bitmask_context(
        gm,
        agents,
        set(),
        current_day=2,
        match_days=10,
        prev_day_road_stays={1: 1, 2: 1, 3: 1},
        busy_threshold=1.0,
        jam_threshold=2.0,
        players=1,
    )
    u = ctx.cell_to_node[0]
    v = ctx.cell_to_node[4]
    path = ctx.fast.paths[u * ctx.num_nodes + v]
    assert not any(gm.terrain_grid[c] == TerrainType.ROAD for c in path[1:-1])


def test_step_weighted_role_allocator_avoids_mountain_trapped_spawn():
    # Agent 0 is topologically 2 hops from spots through MOUNTAIN (6 steps each),
    # Agent 1 is 3 hops through SMOOTH ROAD/PLAIN (3-4 steps total).
    terrain = [TerrainType.PLAIN] * (6 * 3)
    terrain[1] = TerrainType.MOUNTAIN
    terrain[7] = TerrainType.MOUNTAIN
    terrain[13] = TerrainType.ROAD
    terrain[14] = TerrainType.ROAD
    spots = {
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=1, max_stock=5, current_stock=5),
        8: UdonSpot(spot_id=1, cell_id=8, chain_id=2, max_stock=5, current_stock=5),
    }
    gm = GameMap(width=6, height=3, terrain_grid=terrain, spots=spots, road_states={13: RoadState.SMOOTH, 14: RoadState.SMOOTH})
    starts = {0: 0, 1: 12, 2: 5}
    roles = allocate_step_weighted_roles(gm, starts, day_steps=[60, 60], fuel_limit=40)
    assert sum(1 for r in roles.values() if r == AgentType.REFUEL) == 1
    assert roles[0] == AgentType.PATROL
```

- [ ] **Step 2: Run pytest on `tests/test_bilevel_vrp_solver.py` to confirm expected ImportError**

Run: `python -m pytest tests/test_bilevel_vrp_solver.py -q`
Expected: FAIL with `ModuleNotFoundError: No module named 'solver.flat_bitmask_tables'`.

- [ ] **Step 3: Implement `solver/flat_bitmask_tables.py`**

Implement `FlatModeMatrix`, `DayBitmaskContext`, multi-target origin-cost Dijkstra with exact `(steps, fuel, pass_spot_mask, pass_chain_mask, paths)` and 2-day `TrafficTracker` virtual jam penalty, `PLAIN`-only hub selection (`up to max_plain_hubs`), and `allocate_step_weighted_roles` (`0.5 * smooth_road_steps + 0.5 * plain_steps` exact 1-median / 2-median).

- [ ] **Step 4: Run pytest to verify Task 1 tests pass**

Run: `python -m pytest tests/test_bilevel_vrp_solver.py -v`
Expected: `3 passed`.

- [ ] **Step 5: Commit Task 1**

```powershell
git add solver/flat_bitmask_tables.py tests/test_bilevel_vrp_solver.py
git commit -m "feat(solver): add flat bitmask lookup tables and step-weighted role allocator"
```

---

### Task 2: Multi-Stop Tanker Schedule Portfolio & Bitmask Two-Leg SA (`BiLevelVRPSolver`)

**Files:**
- Create: `solver/bilevel_vrp_solver.py`
- Modify: `tests/test_bilevel_vrp_solver.py`

**Interfaces:**
- Consumes:
  - `DayBitmaskContext`, `FlatModeMatrix`, `INF_COST`, `build_day_bitmask_context` from `solver.flat_bitmask_tables`
  - `SimulationEngine`, `simulate_day`, `pad_plan` from `core.simulator`
  - `PreFlightValidator` from `core.match_cache`
  - `ProconClient` from `client` (Candidate 0 strict monotonicity baseline)
- Produces:
  - `PatrolTourKind` (`UNASSISTED = 0`, `EOD_HUB = 1`, `MID_SPLIT = 2`)
  - `@dataclass class PatrolAssignment`: `agent_id: int`, `kind: int`, `mid_hub_node: int = -1`, `mid_step: int = 0`, `eod_hub_node: int = -1`
  - `@dataclass class TankerStop`: `hub_node: int`, `sync_step: int`
  - `@dataclass class TankerSchedule`: `name: str`, `tanker_stops: dict[int, list[TankerStop]]`, `patrol_assignments: dict[int, PatrolAssignment]`
  - `generate_tanker_schedules(ctx: DayBitmaskContext, game_map: GameMap, agents: dict[int, AgentState], day_steps: int, is_final_day: bool) -> list[TankerSchedule]`
  - `class BiLevelVRPSolver`:
    - `__init__(self, time_budget_sec: float = 2.0, workers: int = 1, busy_threshold: float = 2.0, jam_threshold: float = 4.0, players: int = 2, seed: int = 2026, include_legacy_baseline: bool = True)`
    - `configure_match(self, busy: float, jammed: float, players: int) -> None`
    - `commit_after_day(self, day: int, plan: dict[int, list[AgentAction]], game_map: GameMap, agents: dict[int, AgentState], day_steps: int) -> None`
    - `plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]`
    - `close(self) -> None`

- [ ] **Step 1: Append failing tests for `BiLevelVRPSolver` to `tests/test_bilevel_vrp_solver.py`**

Add tests verifying:
1. **Mid-day + Multi-patrol EOD refueling in a single day**: 3 patrols starting with tight fuel (`8..12`) + 1 tanker on a `12x8` map with `day_steps = 46`, `max_fuel = 40`: `BiLevelVRPSolver` refuels `>= 2` patrols on the same day, achieves strictly more chains/udons than unassisted fuel allows, and passes `simulate_day(..., strict=True)`.
2. **Pre-refuel free-fuel Udon harvesting**: Patrol assigned `EOD_HUB` or `MID_SPLIT` harvests extra multi-stock spots before its scheduled refuel and still finishes at `max_fuel`.
3. **Multi-day sustainability (`invalid_days == 0`)**: 5-day synthetic match with `4 PATROL + 1 REFUEL` runs end-to-end with `0` invalid days and healthy fleet fuel across all 5 days.

- [ ] **Step 2: Run pytest to confirm expected failure**

Run: `python -m pytest tests/test_bilevel_vrp_solver.py -q`
Expected: FAIL with `ModuleNotFoundError: No module named 'solver.bilevel_vrp_solver'`.

- [ ] **Step 3: Implement `solver/bilevel_vrp_solver.py`**

Implement:
- `generate_tanker_schedules`:
  - `S0_unassisted` (when `len(refuels) == 0` or final-day fallback).
  - `S1_mid_plus_eod`: Most urgent patrol `p_0` intercepted at `(hub_1, t_1)` (`harvest_slack` so `p_0` sweeps spots on `leg1`), plus `1..2` other patrols converging with tanker at central spot `(hub_2, T)`.
  - `S2_alt_mid_plus_eod`: Second-urgent patrol or expanded `harvest_slack` mid-day intercept + `1..2` EOD hub patrols.
  - `S3_triple_shuttle` (when `T >= 68`): `r -> (hub_1, t_1) [p_0] -> (hub_2, t_2) [p_1] -> (hub_3, T) [p_2, p_3]` refueling 3–4 patrols in one day!
  - `S4_pure_multi_eod`: `2..3` patrols sweep full day on `fast` free-fuel legs and converge together at `(hub_eod, T)` (ideal on Day 1 when all patrols start at `100%` fuel, and for massive Udon harvesting!).
  - `S5_final_burst` / `2-tanker Voronoi` support when `len(refuels) >= 2`.
- `run_two_leg_bitmask_sa`:
  - Greedy chain-first + Udon-second constructive initializer respecting `(leg1, leg2)` step/fuel limits.
  - Allocation-free `eval_state` using integer bitmasks (`new_all_time`, `daily_chains`, `udons` exact stock-capped count, `safe_fuel_sum + 2 * min_end_f`, overnight distinct-chain spot parking bonus).
  - All 8 neighborhood mutations (`Insert`, `Remove`, `Replace`, `2-Opt`, `Or-Opt-1`, `Cross-Patrol Relocate`, `Cross-Patrol 2-Swap`, `Cross-Leg Transfer`) with exponential SA temperature cooling + mid-run reheat to best state.
- Synchronized action materializer:
  - Expands `leg1` (`fast` matrix, automatically swapping individual edges to `eco` only if `leg1_fuel > start_fuel`), inserts exact `WAIT(t_sync - used_steps)` at `hub_1`, expands `leg2`, pads EOD hub wait to `T`, builds exact tanker `MOVE + WAIT` trajectory across stops, and upgrades idle tail steps of unlocked `UNASSISTED` / free-tail `MID_SPLIT` patrols onto nearby unvisited spots or `PLAIN` cells (never perturbing synchronized hubs!).
  - Candidate 0 runs fast Phase 1 + short Phase 2 slice from `ProconClient` when `include_legacy_baseline=True`; every candidate is checked by `PreFlightValidator.validate_actions` and ranked by canonical `simulate_day(..., strict=True)` + fleet end-fuel tie-break on non-final days.

- [ ] **Step 4: Run pytest to verify all unit & existing regression tests pass**

Run: `python -m pytest tests/test_bilevel_vrp_solver.py -v`
Expected: All tests PASS.

- [ ] **Step 5: Commit Task 2**

```powershell
git add solver/bilevel_vrp_solver.py tests/test_bilevel_vrp_solver.py
git commit -m "feat(solver): implement bi-level tanker portfolio and bitmask two-leg SA solver"
```

---

### Task 3: Offline VN Benchmark CLI & Multi-CLI Scoreboard (`tools/bench_vn.py`)

**Files:**
- Create: `tools/bench_vn.py`
- Modify: `tests/test_bilevel_vrp_solver.py`

**Interfaces:**
- Consumes:
  - `.bench/vn/practice_maps.json`
  - `BiLevelVRPSolver` (`solver.bilevel_vrp_solver`), `allocate_step_weighted_roles` (`solver.flat_bitmask_tables`)
  - `LivePipeline` (`tools.bench_official`), `allocate_fleet_roles` (`solver.fleet_role_allocator`)
  - `SimulationEngine`, `pad_plan`, `simulate_day` (`core.simulator`), `TrafficTracker` (`core.traffic`), `parse_config`, `build_agents` (`core.wire`)
- Produces:
  - `run_vn_map(entry: dict, solver_spec: str = "bilevel", budget_sec: float = 2.0, workers: int = 1) -> dict`
  - CLI `python tools/bench_vn.py [--solver bilevel|current|<mod:Cls>] [--budget 2.0] [--workers 4] [--maps Q1] [--jp] [--refresh] [--out .bench/vn_results.json]`

- [ ] **Step 1: Add smoke test for `tools/bench_vn.py` (`run_vn_map`) in `tests/test_bilevel_vrp_solver.py`**

Add a fast test running `run_vn_map` on a tiny synthetic 2-day map entry with both `solver_spec="bilevel"` and `solver_spec="current"` at `budget_sec=0.15`, asserting `invalid_days == 0` and valid output schema.

- [ ] **Step 2: Run pytest to confirm expected failure**

Run: `python -m pytest tests/test_bilevel_vrp_solver.py -k bench_vn -v`
Expected: FAIL with `ModuleNotFoundError: No module named 'tools.bench_vn'`.

- [ ] **Step 3: Implement `tools/bench_vn.py`**

Implement `load_solver_and_roles`, `run_vn_map`, optional `--jp` 18-map official benchmark mode (using `MultiTeamSimulationEngine` with `BiLevelVRPSolver` as `T0` without modifying `tools/bench_official.py`!), optional read-only `--refresh` via env vars `HEXUDON_USER`/`HEXUDON_PASS` or `HEXUDON_TOKEN`, rich per-map/per-day comparison table against VN Top 1, `.bench/vn_results.json` output, and `.collab/scoreboard.jsonl` append.

- [ ] **Step 4: Run pytest to verify Task 3 passes**

Run: `python -m pytest tests/test_bilevel_vrp_solver.py -v`
Expected: All tests PASS.

- [ ] **Step 5: Commit Task 3**

```powershell
git add tools/bench_vn.py tests/test_bilevel_vrp_solver.py
git commit -m "feat(bench): add offline VN Practice benchmark and dual-CLI scoreboard tool"
```

---

### Task 4: Full VN (`Q1..Q5`) & Official JP (18 Maps) Benchmarking, Tuning & Final Verification

**Files:**
- Modify (if tuning needed): `solver/bilevel_vrp_solver.py`, `solver/flat_bitmask_tables.py`, `tests/test_bilevel_vrp_solver.py`
- Update (gitignored runtime bridge): `.collab/from_agy.md`, `.collab/scoreboard.jsonl`

**Interfaces:**
- Consumes: `tools/bench_vn.py`, `.collab/from_peer.md`
- Produces: Verified benchmark results beating VN Top 1 (`daily > 1584/1600`, `udons > 2204`) and lifting JP 18 maps (`mean %ceiling > 76.4%`, `invalid_days == 0`).

- [ ] **Step 1: Read `.collab/from_peer.md` and run initial VN offline benchmark (`Q1..Q5`)**

Run: `python tools/bench_vn.py --solver bilevel --budget 2.0 --workers 4`
Inspect per-day chains, udons, end patrol fuels, and jammed road counts across `Q1..Q5`.

- [ ] **Step 2: Targeted algorithmic refinement based on per-day diagnostics**

Inspect any remaining `< 32/32` days on `Q1` or `Q4` and Udon harvest efficiency on `Q2/Q3/Q5`; refine tanker stop timing/hub scoring or SA operator weights in `solver/bilevel_vrp_solver.py` and re-benchmark until `vn_daily > 1584` and `vn_udons > 2204`.

- [ ] **Step 3: Run 18-map Official JP Benchmark (`--jp`) to verify generalization (`> 76.4%`, `0` invalid days)**

Run: `python tools/bench_vn.py --solver bilevel --budget 2.0 --workers 4 --jp`
Expected: `mean %ceiling > 76.4%`, `invalid_days == 0`.

- [ ] **Step 4: Run full test suite (`HEXUDON_E2E=1 pytest`)**

Run: `$env:HEXUDON_E2E="1"; python -m pytest -q`
Expected: `182 + new tests` all PASS, `0` failures.

- [ ] **Step 5: Update `.collab/from_agy.md` with final scores & commit any tuning changes**

```powershell
git add solver/flat_bitmask_tables.py solver/bilevel_vrp_solver.py tools/bench_vn.py tests/test_bilevel_vrp_solver.py
git commit -m "perf(solver): tune bi-level tanker portfolio and bitmask SA to surpass VN Top 1"
```
