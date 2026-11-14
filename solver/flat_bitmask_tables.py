"""
Flat 1D RAM lookup tables and 64-bit/arbitrary-int bitmask context for HEXUDON VRP/SA.
Designed with contiguous integer buffers for direct 1-to-1 portability to Rust.
"""
from __future__ import annotations

from dataclasses import dataclass
import heapq
import itertools
from typing import Dict, List, Optional, Set, Tuple

from core.agent import AgentState, AgentType
from core.coordinates import cell_id_to_xy, hex_distance
from core.map import GameMap
from core.terrain import RoadState, TerrainType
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
    fast: FlatModeMatrix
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

    # 2-day sliding-window TrafficTracker self-jamming virtual penalty on non-final days
    road_pen = [0] * num_cells
    if current_day < match_days:
        rem_factor = (match_days - current_day) / max(1, match_days - 1)
        eff_players = max(1, int(players))
        prev = prev_day_road_stays if (current_day > 1 and prev_day_road_stays) else {}
        for c in range(num_cells):
            if terrain[c] == TerrainType.ROAD:
                proj_flow = (prev.get(c, 0) + step_cost[c]) / eff_players
                if proj_flow >= jam_threshold:
                    road_pen[c] = int(round(3500.0 * rem_factor))
                elif proj_flow >= busy_threshold:
                    road_pen[c] = int(round(1200.0 * rem_factor))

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
    eco_mat = _run_node_apsp(
        num_cells,
        adj,
        step_cost,
        fuel_cost,
        road_pen,
        cell_spot_bit,
        cell_chain_bit,
        node_cells,
        fuel_weight_milli=2200,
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
        fast=fast_mat,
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


def allocate_step_weighted_roles(
    game_map: GameMap,
    agent_starting_cells: Dict[int, int],
    day_steps: Optional[List[int]] = None,
    fuel_limit: Optional[int] = None,
) -> Dict[int, AgentType]:
    """
    Allocates PATROL and REFUEL roles using exact 1-median / 2-median over terrain step costs
    instead of unweighted hex hop counts, preventing mountain-trapped tanker spawns.
    """
    num_agents = len(agent_starting_cells)
    if num_agents == 0:
        return {}

    num_refuels = determine_optimal_refuel_count(
        game_map.width, game_map.height, num_agents, day_steps=day_steps, fuel_limit=fuel_limit
    )
    if num_refuels == 0:
        return {aid: AgentType.PATROL for aid in agent_starting_cells}

    spots = list(game_map.spots.values())
    cx = game_map.width / 2.0
    cy = game_map.height / 2.0
    center_dist: Dict[int, float] = {}
    for aid, cid in agent_starting_cells.items():
        ax, ay = cell_id_to_xy(cid, game_map.width)
        center_dist[aid] = ((ax - cx) ** 2 + (ay - cy) ** 2) ** 0.5

    step_dists = {aid: _dijkstra_blended_steps(game_map, cid) for aid, cid in agent_starting_cells.items()} if spots else {}

    if num_refuels == 2 and spots and num_agents >= 2:
        best_pair = min(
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
        refuel_ids = set(best_pair)
    else:
        ranked = sorted(
            agent_starting_cells.keys(),
            key=lambda aid: (
                sum(step_dists[aid].get(sp.cell_id, 999999.0) for sp in spots) if spots else center_dist[aid],
                center_dist[aid],
                aid,
            ),
        )
        refuel_ids = set(ranked[: min(num_refuels, num_agents)])

    return {
        aid: (AgentType.REFUEL if aid in refuel_ids else AgentType.PATROL)
        for aid in agent_starting_cells
    }
