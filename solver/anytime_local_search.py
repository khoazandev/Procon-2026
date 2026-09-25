"""
Phase 2 Anytime Local Search Engine for HEXUDON.
Exploits remaining idle CPU budget to optimize fleet VRP tours in-memory
via precomputed distance cache, 2-Opt edge swaps, unvisited spot insertions,
and cross-patrol load rebalancing with strict lexicographical monotonicity.
"""

from dataclasses import dataclass
from typing import Dict, List, Tuple, Set, Optional, Any
from core.map import GameMap
from solver.pathfinding import find_shortest_path_a_star


@dataclass(frozen=True)
class PathEntry:
    steps: int
    fuel: int
    path: List[int]


def precompute_distance_matrix(
    game_map: GameMap,
    nodes: List[int],
) -> Dict[Tuple[int, int], PathEntry]:
    """
    Precomputes all-pairs shortest paths and step/fuel costs between
    patrol starting cells and Udon spots (K <= 33 nodes).
    Uses Origin Cell Cost rule per NAPROCK specifications.
    """
    matrix: Dict[Tuple[int, int], PathEntry] = {}
    node_set = list(dict.fromkeys(nodes))  # preserve order, eliminate duplicates

    for u in node_set:
        matrix[(u, u)] = PathEntry(steps=0, fuel=0, path=[u])
        for v in node_set:
            if u == v:
                continue
            path = find_shortest_path_a_star(game_map, u, v)
            if path is not None:
                steps = sum(game_map.get_movement_cost(c).steps for c in path[:-1])
                fuel = sum(game_map.get_movement_cost(c).fuel for c in path[:-1])
                matrix[(u, v)] = PathEntry(steps=steps, fuel=fuel, path=path)
            else:
                matrix[(u, v)] = PathEntry(steps=999999, fuel=999999, path=[])

    return matrix
