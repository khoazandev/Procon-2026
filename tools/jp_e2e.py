"""
Play one full match on the official JP procon-server binary with our runner as team 0
(team 1 stays idle) and check: every day has an accepted plan, and each day-start state the
server reports equals what our simulator predicted.
Usage: python tools/jp_e2e.py [--map official/jp/maps/r1_m1.json] [--day-seconds 4]
"""
import argparse, json, pathlib, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from http_client import run_match
from server_api import JPServer

EXE = ROOT / "official/jp/server/procon-server-windows-amd64.exe"


def play(map_path, day_seconds=4, port=18080):
    cfg = json.loads(pathlib.Path(map_path).read_text(encoding="utf-8"))
    cfg["problem"]["daySeconds"] = [day_seconds] * len(cfg["problem"]["daySteps"])
    cfg["teams"] = [{"name": "us", "token": "t0"}, {"name": "idle", "token": "t1"}]
    with tempfile.TemporaryDirectory() as tmp:
        path = pathlib.Path(tmp) / "config.json"
        path.write_text(json.dumps(cfg), encoding="utf-8")
        srv = subprocess.Popen([str(EXE), "-config", str(path), "-addr", f":{port}",
                                "-kind-deadline", "3s", "-match-start-delay", "2s"],
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        try:
            time.sleep(0.5)
            return run_match(JPServer(f"http://127.0.0.1:{port}", "t0"), margin_sec=1.0, poll_sec=0.3)
        finally:
            srv.terminate()
            srv.communicate(timeout=5)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--map", default=str(ROOT / "official/jp/maps/r1_m1.json"))
    ap.add_argument("--day-seconds", type=int, default=4)
    a = ap.parse_args()
    out = play(a.map, a.day_seconds)
    print(json.dumps({k: out[k] for k in ("days", "submitted", "mismatches")}, default=str, indent=1))
    ok = sorted(out["submitted"]) == list(range(out["days"])) and not out["mismatches"]
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
