"""Verify 100% step-by-step parity between VN /api/game/replay and core.simulator.simulate_day."""
import argparse
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.simulator import simulate_day
from core.terrain import RoadState, TerrainType
from core.wire import decode_plan, parse_config
from server_api import VNServer, login_vn


def _reconstruct_plan_from_frames(game_map, agents, frames, day_steps):
    """Exact inverse of simulate_day from step-by-step frames[0..day_steps] when wire actions are absent."""
    plan = {}
    for aid in sorted(agents):
        cur = agents[aid].cell_id
        t = 0
        acts = []
        while t < day_steps:
            arrival = None
            for s in range(t + 1, day_steps + 1):
                if frames[s]["agents"][aid]["cell"] != cur:
                    arrival = s
                    break
            if arrival is None:
                acts.append(AgentAction(AgentActionType.WAIT, wait_steps=day_steps - t))
                break
            cost = game_map.get_movement_cost(cur).steps
            move_start = arrival - cost
            if move_start < t:
                raise ValueError(f"agent {aid}: arrival at step {arrival} < t={t}+cost={cost} from cell {cur}")
            if move_start > t:
                acts.append(AgentAction(AgentActionType.WAIT, wait_steps=move_start - t))
            nxt = int(frames[arrival]["agents"][aid]["cell"])
            acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=nxt))
            cur = nxt
            t = arrival
        plan[aid] = acts
    return plan


def _index_actions(raw_actions):
    """Map (day, str(team_id)) -> wire plan list."""
    out = {}
    if isinstance(raw_actions, dict) and "actions" in raw_actions:
        raw_actions = raw_actions["actions"]
    if isinstance(raw_actions, list):
        for item in raw_actions:
            if isinstance(item, dict) and "day" in item and ("plan" in item or "actions" in item):
                tid = str(item.get("team_id", ""))
                out[(int(item["day"]), tid)] = item.get("plan") if "plan" in item else item["actions"]
    elif isinstance(raw_actions, dict):
        for k, v in raw_actions.items():
            if isinstance(k, tuple) and len(k) == 2:
                out[(int(k[0]), str(k[1]))] = v
            else:
                out[(int(k), "")] = v
    return out


def _expected_road_state(road_cells, stays_history, day_idx, n_teams, busy_th, jammed_th):
    if day_idx <= 0:
        return {c: 0 for c in road_cells}
    m = max(1, int(n_teams))
    window = stays_history[day_idx - 1 : day_idx] if day_idx == 1 else stays_history[day_idx - 2 : day_idx]
    out = {}
    for c in road_cells:
        tot = sum(day_stays.get(c, 0) for day_stays in window)
        if tot >= jammed_th * m:
            out[c] = 2
        elif tot >= busy_th * m:
            out[c] = 1
        else:
            out[c] = 0
    return out


def verify_replay_data(config, replay, team_id=None, actions=None):
    """
    Replays every resolved day in `replay` through `core.simulator.simulate_day` and checks parity:
      - road_condition (traffic SMOOTH / CONGESTED / JAM transitions across days)
      - start-of-day and step-by-step agent positions & fuels
      - daily udons (`servings`), unique franchise chains (`types`), and spot stock bounds
    """
    game_map, starts, params = parse_config(config)
    road_cells = [cid for cid, t in enumerate(game_map.terrain_grid) if t == TerrainType.ROAD]
    action_lookup = _index_actions(actions if actions is not None else replay.get("actions"))
    days = sorted(replay.get("days", []), key=lambda d: int(d["day"]))

    team_agents = {}
    stays_history = []
    stays_history_t2 = []
    errors = []
    steps_verified = 0
    teams_verified = set()
    target_tid = str(team_id) if team_id is not None else None

    for d_idx, day_entry in enumerate(days):
        day = int(day_entry["day"])
        steps = int(day_entry.get("steps", params.day_steps[day]))
        teams = day_entry.get("teams", [])
        raw_rc = {int(k): int(v) for k, v in (day_entry.get("road_condition") or {}).items()}

        # Check multi-day road traffic parity whenever all teams in the match are present in replay
        # (JP procon-server counts stays at steps 1..N; VN server counts stays at steps 2..N).
        n_teams = max(params.players, len(teams))
        if d_idx == day and len(teams) == n_teams:
            exp_rc = _expected_road_state(
                road_cells, stays_history, day, n_teams, params.busy, params.jammed
            )
            exp_rc_t2 = _expected_road_state(
                road_cells, stays_history_t2, day, n_teams, params.busy, params.jammed
            )
            actual_rc = {c: raw_rc.get(c, 0) for c in road_cells}
            if actual_rc != exp_rc and actual_rc != exp_rc_t2:
                diffs = {c: (exp_rc[c], actual_rc[c]) for c in road_cells if exp_rc[c] != actual_rc[c]}
                errors.append(f"day {day}: road_condition mismatch (expected, got)={diffs}")

        game_map.road_states = {c: RoadState(st) for c, st in raw_rc.items()}
        agg_stays = {}
        agg_stays_t2 = {}

        for t_entry in teams:
            tid = str(t_entry.get("team_id", ""))
            check_this = target_tid is None or tid == target_tid
            if not check_this and len(teams) != n_teams:
                continue

            frames = t_entry.get("frames") or []
            kinds = [
                int(k)
                for k in (
                    t_entry.get("kinds")
                    or [1 if a.get("type") == "refuel" else 0 for a in (frames[0]["agents"] if frames else [])]
                )
            ]

            if tid not in team_agents:
                init_cells = [int(a["cell"]) for a in frames[0]["agents"]] if frames else list(starts)
                team_agents[tid] = {
                    i: AgentState(
                        agent_id=i,
                        agent_type=AgentType(kinds[i]),
                        cell_id=init_cells[i],
                        fuel=int(frames[0]["agents"][i]["fuel"]) if frames and frames[0]["agents"][i].get("fuel") is not None
                        else (0 if kinds[i] == 1 else params.fuel_limit),
                        max_fuel=params.fuel_limit,
                    )
                    for i in range(len(kinds))
                }
            else:
                for i, st in team_agents[tid].items():
                    st.agent_type = AgentType(kinds[i])
                    st.reset_daily()

            agents = team_agents[tid]
            game_map.reset_daily_stocks()

            if check_this and frames and int(frames[0].get("step", 0)) == 0:
                got_start = {i: (int(a["cell"]), int(a["fuel"])) for i, a in enumerate(frames[0]["agents"])}
                exp_start = {i: (agents[i].cell_id, agents[i].fuel) for i in sorted(agents)}
                if got_start != exp_start:
                    errors.append(f"day {day} team {tid}: start state mismatch expected={exp_start} got={got_start}")

            wire_plan = (
                t_entry.get("plan")
                or t_entry.get("actions")
                or action_lookup.get((day, tid))
                or action_lookup.get((day, ""))
            )
            try:
                if wire_plan is not None:
                    plan = decode_plan(game_map, agents, wire_plan)
                elif not t_entry.get("submitted", True):
                    plan = {i: [AgentAction(AgentActionType.WAIT, wait_steps=steps)] for i in agents}
                elif len(frames) == steps + 1:
                    plan = _reconstruct_plan_from_frames(game_map, agents, frames, steps)
                else:
                    errors.append(f"day {day} team {tid}: missing wire plan and full step frames (len={len(frames)})")
                    continue
            except Exception as exc:
                errors.append(f"day {day} team {tid}: plan decode error: {exc}")
                continue

            r = simulate_day(game_map, agents, plan, steps, strict=True, record_trace=True)
            if not r.valid:
                errors.append(f"day {day} team {tid}: simulate_day invalid: {r.error}")
                continue

            for c, cnt in r.stays.items():
                agg_stays[c] = agg_stays.get(c, 0) + cnt
            for snap in r.trace[1:]:
                for c_st, _ in snap.values():
                    agg_stays_t2[c_st] = agg_stays_t2.get(c_st, 0) + 1

            if check_this:
                teams_verified.add(tid)
                if len(frames) == steps + 1:
                    for s in range(1, steps + 1):
                        got_step = {i: (int(a["cell"]), int(a["fuel"])) for i, a in enumerate(frames[s]["agents"])}
                        if r.trace[s - 1] != got_step:
                            errors.append(
                                f"day {day} team {tid} step {s}: mismatch expected={r.trace[s - 1]} got={got_step}"
                            )
                            break
                    steps_verified += steps
                elif frames:
                    last = frames[-1]
                    got_end = {i: (int(a["cell"]), int(a["fuel"])) for i, a in enumerate(last["agents"])}
                    exp_end = {i: (r.cells[i], r.fuels[i]) for i in sorted(agents)}
                    if exp_end != got_end:
                        errors.append(f"day {day} team {tid} end: mismatch expected={exp_end} got={got_end}")
                    steps_verified += 1

                if "servings" in t_entry and int(t_entry["servings"]) != r.udons:
                    errors.append(
                        f"day {day} team {tid}: servings mismatch expected={r.udons} got={t_entry['servings']}"
                    )
                if "types" in t_entry and int(t_entry["types"]) != len(r.chains):
                    errors.append(
                        f"day {day} team {tid}: types mismatch expected={len(r.chains)} got={t_entry['types']}"
                    )
                spot_counts = {}
                for sids in r.collected.values():
                    for sid in sids:
                        spot_counts[sid] = spot_counts.get(sid, 0) + 1
                by_id = {sp.spot_id: sp for sp in game_map.spots.values()}
                for sid, cnt in spot_counts.items():
                    if cnt > by_id[sid].max_stock:
                        errors.append(f"day {day} team {tid}: spot {sid} over-collected ({cnt} > {by_id[sid].max_stock})")

            for i in agents:
                agents[i].cell_id, agents[i].fuel = r.cells[i], r.fuels[i]

        stays_history.append(agg_stays)
        stays_history_t2.append(agg_stays_t2)

    return {
        "ok": len(errors) == 0,
        "days_verified": len(days),
        "steps_verified": steps_verified,
        "teams_verified": sorted(teams_verified),
        "errors": errors,
    }


def main(argv=None):
    ap = argparse.ArgumentParser(description="Verify VN replay step-by-step against core.simulator.simulate_day")
    ap.add_argument("--file", help="Path to local JSON bundle with {'config': ..., 'replay': ..., 'actions': ...}")
    ap.add_argument("--url", help="VN server URL, e.g. https://hexudon.hairbui76.id.vn")
    ap.add_argument("--game-id", help="VN game_id / question_id")
    ap.add_argument("--token", default=None, help="VN team JWT")
    ap.add_argument("--username", default=None, help="VN team username")
    ap.add_argument("--password", default=None, help="VN team password")
    ap.add_argument("--team-id", default=None, help="Optional team_id filter")
    a = ap.parse_args(argv)

    if a.file:
        with open(a.file, encoding="utf-8") as f:
            bundle = json.load(f)
        config = bundle["config"]
        replay = bundle["replay"]
        actions = bundle.get("actions")
    else:
        if not (a.url and a.game_id):
            ap.error("provide either --file or both --url and --game-id")
        token = a.token or os.environ.get("HEXUDON_TOKEN")
        if not token:
            user = a.username or os.environ.get("HEXUDON_USER")
            pw = a.password or os.environ.get("HEXUDON_PASS")
            if user and pw:
                token = login_vn(a.url, user, pw)
        if not token:
            ap.error("--token (or --username/--password) is required with --url")
        api = VNServer(a.url, token, a.game_id)
        config = api.get_config()
        replay = api.get_replay()
        try:
            actions = api.get_actions()
        except Exception:
            actions = None

    res = verify_replay_data(config, replay, team_id=a.team_id, actions=actions)
    print(
        f"ok={res['ok']} days={res['days_verified']} steps={res['steps_verified']} "
        f"teams={res['teams_verified']} errors={len(res['errors'])}"
    )
    for err in res["errors"]:
        print(f"  ERROR: {err}")
    if not res["ok"]:
        sys.exit(1)


if __name__ == "__main__":
    main()
