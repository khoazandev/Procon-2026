import json
from dataclasses import dataclass, field, asdict
from typing import Dict, List, Any, Optional

SUPPORTED_SCHEMA_VERSIONS = {"1.0.0"}


@dataclass
class MatchReplay:
    schema_version: str
    match_id: str
    match_seed: int
    meta: Dict[str, Any]
    board: Dict[str, Any]
    teams: List[Dict[str, Any]]
    days: List[Dict[str, Any]] = field(default_factory=list)
    final_ranking: List[Dict[str, Any]] = field(default_factory=list)


class ReplayManager:
    @staticmethod
    def from_dict(data: Dict[str, Any]) -> MatchReplay:
        version = data.get("schema_version")
        if version not in SUPPORTED_SCHEMA_VERSIONS:
            raise ValueError(f"Missing or unsupported schema_version: {version}")
        return MatchReplay(
            schema_version=version,
            match_id=data["match_id"],
            match_seed=data.get("match_seed", 42),
            meta=data["meta"],
            board=data["board"],
            teams=data["teams"],
            days=data.get("days", []),
            final_ranking=data.get("final_ranking", []),
        )

    @staticmethod
    def to_dict(replay: MatchReplay) -> Dict[str, Any]:
        return asdict(replay)

    @staticmethod
    def export_json(replay: MatchReplay, filepath: str):
        with open(filepath, "w", encoding="utf-8") as f:
            json.dump(ReplayManager.to_dict(replay), f, indent=2)

    @staticmethod
    def load_json(filepath: str) -> MatchReplay:
        with open(filepath, "r", encoding="utf-8") as f:
            return ReplayManager.from_dict(json.load(f))
