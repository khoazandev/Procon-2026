"""Match runner for the official HEXUDON servers (JP procon-server or VN practice/match server)."""
import argparse
import sys
import time
from client import ProconClient
from core.wire import parse_config
from server_api import JPServer, VNServer
from solver.fleet_role_allocator import allocate_fleet_roles


def choose_kinds(config):
    game_map, starts, _ = parse_config(config)
    roles = allocate_fleet_roles(game_map, dict(enumerate(starts)))
    return [int(roles[i]) for i in range(len(starts))]


def _submit(api, day, actions, hard_deadline, log):
    delay = 0.2
    while True:
        try:
            return api.submit_plan(day, actions)
        except Exception as e:  # network error or server-side rejection
            log(f"day {day}: submit failed: {e}")
            if time.time() + delay >= hard_deadline:
                return None
            time.sleep(delay)
            delay = min(delay * 2, 2.0)


def run_match(api, client=None, margin_sec=3.0, poll_sec=0.5, log=print):
    client = client or ProconClient()
    config = api.get_config()
    while config is None:
        time.sleep(poll_sec)
        config = api.get_config()
    kinds = choose_kinds(config)
    api.submit_kinds(kinds)
    n_days = len(client.setup_from_config(config, kinds).day_steps)
    submitted, mismatches, expected, done = {}, [], None, -1
    while done < n_days - 1:
        try:
            info = api.get_day()
        except Exception as e:
            log(f"day poll error: {e}")
            time.sleep(poll_sec)
            continue
        if not info or info.get("day", -1) <= done or info["day"] >= n_days:
            time.sleep(poll_sec)
            continue
        day = client.start_day(info)
        got = {i: (a["pos"], a["fuel"]) for i, a in enumerate(info["agents"])}
        if expected is not None and got != expected:
            mismatches.append((day, expected, got))
            log(f"SIM MISMATCH at start of day {day}: expected {expected}, server {got}")
        soft, hard = float(info["endsAt"]) - margin_sec, float(info["endsAt"]) - 1.0
        _, best, _ = client.compute_phase_1()
        if _submit(api, day, client.to_wire(best), hard, log) is not None:
            submitted[day] = 1
        budget = soft - time.time()
        if budget > 0.2:
            _, better, _ = client.compute_phase_2(base_plan=best, time_budget_sec=budget)
            if better is not None and time.time() < hard:
                if _submit(api, day, client.to_wire(better), hard, log) is not None:
                    submitted[day] = submitted.get(day, 0) + 1
                    best = better
        expected = client.predict_end_state(best)
        client.commit_day_plan(best)
        done = day
        log(f"day {day} done: submissions={submitted.get(day, 0)}")
    try:
        result = api.get_result()
    except Exception:
        result = None
    return {"days": n_days, "submitted": submitted, "mismatches": mismatches, "result": result}


def main(argv=None):
    ap = argparse.ArgumentParser(description="HEXUDON match runner")
    ap.add_argument("--server", choices=["vn", "jp"], required=True)
    ap.add_argument("--url", required=True, help="e.g. https://hexudon.hairbui76.id.vn or http://127.0.0.1:8080")
    ap.add_argument("--token", required=True, help="VN: JWT from the team manager; JP: Procon-Token")
    ap.add_argument("--game-id", help="VN only")
    ap.add_argument("--practice", action="store_true", help="VN self-paced practice game")
    ap.add_argument("--margin", type=float, default=3.0, help="seconds kept before endsAt")
    a = ap.parse_args(argv)
    if a.server == "vn":
        if not a.game_id:
            ap.error("--game-id is required for --server vn")
        api = VNServer(a.url, a.token, a.game_id, practice=a.practice)
    else:
        api = JPServer(a.url, a.token)
    out = run_match(api, margin_sec=a.margin)
    print(f"finished {out['days']} days, submissions={out['submitted']}, mismatches={len(out['mismatches'])}")
    print(f"result: {out['result']}")


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    main()
