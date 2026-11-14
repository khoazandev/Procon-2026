import json
import httpx
import pytest
from server_api import JPServer, PlanRejected, VNServer, login_vn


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


def test_vn_competitive_and_explicit_modes():
    calls, h = recorder({})
    c = httpx.Client(base_url="http://v", transport=httpx.MockTransport(h))
    api_comp = VNServer("http://v", "jwt", "g1", competitive=True, client=c)
    api_comp.min_interval = 0
    api_comp.submit_plan(1, [[-5]])
    assert api_comp.mode == "competitive" and api_comp.competitive is True
    assert calls[-1][1] == "/api/game/competitive/actions"

    api_mode = VNServer("http://v", "jwt", "g1", mode="practice", client=c)
    api_mode.min_interval = 0
    api_mode.submit_plan(0, [[-5]])
    assert api_mode.practice is True
    assert calls[-1][1] == "/api/game/practice/actions"

    with pytest.raises(ValueError):
        VNServer("http://v", "jwt", "g1", mode="bogus", client=c)
    with pytest.raises(ValueError):
        VNServer("http://v", "jwt", "g1", practice=True, competitive=True, client=c)


def test_vn_replay_actions_and_reset_practice():
    calls, h = recorder({
        ("GET", "/api/game/replay"): (200, {"days": []}),
        ("GET", "/api/game/actions"): (200, {"actions": []}),
        ("POST", "/api/game/practice/reset"): (200, {"ok": True}),
    })
    api = VNServer("http://v", "jwt", "g1", mode="practice",
                   client=httpx.Client(base_url="http://v", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    assert api.get_replay() == {"days": []}
    assert api.get_actions() == {"actions": []}
    assert api.reset_practice() == {"ok": True}
    assert [(m, p, q, b) for m, p, q, _, b in calls] == [
        ("GET", "/api/game/replay", {"game_id": "g1"}, b""),
        ("GET", "/api/game/actions", {"game_id": "g1"}, b""),
        ("POST", "/api/game/practice/reset", {}, {"game_id": "g1"}),
    ]


@pytest.mark.parametrize("bad_body", [
    {"valid": False, "detail": "step overrun"},
    {"accepted": False},
    {"ok": False},
    {"revision": -1},
])
def test_vn_submit_plan_rejection_raises(bad_body):
    _, h = recorder({("POST", "/api/game/actions"): (200, bad_body)})
    api = VNServer("http://v", "jwt", "g1",
                   client=httpx.Client(base_url="http://v", transport=httpx.MockTransport(h)))
    api.min_interval = 0
    with pytest.raises(PlanRejected):
        api.submit_plan(0, [[-5]])


def test_login_vn_authenticates_and_extracts_jwt():
    calls, h = recorder({("POST", "/manager/api/team/signin"): (200, {"id": 1, "token": "mock-jwt-xyz"})})
    c = httpx.Client(base_url="http://v", transport=httpx.MockTransport(h))
    tok = login_vn("http://v", "team_alpha", "secret_alpha", client=c)
    assert tok == "mock-jwt-xyz"
    assert calls[0][0] == "POST" and calls[0][1] == "/manager/api/team/signin"
    assert calls[0][4] == {"account": "team_alpha", "password": "secret_alpha"}

    _, h_empty = recorder({("POST", "/manager/api/team/signin"): (200, {"id": 1})})
    c_empty = httpx.Client(base_url="http://v", transport=httpx.MockTransport(h_empty))
    with pytest.raises(ValueError):
        login_vn("http://v", "team_alpha", "secret_alpha", client=c_empty)
