import os
import copy
import time
from fastapi import FastAPI, HTTPException
from fastapi.staticfiles import StaticFiles
from fastapi.responses import FileResponse
from pydantic import BaseModel

from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentActionType
from core.terrain import TerrainType, RoadState
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from mock_server.replay_manager import MatchReplay, ReplayManager
from mock_server.bots import (
    BaseArenaBot,
    RandomWalkBot,
    GreedyCollectorBot,
    AStarHeuristicBot,
    SaboteurBot,
    ApexCloneBot,
)
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.neural_solver import NeuralGuidedSolver
from solver.baseline_solver import BaselineSolver

app = FastAPI(title="HEXUDON Grandmaster Tournament Arena Studio Server")

AVAILABLE_BOTS = {
    "apex_alpha_blitz": ("⚡ APEX Plan Alpha (Tấn Công Tiếp Tế Lướt)", lambda: ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ)),
    "apex_bravo_sabotage": ("💣 APEX Plan Bravo (Gài Bẫy Kẹt Xe Đối Thủ)", lambda: ApexChampionSolver(TacticalPlanMode.PLAN_BRAVO_SABOTAGE)),
    "apex_charlie_range": ("🛡️ APEX Plan Charlie (Phòng Thủ Siêu Tầm Xa)", lambda: ApexChampionSolver(TacticalPlanMode.PLAN_CHARLIE_RANGE)),
    "apex_omega_mcts": ("🧠 APEX Plan Omega (Tư Duy Sâu AlphaZero MCTS)", lambda: ApexChampionSolver(TacticalPlanMode.PLAN_OMEGA_MCTS)),
    "greedy_collector": ("⚡ Đối Thủ Tham Lam Udon (Greedy Bot)", lambda: GreedyCollectorBot("GreedyBot")),
    "saboteur": ("💣 Đối Thủ Gài Bẫy Tắc Đường (Saboteur Bot)", lambda: SaboteurBot("SaboteurBot")),
    "astar_heuristic": ("📐 Đối Thủ Heuristic A* (AStar Bot)", lambda: AStarHeuristicBot("AStarBot")),
    "random_walk": ("🎲 Đối Thủ Nhiễu Loạn (Random Walk Bot)", lambda: RandomWalkBot("RandomBot")),
    "neural_guided": ("🔬 AI Deep ResNet Heuristic (PyTorch)", lambda: NeuralGuidedSolver()),
    "greedy_baseline": ("⚡ Đối Thủ Tham Lam Cơ Bản", BaselineSolver),
}

AVAILABLE_SOLVERS = AVAILABLE_BOTS

class GenerateMapRequest(BaseModel):
    width: int = 16
    height: int = 16
    num_agents: int = 4
    num_chains: int = 4
    num_spots: int = 8
    seed: int | None = 42

class CreateMatchRequest(BaseModel):
    width: int = 16
    height: int = 16
    num_agents: int = 4
    num_chains: int = 4
    num_spots: int = 8
    num_days: int = 4
    steps_per_day: int = 25
    seed: int = 42
    agent_types: list[str] | None = None
    teams: list[dict]

active_matches = {}
cached_replays: dict[str, MatchReplay] = {}

@app.get("/api/status")
def get_status():
    return {
        "status": "ok",
        "version": "5.0.0",
        "arena_mode": "Grandmaster Tournament Arena Studio",
        "available_solvers": {k: v[0] for k, v in AVAILABLE_BOTS.items()},
        "available_bots": {k: v[0] for k, v in AVAILABLE_BOTS.items()},
    }

@app.post("/api/generate_map")
def api_generate_map(req: GenerateMapRequest):
    game_map, agent_positions = generate_benchmark_map(
        width=req.width,
        height=req.height,
        num_agents=req.num_agents,
        num_chains=req.num_chains,
        num_spots=req.num_spots,
        seed=req.seed,
    )
    spots_data = [
        {
            "spot_id": s.spot_id,
            "cell_id": s.cell_id,
            "chain_id": s.chain_id,
            "max_stock": s.max_stock,
            "current_stock": s.current_stock,
        }
        for s in game_map.spots.values()
    ]
    return {
        "width": game_map.width,
        "height": game_map.height,
        "terrain_grid": [int(t) for t in game_map.terrain_grid],
        "spots": spots_data,
        "agent_positions": agent_positions,
        "road_states": {str(k): int(v) for k, v in game_map.road_states.items()},
    }

@app.post("/api/match/create")
def api_create_match(req: CreateMatchRequest):
    game_map, agent_positions = generate_benchmark_map(
        width=req.width,
        height=req.height,
        num_agents=req.num_agents,
        num_chains=req.num_chains,
        num_spots=req.num_spots,
        seed=req.seed,
    )

    match_id = f"match_{int(time.time() * 1000)}"
    solvers = {}
    teams_agents = {}
    specified_types = req.agent_types or []

    for idx, t in enumerate(req.teams, start=1):
        team_name = t.get("name", f"Team_{idx}")
        bot_key = t.get("bot_key") or t.get("solver_key", "apex_alpha_blitz")
        solver_factory = AVAILABLE_BOTS.get(bot_key, AVAILABLE_BOTS["apex_alpha_blitz"])[1]
        solvers[team_name] = solver_factory()

        t_agents = {}
        for i, pos in enumerate(agent_positions):
            if i < len(specified_types):
                atype = AgentType.REFUEL if specified_types[i] == "REFUEL" else AgentType.PATROL
            else:
                atype = AgentType.REFUEL if i == 0 else AgentType.PATROL

            fuel = 999 if atype == AgentType.REFUEL else 12
            t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
        teams_agents[team_name] = t_agents

    engine = MultiTeamSimulationEngine(
        base_map=game_map,
        teams_agents=teams_agents,
        match_days=req.num_days,
        steps_per_day=[req.steps_per_day] * req.num_days,
        match_seed=req.seed,
        match_id=match_id,
    )

    results, replay = engine.run_match_with_replay(solvers)
    cached_replays[match_id] = replay

    active_matches[match_id] = {
        "engine": engine,
        "solvers": solvers,
        "current_day": req.num_days,
        "total_days": req.num_days,
        "initial_map": {
            "width": game_map.width,
            "height": game_map.height,
            "terrain_grid": [int(t) for t in game_map.terrain_grid],
            "spots": [
                {
                    "spot_id": s.spot_id,
                    "cell_id": s.cell_id,
                    "chain_id": s.chain_id,
                    "max_stock": s.max_stock,
                    "current_stock": s.current_stock,
                }
                for s in game_map.spots.values()
            ],
            "agent_positions": agent_positions,
            "agent_types": [
                "REFUEL" if teams_agents[list(teams_agents.keys())[0]][i].agent_type == AgentType.REFUEL else "PATROL"
                for i in range(len(agent_positions))
            ],
        },
    }

    return {
        "match_id": match_id,
        "initial_map": active_matches[match_id]["initial_map"],
        "total_days": req.num_days,
        "teams": list(solvers.keys()),
        "replay": ReplayManager.to_dict(replay),
        "results": results,
    }

@app.get("/api/match/replay/{match_id}")
def api_get_replay(match_id: str):
    if match_id in cached_replays:
        return ReplayManager.to_dict(cached_replays[match_id])
    raise HTTPException(status_code=404, detail="Replay not found")

@app.post("/api/replay/import")
def api_import_replay(payload: dict):
    try:
        replay = ReplayManager.from_dict(payload)
    except Exception as e:
        raise HTTPException(status_code=400, detail=str(e))
    cached_replays[replay.match_id] = replay
    return {"status": "ok", "match_id": replay.match_id, "replay": ReplayManager.to_dict(replay)}

@app.post("/api/match/{match_id}/run_all")
def api_run_all_match(match_id: str):
    if match_id not in active_matches:
        raise HTTPException(status_code=404, detail="Match not found")

    m_data = active_matches[match_id]
    engine: MultiTeamSimulationEngine = m_data["engine"]
    solvers = m_data["solvers"]

    leaderboard = engine.run_match(solvers)

    road_states = {
        str(k): int(v)
        for k, v in engine.team_engines[list(solvers.keys())[0]].game_map.road_states.items()
    }

    return {
        "status": "COMPLETED",
        "match_id": match_id,
        "leaderboard": [
            {
                "rank": r["rank"],
                "team_id": r["team_id"],
                "unique_chains": r["unique_chains"],
                "daily_sum": r["daily_sum"],
                "total_udons": r["total_udons"],
                "response_time_ms": r["response_time_ms"],
            }
            for r in leaderboard
        ],
        "road_states": road_states,
    }

@app.get("/matches/{match_id}")
def get_official_match_config(match_id: str):
    if match_id not in active_matches:
        return {"error": "Match not found", "status": 404}
    return active_matches[match_id]["initial_map"]

# Mount static web assets
static_dir = os.path.join(os.path.dirname(__file__), "static")
if os.path.exists(static_dir):
    app.mount("/static", StaticFiles(directory=static_dir), name="static")

@app.get("/")
def get_index():
    index_file = os.path.join(os.path.dirname(__file__), "static", "index.html")
    if os.path.exists(index_file):
        return FileResponse(index_file)
    return {"message": "HEXUDON Grandmaster Tournament Studio Ready."}
