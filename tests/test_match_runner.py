import json
import time
import httpx
import pytest
import http_client
from core.simulator import simulate_day
from core.terrain import TerrainType
from core.wire import build_agents, decode_plan, parse_config
from http_client import run_match
from server_api import PlanRejected


class FakeServer:
    """In-memory server: official config, validates every plan strictly, advances a day once the
    runner asks for the next day after submitting."""

    def __init__(self, path="official/jp/maps/r1_m1.json"):
        with open(path, encoding="utf-8") as f:
            raw = json.load(f)
        self.gm, self.starts, self.params = parse_config(raw)
        p = raw["problem"]
        self.config = {
            "startsAt": 0,
            "daySeconds": p["daySeconds"],
            "daySteps": p["daySteps"],
            "map": {"width": p["width"], "height": p["height"], "cells": p["cells"]},
            "spots": p["spots"],
            "agents": p["agentStarts"],
            "fuelLimits": p["fuelLimits"],
            "players": 1,
            "busyThreshold": p["busyThreshold"],
            "jammedThreshold": p["jammedThreshold"],
        }
        self.day, self.agents, self.last = 0, None, {}
        self.ends_at_offset = 3.6
        self.mode = "live"

    def get_config(self):
        return self.config

    def submit_kinds(self, kinds):
        self.agents = build_agents(self.starts, kinds, self.params.fuel_limit)

    def _advance_day(self, actions):
        plan = decode_plan(self.gm, self.agents, actions)
        r = simulate_day(self.gm, self.agents, plan, self.params.day_steps[self.day], strict=True)
        for i, a in self.agents.items():
            a.cell_id, a.fuel = r.cells[i], r.fuels[i]
        self.day += 1

    def get_day(self):
        if self.day in self.last:  # runner finished this day -> resolve it
            self._advance_day(self.last[self.day])
        roads = [c for c, t in enumerate(self.gm.terrain_grid) if t == TerrainType.ROAD]
        ends_at = None if self.ends_at_offset is None else (time.time() + self.ends_at_offset)
        return {
            "endsAt": ends_at,
            "day": self.day,
            "others": [],
            "agents": [
                {"kind": int(a.agent_type), "pos": a.cell_id, "fuel": a.fuel}
                for _, a in sorted(self.agents.items())
            ],
            "traffics": [{"pos": c, "status": 0} for c in roads],
        }

    def submit_plan(self, day, actions):
        plan = decode_plan(self.gm, self.agents, actions)
        r = simulate_day(self.gm, self.agents, plan, self.params.day_steps[day], strict=True)
        if not r.valid:
            raise PlanRejected(r.error)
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


def test_runner_survives_config_error_and_mid_match_submit_kinds_409():
    srv = FakeServer("official/jp/maps/example_config.json")
    # Pre-populate server agents with reversed kinds as if selection window already closed
    srv.agents = build_agents(srv.starts, [1, 0, 1], srv.params.fuel_limit)
    srv.ends_at_offset = 2.0

    cfg_calls = 0
    real_get_config = srv.get_config

    def flaky_config():
        nonlocal cfg_calls
        cfg_calls += 1
        if cfg_calls == 1:
            raise httpx.ConnectError("config network hiccup")
        if cfg_calls == 2:
            return None
        return real_get_config()

    def closed_submit_kinds(_kinds):
        req = httpx.Request("POST", "http://v/api/game/agent-types")
        resp = httpx.Response(409, json={"detail": "selection window closed"}, request=req)
        raise httpx.HTTPStatusError("409 Conflict", request=req, response=resp)

    srv.get_config = flaky_config
    srv.submit_kinds = closed_submit_kinds
    logs = []
    out = run_match(srv, margin_sec=3.0, poll_sec=0.01, log=logs.append)
    assert cfg_calls == 3
    assert any("config poll error" in m for m in logs)
    assert any("submit_kinds skipped/failed" in m for m in logs)
    assert out["mismatches"] == []


def test_submit_fails_fast_on_rejection_and_falls_back_to_emergency_wait():
    srv = FakeServer("official/jp/maps/example_config.json")
    srv.ends_at_offset = 2.0  # skip Phase 2 so we isolate Phase 1 rejection -> fallback
    real_submit = srv.submit_plan
    calls_day0 = 0

    def reject_non_wait_on_day0(day, actions):
        nonlocal calls_day0
        if day == 0:
            calls_day0 += 1
            # Reject if any move (>=0) is present; only accept stationary wait
            if any(v >= 0 for seq in actions for v in seq):
                raise PlanRejected("synthetic rejection")
        return real_submit(day, actions)

    srv.submit_plan = reject_non_wait_on_day0
    t0 = time.monotonic()
    out = run_match(srv, margin_sec=3.0, poll_sec=0.01, log=lambda *_: None)
    elapsed = time.monotonic() - t0
    assert calls_day0 == 2  # 1 rejected Phase 1 + 1 accepted fallback (no backoff loop!)
    assert elapsed < 3.0
    assert out["submitted"][0] == 1
    assert out["mismatches"] == []


def test_state_desync_prevented_when_day_submission_completely_fails():
    srv = FakeServer("official/jp/maps/example_config.json")
    srv.ends_at_offset = 1.6
    real_submit = srv.submit_plan
    real_get_day = srv.get_day
    day0_attempted = False

    def outage_on_day0(day, actions):
        nonlocal day0_attempted
        if day == 0:
            day0_attempted = True
            raise httpx.ConnectError("total network outage")
        return real_submit(day, actions)

    def get_day_resolving_outage():
        # Once day 0 exhausted retries, server resolves day 0 as all-day WAIT (no-submission default)
        if srv.day == 0 and day0_attempted:
            steps0 = srv.params.day_steps[0]
            srv._advance_day([[-steps0] for _ in srv.agents])
        return real_get_day()

    srv.submit_plan = outage_on_day0
    srv.get_day = get_day_resolving_outage
    out = run_match(srv, margin_sec=3.0, poll_sec=0.01, log=lambda *_: None)
    assert out["submitted"].get(0, 0) == 0
    assert out["submitted"][1] >= 1
    # Because accepted_plan was None on day 0, client committed all-day WAIT -> 0 mismatches on day 1!
    assert out["mismatches"] == []


def test_self_paced_practice_stale_ends_at_runs_phase_2_and_submits_once():
    srv = FakeServer("official/jp/maps/example_config.json")
    srv.mode = "practice"
    # Simulate stale July endsAt on VN practice server (far in the past)
    real_get_day = srv.get_day

    def practice_get_day():
        d = real_get_day()
        d["endsAt"] = 1700000000.0
        return d

    srv.get_day = practice_get_day
    out = run_match(srv, poll_sec=0.01, practice_budget_sec=0.25, log=lambda *_: None)
    assert all(v == 1 for v in out["submitted"].values())
    assert out["mismatches"] == []


def test_clock_skew_bounds_ends_at_by_day_seconds():
    srv = FakeServer("official/jp/maps/example_config.json")
    srv.config["daySeconds"] = [3.2] * len(srv.params.day_steps)
    # Simulate laptop clock 50s behind server so raw (endsAt - now) would be 53.2s without bounding
    srv.ends_at_offset = 53.2
    t0 = time.monotonic()
    out = run_match(srv, margin_sec=3.0, poll_sec=0.01, log=lambda *_: None)
    elapsed = time.monotonic() - t0
    assert elapsed < 5.0  # bounded to 3.2s -> budget = 0.2s per day, never 50s!
    assert out["mismatches"] == []


def test_main_cli_login_and_practice_flags(monkeypatch, capsys):
    captured = {}

    def fake_login(url, user, pw):
        captured["login"] = (url, user, pw)
        return "synthetic-jwt"

    class DummyVN:
        def __init__(self, url, token, game_id, mode="live"):
            captured["vn"] = (url, token, game_id, mode)

    def fake_run(api, margin_sec=3.0, practice_budget_sec=2.0):
        captured["run"] = (api, margin_sec, practice_budget_sec)
        return {"days": 4, "submitted": {0: 1}, "mismatches": [], "result": {"ok": True}}

    monkeypatch.setattr(http_client, "login_vn", fake_login)
    monkeypatch.setattr(http_client, "VNServer", DummyVN)
    monkeypatch.setattr(http_client, "run_match", fake_run)

    http_client.main([
        "--server", "vn",
        "--url", "http://vn.local",
        "--username", "mock_team",
        "--password", "mock_pass",
        "--game-id", "gid-1",
        "--practice",
        "--practice-budget", "1.25",
    ])
    assert captured["login"] == ("http://vn.local", "mock_team", "mock_pass")
    assert captured["vn"] == ("http://vn.local", "synthetic-jwt", "gid-1", "practice")
    assert captured["run"][2] == 1.25
    assert "mismatches=0" in capsys.readouterr().out
