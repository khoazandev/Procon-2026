import random
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot

def generate_benchmark_map(
    width: int,
    height: int,
    num_agents: int,
    num_chains: int,
    num_spots: int,
    seed: int | None = None,
) -> tuple[GameMap, list[int]]:
    if seed is not None:
        random.seed(seed)

    total_cells = width * height
    # Build terrain distribution: ~60% Plain, ~15% Mountain, ~15% Road, ~10% Pond
    terrain_grid = []
    for _ in range(total_cells):
        r = random.random()
        if r < 0.60:
            terrain_grid.append(TerrainType.PLAIN)
        elif r < 0.75:
            terrain_grid.append(TerrainType.MOUNTAIN)
        elif r < 0.90:
            terrain_grid.append(TerrainType.ROAD)
        else:
            terrain_grid.append(TerrainType.POND)

    # Ensure all outer edges are Plain to maintain connectivity
    for x in range(width):
        terrain_grid[x] = TerrainType.PLAIN
        terrain_grid[(height - 1) * width + x] = TerrainType.PLAIN
    for y in range(height):
        terrain_grid[y * width] = TerrainType.PLAIN
        terrain_grid[y * width + (width - 1)] = TerrainType.PLAIN

    # Find plain cells
    plain_cells = [cid for cid, t in enumerate(terrain_grid) if t == TerrainType.PLAIN]
    random.shuffle(plain_cells)

    if len(plain_cells) < num_agents + num_spots:
        raise ValueError("Not enough plain cells for agents and spots.")

    agent_positions = plain_cells[:num_agents]
    spot_cells = plain_cells[num_agents : num_agents + num_spots]

    spots = {}
    for i, cell_id in enumerate(spot_cells):
        chain_id = i % num_chains
        max_stock = random.randint(1, num_agents)
        spots[cell_id] = UdonSpot(
            spot_id=i,
            cell_id=cell_id,
            chain_id=chain_id,
            max_stock=max_stock,
            current_stock=max_stock,
        )

    game_map = GameMap(width=width, height=height, terrain_grid=terrain_grid, spots=spots)
    return game_map, agent_positions
