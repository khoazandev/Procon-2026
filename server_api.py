"""HTTP adapters for the official servers. Both expose the same five calls used by http_client.run_match."""
import time
import httpx


class PlanRejected(Exception):
    pass


def login_vn(base_url, username, password, client=None):
    """Authenticate against the VN team-manager portal (/manager/api/team/signin) and return JWT."""
    own = client is None
    http = client or httpx.Client(base_url=base_url, timeout=5.0)
    try:
        r = http.post("/manager/api/team/signin", json={"account": username, "password": password})
        r.raise_for_status()
        data = r.json() if r.content else {}
        token = data.get("token") or data.get("access_token")
        if not token:
            raise ValueError("VN login response did not include a token")
        return token
    finally:
        if own:
            http.close()


class _Http:
    min_interval = 0.25  # <= 4 req/s (Q42 allows ~5)

    def __init__(self, base_url, client):
        self.http = client or httpx.Client(base_url=base_url, timeout=5.0)
        self._last = 0.0

    def _throttle(self):
        wait = self._last + self.min_interval - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        self._last = time.monotonic()

    def _send(self, method, path, params=None, body=None):
        self._throttle()
        r = self.http.request(method, path, params=params, json=body)
        if method == "GET" and r.status_code in (403, 409):
            return None  # not open yet / outside the answer window
        r.raise_for_status()
        return r.json() if r.content else None


class JPServer(_Http):
    """Official procon-server: GET /setting, POST /agent, GET /, POST /; header Procon-Token."""

    def __init__(self, base_url, token, client=None):
        super().__init__(base_url, client)
        self.http.headers["Procon-Token"] = token

    def get_config(self):
        return self._send("GET", "/setting")

    def submit_kinds(self, kinds):
        self._send("POST", "/agent", body=kinds)

    def get_day(self):
        return self._send("GET", "/")

    def submit_plan(self, day, actions):
        res = self._send("POST", "/", body=actions)
        if not res or res.get("revision", -1) < 0:
            raise PlanRejected(str(res))
        return res

    def get_result(self):
        return None  # the local JP server has no result endpoint


class VNServer(_Http):
    """Procon Vietnam practice/match server (hexudon.hairbui76.id.vn, openapi in official/vn/)."""

    _ACTION_PATHS = {
        "live": "/api/game/actions",
        "practice": "/api/game/practice/actions",
        "competitive": "/api/game/competitive/actions",
    }

    def __init__(self, base_url, token, game_id, mode=None, practice=False, competitive=False, client=None):
        super().__init__(base_url, client)
        self.http.headers["Authorization"] = f"Bearer {token}"
        if mode is None:
            if practice and competitive:
                raise ValueError("cannot set both practice=True and competitive=True")
            mode = "competitive" if competitive else ("practice" if practice else "live")
        if mode not in self._ACTION_PATHS:
            raise ValueError(f"Unknown VN mode: {mode!r}")
        self.game_id = game_id
        self.mode = mode
        self.practice = mode == "practice"
        self.competitive = mode == "competitive"

    def _get(self, path):
        return self._send("GET", path, params={"game_id": self.game_id})

    def get_config(self):
        return self._get("/api/game/config")

    def submit_kinds(self, kinds):
        self._send("POST", "/api/game/agent-types", body={"game_id": self.game_id, "types": kinds})

    def get_day(self):
        return self._get("/api/game/day")

    def submit_plan(self, day, actions):
        path = self._ACTION_PATHS[self.mode]
        res = self._send("POST", path, body={"game_id": self.game_id, "day": day, "actions": actions})
        if isinstance(res, dict) and (
            res.get("valid") is False
            or res.get("accepted") is False
            or res.get("ok") is False
            or res.get("revision", 0) < 0
        ):
            raise PlanRejected(str(res))
        return res

    def get_result(self):
        return self._get("/api/game/result")

    def get_replay(self):
        return self._get("/api/game/replay")

    def get_actions(self):
        return self._get("/api/game/actions")

    def reset_practice(self):
        return self._send("POST", "/api/game/practice/reset", body={"game_id": self.game_id})
