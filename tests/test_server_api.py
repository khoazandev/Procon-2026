import json
import httpx
import pytest
from server_api import JPServer, PlanRejected, VNServer


def recorder(responses):
    calls = []

    def handler(request):
        calls.append((request.method, request.url.path, dict(request.url.params),
                      dict(request.headers), request.content and json.loads(request.content)))
        status, body = responses.get((request.method, request.url.path), (200, {}))
        return httpx.Response(status, json=body)
    return calls, handler


def test_jp_server_endpoints_and_token_header():
    calls, h = recorder({("POST", "/"): (200, {"revision": 3}), ("GET", "/"): (403, {"code": "AccessTimeError"})})
    api = JPServer("http://x", "t0", client=httpx.Client(base_url="http://x", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    api.get_config(); api.submit_kinds([0, 1, 0])
    assert api.get_day() is None                       # 403 before the match opens
    assert api.submit_plan(0, [[2, -1]]) == {"revision": 3}
    assert [(m, p) for m, p, *_ in calls] == [("GET", "/setting"), ("POST", "/agent"), ("GET", "/"), ("POST", "/")]
    assert all(c[3]["procon-token"] == "t0" for c in calls)
    assert calls[1][4] == [0, 1, 0] and calls[3][4] == [[2, -1]]


def test_jp_server_negative_revision_is_a_rejection():
    _, h = recorder({("POST", "/"): (200, {"revision": -1})})
    api = JPServer("http://x", "t0", client=httpx.Client(base_url="http://x", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    with pytest.raises(PlanRejected):
        api.submit_plan(0, [[-5]])


def test_vn_server_endpoints_bearer_and_game_id():
    calls, h = recorder({("GET", "/api/game/day"): (409, {})})
    api = VNServer("http://v", "jwt", "g1", client=httpx.Client(base_url="http://v", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    api.get_config(); api.submit_kinds([0, 1]); assert api.get_day() is None; api.submit_plan(2, [[1, -3]]); api.get_result()
    assert [(m, p) for m, p, *_ in calls] == [
        ("GET", "/api/game/config"), ("POST", "/api/game/agent-types"), ("GET", "/api/game/day"),
        ("POST", "/api/game/actions"), ("GET", "/api/game/result")]
    assert all(c[3]["authorization"] == "Bearer jwt" for c in calls)
    assert calls[0][2] == {"game_id": "g1"}
    assert calls[1][4] == {"game_id": "g1", "types": [0, 1]}
    assert calls[3][4] == {"game_id": "g1", "day": 2, "actions": [[1, -3]]}


def test_vn_practice_mode_uses_practice_endpoint():
    calls, h = recorder({})
    api = VNServer("http://v", "jwt", "g1", practice=True,
                   client=httpx.Client(base_url="http://v", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    api.submit_plan(0, [[-4]])
    assert calls[0][1] == "/api/game/practice/actions"
