import time
from unittest.mock import patch
import httpx
import pytest
from http_client import ProconHTTPClient, MatchConnectionConfig
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState

def test_http_client_config_and_formatting():
    config = MatchConnectionConfig(
        server_url="http://127.0.0.1:8080",
        token="procon-test-token-2026",
        match_id=1,
    )
    client = ProconHTTPClient(config)

    assert client.config.server_url == "http://127.0.0.1:8080"
    assert client.config.token == "procon-test-token-2026"
    assert client.headers["Authorization"] == "Bearer procon-test-token-2026"


def test_http_client_safety_lock_retry_budget_and_timeout_bound():
    client = ProconHTTPClient(MatchConnectionConfig(server_url="http://mock-server:8080"))

    def mock_post(*args, **kwargs):
        # Simulate network timeout taking the requested timeout duration
        timeout = kwargs.get("timeout", 0.08)
        time.sleep(min(timeout, 0.05))
        raise httpx.TimeoutException("Network timeout simulated")

    t_start = time.perf_counter()
    with patch.object(httpx.Client, "post", side_effect=mock_post):
        res = client.submit_day_action_safety_lock(day=1, plan1_json='{"actions": {}}', max_retry_budget_ms=200.0)
    elapsed_ms = (time.perf_counter() - t_start) * 1000.0

    assert res["status"] == "ERROR"
    # Mathematically bounded: elapsed_ms must strictly be <= 200.0ms (allowing tiny 15ms Python timer jitter)
    assert elapsed_ms <= 215.0
    assert client.daily_logical_submissions.get(1, 0) == 0


def test_http_client_rate_limit_hard_cap():
    client = ProconHTTPClient(MatchConnectionConfig(server_url="http://mock-server:8080"))

    with patch.object(httpx.Client, "post") as mock_post:
        mock_resp = httpx.Response(
            status_code=200,
            json={"status": "ok"},
            request=httpx.Request("POST", "http://mock-server:8080"),
        )
        mock_post.return_value = mock_resp

        # Attempt 1
        res1 = client.submit_day_action(day=1, actions_payload={"actions": {}})
        assert res1["status"] == "SUCCESS"
        assert client.daily_logical_submissions[1] == 1

        # Attempt 2
        res2 = client.submit_day_action(day=1, actions_payload={"actions": {}})
        assert res2["status"] == "SUCCESS"
        assert client.daily_logical_submissions[1] == 2

        # Attempt 3 - Must be blocked
        res3 = client.submit_day_action(day=1, actions_payload={"actions": {}})
        assert res3["status"] == "BLOCKED"
        assert client.daily_logical_submissions[1] == 2


def test_http_client_sequential_safety_lock_order():
    client = ProconHTTPClient(MatchConnectionConfig(server_url="http://mock-server:8080", timeout_sec=2.0))

    # Setup client engine
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=3, current_stock=3)}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12)}
    client.procon_client.setup_match(game_map=game_map, agents=agents, match_days=1, steps_per_day=[15])

    post_log = []

    def mock_post(url, headers=None, json=None, timeout=None):
        post_log.append((time.perf_counter(), json))
        return httpx.Response(status_code=200, json={"status": "ok"}, request=httpx.Request("POST", url))

    with patch.object(client.session, "post", side_effect=mock_post):
        res = client.play_turn_two_phase(day=1)

    assert res["status"] == "SUCCESS"
    assert len(post_log) >= 1
    assert client.daily_logical_submissions[1] >= 1


def test_http_client_emergency_rescue_submission():
    client = ProconHTTPClient(MatchConnectionConfig(server_url="http://mock-server:8080", timeout_sec=0.20))

    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {10: UdonSpot(spot_id=0, cell_id=10, chain_id=0, max_stock=3, current_stock=3)}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=1, fuel=12, max_fuel=12)}
    client.procon_client.setup_match(game_map=game_map, agents=agents, match_days=1, steps_per_day=[15])

    call_count = [0]

    def mock_post(url, headers=None, json=None, timeout=None):
        call_count[0] += 1
        if timeout is not None and timeout <= 0.08:
            # Simulate network timeout for all Stage 2 safety lock attempts
            raise httpx.TimeoutException("LAN timeout")
        # Network recovers in Stage 4 (timeout is 0.30s)
        return httpx.Response(status_code=200, json={"status": "ok"}, request=httpx.Request("POST", url))

    with patch.object(client.session, "post", side_effect=mock_post):
        res = client.play_turn_two_phase(day=1)

    # Rescue submission succeeded!
    assert res["status"] == "SUCCESS"
    assert res.get("is_rescue") is True
    assert client.daily_logical_submissions[1] == 1


