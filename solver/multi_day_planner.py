"""
Multi-Day Chain Partitioner.
Spatially partitions distinct franchise chains across D competition days.
"""
from typing import Dict, Set, List
from core.map import GameMap, cell_id_to_xy, get_distance_cube


class MultiDayChainPartitioner:
    @staticmethod
    def partition_chains(game_map: GameMap, match_days: int) -> Dict[int, Set[int]]:
        """
        Partitions all available franchise chains across match_days.
        Sorts chains by distance from map center to balance travel accessibility,
        distributing chains evenly so each day has roughly len(chains) / match_days targets.
        """
        if match_days <= 0:
            match_days = 1

        chains_to_spots: Dict[int, List[int]] = {}
        for spot in game_map.spots.values():
            chains_to_spots.setdefault(spot.chain_id, []).append(spot.cell_id)

        distinct_chains = list(chains_to_spots.keys())
        if not distinct_chains:
            return {d: set() for d in range(1, match_days + 1)}

        center_x = game_map.width // 2
        center_y = game_map.height // 2

        # Sort chains by minimum distance of any of its spots to map center
        def chain_center_distance(chain_id: int) -> float:
            cells = chains_to_spots[chain_id]
            dists = []
            for cid in cells:
                cx, cy = cell_id_to_xy(cid, game_map.width)
                dists.append(get_distance_cube(cx, cy, center_x, center_y))
            return min(dists) if dists else 999.0

        sorted_chains = sorted(distinct_chains, key=chain_center_distance)

        # Distribute into match_days bins
        partition: Dict[int, Set[int]] = {d: set() for d in range(1, match_days + 1)}
        for idx, chain_id in enumerate(sorted_chains):
            day_idx = (idx % match_days) + 1
            partition[day_idx].add(chain_id)

        return partition
