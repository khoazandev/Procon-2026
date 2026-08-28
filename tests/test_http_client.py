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
