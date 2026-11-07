# AHC-Style Phase 2 SA + Phase 1 Terrain Lookahead Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the Phase 2 random-mutation hill climber with a fast-evaluated Simulated Annealing over a full VRP neighborhood, add a multi-day terrain lookahead bonus to Phase 1, and prove both with paired benchmarks.

**Architecture:** Phase 2 keeps its entry point (`AnytimeLocalSearchOptimizer.optimize`, called by `TwoPhaseOrchestrator.run_phase_2`, guarded by `ProconClient.compute_phase_2`). Inside, a `deepcopy`-free evaluator scores tours from the precomputed distance matrix; refuel-dependent patrols are frozen; SA explores Insert / Remove / Replace / 2-Opt / Relocate / Cross-Swap moves under an exact lexicographic energy. Phase 1 gets a `road_deferral_delta` (two multi-source Dijkstra passes) that rewards road-dependent new-chain spots early in the match.

**Tech Stack:** Python 3.12 standard library only (`heapq`, `math`, `random`, `time`), pytest.

**Spec:** `docs/superpowers/specs/2026-11-07-ahc-sa-terrain-lookahead-design.md`

## Global Constraints

- No new dependencies.
- Official rules (statement `Đề thi Procon_Tiếng Việt.pdf`): udon stock is per team and refills daily; steps are NOT a ranking criterion; ranking = all-time chains > daily chain sum > udons > response time.
- `optimize(patrols, base_plans, max_steps, deadline, stop_event=None)` keeps its signature and return contract `Optional[Dict[int, List[AgentAction]]]`; only optional keyword arguments may be added anywhere.
- Phase 2 must never make a day worse: a candidate is sent only if the full-fleet score `(all_time, daily, udons)` strictly improves and `PreFlightValidator` passes.
- One comparison everywhere: `is_rank_improvement(cand, base)` (`cand[:3] > base[:3]`) from `solver/anytime_local_search.py`, used by `optimize` and by the guard in `client.py`.
- Phase 1 stays under 50 ms (`tests/test_client.py::test_client_compute_phase_1_fast`).
- Benchmarks use 4-10 days and 3-8 agents; all comparisons are paired (same seeds).
- Mark deliberate simplifications with a `ponytail:` comment naming the ceiling and upgrade path.
- Run the full suite with `python -m pytest -q` from the repo root (currently 123 tests).

## File Map

| File | Change | Responsibility |
| :--- | :--- | :--- |
| `tools/bench_paired.py` | Create (moved from scratch) | Paired Phase 1 match benchmark |
| `tools/bench_phase2.py` | Create | Paired Phase 2 benchmark: baseline git revision vs working tree |
| `run_arena.py` | Modify `run_mode_1000` | 4 days instead of 3 (official range) |
| `.gitignore` | Modify | Ignore `.bench/` result files |
| `solver/two_phase_orchestrator.py` | Modify | `DailyGoalEvaluator.score`; `post_proc_reserve_sec`; keep base refuel plans when patrols are frozen |
| `client.py` | Modify `compute_phase_2` | All-time-aware guard, guard-time-based reserve |
| `solver/anytime_local_search.py` | Modify | Fast evaluator, frozen seeding, SA loop; drop `try_two_opt_swap` / `try_cross_patrol_rebalance` |
| `solver/flying_rendezvous.py` | Modify | `road_deferral_delta` + bonus in `h_score` |
| `tests/test_sa_and_lookahead.py` | Create | All new tests for this plan |
| `tests/test_anytime_local_search.py` | Modify | Remove tests of the two deleted operators |

---

### Task 1: Benchmark tooling and baseline

**Files:**
- Create: `tools/bench_paired.py`
- Create: `tools/bench_phase2.py`
- Modify: `run_arena.py` (`run_mode_1000`)
- Modify: `.gitignore`

**Interfaces:**
- Produces: `python tools/bench_paired.py run <out.json> [N]`, `python tools/bench_paired.py diff <a.json> <b.json>`; `python tools/bench_phase2.py --rev <git-rev> --n <N> --budget <sec> --t0-scale <x> --out <json>`. `bench_phase2.py` reads the module constant `solver.anytime_local_search.DEFAULT_T0_SCALE` if it exists (added in Task 4).

- [ ] **Step 1: Create `tools/bench_paired.py`**

```python
"""Paired benchmark: live Phase 1 path (TwoPhaseOrchestrator.run_phase_1), rule-compliant ranges.

Usage:
  python tools/bench_paired.py run  <out.json> [N]
  python tools/bench_paired.py diff <before.json> <after.json>
"""
import json
import math
import random
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")

from core.agent import AgentType, AgentState
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.baseline_solver import BaselineSolver
from solver.two_phase_orchestrator import TwoPhaseOrchestrator


class LivePhase1:
    def __init__(self):
        self.orch = TwoPhaseOrchestrator(fast_solver=ApexChampionSolver(TacticalPlanMode.PLAN_AUTO_ADAPTIVE))

    def plan_day(self, engine):
        return self.orch.run_phase_1(engine)


def run(out_path, n):
    rows = []
    t_start = time.time()
    for i in range(n):
        seed = 7000 + i
        rng = random.Random(seed)
        size = rng.choice([16, 24, 32])
        agents = rng.randint(4, 8)
        days = rng.randint(4, 6)
        steps = [rng.randint(20, 30) for _ in range(days)]
        chains = rng.randint(3, 8)
        spots = rng.randint(chains, chains * 3)
        gmap, pos = generate_benchmark_map(size, size, agents, num_chains=chains, num_spots=spots, seed=seed)
        n_refuel = 1 if agents <= 5 else 2
        teams = {}
        for name in ("Apex", "Baseline"):
            teams[name] = {
                k: AgentState(
                    agent_id=k,
                    agent_type=AgentType.REFUEL if k < n_refuel else AgentType.PATROL,
                    cell_id=p,
                    fuel=999 if k < n_refuel else 12,
                    max_fuel=999 if k < n_refuel else 12,
                )
                for k, p in enumerate(pos)
            }
        eng = MultiTeamSimulationEngine(gmap, teams, match_days=days, steps_per_day=steps, match_seed=seed)
        lb = eng.run_match({"Apex": LivePhase1(), "Baseline": BaselineSolver()})
        r = next(x for x in lb if x["team_id"] == "Apex")
        rows.append({
            "seed": seed, "chains": r["unique_chains"], "daily": r["daily_sum"],
            "udons": r["total_udons"], "win": int(lb[0]["team_id"] == "Apex"),
            "total_chains": chains, "ms": r["response_time_ms"], "dq": len(eng.disqualified_days["Apex"]),
        })
    Path(out_path).parent.mkdir(parents=True, exist_ok=True)
    json.dump(rows, open(out_path, "w"), indent=1)
    print(f"{n} matches in {time.time() - t_start:.1f}s")
    for k in ("chains", "daily", "udons", "win", "dq"):
        print(f"  mean {k}: {sum(r[k] for r in rows) / n:.3f}")
    print(f"  mean planning ms/match: {sum(r['ms'] for r in rows) / n:.1f}")


def diff(a_path, b_path):
    a = {r["seed"]: r for r in json.load(open(a_path))}
    b = {r["seed"]: r for r in json.load(open(b_path))}
    seeds = sorted(set(a) & set(b))
    n = len(seeds)
    for k in ("chains", "daily", "udons"):
        d = [b[s][k] - a[s][k] for s in seeds]
        m = sum(d) / n
        sd = math.sqrt(sum((x - m) ** 2 for x in d) / max(1, n - 1))
        ci = 1.96 * sd / math.sqrt(n)
        worse = sum(1 for x in d if x < 0)
        better = sum(1 for x in d if x > 0)
        flag = "REGRESSION" if m + ci < 0 else ("IMPROVED" if m - ci > 0 else "no significant change")
        print(f"  {k:7s}: mean diff {m:+.3f} (95% CI ±{ci:.3f}) better={better} worse={worse} -> {flag}")
    print(f"  dq days before={sum(a[s]['dq'] for s in seeds)} after={sum(b[s]['dq'] for s in seeds)}")
    print(f"  planning ms/match before={sum(a[s]['ms'] for s in seeds) / n:.1f} after={sum(b[s]['ms'] for s in seeds) / n:.1f}")


if __name__ == "__main__":
    if sys.argv[1] == "run":
        run(sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 60)
    else:
        diff(sys.argv[2], sys.argv[3])
```

- [ ] **Step 2: Create `tools/bench_phase2.py`**

```python
"""Paired Phase 2 benchmark: baseline optimizer (loaded from a git revision) vs working tree.

Same day-states, same time budget, same orchestrator + full-fleet guard for both.
Usage: python tools/bench_phase2.py [--rev 24b275c] [--n 200] [--budget 0.25] [--t0-scale 1.0] [--out .bench/phase2.json]
"""
import argparse
import json
import random
import subprocess
import sys
import time
import types
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")

from core.agent import AgentType, AgentState
from core.match_cache import PreFlightValidator
from core.simulator import SimulationEngine
from mock_server.map_generator import generate_benchmark_map
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.two_phase_orchestrator import TwoPhaseOrchestrator, DailyGoalEvaluator
import solver.anytime_local_search as new_als


def load_baseline(rev):
    src = subprocess.run(
        ["git", "show", f"{rev}:solver/anytime_local_search.py"],
        cwd=ROOT, capture_output=True, text=True, encoding="utf-8", check=True,
    ).stdout
    mod = types.ModuleType("baseline_als")
    exec(compile(src, "baseline_als", "exec"), mod.__dict__)
    calls = {"n": 0}
    real = mod.evaluate_team_score

    def counted(*a, **k):
        calls["n"] += 1
        return real(*a, **k)

    mod.evaluate_team_score = counted  # one call per mutation in the baseline loop
    return mod, calls


def make_states(n):
    states = []
    for i in range(n):
        seed = 9000 + i
        rng = random.Random(seed)
        size = rng.choice([16, 24, 32])
        agents = rng.randint(4, 8)
        days = rng.randint(4, 6)
        steps = [rng.randint(20, 30) for _ in range(days)]
        chains = rng.randint(3, 8)
        spots = rng.randint(chains, chains * 3)
        gmap, pos = generate_benchmark_map(size, size, agents, num_chains=chains, num_spots=spots, seed=seed)
        n_ref = 1 if agents <= 5 else 2
        ags = {
            k: AgentState(
                agent_id=k,
                agent_type=AgentType.REFUEL if k < n_ref else AgentType.PATROL,
                cell_id=p,
                fuel=999 if k < n_ref else 12,
                max_fuel=999 if k < n_ref else 12,
            )
            for k, p in enumerate(pos)
        }
        eng = SimulationEngine(gmap, ags, match_days=days, steps_per_day=steps)
        orch = TwoPhaseOrchestrator(ApexChampionSolver(TacticalPlanMode.PLAN_AUTO_ADAPTIVE))
        target_day = rng.randint(1, min(3, days))
        while eng.current_day < target_day:
            plan = orch.run_phase_1(eng)
            eng.simulate_day_discrete(plan, max_day_steps=steps[eng.current_day - 1])
            eng.advance_day()
        states.append((seed, eng, orch.run_phase_1(eng)))
    return states


def guarded_gain(eng, base, budget, module):
    """Run orchestrator Phase 2 with `module` as the optimizer; apply the client guard."""
    sys.modules["solver.anytime_local_search"] = module
    try:
        cand = TwoPhaseOrchestrator().run_phase_2(eng, time_budget_sec=budget, base_plan=base)
    finally:
        sys.modules["solver.anytime_local_search"] = new_als
    if cand is None:
        return False, (0, 0, 0)
    max_steps = eng.steps_per_day[eng.current_day - 1]
    if not PreFlightValidator.validate_actions(eng.game_map, eng.agents, cand, max_steps)[0]:
        return False, (0, 0, 0)
    b = DailyGoalEvaluator.score(eng, base)
    c = DailyGoalEvaluator.score(eng, cand)
    if c <= b:
        return False, (0, 0, 0)
    return True, tuple(x - y for x, y in zip(c, b))


def iteration_rate(eng, base, budget, module, calls=None):
    patrols = [a for a in eng.agents.values() if a.agent_type == AgentType.PATROL]
    nodes = [p.cell_id for p in patrols] + list(eng.game_map.spots.keys())
    dm = module.precompute_distance_matrix(eng.game_map, nodes)
    opt = module.AnytimeLocalSearchOptimizer(eng.game_map, eng.all_collected_chains, dm)
    if calls is not None:
        calls["n"] = 0
    t0 = time.perf_counter()
    opt.optimize(patrols, base, eng.steps_per_day[eng.current_day - 1], t0 + budget)
    elapsed = time.perf_counter() - t0
    its = calls["n"] if calls is not None else getattr(opt, "last_iterations", 0)
    frozen = len(getattr(opt, "last_frozen_ids", ())) / max(1, len(patrols))
    return its / max(elapsed, 1e-9), frozen


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rev", default="24b275c")
    ap.add_argument("--n", type=int, default=200)
    ap.add_argument("--budget", type=float, default=0.25)
    ap.add_argument("--t0-scale", type=float, default=None)
    ap.add_argument("--rate-states", type=int, default=30)
    ap.add_argument("--out", default=".bench/phase2.json")
    args = ap.parse_args()

    if args.t0_scale is not None and hasattr(new_als, "DEFAULT_T0_SCALE"):
        new_als.DEFAULT_T0_SCALE = args.t0_scale
    base_mod, calls = load_baseline(args.rev)
    states = make_states(args.n)

    guard_ms = []
    rows = []
    for idx, (seed, eng, base) in enumerate(states):
        t = time.perf_counter()
        DailyGoalEvaluator.score(eng, base)
        guard_ms.append((time.perf_counter() - t) * 1000.0)
        ok_old, g_old = guarded_gain(eng, base, args.budget, base_mod)
        ok_new, g_new = guarded_gain(eng, base, args.budget, new_als)
        row = {"seed": seed, "ok_old": ok_old, "gain_old": g_old, "ok_new": ok_new, "gain_new": g_new}
        if idx < args.rate_states:
            row["rate_old"], _ = iteration_rate(eng, base, args.budget, base_mod, calls)
            row["rate_new"], row["frozen_new"] = iteration_rate(eng, base, args.budget, new_als)
        rows.append(row)

    n = len(rows)
    rated = [r for r in rows if "rate_new" in r]
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    json.dump({"args": vars(args), "rows": rows}, open(out, "w"), indent=1)
    print(f"states={n} budget={args.budget}s t0_scale={getattr(new_als, 'DEFAULT_T0_SCALE', None)}")
    for tag in ("old", "new"):
        acc = sum(r[f"ok_{tag}"] for r in rows) / n
        mean_gain = [sum(r[f"gain_{tag}"][k] for r in rows) / n for k in range(3)]
        print(f"  {tag}: accepted={acc:.1%} mean gain (all_time, daily, udons)="
              f"({mean_gain[0]:+.3f}, {mean_gain[1]:+.3f}, {mean_gain[2]:+.3f})")
    if rated:
        print(f"  iterations/sec old={sum(r['rate_old'] for r in rated) / len(rated):.0f} "
              f"new={sum(r['rate_new'] for r in rated) / len(rated):.0f}")
        print(f"  frozen patrol ratio (new)={sum(r['frozen_new'] for r in rated) / len(rated):.1%}")
    print(f"  guard (DailyGoalEvaluator.score) ms: mean={sum(guard_ms) / n:.1f} max={max(guard_ms):.1f}")


if __name__ == "__main__":
    main()
```

- [ ] **Step 3: Move `--mode 1000` into the official day range**

In `run_arena.py`, function `run_mode_1000`, replace:

```python
        engine = MultiTeamSimulationEngine(base_map=game_map, teams_agents=teams_agents, match_days=3, steps_per_day=[25]*3)
```

with:

```python
        engine = MultiTeamSimulationEngine(base_map=game_map, teams_agents=teams_agents, match_days=4, steps_per_day=[25]*4)
```

- [ ] **Step 4: Ignore benchmark outputs**

Append to `.gitignore`:

```
.bench/
```

- [ ] **Step 5: Record the Phase 1 baseline**

Run: `python tools/bench_paired.py run .bench/phase1_base.json 60`
Expected: prints `60 matches in ...s` and means close to chains 5.333 / daily 16.200 / udons 21.917 (commit `24b275c`).

- [ ] **Step 5b: Record the arena baseline on the new 4-day `--mode 1000`**

Run:
```
python run_arena.py --mode 1000 > .bench/arena_1000_base.txt
python run_arena.py --mode 8team > .bench/arena_8team_base.txt
python run_arena.py --mode 2map  > .bench/arena_2map_base.txt
```
Expected: each file ends with the summary block (`TỔNG KẾT` line for `1000`, the leaderboard for `8team`, two `Quán quân` lines for `2map`). These are the Step 0 baseline of the spec, measured after the 4-day change and before any solver change.

- [ ] **Step 6: Smoke-run the Phase 2 bench (baseline vs itself)**

Run: `python tools/bench_phase2.py --n 10 --budget 0.1 --rate-states 3 --out .bench/smoke.json`
Expected: fails with `AttributeError: type object 'DailyGoalEvaluator' has no attribute 'score'` (added in Task 2). Re-run this step at the end of Task 2; then it prints `old:` and `new:` lines with identical-order-of-magnitude numbers (both are the same code until Task 4).

- [ ] **Step 7: Commit**

```bash
git add tools/bench_paired.py tools/bench_phase2.py run_arena.py .gitignore
git commit -m "bench: paired Phase 1/Phase 2 benchmarks; --mode 1000 uses 4 days"
```

---

### Task 2: All-time-aware full-fleet guard and guard-time reserve

**Files:**
- Modify: `solver/two_phase_orchestrator.py` (`DailyGoalEvaluator`, `TwoPhaseOrchestrator.run_phase_2`)
- Modify: `client.py` (`ProconClient.compute_phase_2`)
- Modify: `solver/anytime_local_search.py` (add `is_rank_improvement`; use it in the existing final check of `optimize`)
- Test: `tests/test_sa_and_lookahead.py` (create)

**Interfaces:**
- Produces: `DailyGoalEvaluator.score(engine, plan) -> Tuple[int, int, int]` = `(all_time_chains, daily_chains, udons)` after a full-fleet `simulate_day_discrete`.
- Produces: `TwoPhaseOrchestrator.run_phase_2(engine, time_budget_sec, base_plan, post_proc_reserve_sec: Optional[float] = None)`.
- Produces: `solver.anytime_local_search.is_rank_improvement(cand: Tuple, base: Tuple) -> bool` = `tuple(cand[:3]) > tuple(base[:3])` (official ranking tiers; anything after index 2, e.g. `-steps`, is ignored).

- [ ] **Step 1: Write the failing test**

Create `tests/test_sa_and_lookahead.py`:

```python
import time
from unittest.mock import MagicMock

from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType


def _move(*cells):
    return [AgentAction(AgentActionType.MOVE, target_cell_id=c) for c in cells]


def test_guard_ranks_new_all_time_chain_above_extra_udons():
    """Base: 2 udons of already-collected chain 0. Candidate: 1 udon of new chain 1.
    Criterion 1 (all-time chains) dominates, so the candidate must be sent."""
    from client import ProconClient

    w, h = 8, 8
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=1, current_stock=1),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=0, max_stock=1, current_stock=1),
        16: UdonSpot(spot_id=2, cell_id=16, chain_id=1, max_stock=1, current_stock=1),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots=spots)
    agents = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)}
    client = ProconClient()
    client.setup_match(game_map, agents, match_days=2, steps_per_day=[20, 20])
    client.engine.all_collected_chains = {0}

    base_plan = {0: _move(1, 2)}
    cand_plan = {0: _move(16)}
    client.orchestrator.run_phase_2 = MagicMock(return_value=cand_plan)

    plan2_json, _, meta = client.compute_phase_2(base_plan, time_budget_sec=0.5)

    assert plan2_json is not None
    assert meta["phase_2_improved"] is True
    assert client.orchestrator.run_phase_2.call_args.kwargs["post_proc_reserve_sec"] >= 0.015


def test_guard_score_is_deterministic():
    """Base and candidate must be judged on the same state: same plan -> same score."""
    from core.simulator import SimulationEngine
    from solver.two_phase_orchestrator import DailyGoalEvaluator
    w, h = 8, 8
    spots = {2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=2, current_stock=2)}
    gm = GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=1, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(gm, agents, match_days=2, steps_per_day=[20, 20])
    plan = {0: [AgentAction(AgentActionType.WAIT, wait_steps=1)], 1: _move(1, 2)}
    assert DailyGoalEvaluator.score(engine, plan) == DailyGoalEvaluator.score(engine, plan) == (1, 1, 1)
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_sa_and_lookahead.py::test_guard_ranks_new_all_time_chain_above_extra_udons -v`
Expected: FAIL (`assert None is not None`: the current guard compares `(daily, udons)` = `(1, 1)` vs `(1, 2)` and rejects).

- [ ] **Step 3: Add `DailyGoalEvaluator.score`**

In `solver/two_phase_orchestrator.py`, replace the whole `DailyGoalEvaluator` class body with:

```python
class DailyGoalEvaluator:
    """Full-fleet day simulation (incl. co-location refueling) used to judge plans."""

    @staticmethod
    def _simulate(engine: SimulationEngine, plan: Dict[int, List[AgentAction]]) -> Tuple[set, int]:
        sim_map = copy.deepcopy(engine.game_map)
        sim_agents = copy.deepcopy(engine.agents)
        max_day_steps = engine.steps_per_day[engine.current_day - 1]
        sim_engine = SimulationEngine(
            game_map=sim_map,
            agents=sim_agents,
            match_days=1,
            steps_per_day=[max_day_steps],
        )
        sim_engine.all_collected_chains = copy.copy(engine.all_collected_chains)
        sim_engine.simulate_day_discrete(plan, max_day_steps=max_day_steps)
        collected_chains = set()
        for a in sim_agents.values():
            collected_chains.update(a.daily_collected_chains)
        return collected_chains, sim_engine.total_udons_collected

    @staticmethod
    def evaluate(
        engine: SimulationEngine,
        plan: Dict[int, List[AgentAction]],
    ) -> Tuple[bool, int, int]:
        collected_chains, total_udons = DailyGoalEvaluator._simulate(engine, plan)

        # Target: all distinct chains currently present and unvisited on map with stock > 0
        available_chains = {
            s.chain_id for s in engine.game_map.spots.values()
            if s.current_stock > 0 and s.chain_id not in engine.all_collected_chains
        }
        if not available_chains:
            available_chains = {s.chain_id for s in engine.game_map.spots.values() if s.current_stock > 0}

        all_met = available_chains.issubset(collected_chains) if available_chains else True
        return all_met, len(collected_chains), total_udons

    @staticmethod
    def score(engine: SimulationEngine, plan: Dict[int, List[AgentAction]]) -> Tuple[int, int, int]:
        """(all_time_chains, daily_chains, udons) in official ranking order."""
        collected_chains, total_udons = DailyGoalEvaluator._simulate(engine, plan)
        return len(set(engine.all_collected_chains) | collected_chains), len(collected_chains), total_udons
```

- [ ] **Step 3b: Add the single ranking comparison**

In `solver/anytime_local_search.py`, add directly after `is_strictly_better_score`:

```python
def is_rank_improvement(cand: Tuple, base: Tuple) -> bool:
    """
    The only comparison used to decide whether Phase 2 may overwrite Phase 1:
    official ranking tiers (all_time_chains, daily_chain_sum, udons). Steps and
    any further fields are ignored: they are not ranking criteria.
    """
    return tuple(cand[:3]) > tuple(base[:3])
```

and in `AnytimeLocalSearchOptimizer.optimize`, replace the final check

```python
        if best_plan is None or best_score[:3] <= base_score[:3]:
            return None
```

with

```python
        if best_plan is None or not is_rank_improvement(best_score, base_score):
            return None
```

- [ ] **Step 4: Add `post_proc_reserve_sec` to `run_phase_2`**

In `TwoPhaseOrchestrator.run_phase_2`, change the signature to:

```python
    def run_phase_2(
        self,
        engine: SimulationEngine,
        time_budget_sec: float,
        base_plan: Dict[int, List[AgentAction]],
        post_proc_reserve_sec: Optional[float] = None,
    ) -> Optional[Dict[int, List[AgentAction]]]:
```

and replace:

```python
            post_proc_reserve = 0.015 if time_budget_sec >= 0.04 else 0.0
```

with:

```python
            post_proc_reserve = (
                post_proc_reserve_sec
                if post_proc_reserve_sec is not None
                else (0.015 if time_budget_sec >= 0.04 else 0.0)
            )
```

- [ ] **Step 5: Use the all-time-aware guard in `compute_phase_2`**

In `client.py`, inside `compute_phase_2`, replace:

```python
        _, base_chains, base_udons = DailyGoalEvaluator.evaluate(self.engine, base_plan)
        final_chains = base_chains
        final_udons = base_udons
```

with:

```python
        t_guard = time.perf_counter()
        base_score = DailyGoalEvaluator.score(self.engine, base_plan)
        guard_sec = time.perf_counter() - t_guard
        final_chains, final_udons = base_score[1], base_score[2]
```

replace:

```python
            cand_plan_2 = self.orchestrator.run_phase_2(
                self.engine,
                time_budget_sec=budget,
                base_plan=base_plan,
            )
```

with:

```python
            # Reserve room for the final guard (one more full simulation) after Phase 2 returns.
            cand_plan_2 = self.orchestrator.run_phase_2(
                self.engine,
                time_budget_sec=budget,
                base_plan=base_plan,
                post_proc_reserve_sec=0.015 + 1.5 * guard_sec,
            )
```

add `from solver.anytime_local_search import is_rank_improvement` to the imports of `client.py`, and replace:

```python
                    _, c_chains, c_udons = DailyGoalEvaluator.evaluate(self.engine, cand_plan_2)
                    if (c_chains, c_udons) > (base_chains, base_udons):
                        plan_2 = cand_plan_2
                        phase_2_improved = True
                        final_chains, final_udons = c_chains, c_udons
```

with:

```python
                    c_score = DailyGoalEvaluator.score(self.engine, cand_plan_2)
                    if is_rank_improvement(c_score, base_score):
                        plan_2 = cand_plan_2
                        phase_2_improved = True
                        final_chains, final_udons = c_score[1], c_score[2]
```

Note: the spec says `max(15 ms, 1.5 * guard)`. The 15 ms already pays for refuel re-planning and cross-day extension inside `run_phase_2`, so the guard cost is added on top: `0.015 + 1.5 * guard_sec`.

Note on guard location: the spec places the full-fleet guard in `TwoPhaseOrchestrator.run_phase_2`. `ProconClient.compute_phase_2` is its only production caller and already runs the guard after `run_phase_2` (validator + full simulation), so the guard stays there and is only upgraded to the all-time-aware score. One guard, no duplicate simulation.

- [ ] **Step 6: Run the test and the suite**

Run: `python -m pytest tests/test_sa_and_lookahead.py -v` then `python -m pytest -q`
Expected: 2 new tests PASS; suite `125 passed`.

- [ ] **Step 7: Re-run Task 1 Step 6 (bench smoke)**

Run: `python tools/bench_phase2.py --n 10 --budget 0.1 --rate-states 3 --out .bench/smoke.json`
Expected: prints `old:` / `new:` / `iterations/sec` / `guard ... ms` lines without errors.

- [ ] **Step 8: Commit**

```bash
git add solver/two_phase_orchestrator.py solver/anytime_local_search.py client.py tests/test_sa_and_lookahead.py
git commit -m "fix(phase2): one ranking comparison (all_time, daily, udons) for optimize and guard; reserve guard time"
```

---

### Task 3: Deepcopy-free tour evaluator

**Files:**
- Modify: `solver/anytime_local_search.py` (add module-level functions after `evaluate_team_score`)
- Test: `tests/test_sa_and_lookahead.py`

**Interfaces:**
- Produces:
  - `walk_tour(tour: List[int], dist_matrix, spot_chain: Dict[int, int], left: Dict[int, int], seen: Set[int], chains: Optional[Set[int]] = None) -> Tuple[int, int, int]` returns `(steps, fuel, udons_collected)`; mutates `left` (remaining stock per spot cell), `seen` (spot cells this patrol collected) and, if given, `chains` (collected chain ids); `steps = fuel = INF_COST` if a leg is unreachable.
  - `fast_team_score(tours: Dict[int, List[int]], patrol_fuels: Dict[int, int], pre_collected: Dict[int, Set[int]], dist_matrix, spot_chain: Dict[int, int], stock: Dict[int, int], base_chains: Set[int], base_udons: int, all_collected_chains: Set[int], max_steps: int) -> Optional[Tuple[int, int, int, int]]` returns `(all_time, daily, udons, -steps)` or `None` if any tour exceeds `max_steps` or its patrol's fuel.
  - `INF_COST = 999999`

- [ ] **Step 1: Write the failing tests**

Append to `tests/test_sa_and_lookahead.py`:

```python
def _plain_map(w, h, spots):
    return GameMap(width=w, height=h, terrain_grid=[TerrainType.PLAIN] * (w * h), spots=spots)


def test_fast_team_score_matches_exact_simulation_without_refuel():
    from solver.anytime_local_search import (
        precompute_distance_matrix, reconstruct_plan_from_tour, evaluate_team_score, fast_team_score,
    )
    spots = {
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=1, current_stock=1),
        4: UdonSpot(spot_id=1, cell_id=4, chain_id=1, max_stock=1, current_stock=1),
        22: UdonSpot(spot_id=2, cell_id=22, chain_id=1, max_stock=2, current_stock=2),
    }
    gm = _plain_map(10, 10, spots)
    patrols = [
        AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=20, fuel=12, max_fuel=12),
    ]
    dm = precompute_distance_matrix(gm, [0, 20, 2, 4, 22])
    tours = {1: [0, 2, 4], 2: [20, 22]}
    plans = {pid: reconstruct_plan_from_tour(pid, t, dm, gm, 30) for pid, t in tours.items()}

    fast = fast_team_score(
        tours, {1: 12, 2: 12}, {1: set(), 2: set()}, dm,
        {c: s.chain_id for c, s in spots.items()}, {c: s.current_stock for c, s in spots.items()},
        set(), 0, {5}, 30,
    )
    assert fast == evaluate_team_score(plans, patrols, gm, {5})


def test_fast_team_score_rejects_tour_over_fuel():
    from solver.anytime_local_search import precompute_distance_matrix, fast_team_score
    spots = {4: UdonSpot(spot_id=0, cell_id=4, chain_id=0, max_stock=1, current_stock=1)}
    gm = _plain_map(10, 10, spots)
    dm = precompute_distance_matrix(gm, [0, 4])
    score = fast_team_score({1: [0, 4]}, {1: 1}, {1: set()}, dm, {4: 0}, {4: 1}, set(), 0, set(), 30)
    assert score is None
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `python -m pytest tests/test_sa_and_lookahead.py -k fast_team_score -v`
Expected: FAIL with `ImportError: cannot import name 'fast_team_score'`.

- [ ] **Step 3: Implement the evaluator**

In `solver/anytime_local_search.py`, add directly after `evaluate_team_score`:

```python
INF_COST = 999999


def walk_tour(
    tour: List[int],
    dist_matrix: Dict[Tuple[int, int], PathEntry],
    spot_chain: Dict[int, int],
    left: Dict[int, int],
    seen: Set[int],
    chains: Optional[Set[int]] = None,
) -> Tuple[int, int, int]:
    """
    Walks a tour along its precomputed shortest paths. Every spot cell on the way
    (including intermediate cells) is collected on this patrol's first visit while
    stock remains, exactly like the step simulation. Mutates `left`, `seen`, `chains`.
    Returns (steps, fuel, udons); steps = fuel = INF_COST if a leg is unreachable.
    """
    steps = fuel = udons = 0
    for a, b in zip(tour, tour[1:]):
        entry = dist_matrix.get((a, b))
        if entry is None or entry.steps >= INF_COST:
            return INF_COST, INF_COST, udons
        steps += entry.steps
        fuel += entry.fuel
        for c in entry.path[1:]:
            if c in spot_chain and c not in seen and left.get(c, 0) > 0:
                seen.add(c)
                left[c] -= 1
                udons += 1
                if chains is not None:
                    chains.add(spot_chain[c])
    return steps, fuel, udons


def fast_team_score(
    tours: Dict[int, List[int]],
    patrol_fuels: Dict[int, int],
    pre_collected: Dict[int, Set[int]],
    dist_matrix: Dict[Tuple[int, int], PathEntry],
    spot_chain: Dict[int, int],
    stock: Dict[int, int],
    base_chains: Set[int],
    base_udons: int,
    all_collected_chains: Set[int],
    max_steps: int,
) -> Optional[Tuple[int, int, int, int]]:
    """
    Deepcopy-free team score (all_time_chains, daily_chains, udons, -steps).
    `stock`, `base_chains`, `base_udons` already include frozen patrols.
    Returns None if any tour exceeds max_steps or its patrol's current fuel.
    ponytail: mid-day refueling is ignored (conservative: accepted tours run without a
    tanker); patrols are resolved in id order for shared stock, not by arrival time.
    Upgrade path: tank reset at refuel rendezvous cells; time-ordered stock resolution.
    """
    left = dict(stock)
    chains = set(base_chains)
    udons = base_udons
    total_steps = 0
    for pid in sorted(tours):
        seen = set(pre_collected.get(pid, ()))
        steps, fuel, got = walk_tour(tours[pid], dist_matrix, spot_chain, left, seen, chains)
        if steps > max_steps or fuel > patrol_fuels[pid]:
            return None
        udons += got
        total_steps += steps
    return len(set(all_collected_chains) | chains), len(chains), udons, -total_steps
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `python -m pytest tests/test_sa_and_lookahead.py -v`
Expected: 4 passed.

- [ ] **Step 5: Commit**

```bash
git add solver/anytime_local_search.py tests/test_sa_and_lookahead.py
git commit -m "feat(phase2): deepcopy-free tour evaluator matching the step simulation"
```

---

### Task 4: Simulated Annealing optimizer with frozen seeding

**Files:**
- Modify: `solver/anytime_local_search.py` (`AnytimeLocalSearchOptimizer`; delete `try_two_opt_swap`, `try_cross_patrol_rebalance`)
- Modify: `tests/test_anytime_local_search.py` (remove the two operator tests and their imports)
- Test: `tests/test_sa_and_lookahead.py`

**Interfaces:**
- Consumes: `is_rank_improvement` (Task 2); `walk_tour`, `fast_team_score`, `INF_COST` (Task 3); existing `try_insert_spot`, `reconstruct_plan_from_tour`, `evaluate_team_score`, `_extract_tours_from_base_plans`.
- Produces:
  - Module constant `DEFAULT_T0_SCALE = 1.0` (read at construction; the benchmark overrides it).
  - `AnytimeLocalSearchOptimizer(game_map, all_collected_chains, dist_matrix, t0_scale: Optional[float] = None, seed: int = 42)`.
  - Attributes after `optimize`: `last_iterations: int`, `last_frozen_ids: Set[int]`.
  - `optimize(...)` returns only mutable patrols' plans; frozen patrols keep their base actions (callers merge into `base_plan`).

- [ ] **Step 1: Write the failing tests**

Append to `tests/test_sa_and_lookahead.py`:

```python
def test_sa_replace_move_swaps_in_new_chain_when_tour_is_full():
    """Fuel 2 only reaches one spot. Base visits chain 0 (already collected on an earlier
    day); swapping it for chain 1 raises all-time chains. Insert cannot help (no fuel)."""
    from solver.anytime_local_search import AnytimeLocalSearchOptimizer, precompute_distance_matrix
    spots = {
        2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=1, current_stock=1),
        32: UdonSpot(spot_id=1, cell_id=32, chain_id=1, max_stock=1, current_stock=1),
    }
    gm = _plain_map(16, 8, spots)
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12)
    dm = precompute_distance_matrix(gm, [0, 2, 32])
    opt = AnytimeLocalSearchOptimizer(gm, {0}, dm)

    improved = opt.optimize([patrol], {1: _move(1, 2)}, max_steps=20, deadline=time.perf_counter() + 0.2)

    assert improved is not None
    assert 32 in [a.target_cell_id for a in improved[1]]
    assert opt.last_iterations > 0


def test_sa_freezes_refuel_dependent_patrol_and_keeps_others_mutable():
    from solver.anytime_local_search import AnytimeLocalSearchOptimizer, precompute_distance_matrix
    spots = {
        6: UdonSpot(spot_id=0, cell_id=6, chain_id=0, max_stock=1, current_stock=1),
        66: UdonSpot(spot_id=1, cell_id=66, chain_id=1, max_stock=1, current_stock=1),
    }
    gm = _plain_map(16, 8, spots)
    needs_refuel = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12)
    healthy = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=64, fuel=12, max_fuel=12)
    dm = precompute_distance_matrix(gm, [0, 64, 6, 66])
    opt = AnytimeLocalSearchOptimizer(gm, set(), dm)
    base = {1: _move(1, 2, 3, 4, 5, 6), 2: [AgentAction(AgentActionType.WAIT, wait_steps=1)]}

    improved = opt.optimize([needs_refuel, healthy], base, max_steps=30, deadline=time.perf_counter() + 0.2)

    assert opt.last_frozen_ids == {1}
    assert improved is not None and 1 not in improved
    assert 66 in [a.target_cell_id for a in improved[2]]
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `python -m pytest tests/test_sa_and_lookahead.py -k sa_ -v`
Expected: FAIL (`AttributeError: ... 'last_iterations'` / `'last_frozen_ids'`, and the Replace test returns `None` with the old operators).

- [ ] **Step 3: Delete the two superseded operators and their tests**

In `solver/anytime_local_search.py`, delete the functions `try_two_opt_swap` and `try_cross_patrol_rebalance` (their roles move into the SA neighborhood as segment reversal and relocate).

In `tests/test_anytime_local_search.py`, remove `try_two_opt_swap,` and `try_cross_patrol_rebalance,` from the import list and delete the functions `test_two_opt_swap_untangles_zigzag` and `test_cross_patrol_rebalance_validity`.

- [ ] **Step 4: Replace the optimizer class**

In `solver/anytime_local_search.py`, add `import math`, `import random`, `import time` to the top-level imports, add the constant below `INF_COST`:

```python
DEFAULT_T0_SCALE = 1.0  # T0 = S * scale; tuned in Task 7 with tools/bench_phase2.py
```

and replace the whole `AnytimeLocalSearchOptimizer` class with:

```python
class AnytimeLocalSearchOptimizer:
    """
    Phase 2 Simulated Annealing over patrol tours (spec Part 1).
    - Deepcopy-free scoring via fast_team_score.
    - Patrols whose base tour needs mid-day refuel are frozen (kept verbatim).
    - Moves: insert, remove, replace 1-1, 2-opt segment reversal, relocate, cross 2-swap.
    - Exact lexicographic energy; best-ever tracked by tuple comparison.
    - Returns a plan only if the exact patrol simulation strictly improves
      (all_time, daily, udons); steps alone never justify an overwrite.
    """

    def __init__(
        self,
        game_map: GameMap,
        all_collected_chains: Set[int],
        dist_matrix: Dict[Tuple[int, int], PathEntry],
        t0_scale: Optional[float] = None,
        seed: int = 42,
    ):
        self.game_map = game_map
        self.all_collected_chains = set(all_collected_chains)
        self.dist_matrix = dist_matrix
        self.t0_scale = DEFAULT_T0_SCALE if t0_scale is None else t0_scale
        self.seed = seed
        self.last_iterations = 0
        self.last_frozen_ids: Set[int] = set()

    def _extract_tours_from_base_plans(
        self,
        patrols: List[Any],
        base_plans: Dict[int, List[Any]],
    ) -> Dict[int, List[int]]:
        from core.agent import AgentActionType
        tours: Dict[int, List[int]] = {}
        for p in patrols:
            tour = [p.cell_id]
            if p.agent_id in base_plans:
                for act in base_plans[p.agent_id]:
                    if act.action_type == AgentActionType.MOVE and act.target_cell_id in self.game_map.spots:
                        if act.target_cell_id not in tour:
                            tour.append(act.target_cell_id)
            tours[p.agent_id] = tour
        return tours

    def optimize(
        self,
        patrols: List[Any],
        base_plans: Dict[int, List[Any]],
        max_steps: int,
        deadline: float,
        stop_event: Optional[Any] = None,
    ) -> Optional[Dict[int, List[Any]]]:
        self.last_iterations = 0
        self.last_frozen_ids = set()
        try:
            return self._anneal(patrols, base_plans, max_steps, deadline, stop_event)
        except Exception:
            return None

    def _anneal(self, patrols, base_plans, max_steps, deadline, stop_event):
        gm = self.game_map
        dm = self.dist_matrix
        spot_chain = {c: s.chain_id for c, s in gm.spots.items() if s.current_stock > 0}
        stock0 = {c: gm.spots[c].current_stock for c in spot_chain}
        cell_of_spot = {s.spot_id: c for c, s in gm.spots.items()}
        fuels = {p.agent_id: p.fuel for p in patrols}
        pre = {
            p.agent_id: {cell_of_spot[sid] for sid in p.daily_collected_spots if sid in cell_of_spot}
            for p in patrols
        }
        tours = self._extract_tours_from_base_plans(patrols, base_plans)

        # Seeding: a patrol whose base tour is infeasible without mid-day refuel is frozen.
        frozen: Set[int] = set()
        for pid, t in tours.items():
            steps, fuel, _ = walk_tour(t, dm, spot_chain, dict(stock0), set(pre[pid]))
            if steps > max_steps or fuel > fuels[pid]:
                frozen.add(pid)
        self.last_frozen_ids = frozen
        left = dict(stock0)
        base_chains: Set[int] = set()
        base_udons = 0
        for pid in sorted(frozen):
            base_udons += walk_tour(tours[pid], dm, spot_chain, left, set(pre[pid]), base_chains)[2]
        cur = {pid: list(t) for pid, t in tours.items() if pid not in frozen}
        if not cur:
            return None

        def score(ts):
            return fast_team_score(ts, fuels, pre, dm, spot_chain, left, base_chains, base_udons,
                                   self.all_collected_chains, max_steps)

        cur_score = score(cur)
        if cur_score is None:
            return None
        start_score = cur_score

        # Exact lexicographic energy: each lower tier < one unit of the tier above.
        C = len({s.chain_id for s in gm.spots.values()}) + 1
        U = sum(stock0.values()) + 1
        S = len(cur) * max_steps + 1

        def energy(sc):
            a, d, u, neg_steps = sc
            return ((a * C + d) * U + u) * S + neg_steps

        cur_E = energy(cur_score)
        best, best_score = cur, cur_score
        t0 = max(1.0, S * self.t0_scale)
        t1 = 1.0
        rng = random.Random(self.seed)
        pool = list(spot_chain)
        pids = sorted(cur)
        t_start = time.perf_counter()
        span = max(1e-6, deadline - t_start)
        it = 0
        while True:
            now = time.perf_counter()
            if now >= deadline or (stop_event is not None and stop_event.is_set()):
                break
            it += 1
            if it % 256 == 0:
                time.sleep(0)  # yield the GIL to the HTTP thread
            cand = self._neighbor(cur, pids, pool, rng, max_steps, fuels)
            if cand is None:
                continue
            sc = score(cand)
            if sc is None:
                continue
            d_e = energy(sc) - cur_E
            temp = t0 * (t1 / t0) ** ((now - t_start) / span)
            if d_e >= 0 or rng.random() < math.exp(d_e / temp):
                cur, cur_score, cur_E = cand, sc, cur_E + d_e
                if sc > best_score:
                    best, best_score = cand, sc
        self.last_iterations = it

        if not is_rank_improvement(best_score, start_score):
            return None
        cand_plans = {pid: reconstruct_plan_from_tour(pid, t, dm, gm, max_steps) for pid, t in best.items()}
        merged = {pid: list(base_plans.get(pid, [])) for pid in frozen}
        merged.update(cand_plans)
        exact_cand = evaluate_team_score(merged, patrols, gm, self.all_collected_chains)
        exact_base = evaluate_team_score(base_plans, patrols, gm, self.all_collected_chains)
        if not is_rank_improvement(exact_cand, exact_base):
            return None
        return cand_plans

    def _neighbor(self, cur, pids, pool, rng, max_steps, fuels):
        dm = self.dist_matrix
        ts = {pid: list(t) for pid, t in cur.items()}
        pid = rng.choice(pids)
        t = ts[pid]
        op = rng.randrange(6)
        if op == 0:  # insert
            free = [c for c in pool if c not in t]
            if not free:
                return None
            new = try_insert_spot(t, rng.choice(free), dm, max_steps, fuels[pid])
            if new is None:
                return None
            ts[pid] = new
        elif op == 1:  # remove
            if len(t) < 2:
                return None
            del t[rng.randrange(1, len(t))]
        elif op == 2:  # replace 1-1
            free = [c for c in pool if c not in t]
            if len(t) < 2 or not free:
                return None
            t[rng.randrange(1, len(t))] = rng.choice(free)
        elif op == 3:  # 2-opt segment reversal
            if len(t) < 4:
                return None
            i, j = sorted(rng.sample(range(1, len(t)), 2))
            t[i:j + 1] = t[i:j + 1][::-1]
        elif op == 4:  # relocate one spot to another patrol
            if len(pids) < 2 or len(t) < 2:
                return None
            other = rng.choice([q for q in pids if q != pid])
            c = t.pop(rng.randrange(1, len(t)))
            if c in ts[other]:
                return None
            new = try_insert_spot(ts[other], c, dm, max_steps, fuels[other])
            if new is None:
                return None
            ts[other] = new
        else:  # cross 2-swap
            if len(pids) < 2:
                return None
            other = rng.choice([q for q in pids if q != pid])
            u = ts[other]
            if len(t) < 2 or len(u) < 2:
                return None
            i, j = rng.randrange(1, len(t)), rng.randrange(1, len(u))
            if t[i] in u or u[j] in t:
                return None
            t[i], u[j] = u[j], t[i]
        return ts
```

- [ ] **Step 5: Run the new tests and the suite**

Run: `python -m pytest tests/test_sa_and_lookahead.py -v` then `python -m pytest -q`
Expected: 6 passed in the new file; suite `127 passed` (running total: 123 at start, +2 Task 2, +2 Task 3, +2 new SA tests, -2 deleted operator tests). `test_rule_alignment_phase2_no_steps_only_overwrite_and_staging_refill` and `test_watchdog_cooperative_cutoff_real_latency` must still pass.

- [ ] **Step 6: Commit**

```bash
git add solver/anytime_local_search.py tests/test_anytime_local_search.py tests/test_sa_and_lookahead.py
git commit -m "feat(phase2): simulated annealing with full VRP neighborhood and frozen seeding"
```

---

### Task 5: Keep base refuel schedule when patrols are frozen

**Files:**
- Modify: `solver/two_phase_orchestrator.py` (`run_phase_2` worker)
- Test: `tests/test_sa_and_lookahead.py`

**Interfaces:**
- Consumes: `AnytimeLocalSearchOptimizer.last_frozen_ids` (Task 4); read with `getattr(..., "last_frozen_ids", set())` so the benchmark's baseline module (no such attribute) still works.

- [ ] **Step 1: Write the failing test**

Append to `tests/test_sa_and_lookahead.py`:

```python
def test_orchestrator_keeps_base_refuel_plan_when_a_patrol_is_frozen(monkeypatch):
    import solver.anytime_local_search as als
    from core.simulator import SimulationEngine
    from solver.two_phase_orchestrator import TwoPhaseOrchestrator

    spots = {66: UdonSpot(spot_id=0, cell_id=66, chain_id=0, max_stock=1, current_stock=1)}
    gm = _plain_map(16, 8, spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.REFUEL, cell_id=3, fuel=999, max_fuel=999),
        1: AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=2, max_fuel=12),
        2: AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=64, fuel=12, max_fuel=12),
    }
    engine = SimulationEngine(gm, agents, match_days=2, steps_per_day=[30, 30])
    # Distinctive base refuel schedule (2 moves + wait) that the intercept re-planner would not reproduce.
    base_refuel = _move(4, 5) + [AgentAction(AgentActionType.WAIT, wait_steps=26)]
    base = {0: base_refuel, 1: [AgentAction(AgentActionType.WAIT, wait_steps=1)], 2: [AgentAction(AgentActionType.WAIT, wait_steps=1)]}

    class StubOptimizer:
        def __init__(self, *a, **k):
            self.last_frozen_ids = {1}

        def optimize(self, **kwargs):
            return {2: _move(65, 66)}

    monkeypatch.setattr(als, "AnytimeLocalSearchOptimizer", StubOptimizer)
    cand = TwoPhaseOrchestrator().run_phase_2(engine, time_budget_sec=0.3, base_plan=base)

    assert cand is not None
    assert cand[0][: len(base_refuel)] == base_refuel
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_sa_and_lookahead.py::test_orchestrator_keeps_base_refuel_plan_when_a_patrol_is_frozen -v`
Expected: FAIL (refuel plan is re-planned by `plan_dynamic_intercepts`, so it no longer starts with the base `MOVE 4, MOVE 5, WAIT 26`). If it unexpectedly passes before the fix, print `cand[0]` and change the base schedule until the re-planner produces something different; the test must fail on the old code to be meaningful.

- [ ] **Step 3: Implement**

In `solver/two_phase_orchestrator.py`, inside `worker_target`, replace:

```python
                refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]
                if refuels:
```

with:

```python
                refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]
                # Frozen patrols rely on today's base refuel schedule: keep it untouched.
                if refuels and not getattr(optimizer, "last_frozen_ids", set()):
```

- [ ] **Step 4: Run tests**

Run: `python -m pytest tests/test_sa_and_lookahead.py -v` then `python -m pytest -q`
Expected: 7 passed; suite `128 passed`.

- [ ] **Step 5: Commit**

```bash
git add solver/two_phase_orchestrator.py tests/test_sa_and_lookahead.py
git commit -m "fix(phase2): keep base refuel schedule when refuel-dependent patrols are frozen"
```

---

### Task 6: Phase 1 multi-day terrain lookahead

**Files:**
- Modify: `solver/flying_rendezvous.py`
- Test: `tests/test_sa_and_lookahead.py`

**Interfaces:**
- Produces: `road_deferral_delta(game_map: GameMap, sources: List[int]) -> Dict[int, int]` (spot cell -> steps if every ROAD were JAM minus steps today, from the nearest source; `{}` if no sources or no ROAD cells).

- [ ] **Step 1: Write the failing tests**

Append to `tests/test_sa_and_lookahead.py`:

```python
def _lookahead_map():
    """16x8. Row 0: cells 0..7 ROAD, cell 8 PLAIN spot A (chain 0).
    Column 0: cells 16, 32 PLAIN, cell 48 PLAIN spot B (chain 1). Everything else POND.
    From cell 0: A costs 8 steps today, 32 if all roads JAM (delta 24);
    B costs 1+2+2 = 5 today, 4+2+2 = 8 if JAM (delta 3)."""
    w, h = 16, 8
    grid = [TerrainType.POND] * (w * h)
    for c in range(8):
        grid[c] = TerrainType.ROAD
    for c in (8, 16, 32, 48):
        grid[c] = TerrainType.PLAIN
    spots = {
        8: UdonSpot(spot_id=0, cell_id=8, chain_id=0, max_stock=1, current_stock=1),
        48: UdonSpot(spot_id=1, cell_id=48, chain_id=1, max_stock=1, current_stock=1),
    }
    # Day-1 state: every road SMOOTH (1 step), which d_now = 8 relies on.
    road_states = {c: RoadState.SMOOTH for c in range(8)}
    return GameMap(width=w, height=h, terrain_grid=grid, spots=spots, road_states=road_states)


def test_road_deferral_delta_values():
    from solver.flying_rendezvous import road_deferral_delta
    gm = _lookahead_map()
    assert all(gm.get_movement_cost(c).steps == 1 for c in range(8))  # SMOOTH roads
    assert road_deferral_delta(gm, [0]) == {8: 24, 48: 3}


def test_lookahead_prefers_road_dependent_new_chain_early_and_nearest_on_final_day():
    from solver.flying_rendezvous import plan_multi_flying_rendezvous
    gm = _lookahead_map()

    def first_target(day):
        patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=20, max_fuel=20)
        plan = plan_multi_flying_rendezvous(
            gm, [], [patrol], 30, all_collected_chains=set(),
            current_day=day, match_days=3, max_stops_per_patrol=1,
        )
        return plan[1][-1].target_cell_id

    # Day 1: A = 18000 + 50 - 400 + 960 = 18610 > B = 18000 + 50 - 150 + 120 = 18020
    assert first_target(1) == 8
    # Day 3 (final, no bonus): A = 17650 < B = 17900
    assert first_target(3) == 48
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `python -m pytest tests/test_sa_and_lookahead.py -k "deferral or lookahead" -v`
Expected: FAIL with `ImportError: cannot import name 'road_deferral_delta'` (and day 1 currently picks 48).

- [ ] **Step 3: Implement `road_deferral_delta`**

In `solver/flying_rendezvous.py`, add to the imports:

```python
import heapq
from core.terrain import TerrainType, RoadState, get_terrain_cost
```

and add above `plan_multi_flying_rendezvous`:

```python
def _multi_source_steps(game_map: GameMap, sources: List[int], all_roads_jammed: bool) -> List[float]:
    """Multi-source Dijkstra on steps, origin-cell cost rule (cost paid when leaving a cell)."""
    jam_steps = get_terrain_cost(TerrainType.ROAD, RoadState.JAM).steps
    dist = [float("inf")] * (game_map.width * game_map.height)
    pq = []
    for s in set(sources):
        dist[s] = 0
        pq.append((0, s))
    heapq.heapify(pq)
    while pq:
        d, u = heapq.heappop(pq)
        if d > dist[u]:
            continue
        if all_roads_jammed and game_map.terrain_grid[u] == TerrainType.ROAD:
            step = jam_steps
        else:
            step = game_map.get_movement_cost(u).steps
        nd = d + step
        for v in game_map.get_neighbors(u):
            if game_map.terrain_grid[v] != TerrainType.POND and nd < dist[v]:
                dist[v] = nd
                heapq.heappush(pq, (nd, v))
    return dist


def road_deferral_delta(game_map: GameMap, sources: List[int]) -> Dict[int, int]:
    """
    Per spot cell: how many more steps it costs to reach if every road were jammed.
    ponytail: "all roads JAM" is a pessimistic proxy and distance is to the nearest patrol,
    not the assigned one. Upgrade path: predict per-cell traffic from the stop-averaging
    formula; per-patrol passes if measurements show misassignment.
    """
    if not sources or TerrainType.ROAD not in game_map.terrain_grid:
        return {}
    now = _multi_source_steps(game_map, sources, False)
    jam = _multi_source_steps(game_map, sources, True)
    inf = float("inf")
    return {c: int(jam[c] - now[c]) for c in game_map.spots if now[c] != inf and jam[c] != inf}
```

- [ ] **Step 4: Apply the bonus in `h_score`**

In `plan_multi_flying_rendezvous`, after the line `path_cache: Dict[...] = {}` add:

```python
    # Multi-day terrain lookahead (spec Part 2): road-dependent new-chain spots get more
    # expensive on later days (roads jam, plains don't), so take them early.
    lookahead_on = all_collected_chains is not None and 1 <= current_day < match_days
    try:
        deferral = road_deferral_delta(game_map, [p.cell_id for p in patrols]) if lookahead_on else {}
    except Exception:
        deferral = {}  # spec: any lookahead failure falls back to the current scoring
    day_weight = (match_days - current_day) / (match_days - 1) if lookahead_on else 0.0
```

and in `hunt_spots_from`, replace:

```python
                h_score = (
                    (10000.0 * is_all_time)
                    + (5000.0 * is_team)
                    + (2000.0 * is_unclaimed)
                    + (1000.0 * is_p_daily)
                    + (50.0 * rem_s)
                    - (d * 50.0)
                )
```

with:

```python
                # Cap 1500 < 2000 (is_unclaimed gap): only reorders spots within the same tier.
                lookahead_bonus = (
                    min(1500.0, 40.0 * deferral.get(s.cell_id, 0) * day_weight) if is_all_time else 0.0
                )
                h_score = (
                    (10000.0 * is_all_time)
                    + (5000.0 * is_team)
                    + (2000.0 * is_unclaimed)
                    + (1000.0 * is_p_daily)
                    + (50.0 * rem_s)
                    - (d * 50.0)
                    + lookahead_bonus
                )
```

- [ ] **Step 5: Run tests**

Run: `python -m pytest tests/test_sa_and_lookahead.py -v` then `python -m pytest -q`
Expected: 9 passed; suite `130 passed` (including `test_client_compute_phase_1_fast`, Phase 1 < 50 ms).

- [ ] **Step 6: Commit**

```bash
git add solver/flying_rendezvous.py tests/test_sa_and_lookahead.py
git commit -m "feat(phase1): multi-day terrain lookahead bonus for road-dependent new chains"
```

---

### Task 7: Tune T0, verify against the spec criteria, report

**Files:**
- Modify: `solver/anytime_local_search.py` (`DEFAULT_T0_SCALE` only, if tuning picks a different value)

- [ ] **Step 1: Tune T0 (paired, same states)**

Run each:
```
python tools/bench_phase2.py --n 200 --budget 0.25 --t0-scale 0.0625 --out .bench/t0_00625.json
python tools/bench_phase2.py --n 200 --budget 0.25 --t0-scale 0.25 --out .bench/t0_025.json
python tools/bench_phase2.py --n 200 --budget 0.25 --t0-scale 1.0  --out .bench/t0_1.json
python tools/bench_phase2.py --n 200 --budget 0.25 --t0-scale 4.0  --out .bench/t0_4.json
```
Pick the scale with the highest `new` mean gain, compared lexicographically `(all_time, daily, udons)`. If 1.0 is best or tied, keep it. Otherwise set `DEFAULT_T0_SCALE` to the winner.

- [ ] **Step 2: Check spec criteria 2, 3 and the guard cost**

From the chosen run's output:
- Criterion 2: `iterations/sec new >= 10 * old`.
- Criterion 3: `new accepted >= old accepted` and `new mean gain >= old mean gain` (lexicographic).
- Frozen patrol ratio: report it. If above 30%, note that the tank-reset upgrade (spec Part 1 item 1 `ponytail:`) is the next task.
- Guard: report mean/max ms (32x32 maps are included in the state mix).

- [ ] **Step 3: Check spec criterion 4 (Phase 1 no regression) and 5 (budget)**

Run:
```
python tools/bench_paired.py run .bench/phase1_after.json 60
python tools/bench_paired.py diff .bench/phase1_base.json .bench/phase1_after.json
```
Expected: no metric flagged `REGRESSION`; `planning ms/match after` stays far below `50 ms * days` (Phase 1 < 50 ms/day). Also re-run the three arena modes into `.bench/arena_*_after.txt` (same commands as Task 1 Step 5b) and compare with the `_base` files.

- [ ] **Step 4: Full suite and client smoke**

Run: `python -m pytest -q` and `python http_client.py --dry-run --timeout 0.25`
Expected: `130 passed`; dry-run prints `Dry-Run Complete!`.

- [ ] **Step 5: Commit and report**

If `DEFAULT_T0_SCALE` changed:

```bash
git add solver/anytime_local_search.py
git commit -m "tune(phase2): DEFAULT_T0_SCALE from paired T0 sweep"
```

Report to the user, with the numbers from Steps 1-4: the T0 table, iterations/sec old vs new, acceptance and mean gain old vs new, frozen ratio, guard ms, Phase 1 paired diff, test count. If criterion 3 or 4 fails, report the numbers as they are; do not retune weights to force a pass (spec rule).
