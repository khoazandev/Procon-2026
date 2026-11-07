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
