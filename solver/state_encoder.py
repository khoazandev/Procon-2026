import torch
from core.simulator import SimulationEngine
from core.terrain import TerrainType, RoadState
from core.agent import AgentType

def encode_game_state_to_tensor(engine: SimulationEngine) -> torch.Tensor:
    """
    Encodes the current game state into a PyTorch FloatTensor of shape (1, 12, H, W).
    """
    w = engine.game_map.width
    h = engine.game_map.height
    num_channels = 12

    tensor = torch.zeros((1, num_channels, h, w), dtype=torch.float32)
    max_day_steps = max(1, engine.steps_per_day[engine.current_day - 1])

    # Channels 0-5: Terrain & Road States
    for y in range(h):
        for x in range(w):
            cell_id = y * w + x
            terrain = engine.game_map.terrain_grid[cell_id]
            if terrain == TerrainType.PLAIN:
                tensor[0, 0, y, x] = 1.0
            elif terrain == TerrainType.MOUNTAIN:
                tensor[0, 1, y, x] = 1.0
            elif terrain == TerrainType.POND:
                tensor[0, 2, y, x] = 1.0
            elif terrain == TerrainType.ROAD:
                road_state = engine.game_map.road_states.get(cell_id, RoadState.SMOOTH)
                if road_state == RoadState.SMOOTH:
                    tensor[0, 3, y, x] = 1.0
                elif road_state == RoadState.CONGESTED:
                    tensor[0, 4, y, x] = 1.0
                elif road_state == RoadState.JAM:
                    tensor[0, 5, y, x] = 1.0

    # Channels 6-7: Udon Spots & Franchise Chains
    for spot in engine.game_map.spots.values():
        sx = spot.cell_id % w
        sy = spot.cell_id // w
        if spot.max_stock > 0:
            tensor[0, 6, sy, sx] = spot.current_stock / spot.max_stock
        tensor[0, 7, sy, sx] = (spot.chain_id + 1.0) / 10.0

    # Channels 8-10: Agents & Fuel
    for agent in engine.agents.values():
        ax = agent.cell_id % w
        ay = agent.cell_id // w
        if agent.agent_type == AgentType.PATROL:
            tensor[0, 8, ay, ax] = 1.0
            tensor[0, 9, ay, ax] = agent.fuel / max(1, agent.max_fuel)
        elif agent.agent_type == AgentType.REFUEL:
            tensor[0, 10, ay, ax] = 1.0

    # Channel 11: Step progress
    step_ratio = engine.current_step / max_day_steps
    tensor[0, 11, :, :] = step_ratio

    return tensor
