from fastapi import FastAPI
from fastapi.staticfiles import StaticFiles
from fastapi.responses import FileResponse
from pydantic import BaseModel
import os
import copy
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from core.map import GameMap
from core.agent import AgentType, AgentState, AgentActionType
from core.terrain import RoadState
from solver.adaptive_live_solver import AdaptiveLiveTournamentSolver
from solver.baseline_solver import BaselineSolver

app = FastAPI(title="HEXUDON Visualizer Server")

class GenerateMapRequest(BaseModel):
    width: int = 16
    height: int = 16
    num_agents: int = 4
    num_chains: int = 4
    num_spots: int = 8
    seed: int | None = 42

class SimulateMatchRequest(BaseModel):
    width: int = 16
    height: int = 16
    num_agents: int = 4
    num_chains: int = 4
    num_spots: int = 8
    num_days: int = 3
    steps_per_day: int = 20
    seed: int = 42

current_map: GameMap | None = None
current_agent_positions: list[int] = []

@app.get("/api/status")
def get_status():
    return {"status": "ok", "version": "2.0.0", "ai_model": "AdaptiveLiveTournamentSolver"}

@app.post("/api/generate_map")
def api_generate_map(req: GenerateMapRequest):
    global current_map, current_agent_positions
    game_map, agent_positions = generate_benchmark_map(
        width=req.width,
        height=req.height,
        num_agents=req.num_agents,
        num_chains=req.num_chains,
        num_spots=req.num_spots,
        seed=req.seed,
    )
    current_map = game_map
    current_agent_positions = agent_positions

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

@app.post("/api/simulate_match")
def api_simulate_match(req: SimulateMatchRequest):
    game_map, agent_positions = generate_benchmark_map(
        width=req.width,
        height=req.height,
        num_agents=req.num_agents,
        num_chains=req.num_chains,
        num_spots=req.num_spots,
        seed=req.seed,
    )

    solvers = {
        "Team_Champion (OURS)": AdaptiveLiveTournamentSolver(),
        "Team_Rival_Greedy": BaselineSolver(),
    }

    teams_agents = {}
    for team_name in solvers.keys():
        t_agents = {}
        for i, pos in enumerate(agent_positions):
            atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
            fuel = 999 if atype == AgentType.REFUEL else 12
            t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
        teams_agents[team_name] = t_agents

    engine = MultiTeamSimulationEngine(
        base_map=game_map,
        teams_agents=teams_agents,
        match_days=req.num_days,
        steps_per_day=[req.steps_per_day] * req.num_days,
    )

    leaderboard = engine.run_match(solvers)

    # Return leaderboard and final states
    return {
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
        "road_states": {
            str(k): int(v)
            for k, v in engine.team_engines["Team_Champion (OURS)"].game_map.road_states.items()
        },
    }

# Mount static files
static_dir = os.path.join(os.path.dirname(__file__), "static")
if os.path.exists(static_dir):
    app.mount("/static", StaticFiles(directory=static_dir), name="static")

@app.get("/")
def get_index():
    index_file = os.path.join(os.path.dirname(__file__), "static", "index.html")
    if os.path.exists(index_file):
        return FileResponse(index_file)
    return {"message": "HEXUDON Visualizer ready. Place index.html in static/"}
