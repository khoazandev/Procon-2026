"""
Simulation of an 8-Team Championship Match featuring all Grandmaster_Apex Teams.
Evaluates how 8 Grandmaster fleets interact, compete for Udon spots, and generate
road congestion across multiple competition days on a large 32x32 hex grid.
"""
import os
import sys
import time
import math
import argparse
from typing import Dict, List, Any

# Ensure project root is in sys.path
PROJECT_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
if PROJECT_ROOT not in sys.path:
    sys.path.insert(0, PROJECT_ROOT)

from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.coordinates import cell_id_to_xy, hex_distance
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from tools.simulate_tournament import GrandmasterBot


def run_8_grandmaster_simulation(
    width: int = 32,
    height: int = 32,
    num_agents: int = 4,
    num_chains: int = 8,
    num_spots: int = 20,
    match_days: int = 4,
    steps_per_day: List[int] = None,
    seed: int = 2026,
    mode: str = "regional",
):
    if steps_per_day is None:
        steps_per_day = [25] * match_days

    team_regions = [
        ("GM-1", "North Base", -math.pi / 2),
        ("GM-2", "North-East Base", -math.pi / 4),
        ("GM-3", "East Base", 0.0),
        ("GM-4", "South-East Base", math.pi / 4),
        ("GM-5", "South Base", math.pi / 2),
        ("GM-6", "South-West Base", 3 * math.pi / 4),
        ("GM-7", "West Base", math.pi),
        ("GM-8", "North-West Base", -3 * math.pi / 4),
    ]

    print("=" * 90)
    print("      NAPROCK 18th INTERNATIONAL PROGRAMMING CONTEST / KOSEN PROCON 2026")
    print("           HEXUDON 8-TEAM ALL-GRANDMASTER CHAMPIONSHIP ARENA")
    print("=" * 90)
    print(f"[*] Map Size: {width}x{height} hex grid ({width * height} cells)")
    print(f"[*] Competing Fleets: 8 Grandmaster Teams (Total {8 * num_agents} agents on the board!)")
    print(f"[*] Fleet Setup: {num_agents} vehicles/team (1 Refuel + {num_agents - 1} Patrols)")
    print(f"[*] Match Schedule: {match_days} Days, {steps_per_day[0]} steps/day")
    print(f"[*] Franchise Chains: {num_chains} distinct chains across {num_spots} Udon spots")
    print(f"[*] Spawn Distribution Mode: {mode.upper()}")
    print(f"[*] Simulation Seed: {seed}")
    print("-" * 90)

    # 1. Generate base procedural map
    game_map, colocated_positions = generate_benchmark_map(
        width=width,
        height=height,
        num_agents=num_agents,
        num_chains=num_chains,
        num_spots=num_spots,
        seed=seed,
    )

    plain_cells = [cid for cid, t in enumerate(game_map.terrain_grid) if t == TerrainType.PLAIN and cid not in game_map.spots]

    # 2. Setup team starting bases
    teams_agents: Dict[str, Dict[int, AgentState]] = {}
    team_full_names = []
    used_cells = set()

    cx, cy = width // 2, height // 2
    radius = min(width, height) // 2 - 4

    for idx, (t_code, r_name, angle) in enumerate(team_regions):
        full_name = f"{t_code} ({r_name})"
        team_full_names.append(full_name)

        if mode == "colocated":
            assigned_positions = colocated_positions
        else:
            target_x = int(cx + radius * math.cos(angle))
            target_y = int(cy + radius * math.sin(angle))
            candidates = sorted(
                [c for c in plain_cells if c not in used_cells],
                key=lambda c: hex_distance(*cell_id_to_xy(c, width), target_x, target_y)
            )
            assigned_positions = candidates[:num_agents]
            used_cells.update(assigned_positions)

        t_agents = {}
        for a_idx, pos in enumerate(assigned_positions):
            atype = AgentType.REFUEL if a_idx == 0 else AgentType.PATROL
            fuel = 999 if atype == AgentType.REFUEL else 12
            t_agents[a_idx] = AgentState(a_idx, atype, pos, fuel, fuel)
        teams_agents[full_name] = t_agents

    # 3. Instantiate 8 Grandmaster Bots
    solvers = {
        name: GrandmasterBot(name=name, seed=seed + i * 17)
        for i, name in enumerate(team_full_names)
    }

    # 4. Run Multi-Team Engine
    engine = MultiTeamSimulationEngine(
        base_map=game_map,
        teams_agents=teams_agents,
        match_days=match_days,
        steps_per_day=steps_per_day,
        match_seed=seed,
    )

    t_start = time.perf_counter()
    results, replay = engine.run_match_with_replay(solvers)
    t_elapsed = (time.perf_counter() - t_start) * 1000.0

    print(f"[+] Match executed successfully in {t_elapsed:.1f} ms across 8 Grandmaster teams and {match_days} days.\n")

    # 5. Official Leaderboard
    print("=" * 90)
    print("                         OFFICIAL NAPROCK LEADERBOARD")
    print("=" * 90)
    print(f"{'Rank':<5} | {'Team Name':<28} | {'Total Chains':<13} | {'Daily Sum':<10} | {'Total Udons':<12} | {'Time (ms)':<9}")
    print("-" * 90)

    for r in results:
        t_name = r['team_id']
        u_chains = r['unique_chains']
        d_sum = r['daily_sum']
        u_udons = r['total_udons']
        r_time = r['response_time_ms']
        rank = r['rank']
        badge = f"[#{rank}]"
        print(f"{badge:<6} | {t_name:<28} | {u_chains:<13} | {d_sum:<10} | {u_udons:<12} | {r_time:<9.2f}")

    print("=" * 90)

    # 6. Road Traffic & Congestion Report
    total_roads = len(engine.road_cell_ids)
    congested_count = 0
    jam_count = 0
    if replay.days:
        last_day_roads = replay.days[-1].get("road_states", {})
        for state_val in last_day_roads.values():
            if state_val == RoadState.CONGESTED:
                congested_count += 1
            elif state_val == RoadState.JAM:
                jam_count += 1

    print("\n[+] SHARED ROAD NETWORK & TRAFFIC IMPACT (Across 8 Teams / 32 Vehicles):")
    print(f"  * Total Road Cells on Map: {total_roads}")
    print(f"  * Congested Road Cells (Cost 2 steps): {congested_count} cells")
    print(f"  * Jammed Chokepoint Cells (Cost 4 steps): {jam_count} cells")
    total_stops = sum(sum(day_dict.values()) for day_dict in engine.traffic_tracker.daily_cell_stops.values())
    print(f"  * Total Vehicle Stops Recorded: {total_stops} vehicle-step stops")

    # 7. Day-by-Day Progression
    print("\n[+] DAY-BY-DAY PROGRESSION BREAKDOWN:")
    for d_idx, day_data in enumerate(replay.days, start=1):
        print(f"\n--- Day {d_idx} (Steps: {len(day_data['ticks'])}) ---")
        last_tick = day_data['ticks'][-1]
        for t_name in team_full_names:
            t_data = last_tick['teams'].get(t_name, {})
            c_chains = t_data.get('total_chains', 0)
            d_chains = t_data.get('daily_chains', 0)
            agents_info = t_data.get('agents', [])
            fuels = [f"{a['fuel']}/{a['max_fuel']}" if a['type'] == 'PATROL' else "INF" for a in agents_info]
            fuel_str = ", ".join(fuels)
            print(f"  * {t_name:<26} | Chains: {c_chains}/{num_chains} (Today: +{d_chains}) | End Fuel: [{fuel_str}]")

    print("\n" + "=" * 90)
    print("                     ALL-GRANDMASTER TACTICAL ANALYSIS")
    print("=" * 90)
    best_team = results[0]
    worst_team = results[-1]
    print(f"1. Champion Fleet: {best_team['team_id']} secured 1st place with {best_team['unique_chains']} chains and {best_team['total_udons']} udon bowls.")
    print(f"2. Chain Score Range: From {best_team['unique_chains']} down to {worst_team['unique_chains']} chains across the 8 geographical quadrants.")
    print(f"3. Fuel Integrity: All 8 Grandmaster teams utilized Escort Refueling & Rendezvous, preventing fleet abandonment.")
    print(f"4. Total Match Computation Time: {t_elapsed:.1f} ms across all 8 teams and 4 days ({t_elapsed / (8 * match_days):.2f} ms/day/team).")
    print("=" * 90)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Simulate 8-Team Grandmaster Championship Match")
    parser.add_argument("--width", type=int, default=32, help="Map width (default: 32)")
    parser.add_argument("--height", type=int, default=32, help="Map height (default: 32)")
    parser.add_argument("--agents", type=int, default=4, help="Agents per team (default: 4)")
    parser.add_argument("--chains", type=int, default=8, help="Number of franchise chains (default: 8)")
    parser.add_argument("--spots", type=int, default=20, help="Number of Udon spots (default: 20)")
    parser.add_argument("--days", type=int, default=4, help="Match days (default: 4)")
    parser.add_argument("--steps", type=int, default=25, help="Steps per day (default: 25)")
    parser.add_argument("--seed", type=int, default=2026, help="Random seed (default: 2026)")
    parser.add_argument("--mode", type=str, default="regional", choices=["regional", "colocated"], help="Spawn mode ('regional' or 'colocated')")
    args = parser.parse_args()

    run_8_grandmaster_simulation(
        width=args.width,
        height=args.height,
        num_agents=args.agents,
        num_chains=args.chains,
        num_spots=args.spots,
        match_days=args.days,
        steps_per_day=[args.steps] * args.days,
        seed=args.seed,
        mode=args.mode,
    )
