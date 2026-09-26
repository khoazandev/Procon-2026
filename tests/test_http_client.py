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

