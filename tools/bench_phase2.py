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
