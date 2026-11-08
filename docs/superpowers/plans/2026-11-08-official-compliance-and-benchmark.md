# SP1: Official Compliance & Real-Map Benchmark Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make every plan our client sends valid on the official servers (VN practice server and the official JP `procon-server`), with one canonical simulator that reproduces the official step semantics, and a benchmark that measures the live pipeline on the 18 official maps.

**Architecture:** Fix the hex layout (even-r) in `core/coordinates.py`; add one canonical `simulate_day()` (+ `pad_plan()`) in `core/simulator.py` and route the engine, validator, Phase-2 guard and multi-team arena through it; add `core/wire.py` (official JSON + 0..5/negative action encoding), `server_api.py` (JP + VN HTTP adapters) and rewrite `http_client.py` as the match runner. Benchmark = `tools/bench_official.py` over `official/jp/maps/*.json` with N teams for shared traffic. Ground truth = the official JP server, driven by `tools/jp_e2e.py`.

**Tech Stack:** Python 3.12, pytest, httpx (already installed), official `procon-server-windows-amd64.exe` (in `official/jp/server/`, git-ignored).

**Spec:** `docs/superpowers/specs/2026-11-08-official-compliance-and-benchmark-design.md`

## Global Constraints

- Source of truth order: VN server behaviour (`/api/game/replay`) > `official/vn/` statement > JP Q&A `official/jp/docs/` (Q1–Q62, Q6 table).
- Hex layout: **even rows shifted right**; directions `0` up-left, `1` up-right, `2` right, `3` down-right, `4` down-left, `5` left; `≤ -1` = wait `|n|` steps. (Verified on the official JP server 2026-11-08: from (3,2) dir0→(3,1), (3,3) dir0→(2,2), (3,4) dir1→(4,3), (3,5) dir1→(3,4), (3,1) dir4→(2,2), (2,2) dir4→(2,3), (4,3) dir3→(4,4), (3,4) dir3→(4,5).)
- Wire terrain codes: `0` plain, `1` road, `2` mountain, `3` pond. Wire road status: `0` smooth, `1` busy, `2` jammed.
- Step semantics (Q6): step 0 = action phase only; steps 1..N−1 = reflect then action; step N = reflect only. Reflect order: fuel consumption → move → udon (lower agent index first, Q26) → refuel (co-located patrol ← refuel car, full tank) → traffic count (every agent, every cell).
- Fuel is consumed **on arrival** (reflect phase); a patrol in transit stays on its origin cell and can be refuelled there. A move is invalid iff fuel < cost **at consumption time** (Q6 table: patrol A dispatches with fuel 1, is refuelled at step 2, consumes 2 at step 3 – valid).
- A day plan must sum to exactly the day's steps; one invalid action rejects the whole plan (Q6, Q55). We always pad a trailing wait before validating/sending.
- Match parameters (`fuelLimits`, `daySteps`, `daySeconds`, `players`, thresholds) come from the server; no hard-coded fuel 12 / 2 s / 30 steps anywhere in the live path.
- Request rate ≤ 4 req/s (Q42 allows ~5).
- Ponytail rules (`AGENTS.md`): smallest diff, no new dependencies, delete over add; tests that encode the old wrong rules are updated to the official rule or deleted, never kept green by special-casing.
- Every task ends with `python -m pytest -q` fully green and a commit.

---

## File Structure

| File | Responsibility | Task |
|---|---|---|
| `core/coordinates.py` | even-r geometry, direction table | 1 |
| `visualizer/static/canvas_renderer.js` | draw even-r rows shifted right | 1 |
| `core/simulator.py` | `DayResult`, `simulate_day`, `pad_plan`, engine uses them | 2, 3 |
| `core/match_cache.py` | `PreFlightValidator` = pad + strict `simulate_day` | 3 |
| `solver/anytime_local_search.py` | `evaluate_team_score` via `simulate_day` | 3 |
| `mock_server/multi_team_engine.py` | per-team `simulate_day`, official traffic counting | 3 |
| `core/wire.py` (new) | official JSON parse/build, action encode/decode | 4 |
| `server_api.py` (new) | `JPServer`, `VNServer` HTTP adapters | 5 |
| `client.py` | planner fed from wire state; wire output | 6 |
| `http_client.py` (rewritten) | `run_match()` loop + CLI | 6 |
| `mock_server/map_generator.py` | `generate_official_config()` | 7 |
| `tools/bench_official.py` (new) | real-map benchmark of the live pipeline | 8 |
| `tools/jp_e2e.py` (new) | end-to-end vs official JP server | 9 |

---

### Task 1: Even-r hex geometry and direction table

**Files:**
- Modify: `core/coordinates.py` (whole file)
- Modify: `visualizer/static/canvas_renderer.js:95-103`
- Test: `tests/test_coordinates.py` (replace `test_neighbors_odd_r`, `test_boundary_neighbors`; add direction tests)

**Interfaces:**
- Produces: `direction_deltas(y) -> tuple[tuple[int,int], ...]` (index = direction 0..5), `neighbor_in_direction(x, y, d, width, height) -> tuple[int,int] | None`, `direction_between(x1, y1, x2, y2) -> int | None`; `get_neighbors(x, y, w, h)` now returns neighbours in direction order 0..5 (in-bounds only); `offset_to_cube`, `cube_to_offset`, `hex_distance` use even-r.

- [ ] **Step 1: Write the failing tests** — replace the two old neighbour tests in `tests/test_coordinates.py` with:

```python
from core.coordinates import direction_between, neighbor_in_direction

# Observed on the official JP procon-server (2026-11-08): (start, direction, end)
OFFICIAL_MOVES = [
    ((3, 2), 0, (3, 1)), ((3, 3), 0, (2, 2)), ((3, 4), 1, (4, 3)), ((3, 5), 1, (3, 4)),
    ((3, 1), 4, (2, 2)), ((2, 2), 4, (2, 3)), ((4, 3), 3, (4, 4)), ((3, 4), 3, (4, 5)),
]

def test_official_server_moves():
    for (x, y), d, end in OFFICIAL_MOVES:
        assert neighbor_in_direction(x, y, d, 8, 8) == end
        assert direction_between(x, y, *end) == d

def test_neighbors_even_r():
    assert get_neighbors(2, 2, 10, 10) == [(2, 1), (3, 1), (3, 2), (3, 3), (2, 3), (1, 2)]
    assert get_neighbors(2, 1, 10, 10) == [(1, 0), (2, 0), (3, 1), (2, 2), (1, 2), (1, 1)]

def test_boundary_neighbors():
    assert set(get_neighbors(0, 0, 10, 10)) == {(1, 0), (1, 1), (0, 1)}
    assert neighbor_in_direction(0, 0, 0, 10, 10) is None

def test_hex_distance_matches_bfs():
    from collections import deque
    w = h = 9
    for sx, sy in [(0, 0), (4, 4), (3, 5), (8, 1)]:
        dist = {(sx, sy): 0}
        q = deque([(sx, sy)])
        while q:
            x, y = q.popleft()
            for n in get_neighbors(x, y, w, h):
                if n not in dist:
                    dist[n] = dist[(x, y)] + 1
                    q.append(n)
        for (x, y), d in dist.items():
            assert hex_distance(sx, sy, x, y) == d
```

Keep `test_cell_id_conversions`, `test_offset_cube_roundtrip`, `test_hex_distance` as they are.

- [ ] **Step 2: Run to verify failure**

Run: `python -m pytest tests/test_coordinates.py -q`
Expected: FAIL (`ImportError: cannot import name 'direction_between'`).

- [ ] **Step 3: Implement** — replace `core/coordinates.py` with:

```python
from dataclasses import dataclass


@dataclass(frozen=True)
class HexCoord:
    q: int
    r: int
    s: int

    def __post_init__(self):
        if self.q + self.r + self.s != 0:
            raise ValueError(f"Invalid cube coordinates: {self.q} + {self.r} + {self.s} != 0")


# Official layout (Q&A Q1, verified on the official JP server 2026-11-08): EVEN rows are
# shifted right ("even-r"). Index = official direction (Q47): 0 up-left, 1 up-right,
# 2 right, 3 down-right, 4 down-left, 5 left.
_DIRS_EVEN_ROW = ((0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 0))
_DIRS_ODD_ROW = ((-1, -1), (0, -1), (1, 0), (0, 1), (-1, 1), (-1, 0))


def direction_deltas(y: int) -> tuple[tuple[int, int], ...]:
    return _DIRS_ODD_ROW if y & 1 else _DIRS_EVEN_ROW


def cell_id_to_xy(cell_id: int, width: int) -> tuple[int, int]:
    return (cell_id % width, cell_id // width)


def xy_to_cell_id(x: int, y: int, width: int) -> int:
    return y * width + x


def offset_to_cube(x: int, y: int) -> HexCoord:
    q = x - (y + (y & 1)) // 2
    return HexCoord(q, y, -q - y)


def cube_to_offset(coord: HexCoord) -> tuple[int, int]:
    return (coord.q + (coord.r + (coord.r & 1)) // 2, coord.r)


def hex_distance(x1: int, y1: int, x2: int, y2: int) -> int:
    q1 = x1 - (y1 + (y1 & 1)) // 2
    q2 = x2 - (y2 + (y2 & 1)) // 2
    dq, dr = q1 - q2, y1 - y2
    return (abs(dq) + abs(dr) + abs(dq + dr)) // 2


def neighbor_in_direction(x: int, y: int, d: int, width: int, height: int) -> tuple[int, int] | None:
    dx, dy = direction_deltas(y)[d]
    nx, ny = x + dx, y + dy
    return (nx, ny) if 0 <= nx < width and 0 <= ny < height else None


def direction_between(x1: int, y1: int, x2: int, y2: int) -> int | None:
    for d, (dx, dy) in enumerate(direction_deltas(y1)):
        if (x1 + dx, y1 + dy) == (x2, y2):
            return d
    return None


def get_neighbors(x: int, y: int, width: int, height: int) -> list[tuple[int, int]]:
    return [
        (x + dx, y + dy)
        for dx, dy in direction_deltas(y)
        if 0 <= x + dx < width and 0 <= y + dy < height
    ]
```

In `visualizer/static/canvas_renderer.js` change the odd-r lines to even-r:

```js
const q = x - Math.floor((y + (y & 1)) / 2);
```
```js
const isShifted = (y & 1) === 0;  // official layout: even rows shifted right
const cx = 40 + (x * SQRT3 * this.radius) + (isShifted ? (SQRT3 * this.radius) / 2 : 0);
```
(rename the later uses of `isOdd` in that function to `isShifted`).

- [ ] **Step 4: Run the coordinate tests, then the full suite**

Run: `python -m pytest tests/test_coordinates.py -q` → PASS.
Run: `python -m pytest -q`. Any other failure is a test that hard-codes odd-r cells/paths/distances: recompute its expected value under even-r (use `get_neighbors`/`hex_distance` in a REPL to derive it) and update the literal; do not change production code to satisfy an odd-r expectation.

- [ ] **Step 5: Commit**

```bash
git add core/coordinates.py visualizer/static/canvas_renderer.js tests/
git commit -m "fix(core): official even-r hex layout and direction table (verified on JP server)"
```

---

### Task 2: Canonical day simulator reproducing the official Q6 table

**Files:**
- Modify: `core/simulator.py` (add imports, `DayResult`, `simulate_day`, `pad_plan` above `class MatchScore`)
- Test: `tests/test_official_step_semantics.py` (new)

**Interfaces:**
- Consumes: `GameMap.get_neighbors`, `GameMap.get_movement_cost`, `AgentState`, `AgentAction`.
- Produces:
  - `DayResult(valid: bool, error: str, cells: dict[int,int], fuels: dict[int,int], collected: dict[int,set[int]], chains: set[int], udons: int, stays: dict[int,int], trace: list[dict[int, tuple[int,int]]])` — `collected` = spot_ids per agent (incl. pre-collected), `udons`/`chains` = gained in this simulation, `stays` = cell → agent count summed over reflect phases 1..N (all cells, all agents), `trace[t-1]` = agent → (cell, fuel) after reflect phase t (only when `record_trace=True`).
  - `simulate_day(game_map, agents, plan, day_steps, *, stock=None, strict=True, record_trace=False) -> DayResult` — never mutates inputs; agents processed in ascending `agent_id` (= server list order); `stock` defaults to `{cell: spot.current_stock}`.
  - `pad_plan(game_map, agents, plan, day_steps) -> dict[int, list[AgentAction]]` — every agent gets a plan whose steps sum to exactly `day_steps` (truncate at the first action that would overflow, then append one trailing WAIT).

- [ ] **Step 1: Write the failing test** — `tests/test_official_step_semantics.py`:

```python
"""Reproduces the official Q6 supplementary table (official/jp/docs/qa_action_detail.txt)."""
from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.map import GameMap, UdonSpot
from core.simulator import pad_plan, simulate_day
from core.terrain import RoadState, TerrainType

W = lambda n: AgentAction(AgentActionType.WAIT, wait_steps=n)


def q6_setup():
    # 1-row map: cell0 road SMOOTH, cell1 road CONGESTED, cell2 plain spot (stock 4), cell3 plain.
    gm = GameMap(
        width=4, height=1,
        terrain_grid=[TerrainType.ROAD, TerrainType.ROAD, TerrainType.PLAIN, TerrainType.PLAIN],
        spots={2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=4, current_stock=4)},
        road_states={0: RoadState.SMOOTH, 1: RoadState.CONGESTED},
    )
    starts = [0, 0, 0, 0, 2, 3, 3, 2]  # patrols A..G = ids 0..6, refuel car A = id 7
    agents = {
        i: AgentState(agent_id=i, agent_type=AgentType.REFUEL if i == 7 else AgentType.PATROL,
                      cell_id=c, fuel=3, max_fuel=3)
        for i, c in enumerate(starts)
    }
    return gm, agents


def moves(start, dirs_and_waits):
    """'R'/'L' = move right/left on the 1-row map, int = wait."""
    cur, acts = start, []
    for x in dirs_and_waits:
        if isinstance(x, int):
            acts.append(W(x))
        else:
            cur += 1 if x == "R" else -1
            acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=cur))
    return acts


Q6_PLAN = {
    0: ["R", "R", "R", 1], 1: [1, "R", "R", "R"], 2: [2, "R", "R", 1], 3: [3, "R", 2],
    4: ["L", "L", 2], 5: ["L", "L", 2], 6: [2, "L", "L"], 7: ["L", "L", 2],
}


def q6_plan(agents):
    return {i: moves(agents[i].cell_id, p) for i, p in Q6_PLAN.items()}


def test_q6_table_final_state():
    gm, agents = q6_setup()
    r = simulate_day(gm, agents, q6_plan(agents), 6, strict=True)
    assert r.valid, r.error
    expected = {0: (3, 0), 1: (3, 0), 2: (2, 1), 3: (1, 1), 4: (0, 3), 5: (1, 1), 6: (1, 1)}
    assert {i: (r.cells[i], r.fuels[i]) for i in range(7)} == expected
    assert r.cells[7] == 0
    got_udon = {i for i in range(7) if r.collected[i]}
    assert got_udon == {0, 1, 4, 5}          # C finds the stock empty, G loses the tie to B (Q26)
    assert r.udons == 4 and r.chains == {0}
    assert r.stays == {0: 12, 1: 17, 2: 12, 3: 7}   # "滞在数" final column


def test_q6_refuel_in_transit_and_fuel_on_arrival():
    gm, agents = q6_setup()
    r = simulate_day(gm, agents, q6_plan(agents), 6, strict=True, record_trace=True)
    a = [step[0] for step in r.trace]   # patrol A after reflect steps 1..6
    # A: arrives cell1 at t1 (fuel 3->1); refuelled at t2 while still in transit on cell1;
    # arrives cell2 at t3 consuming 2 (3->1); arrives cell3 at t5 (1->0).
    assert a == [(1, 1), (1, 3), (2, 1), (2, 1), (3, 0), (3, 0)]
    e = [step[4] for step in r.trace]   # patrol E collects at step 1 while standing on the spot
    assert e[0] == (2, 3)


def test_strict_rejects_like_the_server():
    gm, agents = q6_setup()
    plan = q6_plan(agents)
    assert not simulate_day(gm, agents, {**plan, 0: moves(0, ["R", "R", "R"])}, 6).valid     # A: day not filled
    assert not simulate_day(gm, agents, {**plan, 2: moves(0, [2, "R", "R", "R"])}, 6).valid  # C: overflows the day
    assert not simulate_day(gm, agents, {**plan, 3: moves(0, [3, "R", "R"])}, 6).valid       # D: fuel 1 < 2 (Q6 note)
    pond = GameMap(width=4, height=1, terrain_grid=[TerrainType.PLAIN, TerrainType.POND,
                   TerrainType.PLAIN, TerrainType.PLAIN])
    one = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=3, max_fuel=3)}
    assert not simulate_day(pond, one, {0: moves(0, ["R", 4])}, 6).valid


def test_pad_plan_fills_exactly():
    gm, agents = q6_setup()
    padded = pad_plan(gm, agents, {0: moves(0, ["R", "R", "R"]), 1: moves(0, ["R"] * 9)}, 6)
    assert padded[0][-1] == W(1)
    assert all(simulate_day(gm, {i: agents[i]}, {i: padded[i]}, 6).valid for i in (0, 1))
    assert padded[5] == [W(6)]   # agent absent from the plan waits all day
```

- [ ] **Step 2: Run to verify failure**

Run: `python -m pytest tests/test_official_step_semantics.py -q`
Expected: FAIL (`ImportError: cannot import name 'pad_plan'`).

- [ ] **Step 3: Implement** — in `core/simulator.py`, add after the imports:

```python
@dataclass
class DayResult:
    valid: bool
    error: str
    cells: dict
    fuels: dict
    collected: dict
    chains: set
    udons: int
    stays: dict
    trace: list


def simulate_day(game_map, agents, plan, day_steps, *, stock=None, strict=True, record_trace=False) -> DayResult:
    """
    The one simulator of a team's day, following the official step semantics (Q&A Q6):
    step 0 = action phase; steps 1..N-1 = reflect then action; step N = reflect.
    Reflect = fuel consumption (on arrival) -> move -> udon (lower id first) -> refuel -> traffic.
    strict=True mirrors the server: the first invalid action invalidates the plan.
    strict=False (search/scoring): invalid moves become 1-step waits, overflow is truncated,
    a short plan idles. Inputs are never mutated.
    """
    order = sorted(agents)
    cell = {a: agents[a].cell_id for a in order}
    fuel = {a: agents[a].fuel for a in order}
    patrol = {a: agents[a].agent_type == AgentType.PATROL for a in order}
    collected = {a: set(agents[a].daily_collected_spots) for a in order}
    left = dict(stock) if stock is not None else {c: s.current_stock for c, s in game_map.spots.items()}
    acts = {a: plan.get(a, []) for a in order}
    idx = {a: 0 for a in order}
    free_at = {a: 0 for a in order}
    pending = {a: None for a in order}  # (target, arrive_step, fuel_cost)
    chains, stays, trace = set(), {}, []
    udons = 0

    def done(valid, error=""):
        return DayResult(valid, error, cell, fuel, collected, chains, udons, stays, trace)

    for t in range(day_steps + 1):
        if t > 0:
            for a in order:
                p = pending[a]
                if p is not None and p[1] == t:
                    pending[a] = None
                    if patrol[a]:
                        if fuel[a] < p[2]:
                            if strict:
                                return done(False, f"agent {a}: fuel {fuel[a]} < {p[2]} at step {t}")
                            continue
                        fuel[a] -= p[2]
                    cell[a] = p[0]
            for a in order:
                spot = game_map.spots.get(cell[a]) if patrol[a] else None
                if spot is not None and spot.spot_id not in collected[a] and left.get(cell[a], 0) > 0:
                    left[cell[a]] -= 1
                    collected[a].add(spot.spot_id)
                    chains.add(spot.chain_id)
                    udons += 1
            tanker_cells = {cell[a] for a in order if not patrol[a]}
            for a in order:
                if patrol[a] and cell[a] in tanker_cells:
                    fuel[a] = agents[a].max_fuel
            for a in order:
                stays[cell[a]] = stays.get(cell[a], 0) + 1
            if record_trace:
                trace.append({a: (cell[a], fuel[a]) for a in order})
        if t == day_steps:
            break
        for a in order:
            if free_at[a] != t:
                continue
            if idx[a] >= len(acts[a]):
                if strict:
                    return done(False, f"agent {a}: plan ends at step {t} < {day_steps}")
                free_at[a] = t + 1
                continue
            act = acts[a][idx[a]]
            idx[a] += 1
            if act.action_type == AgentActionType.WAIT:
                n = act.wait_steps
                if n <= 0 or t + n > day_steps:
                    if strict:
                        return done(False, f"agent {a}: wait {n} at step {t} does not fit day {day_steps}")
                    n = max(1, min(n, day_steps - t))
                free_at[a] = t + n
                continue
            target = act.target_cell_id
            legal = (
                target is not None
                and target in game_map.get_neighbors(cell[a])
                and game_map.terrain_grid[target] != TerrainType.POND
            )
            if not legal:
                if strict:
                    return done(False, f"agent {a}: illegal move {cell[a]}->{target} at step {t}")
                free_at[a] = t + 1
                continue
            cost = game_map.get_movement_cost(cell[a])
            if t + cost.steps > day_steps:
                if strict:
                    return done(False, f"agent {a}: move at step {t} needs {cost.steps} steps")
                free_at[a] = day_steps
                continue
            pending[a] = (target, t + cost.steps, cost.fuel)
            free_at[a] = t + cost.steps
    if strict:
        for a in order:
            if idx[a] < len(acts[a]):
                return done(False, f"agent {a}: {len(acts[a]) - idx[a]} actions after the day ends")
    return done(True)


def pad_plan(game_map, agents, plan, day_steps):
    """Exactly `day_steps` per agent: cut at the first overflowing action, add one trailing WAIT."""
    out = {}
    for a, st in agents.items():
        used, cur, kept = 0, st.cell_id, []
        for act in plan.get(a, []):
            is_wait = act.action_type == AgentActionType.WAIT
            n = act.wait_steps if is_wait else game_map.get_movement_cost(cur).steps
            if n <= 0 or used + n > day_steps:
                break
            kept.append(act)
            used += n
            if not is_wait:
                cur = act.target_cell_id
        if used < day_steps:
            kept.append(AgentAction(AgentActionType.WAIT, wait_steps=day_steps - used))
        out[a] = kept
    return out
```

(`dataclass`, `AgentType`, `AgentActionType`, `AgentAction`, `TerrainType` are already imported at the top of `core/simulator.py`.)

- [ ] **Step 4: Run tests**

Run: `python -m pytest tests/test_official_step_semantics.py -q` → PASS.
Run: `python -m pytest -q` → all PASS (nothing else uses the new functions yet).

- [ ] **Step 5: Commit**

```bash
git add core/simulator.py tests/test_official_step_semantics.py
git commit -m "feat(core): canonical simulate_day/pad_plan reproducing the official Q6 step table"
```

---

### Task 3: Route engine, validator, Phase-2 guard and arena through `simulate_day`

**Files:**
- Modify: `core/simulator.py` — `SimulationEngine.simulate_day_discrete` (lines 126-201) and new `SimulationEngine.apply_day_result`
- Modify: `core/match_cache.py` — `PreFlightValidator.validate_actions` (body from line 33 to the end of the method)
- Modify: `solver/anytime_local_search.py:192-242` (`evaluate_team_score`) and its callers at lines 484-485; `tools/bench_phase2.py` callers
- Modify: `mock_server/multi_team_engine.py:107-261` (validation, step loop, end-of-day arrival)
- Test: `tests/test_official_step_semantics.py` (append), existing tests updated where they encode dispatch-time fuel or stop-only traffic

**Interfaces:**
- Consumes: `simulate_day`, `pad_plan`, `DayResult` (Task 2).
- Produces: `SimulationEngine.apply_day_result(r: DayResult) -> None` (updates agents' cell/fuel/daily sets, spot stocks, `all_collected_chains`, `total_udons_collected`); `PreFlightValidator.validate_actions(game_map, agents, actions, max_steps) -> tuple[bool, str]` = pad + strict simulate; `evaluate_team_score(plans, patrols, game_map, all_collected_chains, max_steps) -> tuple[int,int,int,int]` (new required `max_steps`).

- [ ] **Step 1: Write the failing tests** — append to `tests/test_official_step_semantics.py`:

```python
from core.match_cache import PreFlightValidator
from core.simulator import SimulationEngine


def test_validator_accepts_q6_and_pads_short_plans():
    gm, agents = q6_setup()
    ok, msg = PreFlightValidator.validate_actions(gm, agents, q6_plan(agents), 6)
    assert ok, msg
    short = {0: moves(0, ["R"])}                       # padded with a trailing wait -> valid
    assert PreFlightValidator.validate_actions(gm, agents, short, 6)[0]


def test_engine_day_matches_canonical_simulator():
    gm, agents = q6_setup()
    eng = SimulationEngine(game_map=gm, agents=agents, match_days=1, steps_per_day=[6])
    eng.simulate_day_discrete(q6_plan(agents), max_day_steps=6)
    assert {i: (a.cell_id, a.fuel) for i, a in eng.agents.items() if i < 7} == {
        0: (3, 0), 1: (3, 0), 2: (2, 1), 3: (1, 1), 4: (0, 3), 5: (1, 1), 6: (1, 1)}
    assert eng.total_udons_collected == 4
    assert gm.spots[2].current_stock == 0
    assert eng.calculate_scores().daily_unique_chains_sum == 1
```

- [ ] **Step 2: Run to verify failure**

Run: `python -m pytest tests/test_official_step_semantics.py -q`
Expected: FAIL (`test_engine_day_matches_canonical_simulator`: old engine deducts fuel at dispatch → different fuels).

- [ ] **Step 3: Implement**

`core/simulator.py` — replace the whole body of `simulate_day_discrete` and add `apply_day_result`:

```python
    def simulate_day_discrete(self, plan, max_day_steps=None) -> None:
        if max_day_steps is None:
            idx = max(0, min(self.current_day - 1, len(self.steps_per_day) - 1))
            max_day_steps = self.steps_per_day[idx] if self.steps_per_day else 25
        self.apply_day_result(simulate_day(self.game_map, self.agents, plan, max_day_steps, strict=False))
        self.current_step = max_day_steps

    def apply_day_result(self, r: DayResult) -> None:
        by_id = {s.spot_id: s for s in self.game_map.spots.values()}
        for aid, agent in self.agents.items():
            agent.cell_id, agent.fuel = r.cells[aid], r.fuels[aid]
            for sid in r.collected[aid] - agent.daily_collected_spots:
                spot = by_id[sid]
                spot.current_stock -= 1
                agent.daily_collected_chains.add(spot.chain_id)
                agent.collected_chains.add(spot.chain_id)
            agent.daily_collected_spots = set(r.collected[aid])
        self.all_collected_chains |= r.chains
        self.total_udons_collected += r.udons
```

`core/match_cache.py` — replace the body of `validate_actions` (keep the signature and the unknown-agent check):

```python
        from core.simulator import pad_plan, simulate_day
        for aid in actions:
            if aid not in agents:
                return False, f"Unknown agent_id {aid}"
        padded = pad_plan(game_map, agents, actions, max_steps)
        r = simulate_day(game_map, agents, padded, max_steps, strict=True)
        return r.valid, (r.error or "OK")
```

Delete the now-unused lockstep code below it (fleet_state, apply_co_location_refueling, the tick loop).

`solver/anytime_local_search.py` — replace `evaluate_team_score`:

```python
def evaluate_team_score(plans, patrols, game_map, all_collected_chains, max_steps):
    """(all_time_chains, daily_chains, udons, -steps) of the patrols' plans, canonical simulator."""
    from core.agent import AgentActionType
    from core.simulator import simulate_day
    agents = {p.agent_id: p for p in patrols}
    r = simulate_day(game_map, agents, {a: plans.get(a, []) for a in agents}, max_steps, strict=False)
    steps = 0
    for aid, acts in plans.items():
        cur = agents[aid].cell_id if aid in agents else None
        for act in acts if cur is not None else []:
            if act.action_type == AgentActionType.WAIT:
                steps += act.wait_steps
            else:
                steps += game_map.get_movement_cost(cur).steps
                cur = act.target_cell_id
    return (len(set(all_collected_chains) | r.chains), len(r.chains), r.udons, -steps)
```

and pass `max_steps` at the two calls in `_anneal` (lines 484-485):

```python
        exact_cand = evaluate_team_score(merged, patrols, gm, self.all_collected_chains, max_steps)
        exact_base = evaluate_team_score(base_plans, patrols, gm, self.all_collected_chains, max_steps)
```

In `tools/bench_phase2.py`, add the day's step count as the 5th argument at every `evaluate_team_score(` call (the variable holding `steps_per_day[...]` in that scope).

`mock_server/multi_team_engine.py` — add imports `from core.simulator import SimulationEngine, MatchScore, simulate_day, pad_plan`; in step 2 replace the validation block with:

```python
                plan = pad_plan(engine.game_map, engine.agents, plan or {}, max_day_steps)
                valid, _msg = PreFlightValidator.validate_actions(
                    engine.game_map, engine.agents, plan, max_day_steps
                )
                if not valid:
                    self.disqualified_days[team_id].add(day)
                    plan = {
                        aid: [AgentAction(AgentActionType.WAIT, None, wait_steps=max_day_steps)]
                        for aid in engine.agents
                    }
                day_plans[team_id] = plan
```

then replace everything from `# Track per-agent runtime state` through the end of the `# End-of-Day Final Arrival` block with:

```python
            day_results = {}
            for team_id in self.team_ids:
                engine = self.team_engines[team_id]
                r = simulate_day(engine.game_map, engine.agents, day_plans[team_id], max_day_steps,
                                 strict=True, record_trace=True)
                day_results[team_id] = r
                for c, n in r.stays.items():
                    if c in self.road_cell_ids:
                        self.traffic_tracker.record_stop(day=day, cell_id=c, steps=n)

            for team_id in self.team_ids:
                engine = self.team_engines[team_id]
                engine.apply_day_result(day_results[team_id])
                engine.current_step = max_day_steps

            # Replay ticks from traces (state after reflect phase step+1).
            for step in range(max_day_steps):
                step_teams_data, step_traffic_stops = {}, {}
                for team_id in self.team_ids:
                    engine = self.team_engines[team_id]
                    trace = day_results[team_id].trace
                    prev = trace[step - 1] if step > 0 else None
                    agents_step_info = []
                    for aid, agent in engine.agents.items():
                        c, f = trace[step][aid]
                        moved = prev is not None and prev[aid][0] != c
                        agents_step_info.append({
                            "agent_id": aid,
                            "type": "REFUEL" if agent.agent_type == AgentType.REFUEL else "PATROL",
                            "cell_id": c, "fuel": f, "max_fuel": agent.max_fuel,
                            "action": "MOVE" if moved else "WAIT",
                            "target_cell_id": c if moved else None,
                        })
                        if c in self.road_cell_ids:
                            step_traffic_stops[str(c)] = step_traffic_stops.get(str(c), 0) + 1
                    snap = engine.calculate_scores()
                    step_teams_data[team_id] = {
                        "agents": agents_step_info,
                        "daily_chains": snap.daily_unique_chains_sum,
                        "total_chains": snap.unique_chains_total,
                        "total_udons": snap.total_udons,
                    }
                day_ticks.append({"step": step, "teams": step_teams_data, "traffic_stops": step_traffic_stops})
```

(`_collect_udon_if_present` becomes unused: delete it.) The `replay_days.append(...)` and `advance_day` code after it stays.

- [ ] **Step 4: Run tests and fix fallout**

Run: `python -m pytest -q`. Expected failures are tests that assert the old rules: fuel deducted at dispatch, refuel at step 0, traffic counted per dispatch/stop, validator rejecting/accepting unpadded plans, `evaluate_team_score` with 4 args. Update each to the official rule (re-derive expected numbers by running `simulate_day` on that test's setup and checking them by hand against the Global Constraints). Delete tests whose only purpose was the removed lockstep validator internals.

- [ ] **Step 5: Commit**

```bash
git add core/ solver/anytime_local_search.py mock_server/multi_team_engine.py tools/bench_phase2.py tests/
git commit -m "refactor: engine, validator, Phase-2 guard and arena share the canonical official simulator"
```

---

### Task 4: Official wire format (`core/wire.py`)

**Files:**
- Create: `core/wire.py`
- Test: `tests/test_wire.py` (new)

**Interfaces:**
- Consumes: `GameMap`, `UdonSpot`, `AgentState`, `AgentAction`, `RoadState`, `TerrainType`, `direction_between`, `neighbor_in_direction`, `cell_id_to_xy`, `xy_to_cell_id`.
- Produces:
  - `MatchParams(day_steps: list[int], day_seconds: list[float], fuel_limit: int, players: int, busy: int, jammed: int, starts_at: float = 0.0)`
  - `parse_config(data: dict) -> tuple[GameMap, list[int], MatchParams]` — accepts both the server "before match" format (`map`, `agents`, …) and the procon-server `-config` file format (`problem` + `teams`). Spot ids = index in `spots`.
  - `build_agents(starts: list[int], kinds: list[int], fuel_limit: int) -> dict[int, AgentState]` (agent id = list index).
  - `apply_day(game_map, agents, data: dict) -> int` — applies a day-start state (`agents[].kind/pos/fuel`, `traffics`), resets daily sets and stocks; returns the server's `day` value.
  - `encode_plan(game_map, agents, plan) -> list[list[int]]` and `decode_plan(game_map, agents, actions) -> dict[int, list[AgentAction]]`.

- [ ] **Step 1: Write the failing test** — `tests/test_wire.py`:

```python
import glob, json
import pytest
from core.agent import AgentType
from core.terrain import RoadState, TerrainType
from core.wire import apply_day, build_agents, decode_plan, encode_plan, parse_config
from core.simulator import pad_plan, simulate_day
from tests.test_official_step_semantics import q6_plan, q6_setup

MAPS = sorted(glob.glob("official/jp/maps/*.json"))


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def test_q6_plan_encodes_to_the_official_arrays():
    gm, agents = q6_setup()
    assert encode_plan(gm, agents, q6_plan(agents)) == [
        [2, 2, 2, -1], [-1, 2, 2, 2], [-2, 2, 2, -1], [-3, 2, -2],
        [5, 5, -2], [5, 5, -2], [-2, 5, 5], [5, 5, -2],
    ]


def test_decode_inverts_encode():
    gm, agents = q6_setup()
    wire = encode_plan(gm, agents, q6_plan(agents))
    assert encode_plan(gm, agents, decode_plan(gm, agents, wire)) == wire


@pytest.mark.parametrize("path", MAPS)
def test_every_official_map_parses(path):
    gm, starts, params = parse_config(load(path))
    assert gm.validate_map()[0]
    assert len(starts) in (3, 4, 5, 6, 7, 8) and len(set(starts)) == len(starts)
    assert params.fuel_limit > 0 and len(params.day_steps) == len(params.day_seconds) >= 4
    assert all(gm.terrain_grid[c] == TerrainType.PLAIN for c in list(gm.spots) + starts)


def test_terrain_codes_follow_the_wire_table():
    gm, _, _ = parse_config(load("official/jp/maps/example_config.json"))
    # example row 0 is [0,1,1,1,1,1,1,1,1,0]; row 1 starts [2,2,1,2,3,...]
    assert gm.terrain_grid[0] == TerrainType.PLAIN and gm.terrain_grid[1] == TerrainType.ROAD
    assert gm.terrain_grid[10] == TerrainType.MOUNTAIN and gm.terrain_grid[14] == TerrainType.POND


def test_apply_day_reads_positions_fuel_and_traffic():
    gm, starts, params = parse_config(load("official/jp/maps/example_config.json"))
    agents = build_agents(starts, [0, 1, 0], params.fuel_limit)
    day = apply_day(gm, agents, {"endsAt": 0, "day": 2, "others": [],
                                 "agents": [{"kind": 0, "pos": 4, "fuel": 7},
                                            {"kind": 1, "pos": 5, "fuel": 20},
                                            {"kind": 0, "pos": 6, "fuel": 0}],
                                 "traffics": [{"pos": 1, "status": 2}]})
    assert day == 2
    assert (agents[0].cell_id, agents[0].fuel, agents[1].agent_type) == (4, 7, AgentType.REFUEL)
    assert gm.road_states[1] == RoadState.JAM
```

- [ ] **Step 2: Run to verify failure**

Run: `python -m pytest tests/test_wire.py -q`
Expected: FAIL (`ModuleNotFoundError: No module named 'core.wire'`).

- [ ] **Step 3: Implement** — `core/wire.py`:

```python
"""Official HEXUDON JSON formats (format.pdf, config_json.md) <-> internal model."""
from dataclasses import dataclass
from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.coordinates import cell_id_to_xy, direction_between, neighbor_in_direction, xy_to_cell_id
from core.map import GameMap, UdonSpot
from core.terrain import RoadState, TerrainType

WIRE_TERRAIN = {0: TerrainType.PLAIN, 1: TerrainType.ROAD, 2: TerrainType.MOUNTAIN, 3: TerrainType.POND}


@dataclass
class MatchParams:
    day_steps: list
    day_seconds: list
    fuel_limit: int
    players: int
    busy: int
    jammed: int
    starts_at: float = 0.0


def parse_config(data):
    if "problem" in data:  # procon-server -config file
        p = data["problem"]
        width, height, cells, starts = p["width"], p["height"], p["cells"], p["agentStarts"]
        players = len(data.get("teams", [])) or 1
    else:  # "map configuration before the match" (JP /setting, VN /api/game/config)
        p = data
        width, height, cells, starts = p["map"]["width"], p["map"]["height"], p["map"]["cells"], p["agents"]
        players = p.get("players", 1)
    terrain = [WIRE_TERRAIN[c] for row in cells for c in row]
    spots = {
        s["pos"]: UdonSpot(spot_id=i, cell_id=s["pos"], chain_id=s["brand"], max_stock=s["stocks"],
                           current_stock=s["stocks"])
        for i, s in enumerate(p["spots"])
    }
    params = MatchParams(
        day_steps=list(p["daySteps"]), day_seconds=list(p["daySeconds"]), fuel_limit=int(p["fuelLimits"]),
        players=int(players), busy=int(p["busyThreshold"]), jammed=int(p["jammedThreshold"]),
        starts_at=float(p.get("startsAt", 0) or 0),
    )
    return GameMap(width=width, height=height, terrain_grid=terrain, spots=spots), list(starts), params


def build_agents(starts, kinds, fuel_limit):
    return {
        i: AgentState(agent_id=i, agent_type=AgentType(k), cell_id=c, fuel=fuel_limit, max_fuel=fuel_limit)
        for i, (c, k) in enumerate(zip(starts, kinds))
    }


def apply_day(game_map, agents, data):
    for i, a in enumerate(data["agents"]):
        st = agents[i]
        st.agent_type, st.cell_id, st.fuel = AgentType(a["kind"]), a["pos"], a["fuel"]
        st.reset_daily()
    game_map.road_states = {t["pos"]: RoadState(t["status"]) for t in data.get("traffics", [])}
    game_map.reset_daily_stocks()
    return int(data["day"])


def encode_plan(game_map, agents, plan):
    w = game_map.width
    out = []
    for aid in sorted(agents):
        cur, seq = agents[aid].cell_id, []
        for act in plan.get(aid, []):
            if act.action_type == AgentActionType.WAIT:
                if seq and seq[-1] < 0:
                    seq[-1] -= act.wait_steps
                else:
                    seq.append(-act.wait_steps)
                continue
            d = direction_between(*cell_id_to_xy(cur, w), *cell_id_to_xy(act.target_cell_id, w))
            if d is None:
                raise ValueError(f"agent {aid}: {cur}->{act.target_cell_id} is not one hex step")
            seq.append(d)
            cur = act.target_cell_id
        out.append(seq)
    return out


def decode_plan(game_map, agents, actions):
    w, h = game_map.width, game_map.height
    plan = {}
    for aid, seq in zip(sorted(agents), actions):
        cur, acts = agents[aid].cell_id, []
        for v in seq:
            if v < 0:
                acts.append(AgentAction(AgentActionType.WAIT, wait_steps=-v))
                continue
            nxt = neighbor_in_direction(*cell_id_to_xy(cur, w), v, w, h)
            if nxt is None:
                raise ValueError(f"agent {aid}: direction {v} leaves the map at cell {cur}")
            cur = xy_to_cell_id(*nxt, w)
            acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=cur))
        plan[aid] = acts
    return plan
```

- [ ] **Step 4: Run tests**

Run: `python -m pytest tests/test_wire.py -q` → PASS (18 map cases + 4).
Run: `python -m pytest -q` → all PASS.

- [ ] **Step 5: Commit**

```bash
git add core/wire.py tests/test_wire.py
git commit -m "feat(core): official wire format - config/day parsing and 0..5/negative action encoding"
```

---

### Task 5: Server adapters (`server_api.py`)

**Files:**
- Create: `server_api.py`
- Test: `tests/test_server_api.py` (new)

**Interfaces:**
- Produces: `PlanRejected(Exception)`; `JPServer(base_url: str, token: str, client: httpx.Client | None = None)` and `VNServer(base_url: str, token: str, game_id: str, practice: bool = False, client: httpx.Client | None = None)`, both with `get_config() -> dict | None`, `submit_kinds(kinds: list[int]) -> None`, `get_day() -> dict | None` (None while not open: 403/409), `submit_plan(day: int, actions: list[list[int]]) -> dict` (raises `PlanRejected` when the server refuses), `get_result() -> dict | None`. Min interval between requests 0.25 s.

- [ ] **Step 1: Write the failing test** — `tests/test_server_api.py`:

```python
import json
import httpx
import pytest
from server_api import JPServer, PlanRejected, VNServer


def recorder(responses):
    calls = []

    def handler(request):
        calls.append((request.method, request.url.path, dict(request.url.params),
                      dict(request.headers), request.content and json.loads(request.content)))
        status, body = responses.get((request.method, request.url.path), (200, {}))
        return httpx.Response(status, json=body)
    return calls, handler


def test_jp_server_endpoints_and_token_header():
    calls, h = recorder({("POST", "/"): (200, {"revision": 3}), ("GET", "/"): (403, {"code": "AccessTimeError"})})
    api = JPServer("http://x", "t0", client=httpx.Client(base_url="http://x", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    api.get_config(); api.submit_kinds([0, 1, 0])
    assert api.get_day() is None                       # 403 before the match opens
    assert api.submit_plan(0, [[2, -1]]) == {"revision": 3}
    assert [(m, p) for m, p, *_ in calls] == [("GET", "/setting"), ("POST", "/agent"), ("GET", "/"), ("POST", "/")]
    assert all(c[3]["procon-token"] == "t0" for c in calls)
    assert calls[1][4] == [0, 1, 0] and calls[3][4] == [[2, -1]]


def test_jp_server_negative_revision_is_a_rejection():
    _, h = recorder({("POST", "/"): (200, {"revision": -1})})
    api = JPServer("http://x", "t0", client=httpx.Client(base_url="http://x", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    with pytest.raises(PlanRejected):
        api.submit_plan(0, [[-5]])


def test_vn_server_endpoints_bearer_and_game_id():
    calls, h = recorder({("GET", "/api/game/board"): (409, {})})
    api = VNServer("http://v", "jwt", "g1", client=httpx.Client(base_url="http://v", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    api.get_config(); api.submit_kinds([0, 1]); api.get_day(); api.submit_plan(2, [[1, -3]]); api.get_result()
    assert [(m, p) for m, p, *_ in calls] == [
        ("GET", "/api/game/config"), ("POST", "/api/game/agent-types"), ("GET", "/api/game/day"),
        ("POST", "/api/game/actions"), ("GET", "/api/game/result")]
    assert all(c[3]["authorization"] == "Bearer jwt" for c in calls)
    assert calls[0][2] == {"game_id": "g1"}
    assert calls[1][4] == {"game_id": "g1", "types": [0, 1]}
    assert calls[3][4] == {"game_id": "g1", "day": 2, "actions": [[1, -3]]}


def test_vn_practice_mode_uses_practice_endpoint():
    calls, h = recorder({})
    api = VNServer("http://v", "jwt", "g1", practice=True,
                   client=httpx.Client(base_url="http://v", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    api.submit_plan(0, [[-4]])
    assert calls[0][1] == "/api/game/practice/actions"
```

- [ ] **Step 2: Run to verify failure**

Run: `python -m pytest tests/test_server_api.py -q`
Expected: FAIL (`ModuleNotFoundError: No module named 'server_api'`).

- [ ] **Step 3: Implement** — `server_api.py`:

```python
"""HTTP adapters for the official servers. Both expose the same five calls used by http_client.run_match."""
import time
import httpx


class PlanRejected(Exception):
    pass


class _Http:
    min_interval = 0.25  # <= 4 req/s (Q42 allows ~5)

    def __init__(self, base_url, client):
        self.http = client or httpx.Client(base_url=base_url, timeout=5.0)
        self._last = 0.0

    def _throttle(self):
        wait = self._last + self.min_interval - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        self._last = time.monotonic()

    def _send(self, method, path, params=None, body=None):
        self._throttle()
        r = self.http.request(method, path, params=params, json=body)
        if method == "GET" and r.status_code in (403, 409):
            return None  # not open yet / outside the answer window
        r.raise_for_status()
        return r.json() if r.content else None


class JPServer(_Http):
    """Official procon-server: GET /setting, POST /agent, GET /, POST /; header Procon-Token."""

    def __init__(self, base_url, token, client=None):
        super().__init__(base_url, client)
        self.http.headers["Procon-Token"] = token

    def get_config(self):
        return self._send("GET", "/setting")

    def submit_kinds(self, kinds):
        self._send("POST", "/agent", body=kinds)

    def get_day(self):
        return self._send("GET", "/")

    def submit_plan(self, day, actions):
        res = self._send("POST", "/", body=actions)
        if not res or res.get("revision", -1) < 0:
            raise PlanRejected(str(res))
        return res

    def get_result(self):
        return None  # the local JP server has no result endpoint


class VNServer(_Http):
    """Procon Vietnam practice/match server (hexudon.hairbui76.id.vn, openapi in official/vn/)."""

    def __init__(self, base_url, token, game_id, practice=False, client=None):
        super().__init__(base_url, client)
        self.http.headers["Authorization"] = f"Bearer {token}"
        self.game_id, self.practice = game_id, practice

    def _get(self, path):
        return self._send("GET", path, params={"game_id": self.game_id})

    def get_config(self):
        return self._get("/api/game/config")

    def submit_kinds(self, kinds):
        self._send("POST", "/api/game/agent-types", body={"game_id": self.game_id, "types": kinds})

    def get_day(self):
        return self._get("/api/game/day")

    def submit_plan(self, day, actions):
        path = "/api/game/practice/actions" if self.practice else "/api/game/actions"
        return self._send("POST", path, body={"game_id": self.game_id, "day": day, "actions": actions})

    def get_result(self):
        return self._get("/api/game/result")
```

- [ ] **Step 4: Run tests**

Run: `python -m pytest tests/test_server_api.py -q` → PASS. Then `python -m pytest -q` → all PASS.

- [ ] **Step 5: Commit**

```bash
git add server_api.py tests/test_server_api.py
git commit -m "feat: JP and VN server adapters with official endpoints and rate limiting"
```

---

### Task 6: Planner on wire state + match runner (`client.py`, `http_client.py`)

**Files:**
- Modify: `client.py` — delete `declare_initial_agent_roles`, `load_from_server_json`, the string branch of `commit_day_plan`; add `setup_from_config`, `start_day`, `to_wire`, `predict_end_state`; `format_plan_to_json` emits the official arrays.
- Rewrite: `http_client.py` (whole file) as `choose_kinds`, `run_match`, CLI.
- Delete: `tests/test_http_client.py`; delete the tests in `tests/test_two_phase_fail_safe.py`, `tests/test_package_bc_optimizations.py`, `tests/test_deep_system_audit_fixes.py`, `tests/test_client.py`, `tests/test_audit_enhancements.py` that use `ProconHTTPClient`, `MatchConnectionConfig`, `load_from_server_json`, `declare_initial_agent_roles` or the old `{"type": "MOVE"}` JSON (the invented protocol). Keep their Phase-1/Phase-2 logic tests, switching setup to `client.setup_match(...)`.
- Modify: `README.md` section 4 (usage).
- Test: `tests/test_match_runner.py` (new)

**Interfaces:**
- Consumes: `parse_config`, `build_agents`, `apply_day`, `encode_plan`, `decode_plan`, `MatchParams` (Task 4); `pad_plan`, `simulate_day` (Task 2); `allocate_fleet_roles`; server objects with the Task 5 interface.
- Produces: `ProconClient.setup_from_config(config: dict, kinds: list[int]) -> MatchParams`; `ProconClient.start_day(info: dict) -> int`; `ProconClient.to_wire(plan) -> list[list[int]]`; `ProconClient.predict_end_state(plan) -> dict[int, tuple[int, int]]`; `http_client.choose_kinds(config: dict) -> list[int]`; `http_client.run_match(api, client=None, margin_sec=3.0, poll_sec=0.5, log=print) -> dict` with keys `days`, `submitted` (day → number of accepted submissions), `mismatches` (list of `(day, expected, got)`), `result`.

- [ ] **Step 1: Write the failing test** — `tests/test_match_runner.py`:

```python
import json, time
from core.simulator import simulate_day
from core.terrain import TerrainType
from core.wire import build_agents, decode_plan, parse_config
from http_client import run_match


class FakeServer:
    """In-memory server: official config, validates every plan strictly, advances a day once the
    runner asks for the next day after submitting."""

    def __init__(self, path):
        with open(path, encoding="utf-8") as f:
            raw = json.load(f)
        self.gm, self.starts, self.params = parse_config(raw)
        p = raw["problem"]
        self.config = {"startsAt": 0, "daySeconds": p["daySeconds"], "daySteps": p["daySteps"],
                       "map": {"width": p["width"], "height": p["height"], "cells": p["cells"]},
                       "spots": p["spots"], "agents": p["agentStarts"], "fuelLimits": p["fuelLimits"],
                       "players": 1, "busyThreshold": p["busyThreshold"], "jammedThreshold": p["jammedThreshold"]}
        self.day, self.agents, self.last = 0, None, {}

    def get_config(self):
        return self.config

    def submit_kinds(self, kinds):
        self.agents = build_agents(self.starts, kinds, self.params.fuel_limit)

    def get_day(self):
        if self.day in self.last:  # runner finished this day -> resolve it
            plan = decode_plan(self.gm, self.agents, self.last[self.day])
            r = simulate_day(self.gm, self.agents, plan, self.params.day_steps[self.day], strict=True)
            for i, a in self.agents.items():
                a.cell_id, a.fuel = r.cells[i], r.fuels[i]
            self.day += 1
        roads = [c for c, t in enumerate(self.gm.terrain_grid) if t == TerrainType.ROAD]
        return {"endsAt": time.time() + 3.6, "day": self.day, "others": [],
                "agents": [{"kind": int(a.agent_type), "pos": a.cell_id, "fuel": a.fuel}
                           for _, a in sorted(self.agents.items())],
                "traffics": [{"pos": c, "status": 0} for c in roads]}

    def submit_plan(self, day, actions):
        plan = decode_plan(self.gm, self.agents, actions)
        r = simulate_day(self.gm, self.agents, plan, self.params.day_steps[day], strict=True)
        assert r.valid, r.error
        self.last[day] = actions
        return {"revision": len(self.last)}

    def get_result(self):
        return {"ok": True}


def test_runner_plays_a_full_official_map_with_valid_plans():
    srv = FakeServer("official/jp/maps/r1_m1.json")
    out = run_match(srv, margin_sec=3.0, poll_sec=0.01, log=lambda *_: None)
    n = len(srv.params.day_steps)
    assert out["days"] == n
    assert sorted(out["submitted"]) == list(range(n)) and all(v >= 1 for v in out["submitted"].values())
    assert out["mismatches"] == []
```

- [ ] **Step 2: Run to verify failure**

Run: `python -m pytest tests/test_match_runner.py -q`
Expected: FAIL (`ImportError: cannot import name 'run_match' from 'http_client'`).

- [ ] **Step 3: Implement**

`client.py` — add imports `from core.wire import apply_day, build_agents, encode_plan, parse_config` and `from core.simulator import pad_plan, simulate_day`; delete `declare_initial_agent_roles` and `load_from_server_json`; in `commit_day_plan` delete the `isinstance(plan, str)` branch (keep the dict path); replace `format_plan_to_json` and add the new methods:

```python
    def setup_from_config(self, config, kinds):
        game_map, starts, params = parse_config(config)
        self.setup_match(game_map, build_agents(starts, kinds, params.fuel_limit),
                         len(params.day_steps), params.day_steps)
        self.params = params
        return params

    def start_day(self, info):
        day = apply_day(self.engine.game_map, self.engine.agents, info)
        self.engine.current_day = day + 1
        self.engine.current_step = 0
        return day

    def _day_steps(self):
        return self.engine.steps_per_day[self.engine.current_day - 1]

    def to_wire(self, plan):
        padded = pad_plan(self.engine.game_map, self.engine.agents, plan, self._day_steps())
        return encode_plan(self.engine.game_map, self.engine.agents, padded)

    def predict_end_state(self, plan):
        padded = pad_plan(self.engine.game_map, self.engine.agents, plan, self._day_steps())
        r = simulate_day(self.engine.game_map, self.engine.agents, padded, self._day_steps(), strict=True)
        return {aid: (r.cells[aid], r.fuels[aid]) for aid in sorted(self.engine.agents)}

    def format_plan_to_json(self, plan, elapsed_ms=0.0):
        """Official action arrays (one list per agent, 0..5 = direction, <0 = wait)."""
        return json.dumps(self.to_wire(plan))
```

In `generate_emergency_fallback_plan`, the `self.engine is None` branch returns `"[]", {}`.

`http_client.py` — replace the whole file:

```python
"""Match runner for the official HEXUDON servers (JP procon-server or VN practice/match server)."""
import argparse
import sys
import time
from client import ProconClient
from core.wire import parse_config
from server_api import JPServer, VNServer
from solver.fleet_role_allocator import allocate_fleet_roles


def choose_kinds(config):
    game_map, starts, _ = parse_config(config)
    roles = allocate_fleet_roles(game_map, dict(enumerate(starts)))
    return [int(roles[i]) for i in range(len(starts))]


def _submit(api, day, actions, hard_deadline, log):
    delay = 0.2
    while True:
        try:
            return api.submit_plan(day, actions)
        except Exception as e:  # network error or server-side rejection
            log(f"day {day}: submit failed: {e}")
            if time.time() + delay >= hard_deadline:
                return None
            time.sleep(delay)
            delay = min(delay * 2, 2.0)


def run_match(api, client=None, margin_sec=3.0, poll_sec=0.5, log=print):
    client = client or ProconClient()
    config = api.get_config()
    while config is None:
        time.sleep(poll_sec)
        config = api.get_config()
    kinds = choose_kinds(config)
    api.submit_kinds(kinds)
    n_days = len(client.setup_from_config(config, kinds).day_steps)
    submitted, mismatches, expected, done = {}, [], None, -1
    while done < n_days - 1:
        info = api.get_day()
        if not info or info.get("day", -1) <= done or info["day"] >= n_days:
            time.sleep(poll_sec)
            continue
        day = client.start_day(info)
        got = {i: (a["pos"], a["fuel"]) for i, a in enumerate(info["agents"])}
        if expected is not None and got != expected:
            mismatches.append((day, expected, got))
            log(f"SIM MISMATCH at start of day {day}: expected {expected}, server {got}")
        soft, hard = float(info["endsAt"]) - margin_sec, float(info["endsAt"]) - 1.0
        _, best, _ = client.compute_phase_1()
        if _submit(api, day, client.to_wire(best), hard, log) is not None:
            submitted[day] = 1
        budget = soft - time.time()
        if budget > 0.2:
            _, better, _ = client.compute_phase_2(base_plan=best, time_budget_sec=budget)
            if better is not None and time.time() < hard:
                if _submit(api, day, client.to_wire(better), hard, log) is not None:
                    submitted[day] = submitted.get(day, 0) + 1
                    best = better
        expected = client.predict_end_state(best)
        client.commit_day_plan(best)
        done = day
        log(f"day {day} done: submissions={submitted.get(day, 0)}")
    try:
        result = api.get_result()
    except Exception:
        result = None
    return {"days": n_days, "submitted": submitted, "mismatches": mismatches, "result": result}


def main(argv=None):
    ap = argparse.ArgumentParser(description="HEXUDON match runner")
    ap.add_argument("--server", choices=["vn", "jp"], required=True)
    ap.add_argument("--url", required=True, help="e.g. https://hexudon.hairbui76.id.vn or http://127.0.0.1:8080")
    ap.add_argument("--token", required=True, help="VN: JWT from the team manager; JP: Procon-Token")
    ap.add_argument("--game-id", help="VN only")
    ap.add_argument("--practice", action="store_true", help="VN self-paced practice game")
    ap.add_argument("--margin", type=float, default=3.0, help="seconds kept before endsAt")
    a = ap.parse_args(argv)
    if a.server == "vn":
        if not a.game_id:
            ap.error("--game-id is required for --server vn")
        api = VNServer(a.url, a.token, a.game_id, practice=a.practice)
    else:
        api = JPServer(a.url, a.token)
    out = run_match(api, margin_sec=a.margin)
    print(f"finished {out['days']} days, submissions={out['submitted']}, mismatches={len(out['mismatches'])}")
    print(f"result: {out['result']}")


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    main()
```

`README.md` section 4 — replace the "Thi đấu thật" / dry-run lines with:

```bash
# Server Việt Nam (luyện tập tự chơi)
python http_client.py --server vn --url https://hexudon.hairbui76.id.vn --token <JWT> --game-id <ID> --practice
# Server Việt Nam (trận thật)
python http_client.py --server vn --url <URL> --token <JWT> --game-id <ID>
# Server chính thức của Nhật chạy local (xem tools/jp_e2e.py)
python http_client.py --server jp --url http://127.0.0.1:8080 --token token-p0
```

- [ ] **Step 4: Run tests and remove the invented-protocol tests**

Run: `python -m pytest tests/test_match_runner.py -q` → PASS.
Run: `python -m pytest -q`; delete `tests/test_http_client.py` and every remaining test function that fails only because it exercises the removed protocol (listed under **Files**). Tests of Phase-1/Phase-2 behaviour that used `load_from_server_json` for setup are rewritten to build `GameMap`/`AgentState` and call `client.setup_match(...)`. Re-run until green.

- [ ] **Step 5: Commit**

```bash
git add client.py http_client.py README.md tests/
git commit -m "feat: match runner on official wire format for VN/JP servers; drop invented protocol"
```

---

### Task 7: Official-format map generator

**Files:**
- Modify: `mock_server/map_generator.py` (append `generate_official_config`; keep `generate_benchmark_map` for existing callers)
- Test: `tests/test_generator.py` (append)

**Interfaces:**
- Produces: `generate_official_config(size: int = 16, seed: int | None = None, wide: bool = False, teams: int = 10) -> dict` in procon-server `-config` format (`{"problem": {...}, "teams": [...]}`), parseable by `parse_config`.

- [ ] **Step 1: Write the failing test** — append to `tests/test_generator.py`:

```python
import collections
from core.wire import parse_config
from mock_server.map_generator import generate_official_config


def test_official_presets_match_real_final_maps():
    for size, agents, (lo, hi), days in [(16, 4, (10, 14), 5), (24, 5, (14, 20), 6), (32, 7, (20, 28), 7)]:
        for seed in range(5):
            gm, starts, params = parse_config(generate_official_config(size, seed=seed))
            ok, msg = gm.validate_map()
            assert ok, msg
            assert (gm.width, len(starts), len(gm.spots), len(params.day_steps)) == (size, agents, size, days)
            assert lo <= len({s.chain_id for s in gm.spots.values()}) <= hi
            assert (params.busy, params.jammed) == (1, 2)
            assert set(collections.Counter(gm.terrain_grid)) == set(range(4))  # every terrain present (Q35)


def test_wide_mode_respects_statement_ranges():
    for seed in range(20):
        gm, starts, p = parse_config(generate_official_config(seed=seed, wide=True))
        assert gm.validate_map()[0]
        assert 8 <= gm.width <= 32 and 8 <= gm.height <= 32 and 3 <= len(starts) <= 8
        assert 4 <= len(p.day_steps) <= 10
        assert all(gm.width + gm.height <= s <= 4 * (gm.width + gm.height) for s in p.day_steps)
        assert p.day_steps[0] <= p.fuel_limit <= 3 * p.day_steps[0]
        assert len(starts) <= len(gm.spots) <= max(gm.width, gm.height)
```

- [ ] **Step 2: Run to verify failure**

Run: `python -m pytest tests/test_generator.py -q`
Expected: FAIL (`ImportError: cannot import name 'generate_official_config'`).

- [ ] **Step 3: Implement** — append to `mock_server/map_generator.py`:

```python
# Real 2026 final-round presets (official/jp/maps): agents, day steps, fuel, chain range.
OFFICIAL_PRESETS = {
    16: (4, [32, 36, 40, 40, 48], 40, (10, 14)),
    24: (5, [48, 56, 68, 68, 56, 72], 80, (14, 20)),
    32: (7, [64, 72, 80, 80, 72, 64, 96], 100, (20, 28)),
}


def _largest_component(cells, width, height):
    seen, best = set(), []
    for start in range(width * height):
        if cells[start] == 3 or start in seen:
            continue
        comp, queue = [start], deque([start])
        seen.add(start)
        while queue:
            x, y = cell_id_to_xy(queue.popleft(), width)
            for nx, ny in get_neighbors(x, y, width, height):
                n = xy_to_cell_id(nx, ny, width)
                if cells[n] != 3 and n not in seen:
                    seen.add(n)
                    comp.append(n)
                    queue.append(n)
        best = max(best, comp, key=len)
    return set(best)


def generate_official_config(size=16, seed=None, wide=False, teams=10):
    """Map in procon-server -config format, statistics like the real final maps (or the full
    statement ranges with wide=True). Wire terrain codes: 0 plain, 1 road, 2 mountain, 3 pond."""
    rng = random.Random(seed)
    if wide:
        width, height = rng.randint(8, 32), rng.randint(8, 32)
        n_agents = rng.randint(3, 8)
        n_days = rng.randint(4, 10)
        day_steps = [rng.randint(width + height, 4 * (width + height)) for _ in range(n_days)]
        fuel = rng.randint(day_steps[0], 3 * day_steps[0])
        n_spots = rng.randint(n_agents, max(width, height))
        n_brands = rng.randint(1, n_spots)
        busy = rng.randint(1, 5)
        jammed = rng.randint(max(2, busy + 1), 10)
    else:
        width = height = size
        n_agents, day_steps, fuel, (lo, hi) = OFFICIAL_PRESETS[size]
        n_spots, n_brands, busy, jammed = size, rng.randint(lo, hi), 1, 2
    weights = [rng.uniform(0.15, 0.35) for _ in range(4)]
    while True:
        cells = rng.choices([0, 1, 2, 3], weights=weights, k=width * height)
        keep = _largest_component(cells, width, height)
        cells = [c if (c == 3 or i in keep) else 3 for i, c in enumerate(cells)]
        plains = [i for i in keep if cells[i] == 0]
        if all(t in cells for t in range(4)) and len(plains) >= n_spots + n_agents:
            break
    rng.shuffle(plains)
    spot_cells, starts = plains[:n_spots], plains[n_spots:n_spots + n_agents]
    brands = list(range(n_brands)) + [rng.randrange(n_brands) for _ in range(n_spots - n_brands)]
    rng.shuffle(brands)
    return {
        "problem": {
            "width": width, "height": height,
            "cells": [cells[y * width:(y + 1) * width] for y in range(height)],
            "spots": [{"brand": b, "pos": c, "stocks": rng.randint(1, n_agents)} for b, c in zip(brands, spot_cells)],
            "agentStarts": starts, "fuelLimits": fuel, "daySteps": day_steps,
            "daySeconds": [60] * len(day_steps), "busyThreshold": busy, "jammedThreshold": jammed,
        },
        "teams": [{"token": f"token-p{i}"} for i in range(teams)],
    }
```

(`random`, `deque`, `cell_id_to_xy`, `get_neighbors`, `xy_to_cell_id` are already imported at the top of the file.)

- [ ] **Step 4: Run tests**

Run: `python -m pytest tests/test_generator.py -q` → PASS. Then `python -m pytest -q` → all PASS.

- [ ] **Step 5: Commit**

```bash
git add mock_server/map_generator.py tests/test_generator.py
git commit -m "feat(mock): official-format map generator with real final-round statistics"
```

---

### Task 8: Real-map benchmark of the live pipeline

**Files:**
- Create: `tools/bench_official.py`
- Test: `tests/test_bench_official.py` (new, smoke)

**Interfaces:**
- Consumes: `parse_config`, `build_agents`, `MultiTeamSimulationEngine`, `ProconClient` (`compute_phase_1`, `compute_phase_2`), `ApexChampionSolver`, `allocate_fleet_roles`, `generate_official_config`, `official/jp/results/top_scores.json`.
- Produces: `run_map(config: dict, teams: int = 10, budget_sec: float = 2.0) -> dict` with keys `daily`, `ceiling`, `pct`, `chains`, `n_chains`, `udons`, `rank`, `invalid_days`, `seconds`; CLI `python tools/bench_official.py [--teams 10] [--budget 2.0] [--maps "official/jp/maps/*.json"] [--generated N --size 16|24|32] [--out .bench/official.json]`.

- [ ] **Step 1: Write the failing test** — `tests/test_bench_official.py`:

```python
import json
from tools.bench_official import run_map


def test_bench_runs_an_official_map_without_invalid_days():
    with open("official/jp/maps/r1_m1.json", encoding="utf-8") as f:
        cfg = json.load(f)
    r = run_map(cfg, teams=3, budget_sec=0.0)
    assert r["invalid_days"] == 0
    assert r["ceiling"] == 10 * 5 and 0 < r["daily"] <= r["ceiling"]
    assert r["chains"] <= r["n_chains"] == 10
```

- [ ] **Step 2: Run to verify failure**

Run: `python -m pytest tests/test_bench_official.py -q`
Expected: FAIL (`ModuleNotFoundError: No module named 'tools.bench_official'`).

- [ ] **Step 3: Implement** — `tools/bench_official.py`:

```python
"""
Benchmark the live pipeline (ProconClient Phase 1 + Phase 2) on official maps.
Team T0 = live pipeline; T1..T(n-1) = PLAN_ALPHA_BLITZ opponents (shared traffic).
Usage: python tools/bench_official.py [--teams 10] [--budget 2.0] [--maps GLOB]
                                      [--generated N --size 16] [--out .bench/official.json]
"""
import argparse, glob, json, pathlib, sys, time

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from client import ProconClient
from core.wire import build_agents, parse_config
from mock_server.map_generator import generate_official_config
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.fleet_role_allocator import allocate_fleet_roles


class LivePipeline:
    name = "live"

    def __init__(self, budget_sec):
        self.client, self.budget = ProconClient(), budget_sec

    def plan_day(self, engine):
        self.client.engine = engine
        _, plan, _ = self.client.compute_phase_1()
        if self.budget > 0:
            _, better, _ = self.client.compute_phase_2(base_plan=plan, time_budget_sec=self.budget)
            if better is not None:
                plan = better
        return plan


def run_map(config, teams=10, budget_sec=2.0):
    gm, starts, params = parse_config(config)
    roles = allocate_fleet_roles(gm, dict(enumerate(starts)))
    kinds = [int(roles[i]) for i in range(len(starts))]
    ids = [f"T{i}" for i in range(teams)]
    eng = MultiTeamSimulationEngine(
        base_map=gm, teams_agents={t: build_agents(starts, kinds, params.fuel_limit) for t in ids},
        match_days=len(params.day_steps), steps_per_day=params.day_steps,
        congestion_threshold=params.busy, jam_threshold=params.jammed,
    )
    solvers = {"T0": LivePipeline(budget_sec)}
    solvers.update({t: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ) for t in ids[1:]})
    t0 = time.perf_counter()
    results = eng.run_match(solvers)
    ours = next(r for r in results if r["team_id"] == "T0")
    n_chains = len({s.chain_id for s in gm.spots.values()})
    ceiling = n_chains * len(params.day_steps)
    return {
        "daily": ours["daily_sum"], "ceiling": ceiling, "pct": round(100 * ours["daily_sum"] / ceiling, 1),
        "chains": ours["unique_chains"], "n_chains": n_chains, "udons": ours["total_udons"],
        "rank": ours["rank"], "invalid_days": len(eng.disqualified_days["T0"]),
        "seconds": round(time.perf_counter() - t0, 1),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--teams", type=int, default=10)
    ap.add_argument("--budget", type=float, default=2.0, help="Phase 2 seconds per day for T0")
    ap.add_argument("--maps", default=str(ROOT / "official/jp/maps/*.json"))
    ap.add_argument("--generated", type=int, default=0)
    ap.add_argument("--size", type=int, default=16)
    ap.add_argument("--out", default=str(ROOT / ".bench/official.json"))
    a = ap.parse_args()
    tops = json.loads((ROOT / "official/jp/results/top_scores.json").read_text(encoding="utf-8"))
    cases = [(pathlib.Path(p).stem, json.loads(pathlib.Path(p).read_text(encoding="utf-8")))
             for p in sorted(glob.glob(a.maps)) if not p.endswith("example_config.json")]
    cases += [(f"gen{a.size}_{s}", generate_official_config(a.size, seed=s)) for s in range(a.generated)]
    rows = []
    print(f"{'map':16} {'ours':>9} {'%':>6} {'real#1':>8} {'udons':>6} {'rank':>5} {'inv':>4} {'s':>6}")
    for name, cfg in cases:
        r = run_map(cfg, teams=a.teams, budget_sec=a.budget)
        top = tops.get(name, [[None, None, None, None]])[0][3]
        r.update(map=name, real_top=top)
        rows.append(r)
        print(f"{name:16} {r['daily']:>4}/{r['ceiling']:<4} {r['pct']:>6} {str(top):>8} {r['udons']:>6} "
              f"{r['rank']:>5} {r['invalid_days']:>4} {r['seconds']:>6}")
    pathlib.Path(a.out).parent.mkdir(exist_ok=True)
    pathlib.Path(a.out).write_text(json.dumps(rows, indent=1), encoding="utf-8")
    print(f"mean %ceiling = {sum(r['pct'] for r in rows) / max(1, len(rows)):.1f}  "
          f"invalid days = {sum(r['invalid_days'] for r in rows)}  -> {a.out}")


if __name__ == "__main__":
    main()
```

- [ ] **Step 4: Run test, then record the baseline**

Run: `python -m pytest tests/test_bench_official.py -q` → PASS. Then `python -m pytest -q` → all PASS.
Run: `python tools/bench_official.py --teams 10 --budget 2.0 --out .bench/official_baseline.json`
Expected: 18 rows, `invalid days = 0`. Copy the printed table into the commit message body (it is the SP2 starting point).

- [ ] **Step 5: Commit**

```bash
git add tools/bench_official.py tests/test_bench_official.py
git commit -m "bench: live-pipeline benchmark on the 18 official maps (baseline in message)"
```

---

### Task 9: End-to-end against the official JP server

**Files:**
- Create: `tools/jp_e2e.py`
- Test: `tests/test_jp_e2e.py` (new; skipped unless `HEXUDON_E2E=1` and the binary exists)

**Interfaces:**
- Consumes: `run_match`, `JPServer`, `official/jp/server/procon-server-windows-amd64.exe`, any `official/jp/maps/*.json` in `-config` format.
- Produces: `play(map_path: str, day_seconds: int = 4, port: int = 18080) -> dict` (the `run_match` output); CLI exits non-zero when any day has no accepted plan or any simulator mismatch.

- [ ] **Step 1: Write the failing test** — `tests/test_jp_e2e.py`:

```python
import os, pathlib
import pytest

EXE = pathlib.Path("official/jp/server/procon-server-windows-amd64.exe")


@pytest.mark.skipif(os.environ.get("HEXUDON_E2E") != "1" or not EXE.exists(),
                    reason="set HEXUDON_E2E=1 and download the JP procon-server binary")
def test_full_match_on_official_server_matches_our_simulator():
    from tools.jp_e2e import play
    out = play("official/jp/maps/r1_m1.json", day_seconds=4)
    assert sorted(out["submitted"]) == list(range(out["days"]))
    assert out["mismatches"] == []
```

- [ ] **Step 2: Run to verify failure**

Run (PowerShell): `$env:HEXUDON_E2E="1"; python -m pytest tests/test_jp_e2e.py -q`
Expected: FAIL (`ModuleNotFoundError: No module named 'tools.jp_e2e'`).

- [ ] **Step 3: Implement** — `tools/jp_e2e.py`:

```python
"""
Play one full match on the official JP procon-server binary with our runner as team 0
(team 1 stays idle) and check: every day has an accepted plan, and each day-start state the
server reports equals what our simulator predicted.
Usage: python tools/jp_e2e.py [--map official/jp/maps/r1_m1.json] [--day-seconds 4]
"""
import argparse, json, pathlib, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from http_client import run_match
from server_api import JPServer

EXE = ROOT / "official/jp/server/procon-server-windows-amd64.exe"


def play(map_path, day_seconds=4, port=18080):
    cfg = json.loads(pathlib.Path(map_path).read_text(encoding="utf-8"))
    cfg["problem"]["daySeconds"] = [day_seconds] * len(cfg["problem"]["daySteps"])
    cfg["teams"] = [{"name": "us", "token": "t0"}, {"name": "idle", "token": "t1"}]
    with tempfile.TemporaryDirectory() as tmp:
        path = pathlib.Path(tmp) / "config.json"
        path.write_text(json.dumps(cfg), encoding="utf-8")
        srv = subprocess.Popen([str(EXE), "-config", str(path), "-addr", f":{port}",
                                "-kind-deadline", "3s", "-match-start-delay", "2s"],
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        try:
            time.sleep(0.5)
            return run_match(JPServer(f"http://127.0.0.1:{port}", "t0"), margin_sec=1.0, poll_sec=0.3)
        finally:
            srv.terminate()
            srv.communicate(timeout=5)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--map", default=str(ROOT / "official/jp/maps/r1_m1.json"))
    ap.add_argument("--day-seconds", type=int, default=4)
    a = ap.parse_args()
    out = play(a.map, a.day_seconds)
    print(json.dumps({k: out[k] for k in ("days", "submitted", "mismatches")}, default=str, indent=1))
    ok = sorted(out["submitted"]) == list(range(out["days"])) and not out["mismatches"]
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
```

- [ ] **Step 4: Run against the real binary on three map sizes**

Run (PowerShell):
```
$env:HEXUDON_E2E="1"; python -m pytest tests/test_jp_e2e.py -q
python tools/jp_e2e.py --map official/jp/maps/semi_m1.json
python tools/jp_e2e.py --map official/jp/maps/final_m1.json --day-seconds 6
```
Expected: PASS / exit 0, `"mismatches": []`. Any mismatch means `simulate_day` disagrees with the official server: fix `simulate_day` (and add the case to `tests/test_official_step_semantics.py`), never the comparison.
Then `Remove-Item Env:HEXUDON_E2E; python -m pytest -q` → all PASS (e2e skipped).

- [ ] **Step 5: Commit**

```bash
git add tools/jp_e2e.py tests/test_jp_e2e.py
git commit -m "test(e2e): full matches on the official JP server with zero simulator mismatches"
```

---

### Task 10 (blocked until the VN account exists): VN replay verification

Not executable yet: the VN `/api/game/replay` and `/api/game/day` response bodies are undocumented in `official/vn/openapi.json`. When the account arrives: (1) run `python http_client.py --server vn --practice ...` on one practice game; (2) save the raw `/api/game/day` and `/api/game/replay` JSON into `official/vn/samples/`; (3) write a separate short plan for `tools/verify_replay.py` that compares the replay step by step with `simulate_day(..., record_trace=True)`, and adjust `core/wire.apply_day`/`VNServer` only if the VN shapes differ from the JP format.

---

## Self-Review Notes

- Spec §3 R1–R11 → Tasks 1 (R1, R2), 4 (R3, R11), 2 (R4–R10), 3 (R7 validator, R10 arena traffic), 6 (R11 live path). Spec §4.1–4.7 → Tasks 2–3, 1, 4, 5, 6, 8, 7. Spec §4.8 error handling → `_submit` retries + fallback plan in Task 6. Spec §5 tests → Tasks 1, 2, 4, 9; VN tests → Task 10 (blocked, as the spec allows). Spec §6.3 JP server → Task 9.
- Names used across tasks: `simulate_day`, `pad_plan`, `DayResult`, `apply_day_result`, `parse_config`, `build_agents`, `apply_day`, `encode_plan`, `decode_plan`, `MatchParams`, `JPServer`, `VNServer`, `PlanRejected`, `run_match`, `choose_kinds`, `run_map`, `play` — consistent.
- Q6 table note: the published table shows patrol E at fuel 2 after its step-4 arrival from congested cell 1; patrols A, B, C leaving the same cell all consume 2 fuel, so E's printed value is treated as a table typo and only E's final fuel (3, refuelled) is asserted.
