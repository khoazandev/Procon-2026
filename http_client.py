"""Match runner for the official HEXUDON servers (JP procon-server or VN practice/match server)."""
import argparse
import os
import sys
import time
import httpx
from client import ProconClient
from core.wire import parse_config
from server_api import JPServer, PlanRejected, VNServer, login_vn
from solver.fleet_role_allocator import allocate_fleet_roles


def choose_kinds(config):
    game_map, starts, params = parse_config(config)
    roles = allocate_fleet_roles(
        game_map, dict(enumerate(starts)), day_steps=params.day_steps, fuel_limit=params.fuel_limit
    )
    return [int(roles[i]) for i in range(len(starts))]


def _is_permanent_rejection(exc):
    if isinstance(exc, PlanRejected):
        return True
    if isinstance(exc, httpx.HTTPStatusError) and exc.response is not None:
        code = exc.response.status_code
        return 400 <= code < 500 and code not in (408, 429)
    return False


def _submit(api, day, actions, hard_deadline, log):
    delay = 0.2
    while True:
        try:
            return api.submit_plan(day, actions)
        except Exception as e:
            if _is_permanent_rejection(e):
                log(f"day {day}: plan rejected (no retry): {e}")
                return None
            log(f"day {day}: submit failed: {e}")
            if time.time() + delay >= hard_deadline:
                return None
            time.sleep(delay)
            delay = min(delay * 2, 2.0)


def _try_wire_submit(api, client, day, plan, hard_deadline, log):
    try:
        wire = client.to_wire(plan)
    except Exception as e:
        log(f"day {day}: wire encode error: {e}")
        return False
    return _submit(api, day, wire, hard_deadline, log) is not None


def run_match(api, client=None, margin_sec=3.0, poll_sec=0.5, practice_budget_sec=2.0, log=print):
    client = client or ProconClient()
    config = None
    while config is None:
        try:
            config = api.get_config()
        except Exception as e:
            log(f"config poll error: {e}")
        if config is None:
            time.sleep(poll_sec)
    kinds = choose_kinds(config)
    try:
        api.submit_kinds(kinds)
    except Exception as e:
        log(f"submit_kinds skipped/failed: {e}")
    n_days = len(client.setup_from_config(config, kinds).day_steps)
    submitted, mismatches, expected, done = {}, [], None, -1
    mode = getattr(api, "mode", None) or ("practice" if getattr(api, "practice", False) else "live")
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

        now = time.time()
        day_secs = getattr(getattr(client, "params", None), "day_seconds", None) or []
        day_sec = float(day_secs[day]) if 0 <= day < len(day_secs) else 60.0
        ends_at = info.get("endsAt")
        is_self_paced = (
            mode in ("practice", "competitive")
            or ends_at is None
            or float(ends_at) <= 0
            or float(ends_at) > now + 3600
            or float(ends_at) < now - 3600
        )
        if is_self_paced:
            hard = now + max(30.0, day_sec)
            p_budget = float(practice_budget_sec)
            if p_budget <= 2.0:
                p_budget = min(max(3.0, day_sec * 0.20), 8.0)
            soft = now + p_budget
        else:
            rem = min(float(ends_at) - now, day_sec)
            hard = now + max(1.5, rem - 1.0)
            soft = now + (rem - margin_sec)

        accepted_plan = None
        try:
            _, best, _ = client.compute_phase_1()
        except Exception as e:
            log(f"day {day}: phase 1 error: {e}")
            _, best = client.generate_emergency_fallback_plan()

        if mode not in ("practice", "competitive"):
            if _try_wire_submit(api, client, day, best, hard, log):
                submitted[day] = 1
                accepted_plan = best
            elif time.time() < hard:
                _, fb = client.generate_emergency_fallback_plan()
                if _try_wire_submit(api, client, day, fb, hard, log):
                    submitted[day] = 1
                    accepted_plan = fb
                    best = fb

        budget = soft - time.time()
        better = None
        if budget > 0.2:
            try:
                _, better, _ = client.compute_phase_2(base_plan=best, time_budget_sec=budget)
            except Exception as e:
                log(f"day {day}: phase 2 error: {e}")
                better = None

        if mode in ("practice", "competitive"):
            candidates = ([better] if better is not None else []) + [best]
            for cand in candidates:
                if time.time() < hard and _try_wire_submit(api, client, day, cand, hard, log):
                    submitted[day] = 1
                    accepted_plan = cand
                    break
            if accepted_plan is None and time.time() < hard:
                _, fb = client.generate_emergency_fallback_plan()
                if _try_wire_submit(api, client, day, fb, hard, log):
                    submitted[day] = 1
                    accepted_plan = fb
        elif better is not None and time.time() < hard:
            if _try_wire_submit(api, client, day, better, hard, log):
                submitted[day] = submitted.get(day, 0) + 1
                accepted_plan = better

        if accepted_plan is None:
            _, executed = client.generate_emergency_fallback_plan()
        else:
            executed = accepted_plan
        expected = client.predict_end_state(executed)
        client.commit_day_plan(executed)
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
    ap.add_argument("--token", default=None, help="VN: JWT from the team manager; JP: Procon-Token")
    ap.add_argument("--username", default=None, help="VN team account (alternative to --token)")
    ap.add_argument("--password", default=None, help="VN team password (alternative to --token)")
    ap.add_argument("--game-id", help="VN only")
    ap.add_argument("--practice", action="store_true", help="VN self-paced practice game")
    ap.add_argument("--competitive", action="store_true", help="VN shared competitive-practice match")
    ap.add_argument("--practice-budget", type=float, default=2.0, help="Phase 2 budget (sec) in self-paced modes")
    ap.add_argument("--margin", type=float, default=3.0, help="seconds kept before endsAt")
    a = ap.parse_args(argv)
    if a.practice and a.competitive:
        ap.error("choose at most one of --practice or --competitive")
    token = a.token or os.environ.get("HEXUDON_TOKEN")
    if not token and a.server == "vn":
        user = a.username or os.environ.get("HEXUDON_USER")
        pw = a.password or os.environ.get("HEXUDON_PASS")
        if user and pw:
            token = login_vn(a.url, user, pw)
    if not token:
        ap.error("--token (or --username/--password for --server vn) is required")
    if a.server == "vn":
        if not a.game_id:
            ap.error("--game-id is required for --server vn")
        mode = "competitive" if a.competitive else ("practice" if a.practice else "live")
        api = VNServer(a.url, token, a.game_id, mode=mode)
    else:
        api = JPServer(a.url, token)
    out = run_match(api, margin_sec=a.margin, practice_budget_sec=a.practice_budget)
    print(f"finished {out['days']} days, submissions={out['submitted']}, mismatches={len(out['mismatches'])}")
    print(f"result: {out['result']}")


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    main()
