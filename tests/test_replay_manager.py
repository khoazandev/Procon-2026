import pytest
import json
import os
from mock_server.replay_manager import MatchReplay, ReplayManager


def test_replay_serialization_and_validation(tmp_path):
    sample_data = {
        "schema_version": "1.0.0",
        "match_id": "test_match_001",
        "match_seed": 42,
        "meta": {
            "width": 8,
            "height": 8,
            "num_days": 2,
            "steps_per_day": [10, 10],
            "fuel_limits": 12,
            "busy_threshold": 3.0,
            "jammed_threshold": 6.0,
        },
        "board": {
            "terrain_grid": [0] * 64,
            "spots": [{"spot_id": 1, "cell_id": 10, "chain_id": 101, "max_stock": 5}],
        },
        "teams": [
            {"team_id": "TeamA", "color": "#38bdf8", "bot_type": "ApexChampionSolver"},
            {"team_id": "TeamB", "color": "#f87171", "bot_type": "GreedyCollectorBot"},
        ],
        "days": [],
        "final_ranking": [
            {
                "rank": 1,
                "team_id": "TeamA",
                "total_unique_chains": 1,
                "daily_chains_sum": 1,
                "total_udons": 5,
                "total_response_time_ms": 1.2,
            }
        ],
    }

    # Load and validate
    replay = ReplayManager.from_dict(sample_data)
    assert replay.match_id == "test_match_001"
    assert replay.schema_version == "1.0.0"

    # Export to dict and check round-trip
    serialized = ReplayManager.to_dict(replay)
    assert serialized["match_id"] == "test_match_001"
    assert serialized["meta"]["width"] == 8

    # File export and reload
    filepath = str(tmp_path / "test_replay.json")
    ReplayManager.export_json(replay, filepath)
    assert os.path.exists(filepath)

    reloaded = ReplayManager.load_json(filepath)
    assert reloaded.match_id == "test_match_001"
    assert reloaded.final_ranking[0]["rank"] == 1

    # Invalid schema check: missing version
    invalid_data = sample_data.copy()
    invalid_data.pop("schema_version")
    with pytest.raises(ValueError, match="Missing or unsupported schema_version"):
        ReplayManager.from_dict(invalid_data)

    # Invalid schema check: unsupported version
    invalid_data2 = sample_data.copy()
    invalid_data2["schema_version"] = "99.0.0"
    with pytest.raises(ValueError, match="Missing or unsupported schema_version"):
        ReplayManager.from_dict(invalid_data2)
