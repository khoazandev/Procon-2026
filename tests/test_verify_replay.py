import copy
import json
import pytest
from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.simulator import pad_plan, simulate_day
from core.terrain import RoadState, TerrainType
from core.wire import encode_plan, parse_config
from tools import verify_replay
from tools.verify_replay import _expected_road_state, verify_replay_data


def _build_synthetic_vn_bundle():
    with open("official/jp/maps/example_config.json", encoding="utf-8") as f:
        raw = json.load(f)
    gm, starts, params = parse_config(raw)
    p = raw["problem"]
    config = {
        "startsAt": 0,
        "daySeconds": [30, 30, 30],
        "daySteps": [8, 8, 8],
        "map": {"width": p["width"], "height": p["height"], "cells": p["cells"]},
        "spots": p["spots"],
        "agents": p["agentStarts"],
        "fuelLimits": p["fuelLimits"],
        "players": 1,
        "busyThreshold": 2,
        "jammedThreshold": 4,
    }
    gm, starts, params = parse_config(config)
    roads = [c for c, t in enumerate(gm.terrain_grid) if t == TerrainType.ROAD]
    kinds = [1, 0, 0]
    agents = {
        i: AgentState(
            agent_id=i,
            agent_type=AgentType(kinds[i]),
            cell_id=starts[i],
            fuel=0 if kinds[i] == 1 else params.fuel_limit,
            max_fuel=params.fuel_limit,
        )
        for i in range(len(starts))
    }

    days_out = []
    actions_out = []
    stays_hist = []

    for day in range(3):
        steps = config["daySteps"][day]
        rc = _expected_road_state(roads, stays_hist, day, 1, config["busyThreshold"], config["jammedThreshold"])
        gm.road_states = {c: RoadState(st) for c, st in rc.items()}
        gm.reset_daily_stocks()
        for a in agents.values():
            a.reset_daily()

        # Move each agent to a valid non-pond neighbor once, then wait the rest of the day
        raw_plan = {}
        for aid, st in agents.items():
            nbrs = [n for n in gm.get_neighbors(st.cell_id) if gm.terrain_grid[n] != TerrainType.POND]
            cost = gm.get_movement_cost(st.cell_id)
            if nbrs and cost.steps <= steps and (st.agent_type == AgentType.REFUEL or st.fuel >= cost.fuel):
                raw_plan[aid] = [AgentAction(AgentActionType.MOVE, target_cell_id=nbrs[day % len(nbrs)])]
            else:
                raw_plan[aid] = [AgentAction(AgentActionType.WAIT, wait_steps=steps)]
        padded = pad_plan(gm, agents, raw_plan, steps)
        wire = encode_plan(gm, agents, padded)

        f0_agents = [
            {
                "cell": agents[i].cell_id,
                "fuel": agents[i].fuel,
                "type": "refuel" if kinds[i] == 1 else "patrol",
            }
            for i in sorted(agents)
        ]
        r = simulate_day(gm, agents, padded, steps, strict=True, record_trace=True)
        assert r.valid, r.error

        frames = [{"step": 0, "agents": f0_agents, "collected": [], "servings": 0, "types": 0}]
        for s_idx, snap in enumerate(r.trace, start=1):
            frames.append({
                "step": s_idx,
                "agents": [
                    {
                        "cell": snap[i][0],
                        "fuel": snap[i][1],
                        "type": "refuel" if kinds[i] == 1 else "patrol",
                    }
                    for i in sorted(agents)
                ],
                "collected": [],
                "servings": r.udons if s_idx == steps else 0,
                "types": len(r.chains) if s_idx == steps else 0,
            })

        days_out.append({
            "day": day,
            "steps": steps,
            "road_condition": {str(c): st for c, st in rc.items()},
            "teams": [{
                "team_id": "team_test",
                "kinds": kinds,
                "servings": r.udons,
                "types": len(r.chains),
                "submitted": True,
                "frames": frames,
            }],
        })
        actions_out.append({"day": day, "team_id": "team_test", "plan": wire})
        stays_hist.append(r.stays)
        for i in agents:
            agents[i].cell_id, agents[i].fuel = r.cells[i], r.fuels[i]

    return config, {"days": days_out}, {"actions": actions_out}


def test_verify_replay_exact_parity_with_and_without_actions():
    config, replay, actions = _build_synthetic_vn_bundle()

    res_with = verify_replay_data(config, replay, actions=actions)
    assert res_with["ok"] is True
    assert res_with["days_verified"] == 3
    assert res_with["steps_verified"] == 24
    assert res_with["errors"] == []

    # Reconstructing from step-by-step frames alone (without /api/game/actions) must also be 100% exact
    res_without = verify_replay_data(config, replay)
    assert res_without["ok"] is True
    assert res_without["days_verified"] == 3
    assert res_without["steps_verified"] == 24
    assert res_without["errors"] == []


def test_verify_replay_detects_step_servings_and_road_mismatches():
    config, replay, actions = _build_synthetic_vn_bundle()

    bad_step = copy.deepcopy(replay)
    bad_step["days"][0]["teams"][0]["frames"][3]["agents"][1]["fuel"] += 1
    r1 = verify_replay_data(config, bad_step, actions=actions)
    assert r1["ok"] is False
    assert any("step 3: mismatch" in e for e in r1["errors"])

    bad_servings = copy.deepcopy(replay)
    bad_servings["days"][0]["teams"][0]["servings"] += 5
    r2 = verify_replay_data(config, bad_servings, actions=actions)
    assert r2["ok"] is False
    assert any("servings mismatch" in e for e in r2["errors"])

    bad_road = copy.deepcopy(replay)
    first_road = next(iter(bad_road["days"][1]["road_condition"]))
    bad_road["days"][1]["road_condition"][first_road] = 2
    r3 = verify_replay_data(config, bad_road, actions=actions)
    assert r3["ok"] is False
    assert any("road_condition mismatch" in e for e in r3["errors"])


def test_verify_replay_unsubmitted_day_uses_all_day_wait():
    config, replay, _ = _build_synthetic_vn_bundle()
    starts = config["agents"]
    fuel = config["fuelLimits"]
    steps = config["daySteps"][0]
    stationary_agents = [
        {"cell": starts[0], "fuel": 0, "type": "refuel"},
        {"cell": starts[1], "fuel": fuel, "type": "patrol"},
        {"cell": starts[2], "fuel": fuel, "type": "patrol"},
    ]
    unsub_replay = {
        "days": [{
            "day": 0,
            "steps": steps,
            "road_condition": replay["days"][0]["road_condition"],
            "teams": [{
                "team_id": "team_idle",
                "kinds": [1, 0, 0],
                "servings": 0,
                "types": 0,
                "submitted": False,
                "frames": [
                    {"step": s, "agents": stationary_agents, "collected": [], "servings": 0, "types": 0}
                    for s in range(steps + 1)
                ],
            }],
        }]
    }
    res = verify_replay_data(config, unsub_replay)
    assert res["ok"] is True
    assert res["errors"] == []


def test_verify_replay_cli_local_bundle(tmp_path, capsys):
    config, replay, actions = _build_synthetic_vn_bundle()
    bundle_path = tmp_path / "replay_bundle.json"
    bundle_path.write_text(json.dumps({"config": config, "replay": replay, "actions": actions}), encoding="utf-8")
    verify_replay.main(["--file", str(bundle_path)])
    out = capsys.readouterr().out
    assert "ok=True days=3 steps=24" in out
