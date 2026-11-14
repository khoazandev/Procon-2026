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
    roles = allocate_fleet_roles(
        gm, dict(enumerate(starts)), day_steps=params.day_steps, fuel_limit=params.fuel_limit
    )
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
    pathlib.Path(a.out).parent.mkdir(parents=True, exist_ok=True)
    pathlib.Path(a.out).write_text(json.dumps(rows, indent=1), encoding="utf-8")
    print(f"mean %ceiling = {sum(r['pct'] for r in rows) / max(1, len(rows)):.1f}  "
          f"invalid days = {sum(r['invalid_days'] for r in rows)}  -> {a.out}")


if __name__ == "__main__":
    main()
