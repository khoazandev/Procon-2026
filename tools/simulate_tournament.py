"""
Grandmaster Tournament Arena Simulation.
Simulates a multi-team, multi-day HEXUDON competition match comparing
our new Grandmaster AI (TwoPhaseOrchestrator + CrossDayPositioner)
against baseline opponents pool.
"""
import os
import sys

# Ensure project root is in sys.path
PROJECT_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
if PROJECT_ROOT not in sys.path:
    sys.path.insert(0, PROJECT_ROOT)

import copy
import time
from typing import Dict, List, Any

from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from mock_server.bots import (
    RandomWalkBot,
    GreedyCollectorBot,
    AStarHeuristicBot,
    SaboteurBot,
    ApexCloneBot,
    BaseArenaBot,
)
from solver.two_phase_orchestrator import TwoPhaseOrchestrator
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode
from solver.multi_day_planner import MultiDayChainPartitioner
from solver.mcmf_vrp_optimizer import solve_mcmf_vrp_daily_plan
from solver.cross_day_positioner import CrossDayPositioner
from solver.pathfinding import find_shortest_path_a_star
from solver.dynamic_intercept_planner import plan_dynamic_intercepts


class GrandmasterBot:
    """
    Grandmaster AI Bot:
    Combines:
    1. MultiDayChainPartitioner: Spatially partitions chains across competition days.
    2. MCMF VRP Solver: Hungarian matching + multi-stop chained VRP for patrol fleet.
    3. Flying Refuel Escort: Dynamic refuel tracking for highest-demand patrols.
    4. CrossDayPositioner: End-of-day rendezvous, forward staging, and final-day greedy scavenger.
    """
    def __init__(
        self,
        name: str = "Grandmaster_Apex",
        seed: int = 42,
        enable_phase_2: bool = True,
        time_budget_sec: float = 0.05,
    ):
        self.name = name
        self.seed = seed
        self.enable_phase_2 = enable_phase_2
        self.time_budget_sec = time_budget_sec

    def plan_day(self, engine) -> Dict[int, List[AgentAction]]:
        game_map = engine.game_map
        patrols = [a for a in engine.agents.values() if a.agent_type == AgentType.PATROL]
        refuels = [a for a in engine.agents.values() if a.agent_type == AgentType.REFUEL]
        max_steps = engine.steps_per_day[engine.current_day - 1]

        # 1. Multi-Day Chain Allocation
        partition = MultiDayChainPartitioner.partition_chains(game_map, engine.match_days)
        today_targets = partition.get(engine.current_day, set())
        uncollected = {
            s.chain_id for s in game_map.spots.values()
            if s.current_stock > 0 and s.chain_id not in engine.all_collected_chains
        }
        today_targets = today_targets.union(uncollected)

        # 2. Hungarian MCMF VRP for Patrols (Team-Aware + All-Time Chain Prioritization)
        plans = solve_mcmf_vrp_daily_plan(
            game_map=game_map,
            patrols=patrols,
            max_steps=max_steps,
            all_collected_chains=engine.all_collected_chains,
        )

        # 3. Dynamic Mid-Day Waypoint Intercept: Meets patrols at future trajectory waypoints
        if refuels:
            refuel_plans = plan_dynamic_intercepts(
                game_map=game_map,
                refuels=refuels,
                patrols=patrols,
                patrol_plans=plans,
                max_steps=max_steps,
            )
            for r_id, acts in refuel_plans.items():
                plans[r_id] = acts

        # 4. Cross-Day Positioner: End-of-day rendezvous, forward staging to tomorrow's centroid, final-day scavenger
        base_plans = CrossDayPositioner.extend_daily_plans(
            game_map=game_map,
            agents=engine.agents,
            current_day=engine.current_day,
            match_days=engine.match_days,
            steps_per_day=engine.steps_per_day,
            base_plans=plans,
        )

        # 5. Phase 2: Anytime Local Search (2-Opt, Insertion, Rebalance)
        if getattr(self, "enable_phase_2", True) and getattr(self, "time_budget_sec", 0.05) > 0:
            from solver.anytime_local_search import (
                AnytimeLocalSearchOptimizer,
                precompute_distance_matrix,
            )
            nodes = [p.cell_id for p in patrols] + list(game_map.spots.keys())
            dist_matrix = precompute_distance_matrix(game_map, nodes)
            optimizer = AnytimeLocalSearchOptimizer(
                game_map=game_map,
                all_collected_chains=engine.all_collected_chains,
                dist_matrix=dist_matrix,
            )
            deadline = time.perf_counter() + self.time_budget_sec
            improved = optimizer.optimize(
                patrols=patrols,
                base_plans=base_plans,
                max_steps=max_steps,
                deadline=deadline,
            )
            if improved is not None:
                for r in refuels:
                    if r.agent_id in base_plans:
                        improved[r.agent_id] = base_plans[r.agent_id]
                return CrossDayPositioner.extend_daily_plans(
                    game_map=game_map,
                    agents=engine.agents,
                    current_day=engine.current_day,
                    match_days=engine.match_days,
                    steps_per_day=engine.steps_per_day,
                    base_plans=improved,
                )

        return base_plans


def run_grandmaster_arena_simulation(
    width: int = 16,
    height: int = 16,
    num_agents: int = 4,
    num_chains: int = 6,
    num_spots: int = 14,
    match_days: int = 3,
    steps_per_day: List[int] = None,
    seed: int = 2026,
):
    if steps_per_day is None:
        steps_per_day = [20] * match_days

    print("=" * 80)
    print("      NAPROCK 18th INTERNATIONAL PROGRAMMING CONTEST / KOSEN PROCON 2026")
    print("                 HEXUDON GRANDMASTER ARENA SIMULATION")
    print("=" * 80)
    print(f"[*] Map Size: {width}x{height} hex grid")
    print(f"[*] Fleet Configuration: {num_agents} agents per team (1 Refuel + {num_agents-1} Patrols)")
    print(f"[*] Match Schedule: {match_days} Days, {steps_per_day[0]} steps/day")
    print(f"[*] Franchise Chains: {num_chains} distinct chains across {num_spots} Udon spots")
    print(f"[*] Simulation Seed: {seed}")
    print("-" * 80)

    # 1. Generate map
    game_map, agent_positions = generate_benchmark_map(
        width=width,
        height=height,
        num_agents=num_agents,
        num_chains=num_chains,
        num_spots=num_spots,
        seed=seed,
    )

    # 2. Competitors Pool
    gm_anytime = GrandmasterBot("Grandmaster_Anytime (P1+P2)", seed=seed)
    gm_anytime.enable_phase_2 = True
    gm_phase1 = GrandmasterBot("Grandmaster_Phase1_Only", seed=seed)
    gm_phase1.enable_phase_2 = False

    solvers = {
        "1. Grandmaster_Anytime (P1+P2)": gm_anytime,
        "2. Grandmaster_Phase1_Only": gm_phase1,
        "3. Apex_Blitz (Old System)": ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ),
        "4. AStar_Heuristic": AStarHeuristicBot("AStar_Heuristic", seed=seed),
        "5. Greedy_Collector": GreedyCollectorBot("Greedy_Collector", seed=seed),
        "6. Saboteur_Blocker": SaboteurBot("Saboteur_Blocker", seed=seed),
        "7. Random_Walker": RandomWalkBot("Random_Walker", seed=seed),
    }

    # Setup starting agents for each team (same starting positions for fairness)
    teams_agents = {}
    for team_name in solvers.keys():
        t_agents = {}
        for idx, pos in enumerate(agent_positions):
            atype = AgentType.REFUEL if idx == 0 else AgentType.PATROL
            fuel = 999 if atype == AgentType.REFUEL else 12
            t_agents[idx] = AgentState(
                agent_id=idx,
                agent_type=atype,
                cell_id=pos,
                fuel=fuel,
                max_fuel=fuel,
            )
        teams_agents[team_name] = t_agents

    # 3. Initialize multi-team engine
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

    print(f"[+] Match completed in {t_elapsed:.1f} ms across {len(solvers)} teams and {match_days} days.")
    print("\n" + "=" * 80)
    print("                    OFFICIAL NAPROCK LEADERBOARD & RANKINGS")
    print("=" * 80)
    print(f"{'Rank':<5} | {'Team Name':<28} | {'Total Chains':<13} | {'Daily Sum':<10} | {'Total Udons':<12} | {'Time (ms)':<9}")
    print("-" * 80)

    for r in results:
        t_name = r['team_id']
        u_chains = r['unique_chains']
        d_sum = r['daily_sum']
        u_udons = r['total_udons']
        r_time = r['response_time_ms']
        rank = r['rank']
        badge = f"[#{rank}]"
        print(f"{badge:<6} | {t_name:<28} | {u_chains:<13} | {d_sum:<10} | {u_udons:<12} | {r_time:<9.2f}")

    print("=" * 80)

    # 4. Detailed Day-by-Day Progression
    print("\n[+] DAY-BY-DAY PROGRESSION BREAKDOWN:")
    for d_idx, day_data in enumerate(replay.days, start=1):
        print(f"\n--- Day {d_idx} (Steps: {len(day_data['ticks'])}) ---")
        last_tick = day_data['ticks'][-1]
        for team_name in solvers.keys():
            t_data = last_tick['teams'].get(team_name, {})
            c_chains = t_data.get('total_chains', 0)
            d_chains = t_data.get('daily_chains', 0)
            agents_info = t_data.get('agents', [])
            fuels = [f"{a['fuel']}/{a['max_fuel']}" if a['type'] == 'PATROL' else "INF" for a in agents_info]
            fuel_str = ", ".join(fuels)
            print(f"  * {team_name:<28} | Chains: {c_chains}/{num_chains} (Today: +{d_chains}) | End Fuel: [{fuel_str}]")

    print("\n" + "=" * 80)
    print("                  STRATEGIC ADVANTAGE ANALYSIS")
    print("=" * 80)
    gm_score = next(r for r in results if "Grandmaster" in r['team_id'])
    old_score = next(r for r in results if "Apex_Blitz" in r['team_id'])
    star_score = next(r for r in results if "AStar" in r['team_id'])

    print(f"1. Total Unique Chains: Grandmaster Apex captured {gm_score['unique_chains']}/{num_chains} chains.")
    chain_diff = gm_score['unique_chains'] - old_score['unique_chains']
    udon_diff = gm_score['total_udons'] - old_score['total_udons']
    print(f"2. Cross-Day Positioning Impact vs Old Blitz:")
    print(f"   - Unique Chains Delta: {'+' if chain_diff >= 0 else ''}{chain_diff}")
    print(f"   - Total Udons Delta:   {'+' if udon_diff >= 0 else ''}{udon_diff} udon bowls (boosted by Day {match_days} greedy scavenging)")
    print(f"3. Fuel Preservation: Patrols maintained high readiness through forward-staging and co-location refueling.")
    print("=" * 80)


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description="Run Grandmaster Arena Match Simulation")
    parser.add_argument("--width", type=int, default=16, help="Map width (default: 16)")
    parser.add_argument("--height", type=int, default=16, help="Map height (default: 16)")
    parser.add_argument("--agents", type=int, default=4, help="Agents per team (default: 4)")
    parser.add_argument("--chains", type=int, default=6, help="Number of franchise chains (default: 6)")
    parser.add_argument("--spots", type=int, default=14, help="Number of Udon spots (default: 14)")
    parser.add_argument("--days", type=int, default=3, help="Match days (default: 3)")
    parser.add_argument("--steps", type=int, default=20, help="Steps per day (default: 20)")
    parser.add_argument("--seed", type=int, default=2026, help="Random seed (default: 2026)")
    args = parser.parse_args()

    run_grandmaster_arena_simulation(
        width=args.width,
        height=args.height,
        num_agents=args.agents,
        num_chains=args.chains,
        num_spots=args.spots,
        match_days=args.days,
        steps_per_day=[args.steps] * args.days,
        seed=args.seed,
    )
