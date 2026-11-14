"""
Offline Vietnam Practice (Q1..Q5) & Official JP (18 maps) Benchmark & Multi-CLI Scoreboard.

Reads cached VN Practice maps + Top 1 leaderboard from `.bench/vn/practice_maps.json`
and evaluates any solver (`bilevel`, `current`, or `<module:ClassName>`) 100% offline.

Usage:
  python tools/bench_vn.py --solver bilevel --budget 2.0 --workers 4
  python tools/bench_vn.py --solver current --budget 2.0
  python tools/bench_vn.py --solver bilevel --budget 2.0 --jp
"""
from __future__ import annotations

import argparse
import copy
from datetime import datetime, timezone
import glob
import importlib
import inspect
import json
import os
from pathlib import Path
import sys
import time
from typing import Any, Dict, List, Optional, Tuple

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core.agent import AgentAction, AgentActionType, AgentType
from core.simulator import SimulationEngine, pad_plan, simulate_day
from core.terrain import RoadState, TerrainType
from core.traffic import TrafficTracker
from core.wire import build_agents, parse_config
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.bilevel_vrp_solver import BiLevelVRPSolver
from solver.flat_bitmask_tables import allocate_step_weighted_roles
from solver.fleet_role_allocator import allocate_fleet_roles
from tools.bench_official import LivePipeline


def _build_solver_and_roles(
    solver_spec: str,
    game_map,
    starts: List[int],
    params,
    budget_sec: float,
    workers: int,
    effective_players: Optional[int] = None,
) -> Tuple[Any, List[int]]:
    players = effective_players if effective_players is not None else max(1, int(params.players or 1))
    start_dict = dict(enumerate(starts))

    if solver_spec == "current":
        roles = allocate_fleet_roles(
            game_map,
            start_dict,
            day_steps=params.day_steps,
            fuel_limit=params.fuel_limit,
            players=players,
            busy=params.busy,
            jammed=params.jammed,
        )
        solver: Any = LivePipeline(budget_sec)
    elif solver_spec == "bilevel":
        roles = allocate_step_weighted_roles(
            game_map,
            start_dict,
            day_steps=params.day_steps,
            fuel_limit=params.fuel_limit,
            players=players,
            busy=params.busy,
            jammed=params.jammed,
        )
        solver = BiLevelVRPSolver(
            time_budget_sec=budget_sec,
            workers=workers,
            busy_threshold=params.busy,
            jam_threshold=params.jammed,
            players=players,
        )
    elif ":" in solver_spec:
        mod_name, cls_name = solver_spec.split(":", 1)
        mod = importlib.import_module(mod_name)
        cls = getattr(mod, cls_name)
        roles = allocate_step_weighted_roles(
            game_map,
            start_dict,
            day_steps=params.day_steps,
            fuel_limit=params.fuel_limit,
            players=players,
            busy=params.busy,
            jammed=params.jammed,
        )
        sig = inspect.signature(cls)
        kwargs: Dict[str, Any] = {}
        if "time_budget_sec" in sig.parameters:
            kwargs["time_budget_sec"] = budget_sec
        elif "budget_sec" in sig.parameters:
            kwargs["budget_sec"] = budget_sec
        if "workers" in sig.parameters:
            kwargs["workers"] = workers
        solver = cls(**kwargs)
        if hasattr(solver, "configure_match"):
            solver.configure_match(params.busy, params.jammed, players)
    else:
        raise ValueError(f"Unknown --solver '{solver_spec}'. Expected 'bilevel', 'current', or 'module:Class'.")

    kinds = [int(roles[i]) for i in range(len(starts))]
    return solver, kinds


def run_vn_map(
    entry: Dict[str, Any],
    solver_spec: str = "bilevel",
    budget_sec: float = 2.0,
    workers: int = 1,
) -> Dict[str, Any]:
    cfg = entry["config"]
    game_map, starts, p = parse_config(cfg)
    n_teams = max(1, int(p.players or 1))
    solver, kinds = _build_solver_and_roles(
        solver_spec, game_map, starts, p, budget_sec=budget_sec, workers=workers, effective_players=n_teams
    )

    road_cell_ids = {cid for cid, t in enumerate(game_map.terrain_grid) if t == TerrainType.ROAD}
    tracker = TrafficTracker(p.busy, p.jammed)
    eng = SimulationEngine(
        game_map=copy.deepcopy(game_map),
        agents=build_agents(starts, kinds, p.fuel_limit),
        match_days=len(p.day_steps),
        steps_per_day=p.day_steps,
    )

    t0 = time.perf_counter()
    per_day: List[Dict[str, Any]] = []
    invalid_days = 0

    try:
        for day_idx, steps in enumerate(p.day_steps):
            day_num = day_idx + 1
            road_states = tracker.compute_road_states(day=day_num, road_cell_ids=road_cell_ids, num_teams=n_teams)
            eng.game_map.road_states = dict(road_states)

            plan = solver.plan_day(eng)
            padded = pad_plan(eng.game_map, eng.agents, plan, steps)
            r = simulate_day(eng.game_map, eng.agents, padded, steps, strict=True)
            if not r.valid:
                invalid_days += 1
                padded = {
                    aid: [AgentAction(AgentActionType.WAIT, None, wait_steps=steps)] for aid in eng.agents
                }
                r = simulate_day(eng.game_map, eng.agents, padded, steps, strict=True)

            for cid, cnt in r.stays.items():
                if cid in road_cell_ids and cnt:
                    tracker.record_stop(day=day_num, cell_id=cid, steps=cnt)

            eng.apply_day_result(r)
            p_fuels = [
                a.fuel
                for a in sorted(eng.agents.values(), key=lambda x: x.agent_id)
                if a.agent_type == AgentType.PATROL
            ]
            per_day.append(
                {
                    "day": day_num,
                    "steps": steps,
                    "chains": len(r.chains),
                    "udons": r.udons,
                    "end_patrol_fuels": p_fuels,
                    "roads_cong": sum(1 for v in road_states.values() if v == RoadState.CONGESTED),
                    "roads_jam": sum(1 for v in road_states.values() if v == RoadState.JAM),
                }
            )
            if day_num < len(p.day_steps):
                eng.advance_day()
    finally:
        if hasattr(solver, "close"):
            solver.close()

    elapsed = time.perf_counter() - t0
    sc = eng.calculate_scores()
    n_chains = len({s.chain_id for s in game_map.spots.values()})
    max_udons_day = sum(s.max_stock for s in game_map.spots.values())

    our_tuple = (sc.unique_chains_total, sc.daily_unique_chains_sum, sc.total_udons)
    proj_rank = 1
    for row in entry.get("leaderboard", []):
        row_tuple = (int(row["chains"]), int(row["daily"]), int(row["udons"]))
        if row_tuple > our_tuple:
            proj_rank += 1

    top1 = entry.get("top1") or {"team_name": "None", "chains": 0, "daily": 0, "udons": 0}
    return {
        "map": entry["name"],
        "qid": entry.get("qid", ""),
        "roles": kinds,
        "chains": sc.unique_chains_total,
        "n_chains": n_chains,
        "daily": sc.daily_unique_chains_sum,
        "ceiling": n_chains * len(p.day_steps),
        "udons": sc.total_udons,
        "udons_ceiling": max_udons_day * len(p.day_steps),
        "invalid_days": invalid_days,
        "busy_th": p.busy,
        "jam_th": p.jammed,
        "fuel_limit": p.fuel_limit,
        "seconds": round(elapsed, 2),
        "top1": top1,
        "delta_daily": sc.daily_unique_chains_sum - int(top1["daily"]),
        "delta_udons": sc.total_udons - int(top1["udons"]),
        "projected_rank": proj_rank,
        "per_day": per_day,
    }


def run_jp_suite(
    solver_spec: str = "bilevel",
    budget_sec: float = 2.0,
    workers: int = 1,
    teams: int = 10,
    maps_glob: Optional[str] = None,
) -> Tuple[List[Dict[str, Any]], float, int]:
    pattern = maps_glob or str(ROOT / "official/jp/maps/*.json")
    tops = json.loads((ROOT / "official/jp/results/top_scores.json").read_text(encoding="utf-8"))
    cases = [
        (Path(p).stem, json.loads(Path(p).read_text(encoding="utf-8")))
        for p in sorted(glob.glob(pattern))
        if not p.endswith("example_config.json")
    ]
    rows: List[Dict[str, Any]] = []
    print(f"\n=== Official JP 18-Map Benchmark (solver={solver_spec}, budget={budget_sec}s, workers={workers}) ===")
    print(f"{'map':16} {'ours':>9} {'%':>6} {'real#1':>8} {'udons':>6} {'rank':>5} {'inv':>4} {'s':>6}", flush=True)
    for name, cfg in cases:
        gm, starts, params = parse_config(cfg)
        solver, kinds = _build_solver_and_roles(
            solver_spec, gm, starts, params, budget_sec=budget_sec, workers=workers, effective_players=teams
        )
        ids = [f"T{i}" for i in range(teams)]
        # Opponent teams keep standard static roles for fast apples-to-apples comparison with bench_official.py
        opp_roles = allocate_fleet_roles(
            gm, dict(enumerate(starts)), day_steps=params.day_steps, fuel_limit=params.fuel_limit, rollout=False
        )
        opp_kinds = [int(opp_roles[i]) for i in range(len(starts))]
        teams_agents = {"T0": build_agents(starts, kinds, params.fuel_limit)}
        for tid in ids[1:]:
            teams_agents[tid] = build_agents(starts, opp_kinds, params.fuel_limit)

        eng = MultiTeamSimulationEngine(
            base_map=gm,
            teams_agents=teams_agents,
            match_days=len(params.day_steps),
            steps_per_day=params.day_steps,
            congestion_threshold=params.busy,
            jam_threshold=params.jammed,
        )
        solvers = {"T0": solver}
        solvers.update({t: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ) for t in ids[1:]})
        t0 = time.perf_counter()
        try:
            results = eng.run_match(solvers)
        finally:
            if hasattr(solver, "close"):
                solver.close()
        ours = next(r for r in results if r["team_id"] == "T0")
        n_chains = len({s.chain_id for s in gm.spots.values()})
        ceiling = n_chains * len(params.day_steps)
        top = tops.get(name, [[None, None, None, None]])[0][3]
        row = {
            "map": name,
            "daily": ours["daily_sum"],
            "ceiling": ceiling,
            "pct": round(100.0 * ours["daily_sum"] / max(1, ceiling), 1),
            "chains": ours["unique_chains"],
            "n_chains": n_chains,
            "udons": ours["total_udons"],
            "rank": ours["rank"],
            "invalid_days": len(eng.disqualified_days["T0"]),
            "seconds": round(time.perf_counter() - t0, 1),
            "real_top": top,
        }
        rows.append(row)
        print(
            f"{name:16} {row['daily']:>4}/{row['ceiling']:<4} {row['pct']:>6} {str(top):>8} "
            f"{row['udons']:>6} {row['rank']:>5} {row['invalid_days']:>4} {row['seconds']:>6}",
            flush=True,
        )

    mean_pct = round(sum(r["pct"] for r in rows) / max(1, len(rows)), 2)
    tot_inv = sum(r["invalid_days"] for r in rows)
    print(f"JP mean %ceiling = {mean_pct:.2f}% | invalid_days = {tot_inv}", flush=True)
    return rows, mean_pct, tot_inv


def refresh_vn_cache(cache_path: Path, base_url: str = "https://hexudon.hairbui76.id.vn") -> None:
    """Read-only GET refresh of `.bench/vn/practice_maps.json` using env vars (NEVER POSTs game actions)."""
    import httpx

    token = os.environ.get("HEXUDON_TOKEN", "").strip()
    with httpx.Client(base_url=base_url, timeout=20.0) as client:
        if not token:
            user = os.environ.get("HEXUDON_USER", "").strip()
            pw = os.environ.get("HEXUDON_PASS", "").strip()
            if not user or not pw:
                raise RuntimeError("Set HEXUDON_TOKEN or HEXUDON_USER + HEXUDON_PASS to run --refresh.")
            r = client.post("/manager/api/team/signin", json={"account": user, "password": pw})
            r.raise_for_status()
            token = r.json()["token"]

        mgr_headers = {"Authorization": token}
        game_headers = {"Authorization": f"Bearer {token}"}
        m_resp = client.get("/manager/api/match/28", headers=mgr_headers)
        m_resp.raise_for_status()
        m_data = m_resp.json()
        m_obj = m_data.get("data", m_data)
        teams = {str(t["id"]): t["name"] for t in m_obj.get("teams", [])} if isinstance(m_obj.get("teams"), list) else m_obj.get("teams", {})

        maps_out = []
        tot_c, tot_d, tot_u, tot_ceil = 0, 0, 0, 0
        for q in m_obj.get("questions", []):
            qid = q["id"] if "id" in q else q["qid"]
            qname = q["name"]
            cfg_r = client.get("/api/game/config", params={"game_id": qid}, headers=game_headers)
            cfg_r.raise_for_status()
            raw_cfg = cfg_r.json()
            clean_cfg = {k: raw_cfg[k] for k in raw_cfg if k not in {"game_id", "startsAt", "token", "team_id"}}
            gmap, _, params = parse_config(clean_cfg)
            ceiling = len({s.chain_id for s in gmap.spots.values()}) * len(params.day_steps)

            scored = []
            for tid_str, tname in teams.items():
                sc_r = client.get(
                    "/api/game/practice/score",
                    params={"game_id": f"{qid}:{tid_str}"},
                    headers=game_headers,
                )
                if sc_r.status_code != 200:
                    continue
                det = (sc_r.json().get("detail") or {}).get(tid_str, {})
                if det.get("distinct_types", 0) > 0 or det.get("days_submitted", 0) > 0:
                    scored.append(
                        (
                            int(det.get("distinct_types", 0)),
                            int(det.get("cumulative_daily_types", 0)),
                            int(det.get("total_servings", 0)),
                            -float(det.get("cumulative_response_time", 0.0)),
                            int(det.get("days_submitted", 0)),
                            str(tname),
                            int(tid_str),
                        )
                    )
            scored.sort(reverse=True)
            lb_rows = [
                {
                    "rank": idx,
                    "team_id": s[6],
                    "team_name": s[5],
                    "chains": s[0],
                    "daily": s[1],
                    "udons": s[2],
                    "response_time": round(-s[3], 3),
                    "days_submitted": s[4],
                }
                for idx, s in enumerate(scored, 1)
            ]
            top1 = lb_rows[0] if lb_rows else {"rank": 1, "team_id": 0, "team_name": "None", "chains": 0, "daily": 0, "udons": 0}
            tot_c += top1["chains"]
            tot_d += top1["daily"]
            tot_u += top1["udons"]
            tot_ceil += ceiling
            maps_out.append({"name": qname, "qid": qid, "ceiling": ceiling, "config": clean_cfg, "top1": top1, "leaderboard": lb_rows})

        cache_path.parent.mkdir(parents=True, exist_ok=True)
        cache_path.write_text(
            json.dumps(
                {
                    "match_id": 28,
                    "match_name": "Practice",
                    "captured_at": datetime.now(timezone.utc).isoformat(),
                    "composite_top1": {"chains": tot_c, "daily": tot_d, "ceiling": tot_ceil, "udons": tot_u},
                    "maps": maps_out,
                },
                ensure_ascii=False,
                indent=2,
            ),
            encoding="utf-8",
        )
        print(f"Refreshed {cache_path} ({len(maps_out)} maps).", flush=True)


def main() -> None:
    ap = argparse.ArgumentParser(description="Offline VN Practice & Official JP Benchmark")
    ap.add_argument("--solver", default="bilevel", help="bilevel | current | module:ClassName")
    ap.add_argument("--budget", type=float, default=2.0, help="Seconds per day")
    ap.add_argument("--workers", type=int, default=4, help="Worker processes for bilevel portfolio")
    ap.add_argument("--maps", default="", help="Optional map name substring filter (e.g. Q1)")
    ap.add_argument("--cache", default=str(ROOT / ".bench/vn/practice_maps.json"))
    ap.add_argument("--out", default=str(ROOT / ".bench/vn_results.json"))
    ap.add_argument("--jp", action="store_true", help="Also run 18 official JP maps")
    ap.add_argument("--jp-only", action="store_true", help="Run only 18 official JP maps")
    ap.add_argument("--refresh", action="store_true", help="Read-only GET refresh of VN Practice cache")
    ap.add_argument("--verbose-days", action="store_true", help="Print per-day breakdown")
    ap.add_argument("--no-scoreboard", action="store_true", help="Skip appending to .collab/scoreboard.jsonl")
    args = ap.parse_args()

    cache_path = Path(args.cache)
    if args.refresh:
        refresh_vn_cache(cache_path)

    vn_rows: List[Dict[str, Any]] = []
    if not args.jp_only:
        data = json.loads(cache_path.read_text(encoding="utf-8"))
        entries = [m for m in data["maps"] if args.maps.lower() in m["name"].lower()]
        print(
            f"\n=== Offline VN Practice Benchmark (solver={args.solver}, budget={args.budget:.2f}s/day, workers={args.workers}) ===",
            flush=True,
        )
        for entry in entries:
            res = run_vn_map(entry, solver_spec=args.solver, budget_sec=args.budget, workers=args.workers)
            vn_rows.append(res)
            t1 = res["top1"]
            d_list = [d["chains"] for d in res["per_day"]]
            print(
                f"{res['map']:3s} (fuel={res['fuel_limit']:3d}, busy={res['busy_th']}/jam={res['jam_th']}, roles={res['roles']}): "
                f"OURS=({res['chains']}/{res['n_chains']}, daily={res['daily']:3d}/{res['ceiling']}, udons={res['udons']:3d}) "
                f"vs TOP1[{t1['team_name']}]=(daily={t1['daily']:3d}, udons={t1['udons']:3d}) | "
                f"d_daily={res['delta_daily']:+3d}, d_udons={res['delta_udons']:+4d}, proj_rank=#{res['projected_rank']} "
                f"| inv={res['invalid_days']} ({res['seconds']:.1f}s) days={d_list}",
                flush=True,
            )
            if args.verbose_days:
                for d in res["per_day"]:
                    print(
                        f"    D{d['day']:2d} (steps={d['steps']:3d}, cong={d['roads_cong']:2d}, jam={d['roads_jam']:2d}): "
                        f"chains={d['chains']:2d}/{res['n_chains']}, udons={d['udons']:2d}, end_fuels={d['end_patrol_fuels']}",
                        flush=True,
                    )

        tot_c = sum(r["chains"] for r in vn_rows)
        tot_d = sum(r["daily"] for r in vn_rows)
        tot_ceil = sum(r["ceiling"] for r in vn_rows)
        tot_u = sum(r["udons"] for r in vn_rows)
        tot_inv = sum(r["invalid_days"] for r in vn_rows)
        t1_d = sum(int(r["top1"]["daily"]) for r in vn_rows)
        t1_u = sum(int(r["top1"]["udons"]) for r in vn_rows)
        print(
            f"--- VN TOTAL ({len(vn_rows)} maps): chains={tot_c}, daily={tot_d}/{tot_ceil} "
            f"(vs Top1 {t1_d}: {tot_d - t1_d:+d}), udons={tot_u} (vs Top1 {t1_u}: {tot_u - t1_u:+d}), invalid_days={tot_inv} ---",
            flush=True,
        )

    jp_rows: List[Dict[str, Any]] = []
    jp_mean_pct: Optional[float] = None
    jp_inv: Optional[int] = None
    if args.jp or args.jp_only:
        jp_rows, jp_mean_pct, jp_inv = run_jp_suite(
            solver_spec=args.solver, budget_sec=args.budget, workers=args.workers
        )

    out_payload = {
        "timestamp": datetime.now(timezone.utc).isoformat(),
        "solver": args.solver,
        "budget_sec": args.budget,
        "workers": args.workers,
        "vn": vn_rows,
        "jp": jp_rows,
        "jp_mean_pct": jp_mean_pct,
    }
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(out_payload, ensure_ascii=False, indent=2), encoding="utf-8")

    if not args.no_scoreboard and (len(vn_rows) == 5 or jp_mean_pct is not None):
        sb_path = ROOT / ".collab/scoreboard.jsonl"
        sb_path.parent.mkdir(parents=True, exist_ok=True)
        sb_row: Dict[str, Any] = {
            "timestamp": datetime.now(timezone.utc).isoformat(),
            "solver": args.solver,
            "budget_sec": args.budget,
            "workers": args.workers,
        }
        if vn_rows:
            sb_row.update(
                vn_chains=sum(r["chains"] for r in vn_rows),
                vn_daily=sum(r["daily"] for r in vn_rows),
                vn_ceiling=sum(r["ceiling"] for r in vn_rows),
                vn_udons=sum(r["udons"] for r in vn_rows),
                vn_invalid_days=sum(r["invalid_days"] for r in vn_rows),
                per_map={r["map"]: {"daily": r["daily"], "udons": r["udons"], "rank": r["projected_rank"]} for r in vn_rows},
            )
        if jp_mean_pct is not None:
            sb_row.update(jp_mean_pct=jp_mean_pct, jp_invalid_days=jp_inv)
        with sb_path.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(sb_row, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
