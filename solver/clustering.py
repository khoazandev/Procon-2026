from collections import defaultdict
from core.map import UdonSpot

def group_spots_by_chain(spots: dict[int, UdonSpot]) -> dict[int, list[UdonSpot]]:
    chains = defaultdict(list)
    for spot in spots.values():
        chains[spot.chain_id].append(spot)
    return dict(chains)

def partition_chains_across_days(chain_ids: list[int], num_days: int) -> list[list[int]]:
    if num_days <= 0:
        return [chain_ids]

    daily_schedule: list[list[int]] = [[] for _ in range(num_days)]
    
    # First pass: distribute every chain at least once across the days to guarantee 100% unique chains visited
    for i, chain_id in enumerate(chain_ids):
        day_idx = i % num_days
        daily_schedule[day_idx].append(chain_id)

    # Second pass: for days with fewer chains, replicate chains from other days to maximize daily diversity sum
    max_chains_per_day = (len(chain_ids) + num_days - 1) // num_days
    all_chains_set = set(chain_ids)
    for day_idx in range(num_days):
        current_day_set = set(daily_schedule[day_idx])
        remaining = list(all_chains_set - current_day_set)
        while len(daily_schedule[day_idx]) < max_chains_per_day and remaining:
            c = remaining.pop()
            daily_schedule[day_idx].append(c)

    return daily_schedule

def assign_daily_chains_to_patrols(day_chains: list[int], patrol_ids: list[int]) -> dict[int, list[int]]:
    if not patrol_ids:
        return {}

    assignment: dict[int, list[int]] = {pid: [] for pid in patrol_ids}
    num_patrols = len(patrol_ids)

    for i, chain_id in enumerate(day_chains):
        pid = patrol_ids[i % num_patrols]
        assignment[pid].append(chain_id)

    return assignment
