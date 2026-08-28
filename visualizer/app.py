from fastapi import FastAPI
from fastapi.staticfiles import StaticFiles
from fastapi.responses import FileResponse
from pydantic import BaseModel
import os
from mock_server.map_generator import generate_benchmark_map
from core.map import GameMap

app = FastAPI(title="HEXUDON Visualizer Server")

class GenerateMapRequest(BaseModel):
    width: int = 12
    height: int = 12
    num_agents: int = 4
    num_chains: int = 3
    num_spots: int = 6
    seed: int | None = 42

current_map: GameMap | None = None
current_agent_positions: list[int] = []

@app.get("/api/status")
def get_status():
    return {"status": "ok", "version": "1.0.0"}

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
