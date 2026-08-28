import pytest
from fastapi.testclient import TestClient
from visualizer.app import app

client = TestClient(app)

def test_api_status():
    response = client.get("/api/status")
    assert response.status_code == 200
    assert response.json()["status"] == "ok"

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
