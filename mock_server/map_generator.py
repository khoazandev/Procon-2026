import random
from collections import deque
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.coordinates import cell_id_to_xy, get_neighbors, xy_to_cell_id

def generate_benchmark_map(
    width: int,
    height: int,
    num_agents: int,
    num_chains: int = 4,
    num_spots: int = 8,
    seed: int | None = None,
) -> tuple[GameMap, list[int]]:
    rng = random.Random(seed) if seed is not None else random

    total_cells = width * height
    # Build terrain distribution: ~60% Plain, ~15% Mountain, ~15% Road, ~10% Pond
    terrain_grid = []
    for _ in range(total_cells):
        r = rng.random()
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

    # Guarantee 100% passable connectivity via BFS from outer ring cell 0
    while True:
        passable = [cid for cid, t in enumerate(terrain_grid) if t != TerrainType.POND]
        visited = {0}
        queue = deque([0])
        while queue:
            curr = queue.popleft()
            cx, cy = cell_id_to_xy(curr, width)
            for nx, ny in get_neighbors(cx, cy, width, height):
                nid = xy_to_cell_id(nx, ny, width)
                if terrain_grid[nid] != TerrainType.POND and nid not in visited:
                    visited.add(nid)
                    queue.append(nid)
        if len(visited) == len(passable):
            break
        unreached = [cid for cid in passable if cid not in visited]
        for u_cid in unreached:
            ux, uy = cell_id_to_xy(u_cid, width)
            for nx, ny in get_neighbors(ux, uy, width, height):
                nid = xy_to_cell_id(nx, ny, width)
                if terrain_grid[nid] == TerrainType.POND:
                    terrain_grid[nid] = TerrainType.PLAIN

    # Find plain cells
    plain_cells = [cid for cid, t in enumerate(terrain_grid) if t == TerrainType.PLAIN]
    rng.shuffle(plain_cells)

    if len(plain_cells) < num_agents + num_spots:
        raise ValueError("Not enough plain cells for agents and spots.")

    agent_positions = plain_cells[:num_agents]
    spot_cells = plain_cells[num_agents : num_agents + num_spots]

    spots = {}
    for i, cell_id in enumerate(spot_cells):
        chain_id = i % max(1, num_chains)
        max_stock = rng.randint(1, num_agents)
        spots[cell_id] = UdonSpot(
            spot_id=i,
            cell_id=cell_id,
            chain_id=chain_id,
            max_stock=max_stock,
            current_stock=max_stock,
        )

    game_map = GameMap(width=width, height=height, terrain_grid=terrain_grid, spots=spots)
    return game_map, agent_positions
