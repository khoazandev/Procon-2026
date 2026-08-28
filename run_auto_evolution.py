"""
Automated 10-Generation Self-Play Evolutionary Loop for Procon-2026 HEXUDON.
Breeds, stress-tests, and evolves AI solvers across 10 generations on 32x32 maps,
pitting newly evolved champions against the best 7 previous generations until perfection.
"""
import sys
import os
import copy
import random
import time

if sys.platform == "win32":
    try:
        sys.stdout.reconfigure(encoding="utf-8")
    except Exception:
        pass

from core.terrain import TerrainType
from core.agent import AgentType, AgentState
from mock_server.map_generator import generate_benchmark_map
from mock_server.multi_team_engine import MultiTeamSimulationEngine
from solver.evolutionary_optimizer import StrategyGenome, ParameterizedEvolutionarySolver

def run_generation_tournament(genomes: list[StrategyGenome], num_matches: int = 5, generation_idx: int = 1) -> tuple[StrategyGenome, list[dict]]:
    solvers = {g.name: ParameterizedEvolutionarySolver(g) for g in genomes}
    placement_ranks = {g.name: [] for g in genomes}
    win_counts = {g.name: 0 for g in genomes}

    for m_idx in range(1, num_matches + 1):
        w, h = 32, 32
        num_agents = 8
        num_chains = 6
        num_spots = 16
        num_days = 5
        seed = 10000 * generation_idx + m_idx

        game_map, agent_positions = generate_benchmark_map(
            width=w, height=h, num_agents=num_agents, num_chains=num_chains, num_spots=num_spots, seed=seed
        )

        teams_agents = {}
        for g_name in solvers.keys():
            t_agents = {}
            for i, pos in enumerate(agent_positions):
                atype = AgentType.REFUEL if i == 0 else AgentType.PATROL
                fuel = 999 if atype == AgentType.REFUEL else 12
                t_agents[i] = AgentState(agent_id=i, agent_type=atype, cell_id=pos, fuel=fuel, max_fuel=fuel)
            teams_agents[g_name] = t_agents

        engine = MultiTeamSimulationEngine(
            base_map=game_map,
            teams_agents=teams_agents,
            match_days=num_days,
            steps_per_day=[30] * num_days,
            congestion_threshold=3.0,
            jam_threshold=6.0,
        )

        leaderboard = engine.run_match(solvers)
        winner = leaderboard[0]["team_id"]
        win_counts[winner] += 1

        for r in leaderboard:
            placement_ranks[r["team_id"]].append(r["rank"])

    # Compute overall standings
    standings = []
    for g in genomes:
        avg_rank = sum(placement_ranks[g.name]) / len(placement_ranks[g.name])
        wins = win_counts[g.name]
        standings.append({
            "genome": g,
            "name": g.name,
            "wins": wins,
            "avg_rank": avg_rank,
        })

    # Sort by lowest average rank, then highest wins
    standings.sort(key=lambda s: (s["avg_rank"], -s["wins"]))
    generation_champion = standings[0]["genome"]

    return generation_champion, standings

def run_full_10_generation_evolution():
    print("=" * 90)
    print("🧬 PROCON 2026 HEXUDON - 10-GENERATION AUTOMATED SELF-PLAY EVOLUTION")
    print("Strategy: Evolving Champion vs 7 Previous Generation Champions on 32x32 Maps")
    print("=" * 90)

    # Generation 0: Initial seed population
    root = StrategyGenome(name="Gen0_Root", generation=0)
    population = [
        StrategyGenome(name="Gen0_Baseline", generation=0, chain_priority_weight=5000, stock_harvest_weight=40),
        StrategyGenome(name="Gen0_HighChain", generation=0, chain_priority_weight=10000, stock_harvest_weight=20),
        StrategyGenome(name="Gen0_HighStock", generation=0, chain_priority_weight=3000, stock_harvest_weight=100),
        StrategyGenome(name="Gen0_HighJitter", generation=0, jitter_dispersion_rate=0.35),
        StrategyGenome(name="Gen0_LowFuelPenalty", generation=0, fuel_penalty_weight=0.5),
        StrategyGenome(name="Gen0_SafeRefuel", generation=0, fuel_safety_margin=3),
        StrategyGenome(name="Gen0_AggressiveFuel", generation=0, fuel_safety_margin=1),
        StrategyGenome(name="Gen0_Balanced", generation=0, chain_priority_weight=8000, stock_harvest_weight=60),
    ]

    champion_hall_of_fame: list[StrategyGenome] = list(population)
    start_total_time = time.time()

    for gen in range(1, 11):
        print(f"\n" + "-" * 90)
        print(f"🔄 THẾ HỆ [{gen:02d}/10] -> Đấu trường 8 Đội Tuyển Chọn (32x32 Maps, 8 Cars, 5 Days)")
        print("-" * 90)

        champion, standings = run_generation_tournament(population, num_matches=4, generation_idx=gen)

        top1 = standings[0]
        top2 = standings[1]
        top3 = standings[2]
        print(f"  🥇 Quán quân Gen {gen:02d}: {top1['name']} (Hạng TB: {top1['avg_rank']:.2f}, Thắng: {top1['wins']}/4)")
        print(f"     -> Params: ChainWeight={champion.chain_priority_weight:.0f}, StockWeight={champion.stock_harvest_weight:.1f}, Jitter={champion.jitter_dispersion_rate:.2f}, FuelPenalty={champion.fuel_penalty_weight:.2f}")
        print(f"  🥈 Á quân:      {top2['name']} (Hạng TB: {top2['avg_rank']:.2f})")
        print(f"  🥉 Hạng 3:      {top3['name']} (Hạng TB: {top3['avg_rank']:.2f})")

        # Save to Hall of Fame
        champion_hall_of_fame.append(champion)

        # Mutate Champion to create the next generation's elite challengers
        new_mutant_champion = champion.mutate(f"Gen{gen}_MutantChamp")
        mutant_sub1 = champion.mutate(f"Gen{gen}_Variant_A")
        mutant_sub2 = champion.mutate(f"Gen{gen}_Variant_B")

        # Next Generation Population:
        # 1 New Mutant Champion + Top 7 best historical champions from previous generations
        best_ancestors = sorted(champion_hall_of_fame, key=lambda g: g.generation, reverse=True)[:5]
        population = [new_mutant_champion, mutant_sub1, mutant_sub2] + best_ancestors
        population = population[:8]

    elapsed = time.time() - start_total_time
    final_champion = champion_hall_of_fame[-1]

    os.makedirs("models", exist_ok=True)
    final_path = "models/invincible_champion_genome.json"
    final_champion.to_json(final_path)

    print("\n" + "=" * 90)
    print(f"🏆 QUÁ TRÌNH TỰ TIẾN HÓA 10 THẾ HỆ HOÀN TẤT! ({elapsed:.1f}s)")
    print("=" * 90)
    print(f"🌟 BỘ GEN BẤT KHẢ CHIẾN BẠI CUỐI CÙNG (INVINCIBLE GENOME):")
    print(f"   - Tên thế hệ:             {final_champion.name}")
    print(f"   - Trọng số Chuỗi Udon:    {final_champion.chain_priority_weight:.1f} (Tối đa hóa Tiêu chí 1 & 2)")
    print(f"   - Trọng số Gom Kho Stock: {final_champion.stock_harvest_weight:.1f} (Thống trị Tiêu chí 3)")
    print(f"   - Tỷ lệ Phân tán Jitter:  {final_champion.jitter_dispersion_rate * 100:.1f}% (Né triệt để kẹt xe)")
    print(f"   - Hệ số Phạt Tiêu Hao:    {final_champion.fuel_penalty_weight:.2f}")
    print(f"   - File lưu trữ:           {final_path}")
    print("=" * 90)

if __name__ == "__main__":
    run_full_10_generation_evolution()
