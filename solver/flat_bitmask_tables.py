"""
Flat 1D RAM lookup tables and 64-bit/arbitrary-int bitmask context for HEXUDON VRP/SA.
Designed with contiguous integer buffers for direct 1-to-1 portability to Rust.
"""
from __future__ import annotations

from collections import deque
from dataclasses import dataclass
import heapq
import itertools
import time
from typing import Dict, List, Optional, Set, Tuple

from core.agent import AgentState, AgentType
from core.coordinates import cell_id_to_xy, hex_distance
from core.map import GameMap
from core.simulator import SimulationEngine, simulate_day
from core.terrain import RoadState, TerrainType
from core.traffic import TrafficTracker
from solver.fleet_role_allocator import determine_optimal_refuel_count

INF_COST: int = 999_999


@dataclass
class FlatModeMatrix:
    """Contiguous M x M flat tables indexed by `u * size + v`."""

    size: int
    steps: List[int]
    fuel: List[int]
    pass_spot_mask: List[int]
    pass_chain_mask: List[int]
    paths: List[Tuple[int, ...]]


@dataclass
class DayBitmaskContext:
    num_nodes: int
    node_cells: List[int]
    cell_to_node: Dict[int, int]
    spot_node_indices: List[int]
    hub_node_indices: List[int]
    spot_ids: List[int]
    spot_cells: List[int]
    spot_stocks: List[int]
    spot_chain_bits: List[int]
    num_spots: int
    num_chains: int
    all_chains_mask: int
    unseen_chains_mask: int
    identity_chain_map: bool
    all_stocks_abundant: bool
    node_own_spot_bit: List[int]
    node_own_chain_bit: List[int]
    nearest_spots: List[Tuple[int, ...]]
    fast: FlatModeMatrix
    bal: FlatModeMatrix
    eco: FlatModeMatrix
    tanker: FlatModeMatrix

    def chain_mask_from_spot_mask(self, spot_mask: int) -> int:
        if spot_mask == 0 or self.identity_chain_map:
            return spot_mask
        out = 0
        m = spot_mask
        bits = self.spot_chain_bits
        while m:
            lsb = m & -m
            out |= bits[lsb.bit_length() - 1]
            m ^= lsb
        return out

    def initial_standing_masks(self, game_map: GameMap, agent: AgentState, has_moves: bool = True) -> Tuple[int, int]:
        """Returns (spot_mask, chain_mask) collected at t=1 on agent.cell_id before leaving."""
        c = agent.cell_id
        sp = game_map.spots.get(c)
        if sp is None or sp.current_stock <= 0 or sp.spot_id in agent.daily_collected_spots:
            return 0, 0
        if has_moves and game_map.get_movement_cost(c).steps < 2:
            return 0, 0
        ni = self.cell_to_node.get(c, -1)
        if ni < 0:
            return 0, 0
        return self.node_own_spot_bit[ni], self.node_own_chain_bit[ni]


def _run_node_apsp(
    num_cells: int,
    adj: List[Tuple[int, ...]],
    step_cost: List[int],
    fuel_cost: List[int],
    road_pen: List[int],
    cell_spot_bit: List[int],
    cell_chain_bit: List[int],
    node_cells: List[int],
    fuel_weight_milli: int,
    zero_fuel: bool = False,
) -> FlatModeMatrix:
    m = len(node_cells)
    total = m * m
    out_steps = [INF_COST] * total
    out_fuel = [INF_COST] * total
    out_spot_mask = [0] * total
    out_chain_mask = [0] * total
    out_paths: List[Tuple[int, ...]] = [()] * total

    cell_to_nodes: Dict[int, List[int]] = {}
    for ni, c in enumerate(node_cells):
        cell_to_nodes.setdefault(c, []).append(ni)

    for u_idx, src in enumerate(node_cells):
        base = u_idx * m
        if step_cost[src] >= INF_COST:
            continue

        best_virt = [1_000_000_000] * num_cells
        best_steps = [INF_COST] * num_cells
        best_fuel = [INF_COST] * num_cells
        parent = [-1] * num_cells
        acc_spot = [0] * num_cells
        acc_chain = [0] * num_cells

        best_virt[src] = 0
        best_steps[src] = 0
        best_fuel[src] = 0
        pq: List[Tuple[int, int, int, int]] = [(0, 0, 0, src)]

        while pq:
            virt_u, st_u, fl_u, u = heapq.heappop(pq)
            if virt_u > best_virt[u]:
                continue
            if virt_u == best_virt[u] and (st_u > best_steps[u] or (st_u == best_steps[u] and fl_u > best_fuel[u])):
                continue

            s_add = step_cost[u]
            f_add = 0 if zero_fuel else fuel_cost[u]
            base_edge_virt = s_add * 1000 + f_add * fuel_weight_milli
            cur_sm = acc_spot[u]
            cur_cm = acc_chain[u]

            for v in adj[u]:
                ns = st_u + s_add
                nf = fl_u + f_add
                sb = cell_spot_bit[v]
                # Small -15 milli-step tie-break favors sweeping intermediate Udon spots for free
                nv = virt_u + base_edge_virt + road_pen[v] - (15 if sb else 0)
                if (
                    nv < best_virt[v]
                    or (nv == best_virt[v] and (ns < best_steps[v] or (ns == best_steps[v] and nf < best_fuel[v])))
                ):
                    best_virt[v] = nv
                    best_steps[v] = ns
                    best_fuel[v] = nf
                    parent[v] = u
                    acc_spot[v] = cur_sm | sb
                    acc_chain[v] = cur_cm | cell_chain_bit[v]
                    heapq.heappush(pq, (nv, ns, nf, v))

        for dst_cell, dst_indices in cell_to_nodes.items():
            if best_steps[dst_cell] >= INF_COST:
                continue
            if dst_cell == src:
                p_tuple = (src,)
                st_val, fl_val, sm_val, cm_val = 0, 0, 0, 0
            else:
                rev = [dst_cell]
                cur = dst_cell
                while cur != src:
                    cur = parent[cur]
                    if cur < 0:
                        break
                    rev.append(cur)
                if rev[-1] != src:
                    continue
                rev.reverse()
                p_tuple = tuple(rev)
                st_val = best_steps[dst_cell]
                fl_val = best_fuel[dst_cell]
                sm_val = acc_spot[dst_cell]
                cm_val = acc_chain[dst_cell]

            for v_idx in dst_indices:
                e = base + v_idx
                out_steps[e] = st_val
                out_fuel[e] = fl_val
                out_spot_mask[e] = sm_val
                out_chain_mask[e] = cm_val
                out_paths[e] = p_tuple

    return FlatModeMatrix(
        size=m,
        steps=out_steps,
        fuel=out_fuel,
        pass_spot_mask=out_spot_mask,
        pass_chain_mask=out_chain_mask,
        paths=out_paths,
    )


def build_day_bitmask_context(
    game_map: GameMap,
    agents: Dict[int, AgentState],
    all_collected_chains: Set[int],
    *,
    current_day: int = 1,
    match_days: int = 10,
    prev_day_road_stays: Optional[Dict[int, int]] = None,
    busy_threshold: float = 2.0,
    jam_threshold: float = 4.0,
    players: int = 2,
    max_plain_hubs: int = 8,
    extra_hub_cells: Optional[List[int]] = None,
    fast_eco_only: bool = False,
) -> DayBitmaskContext:
    w, h = game_map.width, game_map.height
    num_cells = w * h
    terrain = game_map.terrain_grid

    adj: List[Tuple[int, ...]] = [()] * num_cells
    step_cost = [INF_COST] * num_cells
    fuel_cost = [INF_COST] * num_cells
    for c in range(num_cells):
        if terrain[c] == TerrainType.POND:
            continue
        mc = game_map.get_movement_cost(c)
        step_cost[c] = mc.steps
        fuel_cost[c] = mc.fuel
        adj[c] = tuple(nb for nb in game_map.get_neighbors(c) if terrain[nb] != TerrainType.POND)

    # 2-day sliding-window TrafficTracker self-jamming virtual penalty on non-final days:
    # Calibrated so SMOOTH ROAD (1s) stays faster than PLAIN (2s), while CONGESTED ROAD (2s)
    # about to cross jam_threshold detours cleanly onto PLAIN (2s, 1f, 0 road stays).
    road_pen = [0] * num_cells
    if current_day < match_days:
        rem_factor = (match_days - current_day) / max(1, match_days - 1)
        eff_players = max(1, int(players))
        prev = prev_day_road_stays if (current_day > 1 and prev_day_road_stays) else {}
        for c in range(num_cells):
            if terrain[c] == TerrainType.ROAD:
                sc_c = step_cost[c]
                proj_flow = (prev.get(c, 0) + sc_c) / eff_players
                if proj_flow >= jam_threshold:
                    # Heavy enough on CONGESTED (2000+650 > PLAIN 2000), gentle enough on SMOOTH (1000+550 < 2000)
                    base_pen = 750.0 if sc_c >= 2 else 450.0
                    road_pen[c] = int(round(base_pen * rem_factor))
                elif proj_flow >= busy_threshold:
                    road_pen[c] = int(round(120.0 * rem_factor))

    # Active stocked spots sorted deterministically by spot_id
    stocked_spots = sorted(
        (sp for sp in game_map.spots.values() if sp.current_stock > 0),
        key=lambda sp: sp.spot_id,
    )
    num_spots = len(stocked_spots)

    # Assign chain bit indices; if every spot has a distinct chain_id, align bit positions 1-to-1
    distinct_chains_ordered: List[int] = []
    chain_to_bit_idx: Dict[int, int] = {}
    for sp in stocked_spots:
        if sp.chain_id not in chain_to_bit_idx:
            chain_to_bit_idx[sp.chain_id] = len(distinct_chains_ordered)
            distinct_chains_ordered.append(sp.chain_id)
    # Include any depleted spot chains so all_chains_mask reflects full map chain set if needed
    for sp in game_map.spots.values():
        if sp.chain_id not in chain_to_bit_idx:
            chain_to_bit_idx[sp.chain_id] = len(distinct_chains_ordered)
            distinct_chains_ordered.append(sp.chain_id)

    num_chains = len(distinct_chains_ordered)
    identity_chain_map = num_spots == num_chains and all(
        chain_to_bit_idx[stocked_spots[i].chain_id] == i for i in range(num_spots)
    )

    spot_ids: List[int] = []
    spot_cells: List[int] = []
    spot_stocks: List[int] = []
    spot_chain_bits: List[int] = []
    cell_spot_bit = [0] * num_cells
    cell_chain_bit = [0] * num_cells

    for bit_idx, sp in enumerate(stocked_spots):
        s_bit = 1 << bit_idx
        c_bit = 1 << chain_to_bit_idx[sp.chain_id]
        spot_ids.append(sp.spot_id)
        spot_cells.append(sp.cell_id)
        spot_stocks.append(sp.current_stock)
        spot_chain_bits.append(c_bit)
        cell_spot_bit[sp.cell_id] = s_bit
        cell_chain_bit[sp.cell_id] = c_bit

    active_chains_mask = 0
    for cb in spot_chain_bits:
        active_chains_mask |= cb
    unseen_chains_mask = 0
    for cid, b_idx in chain_to_bit_idx.items():
        if cid not in all_collected_chains:
            cb = 1 << b_idx
            if active_chains_mask & cb:
                unseen_chains_mask |= cb

    num_patrols = sum(1 for a in agents.values() if a.agent_type == AgentType.PATROL)
    all_stocks_abundant = bool(spot_stocks) and min(spot_stocks) >= max(1, num_patrols)

    # Select up to `max_plain_hubs` spatially diverse central PLAIN non-spot cells
    anchor_cells = spot_cells if spot_cells else [a.cell_id for a in agents.values()]
    anchor_coords = [cell_id_to_xy(c, w) for c in anchor_cells]
    spot_cell_set = set(game_map.spots.keys())
    plain_candidates: List[Tuple[int, int]] = []
    if max_plain_hubs > 0 and anchor_coords:
        stride = 2 if num_cells > 400 else 1
        for y in range(0, h, stride):
            for x in range(0, w, stride):
                cid = y * w + x
                if terrain[cid] != TerrainType.PLAIN or cid in spot_cell_set or not adj[cid]:
                    continue
                score = sum(abs(x - ax) + abs(y - ay) for ax, ay in anchor_coords)
                plain_candidates.append((score, cid))
        plain_candidates.sort()

    selected_plain_hubs: List[int] = []
    for _, cid in plain_candidates:
        if len(selected_plain_hubs) >= max_plain_hubs:
            break
        cx, cy = cell_id_to_xy(cid, w)
        if all(hex_distance(cx, cy, *cell_id_to_xy(prev_h, w)) >= 3 for prev_h in selected_plain_hubs):
            selected_plain_hubs.append(cid)

    # Build deduplicated node_cells: [agent starts..., stocked spots..., extra plain hubs...]
    node_cells: List[int] = []
    cell_to_node: Dict[int, int] = {}

    def _add_node(cid: int) -> int:
        existing = cell_to_node.get(cid, -1)
        if existing >= 0:
            return existing
        idx = len(node_cells)
        node_cells.append(cid)
        cell_to_node[cid] = idx
        return idx

    for aid in sorted(agents):
        _add_node(agents[aid].cell_id)
    spot_node_indices = [_add_node(c) for c in spot_cells]
    extra_hub_indices = [_add_node(c) for c in selected_plain_hubs]
    if extra_hub_cells:
        for ec in extra_hub_cells:
            if 0 <= ec < num_cells and terrain[ec] != TerrainType.POND:
                extra_hub_indices.append(_add_node(ec))

    # Rendezvous hubs are STRICTLY restricted to PLAIN cells (spots on PLAIN + central PLAIN cells)
    hub_set: List[int] = []
    seen_hub: Set[int] = set()
    for ni in spot_node_indices + extra_hub_indices:
        if terrain[node_cells[ni]] == TerrainType.PLAIN and ni not in seen_hub:
            seen_hub.add(ni)
            hub_set.append(ni)

    num_nodes = len(node_cells)
    node_own_spot_bit = [cell_spot_bit[c] for c in node_cells]
    node_own_chain_bit = [cell_chain_bit[c] for c in node_cells]

    fast_mat = _run_node_apsp(
        num_cells, adj, step_cost, fuel_cost, road_pen, cell_spot_bit, cell_chain_bit, node_cells, fuel_weight_milli=0
    )
    # Eco mode (1.15s/fuel): prefers PLAIN (2s+1.15=3.15) over SMOOTH ROAD (1s+2.30=3.30) when fuel is critical
    eco_mat = _run_node_apsp(
        num_cells,
        adj,
        step_cost,
        fuel_cost,
        road_pen,
        cell_spot_bit,
        cell_chain_bit,
        node_cells,
        fuel_weight_milli=1150,
    )
    if fast_eco_only:
        bal_mat = fast_mat
        tanker_mat = fast_mat
    else:
        # Balanced mode (0.35s/fuel): uses SMOOTH ROAD (1s+2*0.35=1.70 < PLAIN 2.35), skips CONGESTED ROAD (2.70 > 2.35)
        bal_mat = _run_node_apsp(
            num_cells,
            adj,
            step_cost,
            fuel_cost,
            road_pen,
            cell_spot_bit,
            cell_chain_bit,
            node_cells,
            fuel_weight_milli=350,
        )
        tanker_mat = _run_node_apsp(
            num_cells,
            adj,
            step_cost,
            fuel_cost,
            road_pen,
            cell_spot_bit,
            cell_chain_bit,
            node_cells,
            fuel_weight_milli=0,
            zero_fuel=True,
        )

    nearest_spots: List[Tuple[int, ...]] = []
    for u in range(num_nodes):
        base_u = u * num_nodes
        ordered_s = sorted(spot_node_indices, key=lambda s: fast_mat.steps[base_u + s])
        nearest_spots.append(tuple(ordered_s))

    return DayBitmaskContext(
        num_nodes=num_nodes,
        node_cells=node_cells,
        cell_to_node=cell_to_node,
        spot_node_indices=spot_node_indices,
        hub_node_indices=hub_set,
        spot_ids=spot_ids,
        spot_cells=spot_cells,
        spot_stocks=spot_stocks,
        spot_chain_bits=spot_chain_bits,
        num_spots=num_spots,
        num_chains=num_chains,
        all_chains_mask=active_chains_mask,
        unseen_chains_mask=unseen_chains_mask,
        identity_chain_map=identity_chain_map,
        all_stocks_abundant=all_stocks_abundant,
        node_own_spot_bit=node_own_spot_bit,
        node_own_chain_bit=node_own_chain_bit,
        nearest_spots=nearest_spots,
        fast=fast_mat,
        bal=bal_mat,
        eco=eco_mat,
        tanker=tanker_mat,
    )


def _dijkstra_blended_steps(game_map: GameMap, start_cell: int) -> Dict[int, float]:
    """
    Single-source Dijkstra from start_cell using expected match-wide tanker step cost:
    - PLAIN = 2.0 steps
    - MOUNTAIN = 3.0 steps
    - ROAD = 1.5 steps (blending Day 1 SMOOTH=1s with mid-match CONGESTED=2s)
    """
    terrain = game_map.terrain_grid
    if terrain[start_cell] == TerrainType.POND:
        return {}
    dist: Dict[int, float] = {start_cell: 0.0}
    pq: List[Tuple[float, int]] = [(0.0, start_cell)]
    while pq:
        d, u = heapq.heappop(pq)
        if d > dist.get(u, 1e18):
            continue
        t_u = terrain[u]
        if t_u == TerrainType.ROAD:
            w_step = 1.5
        elif t_u == TerrainType.MOUNTAIN:
            w_step = 3.0
        else:
            w_step = 2.0
        nd = d + w_step
        for nb in game_map.get_neighbors(u):
            if terrain[nb] != TerrainType.POND and nd < dist.get(nb, 1e18):
                dist[nb] = nd
                heapq.heappush(pq, (nd, nb))
    return dist


def compute_cell_shortest_path(
    game_map: GameMap,
    src: int,
    dst: int,
    *,
    zero_fuel: bool = False,
    avoid_roads: bool = False,
) -> Tuple[int, int, int, Tuple[int, ...]]:
    """
    Exact cell-to-cell shortest path returning `(steps, fuel, road_stays, path_cells)`.
    When `avoid_roads=True`, strongly prefers PLAIN over ROAD when step slack allows,
    minimizing road congestion for upcoming days.
    """
    if src == dst:
        return 0, 0, 0, (src,)
    terrain = game_map.terrain_grid
    if terrain[src] == TerrainType.POND or terrain[dst] == TerrainType.POND:
        return INF_COST, INF_COST, 0, ()

    n = game_map.width * game_map.height
    best = [10**18] * n
    parent = [-1] * n
    steps_arr = [INF_COST] * n
    fuel_arr = [INF_COST] * n
    rstays_arr = [0] * n

    best[src] = 0
    steps_arr[src] = 0
    fuel_arr[src] = 0
    pq: List[Tuple[int, int]] = [(0, src)]

    while pq:
        d, u = heapq.heappop(pq)
        if d > best[u]:
            continue
        if u == dst:
            break
        mc = game_map.get_movement_cost(u)
        sc = mc.steps
        fc = 0 if zero_fuel else mc.fuel
        ns = steps_arr[u] + sc
        nf = fuel_arr[u] + fc
        for v in game_map.get_neighbors(u):
            if terrain[v] == TerrainType.POND:
                continue
            v_is_road = terrain[v] == TerrainType.ROAD
            # Arrival at v records 1 stay; leaving v later (if v != dst) records (v_steps - 1) additional stays
            add_rs = 0
            if v_is_road:
                v_steps = game_map.get_movement_cost(v).steps if v != dst else 1
                add_rs = v_steps
            nrs = rstays_arr[u] + add_rs
            if avoid_roads:
                # Prefer 0 road stays primary (up to ~2.2x step trade-off), then steps, then fuel
                ew = sc * 1000 + fc * 350 + (add_rs * 1650 if v_is_road else 0)
            else:
                ew = sc * 1000 + fc * 10 + (add_rs * 3 if v_is_road else 0)
            nd = d + ew
            if nd < best[v]:
                best[v] = nd
                parent[v] = u
                steps_arr[v] = ns
                fuel_arr[v] = nf
                rstays_arr[v] = nrs
                heapq.heappush(pq, (nd, v))

    if steps_arr[dst] >= INF_COST:
        return INF_COST, INF_COST, 0, ()

    rev = [dst]
    cur = dst
    while cur != src:
        cur = parent[cur]
        if cur < 0:
            return INF_COST, INF_COST, 0, ()
        rev.append(cur)
    rev.reverse()
    return steps_arr[dst], fuel_arr[dst], rstays_arr[dst], tuple(rev)


def _bfs_hops_map(game_map: GameMap, start_cell: int) -> Dict[int, int]:
    terrain = game_map.terrain_grid
    if terrain[start_cell] == TerrainType.POND:
        return {}
    dist: Dict[int, int] = {start_cell: 0}
    q = deque([start_cell])
    while q:
        u = q.popleft()
        nd = dist[u] + 1
        for nb in game_map.get_neighbors(u):
            if terrain[nb] != TerrainType.POND and nb not in dist:
                dist[nb] = nd
                q.append(nb)
    return dist


def allocate_step_weighted_roles(
    game_map: GameMap,
    agent_starting_cells: Dict[int, int],
    day_steps: Optional[List[int]] = None,
    fuel_limit: Optional[int] = None,
    *,
    players: int = 4,
    busy: float = 8.0,
    jammed: float = 16.0,
    rollout: bool = True,
    rollout_budget_sec: float = 0.85,
) -> Dict[int, AgentType]:
    """
    Allocates PATROL and REFUEL roles using multi-candidate native match rollout (with exact
    `players` 2-day TrafficTracker physics) when `fast_core` is available, falling back cleanly
    to exact 1-median / 2-median over terrain step costs.
    """
    num_agents = len(agent_starting_cells)
    if num_agents == 0:
        return {}

    spots = list(game_map.spots.values())
    cx = game_map.width / 2.0
    cy = game_map.height / 2.0
    center_dist: Dict[int, float] = {}
    for aid, cid in agent_starting_cells.items():
        ax, ay = cell_id_to_xy(cid, game_map.width)
        center_dist[aid] = ((ax - cx) ** 2 + (ay - cy) ** 2) ** 0.5

    step_dists = {aid: _dijkstra_blended_steps(game_map, cid) for aid, cid in agent_starting_cells.items()} if spots else {}

    ranked_step = sorted(
        agent_starting_cells.keys(),
        key=lambda aid: (
            sum(step_dists[aid].get(sp.cell_id, 999999.0) for sp in spots) if spots else center_dist[aid],
            center_dist[aid],
            aid,
        ),
    )

    best_pair_step: Optional[Tuple[int, int]] = None
    if spots and num_agents >= 2:
        best_pair_step = min(
            itertools.combinations(sorted(agent_starting_cells), 2),
            key=lambda pair: (
                sum(
                    min(step_dists[pair[0]].get(sp.cell_id, 999999.0), step_dists[pair[1]].get(sp.cell_id, 999999.0))
                    for sp in spots
                ),
                center_dist[pair[0]] + center_dist[pair[1]],
                pair[0],
                pair[1],
            ),
        )

    if (
        rollout
        and day_steps
        and fuel_limit is not None
        and fuel_limit < 2 * sum(day_steps)
        and len(spots) >= 8
        and num_agents >= 3
        and rollout_budget_sec > 0.05
    ):
        try:
            from solver.rust_v2_bridge import get_rust_v2_engine

            eng = get_rust_v2_engine()
            if eng is None:
                from fast_core.bridge import get_winner_engine

                eng = get_winner_engine()
            if eng is not None:
                bfs_dists = {aid: _bfs_hops_map(game_map, cid) for aid, cid in agent_starting_cells.items()}
                ranked_bfs = sorted(
                    agent_starting_cells.keys(),
                    key=lambda aid: (
                        sum(bfs_dists[aid].get(sp.cell_id, 999999) for sp in spots),
                        center_dist[aid],
                        aid,
                    ),
                )

                cand_tanker_sets: List[Tuple[int, ...]] = []

                def _push_cand(t_set: Tuple[int, ...]) -> None:
                    norm = tuple(sorted(t_set))
                    if norm not in cand_tanker_sets:
                        cand_tanker_sets.append(norm)

                total_steps = sum(day_steps)
                # Only test unambiguous top 1-medians (step-weighted vs BFS) + 2-median / 0-tanker!
                _push_cand((ranked_step[0],))
                _push_cand((ranked_bfs[0],))

                if num_agents >= 5 and total_steps > 1.80 * fuel_limit and best_pair_step is not None:
                    _push_cand(best_pair_step)
                if total_steps <= 2.05 * fuel_limit:
                    _push_cand(())

                if len(cand_tanker_sets) == 1:
                    only_tk = set(cand_tanker_sets[0])
                    return {
                        aid: (AgentType.REFUEL if aid in only_tk else AgentType.PATROL)
                        for aid in sorted(agent_starting_cells)
                    }

                n_days = len(day_steps)
                eff_players = max(1, int(players))
                per_day_ms = max(78.0, min(105.0, (rollout_budget_sec * 1150.0) / max(1, len(cand_tanker_sets) * n_days)))
                deadline = time.perf_counter() + max(0.30, rollout_budget_sec * 1.65)
                road_cells = {c for c, t in enumerate(game_map.terrain_grid) if t == TerrainType.ROAD}
                has_v2 = hasattr(eng, "solve_day_v2")

                best_key: Optional[Tuple[int, int, int, int]] = None
                best_roles: Optional[Dict[int, AgentType]] = None

                for idx_c, tk_tuple in enumerate(cand_tanker_sets):
                    if time.perf_counter() >= deadline and best_roles is not None:
                        break
                    tk_set = set(tk_tuple)
                    cand_roles = {
                        aid: (AgentType.REFUEL if aid in tk_set else AgentType.PATROL)
                        for aid in sorted(agent_starting_cells)
                    }
                    gm_copy = GameMap(
                        width=game_map.width,
                        height=game_map.height,
                        terrain_grid=list(game_map.terrain_grid),
                        spots={
                            cid: type(sp)(sp.spot_id, sp.cell_id, sp.chain_id, sp.max_stock, sp.max_stock)
                            for cid, sp in game_map.spots.items()
                        },
                        road_states={},
                    )
                    ag_copy = {
                        aid: AgentState(
                            agent_id=aid,
                            agent_type=cand_roles[aid],
                            cell_id=agent_starting_cells[aid],
                            fuel=fuel_limit,
                            max_fuel=fuel_limit,
                        )
                        for aid in sorted(agent_starting_cells)
                    }
                    sim = SimulationEngine(gm_copy, ag_copy, n_days, list(day_steps))
                    tracker = TrafficTracker(busy, jammed)
                    prev_road_stays: Dict[int, int] = {}
                    ok_all = True
                    for d in range(1, n_days + 1):
                        if has_v2:
                            plan, _ = eng.solve_day_v2(
                                gm_copy,
                                sim.agents,
                                day_steps[d - 1],
                                d,
                                n_days,
                                day_steps[d:],
                                all_collected_chains=sim.all_collected_chains,
                                prev_road_stays=prev_road_stays if d >= 2 else None,
                                busy_threshold=busy,
                                jam_threshold=jammed,
                                players=eff_players,
                                time_budget_ms=per_day_ms,
                                seed=313 + idx_c * 29 + d,
                                num_threads=8,
                            )
                        else:
                            plan, _ = eng.solve_day(
                                gm_copy,
                                sim.agents,
                                day_steps[d - 1],
                                d,
                                n_days,
                                day_steps[d:],
                                all_collected_chains=sim.all_collected_chains,
                                time_budget_ms=per_day_ms,
                                seed=313 + idx_c * 29 + d,
                                num_threads=8,
                            )
                        res = simulate_day(gm_copy, sim.agents, plan, day_steps[d - 1], strict=True)
                        if not res.valid:
                            ok_all = False
                            break
                        cur_road_stays: Dict[int, int] = {}
                        for cid, cnt in res.stays.items():
                            if cid in road_cells and cnt:
                                tracker.record_stop(d, cid, cnt)
                                cur_road_stays[cid] = cnt
                        prev_road_stays = cur_road_stays
                        sim.apply_day_result(res)
                        if d < n_days:
                            sim.advance_day()
                            gm_copy.road_states = tracker.compute_road_states(d + 1, road_cells, eff_players)
                    if not ok_all:
                        continue
                    ms = sim.calculate_scores()
                    key = (ms.unique_chains_total, ms.daily_unique_chains_sum, ms.total_udons, -len(tk_tuple))
                    if best_key is None or key > best_key:
                        best_key = key
                        best_roles = cand_roles
                if best_roles is not None:
                    return best_roles
        except Exception:
            pass

    num_refuels = determine_optimal_refuel_count(
        game_map.width, game_map.height, num_agents, day_steps=day_steps, fuel_limit=fuel_limit
    )
    if num_refuels == 0:
        return {aid: AgentType.PATROL for aid in agent_starting_cells}

    if num_refuels == 2 and best_pair_step is not None:
        refuel_ids = set(best_pair_step)
    else:
        refuel_ids = set(ranked_step[: min(num_refuels, num_agents)])

    return {
        aid: (AgentType.REFUEL if aid in refuel_ids else AgentType.PATROL)
        for aid in agent_starting_cells
    }
