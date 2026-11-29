#!/usr/bin/env python3
"""
Generate realistic Procon 2026 (HEXUDON) 32x32 maps modeled on official JP maps
(`final_m1.json`, `sample_32.json`, `semi_m*.json`).

Wire terrain codes (matching `rust_v2/src/wire.rs`):
  0 = PLAIN    (2 steps, 1 fuel)
  1 = ROAD     (1/2/4 steps, 2 fuel)
  2 = MOUNTAIN (3 steps, 2 fuel)
  3 = POND     (impassable)
"""

import argparse
import heapq
import json
import os
import random
from collections import Counter, deque

EVEN_DX = (0, 1, 1, 1, 0, -1)
EVEN_DY = (-1, -1, 0, 1, 1, 0)
ODD_DX = (-1, 0, 1, 0, -1, -1)
ODD_DY = (-1, -1, 0, 1, 1, 0)


def hex_neighbors(w: int, h: int, cell: int):
    x = cell % w
    y = cell // w
    dx, dy = (ODD_DX, ODD_DY) if (y & 1) else (EVEN_DX, EVEN_DY)
    for d in range(6):
        nx, ny = x + dx[d], y + dy[d]
        if 0 <= nx < w and 0 <= ny < h:
            yield ny * w + nx


def hex_dist(w: int, u: int, v: int) -> int:
    ux, uy = u % w, u // w
    vx, vy = v % w, v // w
    uc = ux - (uy - (uy & 1)) // 2
    vc = vx - (vy - (vy & 1)) // 2
    du = uc - vc
    dy = uy - vy
    return (abs(du) + abs(dy) + abs(du + dy)) // 2


def shortest_path_cells(w: int, h: int, src: int, dst: int, rng: random.Random, avoid=None):
    """A* / noisy Dijkstra on hex grid to carve natural winding roads or rivers."""
    n = w * h
    dist = [10**9] * n
    prev = [-1] * n
    dist[src] = 0
    pq = [(0, src)]
    avoid_set = avoid or set()
    while pq:
        d, u = heapq.heappop(pq)
        if u == dst:
            break
        if d > dist[u]:
            continue
        for nb in hex_neighbors(w, h, u):
            step_w = 10 + rng.randint(0, 7)
            if nb in avoid_set:
                step_w += 25
            nd = d + step_w
            if nd < dist[nb]:
                dist[nb] = nd
                prev[nb] = u
                heapq.heappush(pq, (nd + hex_dist(w, nb, dst) * 8, nb))
    path = []
    cur = dst
    while cur != -1:
        path.append(cur)
        if cur == src:
            break
        cur = prev[cur]
    path.reverse()
    return path


def bfs_reachable(w: int, h: int, grid_flat, start: int):
    vis = {start}
    q = deque([start])
    while q:
        u = q.popleft()
        for nb in hex_neighbors(w, h, u):
            if nb not in vis and grid_flat[nb] != 3:
                vis.add(nb)
                q.append(nb)
    return vis


def smooth_terrain_blobs(w: int, h: int, rng: random.Random, mountain_prob: float, pond_prob: float):
    """Create contiguous mountain/plain/pond regions via seeded Voronois + smoothing."""
    n = w * h
    grid = [0] * n

    # 1. Seed 18-28 regional biome centers (Plain=0 vs Mountain=2)
    num_centers = rng.randint(18, 28)
    centers = []
    for _ in range(num_centers):
        c = rng.randrange(n)
        t = 2 if rng.random() < mountain_prob else 0
        centers.append((c, t))

    for idx in range(n):
        best_d = 10**9
        best_t = 0
        for c, t in centers:
            d = hex_dist(w, idx, c) + rng.uniform(-0.8, 0.8)
            if d < best_d:
                best_d = d
                best_t = t
        grid[idx] = best_t

    # 2. Carve 2-4 Pond (3) lakes / river arcs / moats
    target_ponds = int(n * pond_prob)
    pond_cells = set()
    num_rivers = rng.randint(2, 4)
    for _ in range(num_rivers):
        if len(pond_cells) >= target_ponds:
            break
        x1, y1 = rng.randint(1, w - 2), rng.randint(1, h - 2)
        x2, y2 = rng.randint(1, w - 2), rng.randint(1, h - 2)
        if hex_dist(w, y1 * w + x1, y2 * w + x2) < w // 3:
            x2 = (x1 + w // 2) % w
            y2 = (y1 + h // 2) % h
        river = shortest_path_cells(w, h, y1 * w + x1, y2 * w + x2, rng)
        for rc in river:
            pond_cells.add(rc)
            if rng.random() < 0.70:
                for nb in hex_neighbors(w, h, rc):
                    if rng.random() < 0.50:
                        pond_cells.add(nb)

    # Add small pond clusters if below target
    attempts = 0
    while len(pond_cells) < target_ponds and attempts < 80:
        attempts += 1
        seed_c = rng.randrange(n)
        cluster_sz = rng.randint(4, 14)
        q = deque([seed_c])
        while q and len(pond_cells) < target_ponds and cluster_sz > 0:
            u = q.popleft()
            if u not in pond_cells:
                pond_cells.add(u)
                cluster_sz -= 1
                nbs = list(hex_neighbors(w, h, u))
                rng.shuffle(nbs)
                for nb in nbs[:3]:
                    if rng.random() < 0.65:
                        q.append(nb)

    for pc in pond_cells:
        grid[pc] = 3

    return grid


def carve_road_network(w: int, h: int, grid, rng: random.Random, road_target_ratio: float):
    """Overlay connected arterial roads, ring roads, and bridges like `final_m1` & `semi_m4`."""
    n = w * h
    road_cells = set()

    # Outer/inner ring or box highways
    margin = rng.choice([0, 1])
    if rng.random() < 0.75:
        for x in range(margin, w - margin):
            road_cells.add(margin * w + x)
            road_cells.add((h - 1 - margin) * w + x)
        for y in range(margin, h - margin):
            road_cells.add(y * w + margin)
            road_cells.add(y * w + (w - 1 - margin))

    # Inner loop / ring (resembling final_m1's middle highway)
    if rng.random() < 0.70:
        m2 = rng.randint(w // 5, w // 3)
        for x in range(m2, w - m2):
            road_cells.add(m2 * w + x)
            road_cells.add((h - 1 - m2) * w + x)
        for y in range(m2, h - m2):
            road_cells.add(y * w + m2)
            road_cells.add(y * w + (w - 1 - m2))

    # Cross-map avenues / diagonals connecting opposite quadrants (acting as bridges over ponds)
    hubs = [
        rng.randint(2, w // 3) + rng.randint(2, h // 3) * w,
        rng.randint((2 * w) // 3, w - 3) + rng.randint(2, h // 3) * w,
        rng.randint(2, w // 3) + rng.randint((2 * h) // 3, h - 3) * w,
        rng.randint((2 * w) // 3, w - 3) + rng.randint((2 * h) // 3, h - 3) * w,
        (h // 2 + rng.randint(-3, 3)) * w + (w // 2 + rng.randint(-3, 3)),
    ]
    for i in range(len(hubs)):
        for j in range(i + 1, len(hubs)):
            if i == 4 or j == 4 or rng.random() < 0.45:
                path = shortest_path_cells(w, h, hubs[i], hubs[j], rng)
                for c in path:
                    road_cells.add(c)

    # Extra spur roads until road_target_ratio is roughly met
    target_cnt = int(n * road_target_ratio)
    tries = 0
    while len(road_cells) < target_cnt and tries < 80:
        tries += 1
        u = rng.randrange(n)
        v = rng.randrange(n)
        if hex_dist(w, u, v) >= w // 5:
            for c in shortest_path_cells(w, h, u, v, rng):
                road_cells.add(c)
                if len(road_cells) >= target_cnt:
                    break

    for rc in road_cells:
        grid[rc] = 1

    # Ensure there are enough Plain (0) cells for spots & agents
    plain_cnt = sum(1 for c in grid if c == 0)
    if plain_cnt < int(n * 0.12):
        candidates = [i for i, v in enumerate(grid) if v == 2]
        rng.shuffle(candidates)
        need = int(n * 0.14) - plain_cnt
        for c in candidates[:need]:
            grid[c] = 0


def build_archetype_params(idx: int, rng: random.Random):
    """
    4 realistic 32x32 archetypes matching official JP `final_m1` & `sample_32`
    plus competition stress variants.
    """
    r = idx % 10
    if r < 4:
        # Archetype A: final_m1-like (7 agents, 32 spots, 25 brands, 7 days, fuel=100, bj=1/2)
        return {
            "archetype": "final_like",
            "num_agents": 7,
            "num_spots": 32,
            "num_brands": rng.choice([24, 25]),
            "fuel_limit": rng.choice([95, 100, 105]),
            "day_steps": rng.choice([
                [64, 72, 80, 80, 72, 64, 96],
                [64, 72, 84, 76, 68, 64, 96],
                [68, 72, 80, 76, 72, 64, 92],
            ]),
            "busy": 1,
            "jammed": 2,
            "mountain_prob": rng.uniform(0.54, 0.68),
            "pond_prob": rng.uniform(0.24, 0.32),
            "road_ratio": rng.uniform(0.27, 0.33),
            "stock_range": (1, 5),
        }
    elif r < 6:
        # Archetype B: sample_32-like (7 agents, 32 spots, 24 brands, higher stocks, 5-6 days)
        return {
            "archetype": "sample32_like",
            "num_agents": 7,
            "num_spots": 32,
            "num_brands": 24,
            "fuel_limit": rng.choice([110, 120]),
            "day_steps": rng.choice([
                [64, 76, 88, 88, 100],
                [64, 72, 84, 88, 76, 96],
            ]),
            "busy": 1,
            "jammed": rng.choice([2, 3]),
            "mountain_prob": rng.uniform(0.50, 0.62),
            "pond_prob": rng.uniform(0.20, 0.27),
            "road_ratio": rng.uniform(0.24, 0.30),
            "stock_range": (2, 7),
        }
    elif r < 8:
        # Archetype C: 8-agent tight-fuel bottleneck (max 8 agents -> 36 1+2-tanker configs)
        return {
            "archetype": "tight_8ag",
            "num_agents": 8,
            "num_spots": rng.choice([32, 36]),
            "num_brands": rng.choice([24, 26, 28]),
            "fuel_limit": rng.choice([80, 88, 92]),
            "day_steps": rng.choice([
                [64, 68, 76, 76, 68, 64, 88],
                [60, 72, 76, 72, 68, 84],
            ]),
            "busy": 1,
            "jammed": 2,
            "mountain_prob": rng.uniform(0.52, 0.66),
            "pond_prob": rng.uniform(0.22, 0.30),
            "road_ratio": rng.uniform(0.26, 0.32),
            "stock_range": (1, 4),
        }
    else:
        # Archetype D: heavy river-bridge / isolated-flank 32x32
        return {
            "archetype": "river_bridges",
            "num_agents": 7,
            "num_spots": 32,
            "num_brands": 25,
            "fuel_limit": rng.choice([90, 100]),
            "day_steps": [64, 72, 80, 72, 64, 76, 96],
            "busy": 1,
            "jammed": 2,
            "mountain_prob": rng.uniform(0.48, 0.62),
            "pond_prob": rng.uniform(0.28, 0.34),
            "road_ratio": rng.uniform(0.26, 0.32),
            "stock_range": (1, 5),
        }


def generate_one_map(idx: int, seed: int, w: int = 32, h: int = 32, num_teams: int = 10):
    rng = random.Random(seed)
    spec = build_archetype_params(idx, rng)
    n = w * h

    for _attempt in range(40):
        grid = smooth_terrain_blobs(w, h, rng, spec["mountain_prob"], spec["pond_prob"])
        carve_road_network(w, h, grid, rng, spec["road_ratio"])

        # Pick agentStarts well-spread across map quadrants, sitting on PLAIN (0)
        plain_cells = [c for c in range(n) if grid[c] == 0]
        if len(plain_cells) < spec["num_agents"] + spec["num_spots"] + 8:
            # Open up a few mountain cells to plain if needed
            m_cells = [c for c in range(n) if grid[c] == 2]
            rng.shuffle(m_cells)
            for c in m_cells[: (spec["num_agents"] + spec["num_spots"] + 16) - len(plain_cells)]:
                grid[c] = 0
            plain_cells = [c for c in range(n) if grid[c] == 0]

        # Find largest connected component (excluding Pond=3)
        best_comp = set()
        seen_all = set()
        for c in plain_cells:
            if c in seen_all:
                continue
            comp = bfs_reachable(w, h, grid, c)
            seen_all |= comp
            if len(comp) > len(best_comp):
                best_comp = comp

        comp_plains = [c for c in plain_cells if c in best_comp]
        if len(comp_plains) < spec["num_agents"] + spec["num_spots"]:
            continue

        # Select agentStarts using farthest-point sampling for realistic fleet spread
        agent_starts = [rng.choice(comp_plains)]
        while len(agent_starts) < spec["num_agents"]:
            best_c = None
            best_min_d = -1
            sample_pool = rng.sample(comp_plains, min(len(comp_plains), 80))
            for c in sample_pool:
                if c in agent_starts:
                    continue
                md = min(hex_dist(w, c, a) for a in agent_starts)
                if md > best_min_d:
                    best_min_d = md
                    best_c = c
            if best_c is None:
                break
            agent_starts.append(best_c)
        if len(agent_starts) < spec["num_agents"]:
            continue
        agent_starts.sort()

        # Select spots on PLAIN cells in the same connected component (distinct from each other;
        # avoid putting >1 spot on an agent start, keep reasonable spacing >= 2)
        avail_spots = [c for c in comp_plains if c not in agent_starts]
        rng.shuffle(avail_spots)
        chosen_spot_cells = []
        for c in avail_spots:
            if all(hex_dist(w, c, sc) >= 2 for sc in chosen_spot_cells):
                chosen_spot_cells.append(c)
                if len(chosen_spot_cells) == spec["num_spots"]:
                    break
        if len(chosen_spot_cells) < spec["num_spots"]:
            for c in avail_spots:
                if c not in chosen_spot_cells:
                    chosen_spot_cells.append(c)
                    if len(chosen_spot_cells) == spec["num_spots"]:
                        break
        if len(chosen_spot_cells) < spec["num_spots"]:
            continue
        chosen_spot_cells.sort()

        # Assign brands: every brand 0..num_brands-1 appears at least once,
        # extra spots create multi-spot chains (2..3 spots/brand) placed far apart.
        nb = spec["num_brands"]
        ns = spec["num_spots"]
        brand_list = list(range(nb))
        extras = []
        while len(brand_list) + len(extras) < ns:
            b = rng.randrange(nb)
            if brand_list.count(b) + extras.count(b) < 3:
                extras.append(b)
        all_brands = brand_list + extras
        rng.shuffle(all_brands)

        s_min, s_max = spec["stock_range"]
        spots = []
        for s_idx, (pos, br) in enumerate(zip(chosen_spot_cells, all_brands)):
            # Single-spot brands tend to have 1-3 stock; multi-spot brands 1-5
            st = rng.randint(s_min, s_max)
            spots.append({"brand": br, "pos": pos, "stocks": st})

        # Verify actual connectivity via BFS from every agentStart to every spot
        reach_ok = True
        reach_from_0 = bfs_reachable(w, h, grid, agent_starts[0])
        if not all(sc in reach_from_0 for sc in chosen_spot_cells) or not all(
            a in reach_from_0 for a in agent_starts
        ):
            reach_ok = False
        if not reach_ok:
            continue

        cells_2d = [grid[y * w : (y + 1) * w] for y in range(h)]
        day_steps = spec["day_steps"]
        day_seconds = [60] * len(day_steps)
        doc = {
            "problem": {
                "spots": spots,
                "agentStarts": agent_starts,
                "fuelLimits": spec["fuel_limit"],
                "daySteps": day_steps,
                "daySeconds": day_seconds,
                "busyThreshold": spec["busy"],
                "jammedThreshold": spec["jammed"],
                "width": w,
                "height": h,
                "cells": cells_2d,
            },
            "teams": [{"token": f"token-p{t}"} for t in range(num_teams)],
        }
        cnt = Counter(grid)
        meta = {
            "name": f"gen32_{idx:03d}",
            "archetype": spec["archetype"],
            "seed": seed,
            "width": w,
            "height": h,
            "agents": len(agent_starts),
            "spots": len(spots),
            "brands": nb,
            "total_stocks": sum(s["stocks"] for s in spots),
            "fuelLimits": spec["fuel_limit"],
            "days": len(day_steps),
            "daySteps": day_steps,
            "busyThreshold": spec["busy"],
            "jammedThreshold": spec["jammed"],
            "terrain_counts": {str(k): cnt.get(k, 0) for k in range(4)},
        }
        return doc, meta

    raise RuntimeError(f"Failed to generate valid connected map for idx={idx}, seed={seed}")


def main():
    ap = argparse.ArgumentParser(description="Generate Procon 2026 32x32 benchmark maps.")
    ap.add_argument("--count", type=int, default=80, help="Number of maps to generate (default: 80)")
    ap.add_argument("--out-dir", default="generated_maps", help="Output directory (default: generated_maps)")
    ap.add_argument("--seed", type=int, default=20261128, help="Base RNG seed")
    ap.add_argument("--width", type=int, default=32, help="Map width (default: 32)")
    ap.add_argument("--height", type=int, default=32, help="Map height (default: 32)")
    ap.add_argument("--teams", type=int, default=10, help="Number of teams in teams[] (default: 10)")
    args = ap.parse_args()

    os.makedirs(args.out_dir, exist_ok=True)
    manifest = []
    for i in range(args.count):
        s = args.seed + i * 7919
        doc, meta = generate_one_map(i + 1, s, w=args.width, h=args.height, num_teams=args.teams)
        out_path = os.path.join(args.out_dir, f"{meta['name']}.json")
        with open(out_path, "w", encoding="utf-8") as f:
            json.dump(doc, f, indent=2)
        manifest.append(meta)

    manifest_path = os.path.join(args.out_dir, "manifest.json")
    with open(manifest_path, "w", encoding="utf-8") as f:
        json.dump({"count": len(manifest), "maps": manifest}, f, indent=2)
    print(f"Generated {len(manifest)} {args.width}x{args.height} maps in {args.out_dir}/")


if __name__ == "__main__":
    main()
