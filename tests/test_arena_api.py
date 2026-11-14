from fastapi.testclient import TestClient
from visualizer.app import app

client = TestClient(app)


def test_api_status_includes_bot_pool():
    resp = client.get("/api/status")
    assert resp.status_code == 200
    data = resp.json()
    assert data["status"] == "ok"
    assert "available_bots" in data
    assert "greedy_collector" in data["available_bots"]
    assert "apex_auto_adaptive" in data["available_bots"]
    assert "astar_heuristic" in data["available_bots"]
    assert "random_walk" in data["available_bots"]


def test_api_generate_and_get_map():
    response = client.post(
        "/api/generate_map",
        json={"width": 10, "height": 10, "num_agents": 4, "num_chains": 3, "num_spots": 6, "seed": 123},
    )
    assert response.status_code == 200
    data = response.json()
    assert data["width"] == 10
    assert data["height"] == 10
    assert len(data["terrain_grid"]) == 100
    assert len(data["spots"]) == 6
    assert len(data["agent_positions"]) == 4


def test_api_match_create_and_replay_export():
    req_payload = {
        "width": 8,
        "height": 8,
        "num_agents": 2,
        "num_chains": 2,
        "num_spots": 4,
        "num_days": 2,
        "steps_per_day": 10,
        "seed": 42,
        "teams": [
            {"name": "TeamApex", "bot_key": "apex_alpha_blitz"},
            {"name": "TeamGreedy", "bot_key": "greedy_collector"},
        ],
    }
    resp = client.post("/api/match/create", json=req_payload)
    assert resp.status_code == 200
    match_data = resp.json()
    assert "match_id" in match_data
    assert "replay" in match_data
    assert match_data["replay"]["schema_version"] == "1.0.0"

    # Test GET replay
    match_id = match_data["match_id"]
    get_resp = client.get(f"/api/match/replay/{match_id}")
    assert get_resp.status_code == 200
    assert get_resp.json()["match_id"] == match_id


def test_api_replay_import():
    valid_replay = {
        "schema_version": "1.0.0",
        "match_id": "imported_test_001",
        "match_seed": 99,
        "meta": {"width": 8, "height": 8, "num_days": 1, "steps_per_day": [5], "fuel_limits": 12, "busy_threshold": 3.0, "jammed_threshold": 6.0},
        "board": {"terrain_grid": [0]*64, "spots": []},
        "teams": [{"team_id": "T1", "color": "#38bdf8", "bot_type": "Apex"}],
        "days": [],
        "final_ranking": [{"rank": 1, "team_id": "T1", "total_unique_chains": 1, "daily_chains_sum": 1, "total_udons": 10, "total_response_time_ms": 1.0}],
    }
    resp = client.post("/api/replay/import", json=valid_replay)
    assert resp.status_code == 200
    data = resp.json()
    assert data["status"] == "ok"
    assert data["match_id"] == "imported_test_001"

    # Invalid import
    resp_bad = client.post("/api/replay/import", json={"schema_version": "99.0.0"})
    assert resp_bad.status_code == 400
