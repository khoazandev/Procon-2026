import json, time
import httpx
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


def test_runner_survives_transient_day_poll_error():
    srv = FakeServer("official/jp/maps/r1_m1.json")
    real_get_day = srv.get_day
    dropped = False

    def flaky_get_day():
        nonlocal dropped
        if not dropped:
            dropped = True
            raise httpx.ConnectError("transient drop")
        return real_get_day()

    srv.get_day = flaky_get_day
    logs = []
    out = run_match(srv, margin_sec=3.0, poll_sec=0.01, log=logs.append)
    n = len(srv.params.day_steps)
    assert dropped
    assert any("day poll error: transient drop" in m for m in logs)
    assert out["days"] == n
    assert sorted(out["submitted"]) == list(range(n))
    assert out["mismatches"] == []
