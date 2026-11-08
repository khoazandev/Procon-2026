import json
from tools.bench_official import run_map


def test_bench_runs_an_official_map_without_invalid_days():
    with open("official/jp/maps/r1_m1.json", encoding="utf-8") as f:
        cfg = json.load(f)
    r = run_map(cfg, teams=3, budget_sec=0.0)
    assert r["invalid_days"] == 0
    assert r["ceiling"] == 10 * 5 and 0 < r["daily"] <= r["ceiling"]
    assert r["chains"] <= r["n_chains"] == 10
