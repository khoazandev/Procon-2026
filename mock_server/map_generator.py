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


# Real 2026 final-round presets (official/jp/maps): agents, day steps, fuel, chain range.
OFFICIAL_PRESETS = {
    16: (4, [32, 36, 40, 40, 48], 40, (10, 14)),
    24: (5, [48, 56, 68, 68, 56, 72], 80, (14, 20)),
    32: (7, [64, 72, 80, 80, 72, 64, 96], 100, (20, 28)),
}


def _largest_component(cells, width, height):
    seen, best = set(), []
    for start in range(width * height):
        if cells[start] == 3 or start in seen:
            continue
        comp, queue = [start], deque([start])
        seen.add(start)
        while queue:
            x, y = cell_id_to_xy(queue.popleft(), width)
            for nx, ny in get_neighbors(x, y, width, height):
                n = xy_to_cell_id(nx, ny, width)
                if cells[n] != 3 and n not in seen:
                    seen.add(n)
                    comp.append(n)
                    queue.append(n)
        best = max(best, comp, key=len)
    return set(best)


def generate_official_config(size=16, seed=None, wide=False, teams=10):
    """Map in procon-server -config format, statistics like the real final maps (or the full
    statement ranges with wide=True). Wire terrain codes: 0 plain, 1 road, 2 mountain, 3 pond."""
    rng = random.Random(seed)
    if wide:
        width, height = rng.randint(8, 32), rng.randint(8, 32)
        n_agents = rng.randint(3, 8)
        n_days = rng.randint(4, 10)
        day_steps = [rng.randint(width + height, 4 * (width + height)) for _ in range(n_days)]
        fuel = rng.randint(day_steps[0], 3 * day_steps[0])
        n_spots = rng.randint(n_agents, max(width, height))
        n_brands = rng.randint(1, n_spots)
        busy = rng.randint(1, 5)
        jammed = rng.randint(max(2, busy + 1), 10)
    else:
        width = height = size
        n_agents, day_steps, fuel, (lo, hi) = OFFICIAL_PRESETS[size]
        n_spots, n_brands, busy, jammed = size, rng.randint(lo, hi), 1, 2
    weights = [rng.uniform(0.15, 0.35) for _ in range(4)]
    while True:
        cells = rng.choices([0, 1, 2, 3], weights=weights, k=width * height)
        keep = _largest_component(cells, width, height)
        cells = [c if (c == 3 or i in keep) else 3 for i, c in enumerate(cells)]
        plains = [i for i in keep if cells[i] == 0]
        if all(t in cells for t in range(4)) and len(plains) >= n_spots + n_agents:
            break
    rng.shuffle(plains)
    spot_cells, starts = plains[:n_spots], plains[n_spots:n_spots + n_agents]
    brands = list(range(n_brands)) + [rng.randrange(n_brands) for _ in range(n_spots - n_brands)]
    rng.shuffle(brands)
    return {
        "problem": {
            "width": width, "height": height,
            "cells": [cells[y * width:(y + 1) * width] for y in range(height)],
            "spots": [{"brand": b, "pos": c, "stocks": rng.randint(1, n_agents)} for b, c in zip(brands, spot_cells)],
            "agentStarts": starts, "fuelLimits": fuel, "daySteps": day_steps,
            "daySeconds": [60] * len(day_steps), "busyThreshold": busy, "jammedThreshold": jammed,
        },
        "teams": [{"token": f"token-p{i}"} for i in range(teams)],
    }

