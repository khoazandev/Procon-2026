"""
Bi-Level Tanker-Schedule Portfolio & Bitmask Two-Leg Simulated Annealing Solver.

Outer Layer: Generates diverse 1..3-stop tanker schedules (mid-day intercepts + multi-patrol EOD
hub convergence on PLAIN/UdonSpot cells) so 1 tanker sustains 2..4 patrols per day.
Inner Layer: Allocation-free 8-operator Simulated Annealing over flat 1D RAM tables and integer
bitmasks, exploiting zero-cost pre-refuel fuel for aggressive Udon harvesting.
"""
from __future__ import annotations

import atexit
from concurrent.futures import ProcessPoolExecutor
from dataclasses import dataclass
import math
import random
import time
from typing import Dict, List, Optional, Sequence, Set, Tuple

from client import ProconClient
from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.coordinates import cell_id_to_xy
from core.map import GameMap
from core.match_cache import PreFlightValidator
from core.simulator import DayResult, SimulationEngine, pad_plan, simulate_day
from core.terrain import TerrainType
from solver.flat_bitmask_tables import (
    DayBitmaskContext,
    FlatModeMatrix,
    INF_COST,
    build_day_bitmask_context,
)


class PatrolTourKind:
    UNASSISTED = 0
    EOD_HUB = 1
    MID_SPLIT = 2


@dataclass
class TankerStop:
    hub_node: int
    sync_step: int


@dataclass
class PatrolAssignment:
    agent_id: int
    kind: int
    mid_hub_node: int = -1
    mid_step: int = 0
    eod_hub_node: int = -1


@dataclass
class TankerSchedule:
    name: str
    tanker_stops: Dict[int, List[TankerStop]]
    patrol_assignments: Dict[int, PatrolAssignment]


def _choose_leg_matrix(
    ctx: DayBitmaskContext,
    start_node: int,
    fixed_end_node: int,
    step_budget: int,
    fuel_budget: int,
    free_fuel_after: bool,
    is_final_day: bool,
) -> FlatModeMatrix:
    m = ctx.num_nodes
    if free_fuel_after or is_final_day:
        if fixed_end_node >= 0:
            fast_f = ctx.fast.fuel[start_node * m + fixed_end_node]
            # Use fast road/spot paths when patrol has generous fuel headroom above direct transit
            if fast_f < INF_COST and fuel_budget >= fast_f + max(8, step_budget // 2):
                return ctx.fast
            return ctx.eco
        if fuel_budget >= max(14, int(step_budget * 1.25)):
            return ctx.fast
        return ctx.eco
    if fuel_budget >= step_budget * 2:
        return ctx.fast
    return ctx.eco


def _score_hub_density(ctx: DayBitmaskContext, hub_node: int, radius_steps: int = 16) -> int:
    m = ctx.num_nodes
    base = hub_node * m
    f_steps = ctx.fast.steps
    score = 25 if ctx.node_own_spot_bit[hub_node] else 0
    for s_node in ctx.spot_node_indices:
        d = f_steps[base + s_node]
        if d <= radius_steps:
            score += 10 + ((18 if (ctx.node_own_chain_bit[s_node] & ctx.unseen_chains_mask) else 0))
    return score


def _build_regional_schedules_for_tanker(
    ctx: DayBitmaskContext,
    game_map: GameMap,
    tanker: AgentState,
    patrols: List[AgentState],
    day_steps: int,
    is_final_day: bool,
) -> List[Tuple[str, List[TankerStop], Dict[int, PatrolAssignment]]]:
    """Builds diverse single-tanker stop lists + patrol assignments for its regional patrol cluster."""
    m = ctx.num_nodes
    r_node = ctx.cell_to_node[tanker.cell_id]
    p_nodes = {p.agent_id: ctx.cell_to_node[p.cell_id] for p in patrols}
    t_steps = ctx.tanker.steps
    eco_steps = ctx.eco.steps
    eco_fuel = ctx.eco.fuel

    hub_density = {h: _score_hub_density(ctx, h) for h in ctx.hub_node_indices}

    def candidate_hubs_for(p: AgentState) -> List[int]:
        pn = p_nodes[p.agent_id]
        hubs = list(ctx.hub_node_indices)
        # Allow immobilized patrol's own start node even if on MOUNTAIN/ROAD
        if pn not in hubs and p.fuel < game_map.get_movement_cost(p.cell_id).fuel:
            hubs.append(pn)
        return hubs

    # Sort patrols by urgency: lowest fuel first, then closest to dense spots
    patrols_urgent = sorted(
        patrols,
        key=lambda p: (
            p.fuel,
            -max((hub_density.get(h, 0) for h in ctx.hub_node_indices if eco_fuel[p_nodes[p.agent_id] * m + h] <= p.fuel), default=0),
            p.agent_id,
        ),
    )

    out: List[Tuple[str, List[TankerStop], Dict[int, PatrolAssignment]]] = []

    def all_unassisted() -> Dict[int, PatrolAssignment]:
        return {p.agent_id: PatrolAssignment(p.agent_id, PatrolTourKind.UNASSISTED) for p in patrols}

    if not patrols or day_steps < 6:
        out.append(("unassisted", [], all_unassisted()))
        return out

    def pick_mid_stop(
        target_p: AgentState,
        from_node: int,
        from_step: int,
        latest_step: int,
        slack_bias: int,
    ) -> Optional[Tuple[int, int]]:
        pn = p_nodes[target_p.agent_id]
        best_key = None
        best_pair = None
        for h in candidate_hubs_for(target_p):
            rt = t_steps[from_node * m + h]
            ps = eco_steps[pn * m + h]
            pf = eco_fuel[pn * m + h]
            if rt >= INF_COST or ps >= INF_COST or pf > target_p.fuel:
                continue
            earliest = max(from_step + rt, ps)
            if earliest > latest_step or earliest < 1:
                continue
            # Give healthy/moderate patrols pre-refuel harvest room; rescue starving patrols quickly
            surplus_f = max(0, target_p.fuel - pf)
            desired_p_window = ps + min(slack_bias, surplus_f * 2)
            sync_t = min(latest_step, max(earliest, desired_p_window))
            wait_waste = abs((from_step + rt) - ps)
            val = hub_density.get(h, 5) * 4 - rt * 2 - pf * 2 - wait_waste
            if best_key is None or val > best_key:
                best_key = val
                best_pair = (h, sync_t)
        return best_pair

    def pick_eod_hub(
        from_node: int,
        from_step: int,
        cand_patrols: List[AgentState],
        desired_count: int,
    ) -> Optional[Tuple[int, List[AgentState]]]:
        if not cand_patrols or desired_count <= 0:
            return None
        rem_t = day_steps - from_step
        if rem_t < 0:
            return None
        best_key = None
        best_res = None
        # Prefer stocked UdonSpot PLAIN hubs for EOD convergence (+udons today & t=1 tomorrow!)
        for h in ctx.hub_node_indices:
            rt = t_steps[from_node * m + h]
            if rt > rem_t:
                continue
            reachable: List[Tuple[int, int, AgentState]] = []
            for p in cand_patrols:
                pn = p_nodes[p.agent_id]
                ps = eco_steps[pn * m + h]
                pf = eco_fuel[pn * m + h]
                if ps <= day_steps and pf <= p.fuel:
                    reachable.append((p.fuel, ps, p))
            if not reachable:
                continue
            reachable.sort(key=lambda x: (x[0], x[1], x[2].agent_id))
            chosen = [x[2] for x in reachable[:desired_count]]
            is_spot = 1 if ctx.node_own_spot_bit[h] else 0
            fuel_saved = sum(max(0, p.max_fuel - p.fuel) for p in chosen)
            key = (len(chosen), is_spot, hub_density.get(h, 0) * 3 + fuel_saved - rt)
            if best_key is None or key > best_key:
                best_key = key
                best_res = (h, chosen)
        return best_res

    if is_final_day:
        # Final day: no EOD hubs needed; test unassisted sprint + 1..2 mid-day pit-stops
        out.append(("final_sprint", [], all_unassisted()))
        p0 = patrols_urgent[0]
        if p0.fuel < int(day_steps * 1.4):
            ms1 = pick_mid_stop(p0, r_node, 0, max(2, int(day_steps * 0.62)), slack_bias=10)
            if ms1 is not None:
                h1, t1 = ms1
                asg = all_unassisted()
                asg[p0.agent_id] = PatrolAssignment(p0.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=h1, mid_step=t1)
                stops = [TankerStop(h1, t1)]
                if len(patrols_urgent) >= 2 and day_steps >= 44 and patrols_urgent[1].fuel < int(day_steps * 1.3):
                    p1 = patrols_urgent[1]
                    ms2 = pick_mid_stop(p1, h1, t1, max(t1 + 4, int(day_steps * 0.82)), slack_bias=14)
                    if ms2 is not None:
                        h2, t2 = ms2
                        asg[p1.agent_id] = PatrolAssignment(
                            p1.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=h2, mid_step=t2
                        )
                        stops.append(TankerStop(h2, t2))
                out.append(("final_mid_pitstop", stops, asg))
        return out

    # Non-final days: build complementary multi-refuel schedules
    p0 = patrols_urgent[0]
    mid_cap_1 = max(4, min(day_steps - 10, int(day_steps * 0.50)))

    # Schedule 1: Urgent Mid-Day Intercept + up to 2 EOD Hub Patrols (3 refuels/day!)
    ms1 = pick_mid_stop(p0, r_node, 0, mid_cap_1, slack_bias=12)
    if ms1 is not None:
        h1, t1 = ms1
        others = [p for p in patrols_urgent if p.agent_id != p0.agent_id]
        # Leave at least 1 healthy patrol free for outer corners when P >= 3
        max_eod = max(1, min(2, len(others) - (1 if len(patrols) >= 4 else 0)))
        eod_res = pick_eod_hub(h1, t1, others, desired_count=max_eod)
        asg1 = all_unassisted()
        asg1[p0.agent_id] = PatrolAssignment(p0.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=h1, mid_step=t1)
        stops1 = [TankerStop(h1, t1)]
        if eod_res is not None:
            h_eod, chosen_eod = eod_res
            stops1.append(TankerStop(h_eod, day_steps))
            for ep in chosen_eod:
                asg1[ep.agent_id] = PatrolAssignment(ep.agent_id, PatrolTourKind.EOD_HUB, eod_hub_node=h_eod)
        out.append(("S1_mid_plus_2eod", stops1, asg1))

        # Schedule 3: Mid-Day Intercept + 1 EOD Hub (leaves more corner hunters free on tight-step days)
        if eod_res is not None and len(eod_res[1]) >= 2:
            h_eod_1, chosen_1 = pick_eod_hub(h1, t1, others, desired_count=1) or (eod_res[0], eod_res[1][:1])
            asg3 = all_unassisted()
            asg3[p0.agent_id] = PatrolAssignment(p0.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=h1, mid_step=t1)
            for ep in chosen_1:
                asg3[ep.agent_id] = PatrolAssignment(ep.agent_id, PatrolTourKind.EOD_HUB, eod_hub_node=h_eod_1)
            out.append(("S3_mid_plus_1eod", [TankerStop(h1, t1), TankerStop(h_eod_1, day_steps)], asg3))

    # Schedule 2: Triple Shuttle (2 Mid-Day Stops + EOD Hub = 3..4 refuels/day!) when day_steps >= 54
    if len(patrols_urgent) >= 3 and day_steps >= 54:
        t1_cap = max(4, int(day_steps * 0.38))
        ms_a = pick_mid_stop(p0, r_node, 0, t1_cap, slack_bias=8)
        if ms_a is not None:
            ha, ta = ms_a
            p1 = patrols_urgent[1]
            t2_cap = max(ta + 4, min(day_steps - 8, int(day_steps * 0.72)))
            ms_b = pick_mid_stop(p1, ha, ta, t2_cap, slack_bias=16)
            if ms_b is not None:
                hb, tb = ms_b
                rem_ps = [p for p in patrols_urgent if p.agent_id not in (p0.agent_id, p1.agent_id)]
                eod_c = pick_eod_hub(hb, tb, rem_ps, desired_count=min(2, len(rem_ps)))
                asg2 = all_unassisted()
                asg2[p0.agent_id] = PatrolAssignment(p0.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=ha, mid_step=ta)
                asg2[p1.agent_id] = PatrolAssignment(p1.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=hb, mid_step=tb)
                stops2 = [TankerStop(ha, ta), TankerStop(hb, tb)]
                if eod_c is not None:
                    hc, chosen_c = eod_c
                    stops2.append(TankerStop(hc, day_steps))
                    for ep in chosen_c:
                        asg2[ep.agent_id] = PatrolAssignment(ep.agent_id, PatrolTourKind.EOD_HUB, eod_hub_node=hc)
                out.append(("S2_triple_shuttle", stops2, asg2))

    # Schedule 4: Alt Mid-Day Target (p1 instead of p0) + EOD Hub
    if len(patrols_urgent) >= 2:
        p_alt = patrols_urgent[1]
        ms_alt = pick_mid_stop(p_alt, r_node, 0, mid_cap_1, slack_bias=14)
        if ms_alt is not None:
            h_alt, t_alt = ms_alt
            others_alt = [p for p in patrols_urgent if p.agent_id != p_alt.agent_id]
            eod_alt = pick_eod_hub(h_alt, t_alt, others_alt, desired_count=min(2, len(others_alt)))
            asg_alt = all_unassisted()
            asg_alt[p_alt.agent_id] = PatrolAssignment(
                p_alt.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=h_alt, mid_step=t_alt
            )
            stops_alt = [TankerStop(h_alt, t_alt)]
            if eod_alt is not None:
                he, ce = eod_alt
                stops_alt.append(TankerStop(he, day_steps))
                for ep in ce:
                    asg_alt[ep.agent_id] = PatrolAssignment(ep.agent_id, PatrolTourKind.EOD_HUB, eod_hub_node=he)
            out.append(("S4_alt_mid_eod", stops_alt, asg_alt))

    # Schedule 5: Pure Multi-Patrol EOD Convergence (2..3 patrols sweep full day on free fuel -> EOD hub)
    eod_only_cnt = min(3 if len(patrols) >= 4 else len(patrols), max(1, len(patrols) - (1 if len(patrols) >= 4 else 0)))
    eod_pure = pick_eod_hub(r_node, 0, patrols_urgent, desired_count=eod_only_cnt)
    if eod_pure is not None:
        hp, cp = eod_pure
        asg_p = all_unassisted()
        for ep in cp:
            asg_p[ep.agent_id] = PatrolAssignment(ep.agent_id, PatrolTourKind.EOD_HUB, eod_hub_node=hp)
        out.append(("S5_pure_multi_eod", [TankerStop(hp, day_steps)], asg_p))

    if not out:
        out.append(("fallback_unassisted", [], all_unassisted()))

    return out


def generate_tanker_schedules(
    ctx: DayBitmaskContext,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    day_steps: int,
    is_final_day: bool,
) -> List[TankerSchedule]:
    patrols = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    refuels = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.REFUEL]

    if not refuels or not patrols:
        return [
            TankerSchedule(
                name="no_tanker",
                tanker_stops={r.agent_id: [] for r in refuels},
                patrol_assignments={
                    p.agent_id: PatrolAssignment(p.agent_id, PatrolTourKind.UNASSISTED) for p in patrols
                },
            )
        ]

    if len(refuels) == 1:
        r = refuels[0]
        reg = _build_regional_schedules_for_tanker(ctx, game_map, r, patrols, day_steps, is_final_day)
        seen_sigs: Set[Tuple[Tuple[int, int, int, int, int], ...]] = set()
        schedules: List[TankerSchedule] = []
        for name, stops, asg in reg:
            sig = tuple(
                (aid, a.kind, a.mid_hub_node, a.mid_step, a.eod_hub_node)
                for aid, a in sorted(asg.items())
            )
            if sig not in seen_sigs:
                seen_sigs.add(sig)
                schedules.append(TankerSchedule(name=name, tanker_stops={r.agent_id: stops}, patrol_assignments=asg))
        return schedules[:5]

    # Multi-tanker (e.g. 2 tankers on 7..8-agent JP maps): partition patrols into nearest step Voronoi clusters
    m = ctx.num_nodes
    clusters: Dict[int, List[AgentState]] = {r.agent_id: [] for r in refuels}
    for p in patrols:
        pn = ctx.cell_to_node[p.cell_id]
        best_r = min(
            refuels,
            key=lambda r: (ctx.tanker.steps[ctx.cell_to_node[r.cell_id] * m + pn], len(clusters[r.agent_id]), r.agent_id),
        )
        clusters[best_r.agent_id].append(p)

    per_r = {
        r.agent_id: _build_regional_schedules_for_tanker(ctx, game_map, r, clusters[r.agent_id], day_steps, is_final_day)
        for r in refuels
    }
    max_len = max(len(v) for v in per_r.values())
    schedules = []
    seen_sigs = set()
    for idx in range(min(5, max_len)):
        t_stops: Dict[int, List[TankerStop]] = {}
        p_asg: Dict[int, PatrolAssignment] = {}
        names: List[str] = []
        for r in refuels:
            cand_list = per_r[r.agent_id]
            nm, st, asg = cand_list[min(idx, len(cand_list) - 1)]
            names.append(nm)
            t_stops[r.agent_id] = st
            p_asg.update(asg)
        sig = tuple((aid, a.kind, a.mid_hub_node, a.mid_step, a.eod_hub_node) for aid, a in sorted(p_asg.items()))
        if sig not in seen_sigs:
            seen_sigs.add(sig)
            schedules.append(TankerSchedule(name="+".join(names), tanker_stops=t_stops, patrol_assignments=p_asg))
    return schedules


def _eval_leg(mat: FlatModeMatrix, nodes: List[int]) -> Tuple[int, int, int, int]:
    """Returns (steps, fuel, spot_mask, chain_mask) for a leg node list; (INF_COST, INF_COST, 0, 0) if invalid."""
    n = len(nodes)
    if n <= 1:
        return 0, 0, 0, 0
    size = mat.size
    st_arr = mat.steps
    fl_arr = mat.fuel
    sm_arr = mat.pass_spot_mask
    cm_arr = mat.pass_chain_mask
    tot_s = 0
    tot_f = 0
    sm = 0
    cm = 0
    prev = nodes[0]
    for i in range(1, n):
        cur = nodes[i]
        e = prev * size + cur
        s = st_arr[e]
        if s >= INF_COST:
            return INF_COST, INF_COST, 0, 0
        tot_s += s
        tot_f += fl_arr[e]
        sm |= sm_arr[e]
        cm |= cm_arr[e]
        prev = cur
    return tot_s, tot_f, sm, cm


def _compute_fuel_thresholds(max_fuel: int, has_tankers: bool, current_day: int, match_days: int) -> Tuple[int, int]:
    if current_day >= match_days:
        return 0, 0
    rem_days = match_days - current_day
    scale = min(1.0, 0.55 + 0.12 * rem_days)
    if has_tankers:
        crit = max(12, int(round(max_fuel * 0.24 * scale)))
        healthy = max(crit + 8, int(round(max_fuel * 0.48 * scale)))
    else:
        crit = max(8, int(round(max_fuel * 0.18 * scale)))
        healthy = max(crit + 6, int(round(max_fuel * 0.38 * scale)))
    return crit, healthy


def run_two_leg_bitmask_sa(
    ctx: DayBitmaskContext,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    schedule: TankerSchedule,
    day_steps: int,
    current_day: int,
    match_days: int,
    deadline: float,
    seed: int,
) -> Tuple[Dict[int, Tuple[List[int], List[int], FlatModeMatrix, FlatModeMatrix]], int]:
    """
    Optimizes (leg1, leg2) node-index tours for all patrols under `schedule`.
    Returns ({agent_id: (leg1, leg2, leg1_mat, leg2_mat)}, best_score).
    """
    rng = random.Random(seed)
    is_final_day = current_day >= match_days
    has_tankers = any(a.agent_type == AgentType.REFUEL for a in agents.values())
    patrols = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    P = len(patrols)
    if P == 0:
        return {}, 0

    max_fuel = patrols[0].max_fuel
    crit_floor, healthy_target = _compute_fuel_thresholds(max_fuel, has_tankers, current_day, match_days)

    # Build per-patrol leg specs
    leg1_list: List[List[int]] = []
    leg2_list: List[List[int]] = []
    leg1_fixed_end: List[bool] = []
    leg2_fixed_end: List[bool] = []
    has_leg2: List[bool] = []
    leg1_step_cap: List[int] = []
    leg1_fuel_cap: List[int] = []
    leg2_step_cap: List[int] = []
    leg2_fuel_cap: List[int] = []
    leg1_mat_list: List[FlatModeMatrix] = []
    leg2_mat_list: List[FlatModeMatrix] = []
    eod_refueled: List[bool] = []
    init_spot_move: List[int] = []
    init_chain_move: List[int] = []
    init_spot_idle: List[int] = []
    init_chain_idle: List[int] = []
    forbid_spot_mask: List[int] = []

    spot_id_to_bit = {sid: (1 << i) for i, sid in enumerate(ctx.spot_ids)}

    for p in patrols:
        asg = schedule.patrol_assignments[p.agent_id]
        sn = ctx.cell_to_node[p.cell_id]
        sm_mv, cm_mv = ctx.initial_standing_masks(game_map, p, has_moves=True)
        sm_id, cm_id = ctx.initial_standing_masks(game_map, p, has_moves=False)
        init_spot_move.append(sm_mv)
        init_chain_move.append(cm_mv)
        init_spot_idle.append(sm_id)
        init_chain_idle.append(cm_id)
        fb = 0
        for sid in p.daily_collected_spots:
            fb |= spot_id_to_bit.get(sid, 0)
        forbid_spot_mask.append(fb)

        if asg.kind == PatrolTourKind.MID_SPLIT:
            l1_mat = _choose_leg_matrix(ctx, sn, asg.mid_hub_node, asg.mid_step, p.fuel, True, is_final_day)
            rem_s = max(0, day_steps - asg.mid_step)
            eod_h = asg.eod_hub_node
            l2_mat = _choose_leg_matrix(ctx, asg.mid_hub_node, eod_h, rem_s, p.max_fuel, eod_h >= 0, is_final_day)
            leg1_list.append([sn, asg.mid_hub_node])
            leg2_list.append([asg.mid_hub_node, eod_h] if eod_h >= 0 else [asg.mid_hub_node])
            leg1_fixed_end.append(True)
            leg2_fixed_end.append(eod_h >= 0)
            has_leg2.append(True)
            leg1_step_cap.append(asg.mid_step)
            leg1_fuel_cap.append(p.fuel)
            leg2_step_cap.append(rem_s)
            leg2_fuel_cap.append(p.max_fuel)
            leg1_mat_list.append(l1_mat)
            leg2_mat_list.append(l2_mat)
            eod_refueled.append(eod_h >= 0)
        elif asg.kind == PatrolTourKind.EOD_HUB:
            l1_mat = _choose_leg_matrix(ctx, sn, asg.eod_hub_node, day_steps, p.fuel, True, is_final_day)
            leg1_list.append([sn, asg.eod_hub_node])
            leg2_list.append([])
            leg1_fixed_end.append(True)
            leg2_fixed_end.append(False)
            has_leg2.append(False)
            leg1_step_cap.append(day_steps)
            leg1_fuel_cap.append(p.fuel)
            leg2_step_cap.append(0)
            leg2_fuel_cap.append(0)
            leg1_mat_list.append(l1_mat)
            leg2_mat_list.append(ctx.eco)
            eod_refueled.append(True)
        else:
            l1_mat = _choose_leg_matrix(ctx, sn, -1, day_steps, p.fuel, False, is_final_day)
            leg1_list.append([sn])
            leg2_list.append([])
            leg1_fixed_end.append(False)
            leg2_fixed_end.append(False)
            has_leg2.append(False)
            leg1_step_cap.append(day_steps)
            leg1_fuel_cap.append(p.fuel)
            leg2_step_cap.append(0)
            leg2_fuel_cap.append(0)
            leg1_mat_list.append(l1_mat)
            leg2_mat_list.append(ctx.eco)
            eod_refueled.append(False)

    # Cached per-patrol evaluated metrics
    l1_steps = [0] * P
    l1_fuel = [0] * P
    l1_sm = [0] * P
    l1_cm = [0] * P
    l2_steps = [0] * P
    l2_fuel = [0] * P
    l2_sm = [0] * P
    l2_cm = [0] * P

    for pi in range(P):
        s1, f1, sm1, cm1 = _eval_leg(leg1_mat_list[pi], leg1_list[pi])
        l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = s1, f1, sm1, cm1
        if has_leg2[pi]:
            s2, f2, sm2, cm2 = _eval_leg(leg2_mat_list[pi], leg2_list[pi])
            l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = s2, f2, sm2, cm2

    unseen_mask = ctx.unseen_chains_mask
    abundant = ctx.all_stocks_abundant and all(fb == 0 for fb in forbid_spot_mask)
    spot_stocks = ctx.spot_stocks
    identity_chain = ctx.identity_chain_map
    node_own_chain_bit = ctx.node_own_chain_bit

    def compute_score() -> int:
        team_cm = 0
        tot_udons = 0
        crit_def = 0
        safe_f = 0
        min_ef = max_fuel
        parked_cm = 0
        tot_s = 0
        p_masks = [0] * P if not abundant else None

        for pi in range(P):
            s1 = l1_steps[pi]
            f1 = l1_fuel[pi]
            if s1 > leg1_step_cap[pi] or f1 > leg1_fuel_cap[pi]:
                return -10**18
            if has_leg2[pi]:
                s2 = l2_steps[pi]
                f2 = l2_fuel[pi]
                if s2 > leg2_step_cap[pi] or f2 > leg2_fuel_cap[pi]:
                    return -10**18
                moved1 = s1 > 0
                ism = init_spot_move[pi] if moved1 else init_spot_idle[pi]
                icm = init_chain_move[pi] if moved1 else init_chain_idle[pi]
                psm = (ism | l1_sm[pi] | l2_sm[pi]) & ~forbid_spot_mask[pi]
                pcm = ctx.chain_mask_from_spot_mask(psm) if forbid_spot_mask[pi] else (icm | l1_cm[pi] | l2_cm[pi])
                ef = max_fuel if eod_refueled[pi] else (max_fuel - f2)
                last_n = leg2_list[pi][-1]
                tot_s += s1 + s2
            else:
                moved1 = s1 > 0
                ism = init_spot_move[pi] if moved1 else init_spot_idle[pi]
                icm = init_chain_move[pi] if moved1 else init_chain_idle[pi]
                psm = (ism | l1_sm[pi]) & ~forbid_spot_mask[pi]
                pcm = ctx.chain_mask_from_spot_mask(psm) if forbid_spot_mask[pi] else (icm | l1_cm[pi])
                ef = max_fuel if eod_refueled[pi] else (leg1_fuel_cap[pi] - f1)
                last_n = leg1_list[pi][-1]
                tot_s += s1

            team_cm |= pcm
            if abundant:
                tot_udons += psm.bit_count()
            else:
                p_masks[pi] = psm  # type: ignore[index]

            if not is_final_day:
                if ef < crit_floor:
                    crit_def += crit_floor - ef
                safe_f += ef if ef < healthy_target else healthy_target
                if ef < min_ef:
                    min_ef = ef
                parked_cm |= node_own_chain_bit[last_n]

        if not abundant and p_masks is not None:
            # Bitwise overlap sum capped by spot_stocks[b]
            union_m = 0
            for m_val in p_masks:
                union_m |= m_val
            m_iter = union_m
            while m_iter:
                lsb = m_iter & -m_iter
                b_idx = lsb.bit_length() - 1
                cnt = 0
                for m_val in p_masks:
                    if m_val & lsb:
                        cnt += 1
                st_cap = spot_stocks[b_idx]
                tot_udons += cnt if cnt <= st_cap else st_cap
                m_iter ^= lsb

        new_all = (team_cm & unseen_mask).bit_count()
        daily_c = team_cm.bit_count()
        if is_final_day:
            return new_all * 10_000_000_000 + daily_c * 100_000_000 + tot_udons * 100_000 - tot_s * 5
        return (
            new_all * 10_000_000_000
            + daily_c * 100_000_000
            - crit_def * 2_500_000
            + tot_udons * 100_000
            + parked_cm.bit_count() * 8_000
            + (safe_f + min_ef) * 1_800
            - tot_s * 5
        )

    cur_score = compute_score()
    spot_nodes = ctx.spot_node_indices
    if not spot_nodes or cur_score < -10**17:
        return (
            {
                patrols[pi].agent_id: (leg1_list[pi][:], leg2_list[pi][:], leg1_mat_list[pi], leg2_mat_list[pi])
                for pi in range(P)
            },
            cur_score,
        )

    # --- Constructive Seed (Phase A: missing chains, Phase B: high-value Udon packing) ---
    for _pass in range(len(spot_nodes) * 2):
        if time.perf_counter() >= deadline:
            break
        best_gain = 0
        best_ins: Optional[Tuple[int, int, int, int, int, int, int, int, int]] = None
        # Sample spot candidates (all spots when <= 36)
        cand_spots = spot_nodes if len(spot_nodes) <= 36 else rng.sample(spot_nodes, 32)
        for pi in range(P):
            for leg_id in (1, 2):
                if leg_id == 2 and not has_leg2[pi]:
                    continue
                nodes = leg1_list[pi] if leg_id == 1 else leg2_list[pi]
                fixed_end = leg1_fixed_end[pi] if leg_id == 1 else leg2_fixed_end[pi]
                mat = leg1_mat_list[pi] if leg_id == 1 else leg2_mat_list[pi]
                s_cap = leg1_step_cap[pi] if leg_id == 1 else leg2_step_cap[pi]
                f_cap = leg1_fuel_cap[pi] if leg_id == 1 else leg2_fuel_cap[pi]
                hi_pos = len(nodes) if not fixed_end else len(nodes)
                lo_pos = 1
                max_pos = len(nodes) - 1 if fixed_end else len(nodes)
                cur_psm = (l1_sm[pi] | l2_sm[pi])
                for sn_cand in cand_spots:
                    if cur_psm & ctx.node_own_spot_bit[sn_cand]:
                        continue
                    for pos in range(lo_pos, max_pos + 1):
                        trial = nodes[:pos] + [sn_cand] + nodes[pos:]
                        ns, nf, nsm, ncm = _eval_leg(mat, trial)
                        if ns > s_cap or nf > f_cap:
                            continue
                        if leg_id == 1:
                            old = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi])
                            l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns, nf, nsm, ncm
                            sc = compute_score()
                            l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old
                        else:
                            old = (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
                            l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns, nf, nsm, ncm
                            sc = compute_score()
                            l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old
                        gain = sc - cur_score
                        if gain > best_gain:
                            best_gain = gain
                            best_ins = (pi, leg_id, pos, sn_cand, ns, nf, nsm, ncm, sc)
        if best_ins is None:
            break
        pi, leg_id, pos, sn_cand, ns, nf, nsm, ncm, sc = best_ins
        if leg_id == 1:
            leg1_list[pi].insert(pos, sn_cand)
            l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns, nf, nsm, ncm
        else:
            leg2_list[pi].insert(pos, sn_cand)
            l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns, nf, nsm, ncm
        cur_score = sc

    best_score = cur_score
    best_l1 = [x[:] for x in leg1_list]
    best_l2 = [x[:] for x in leg2_list]

    # --- Inner Bitmask Two-Leg Simulated Annealing (8 Operators) ---
    t_start = time.perf_counter()
    total_dur = max(0.002, deadline - t_start)
    temp_init = 2_200_000.0
    temp_final = 1_200.0
    temp = temp_init
    iters = 0
    reheated = False

    def get_leg_info(pi: int, leg_id: int):
        if leg_id == 1:
            return leg1_list[pi], leg1_fixed_end[pi], leg1_mat_list[pi], leg1_step_cap[pi], leg1_fuel_cap[pi]
        return leg2_list[pi], leg2_fixed_end[pi], leg2_mat_list[pi], leg2_step_cap[pi], leg2_fuel_cap[pi]

    def interior_bounds(nodes: List[int], fixed_end: bool) -> Tuple[int, int]:
        # Inclusive interior index range [1 .. hi] of removable/mutable nodes
        hi = len(nodes) - 2 if fixed_end else len(nodes) - 1
        return 1, hi

    while True:
        if (iters & 63) == 0:
            now = time.perf_counter()
            if now >= deadline:
                break
            frac = min(1.0, (now - t_start) / total_dur)
            if frac >= 0.62 and not reheated:
                reheated = True
                # Re-anchor to global best for polished end-game exploitation
                for pi in range(P):
                    leg1_list[pi] = best_l1[pi][:]
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = _eval_leg(leg1_mat_list[pi], leg1_list[pi])
                    if has_leg2[pi]:
                        leg2_list[pi] = best_l2[pi][:]
                        l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = _eval_leg(leg2_mat_list[pi], leg2_list[pi])
                cur_score = best_score
            temp = temp_init * ((temp_final / temp_init) ** frac)
        iters += 1

        op = rng.randrange(100)
        pi = rng.randrange(P)
        leg_id = 2 if (has_leg2[pi] and rng.random() < 0.5) else 1

        if op < 28:
            # Op 1: Cheapest-position Insert of a spot
            nodes, fixed_end, mat, s_cap, f_cap = get_leg_info(pi, leg_id)
            sn_cand = spot_nodes[rng.randrange(len(spot_nodes))]
            if (l1_sm[pi] | l2_sm[pi]) & ctx.node_own_spot_bit[sn_cand]:
                continue
            max_pos = len(nodes) - 1 if fixed_end else len(nodes)
            # Evaluate all positions in this leg (legs have <= ~12 nodes -> ultra fast!)
            best_pos_trial = None
            best_pos_steps = INF_COST
            size = mat.size
            st_arr = mat.steps
            for pos in range(1, max_pos + 1):
                u = nodes[pos - 1]
                ds = st_arr[u * size + sn_cand]
                if pos < len(nodes):
                    v = nodes[pos]
                    ds += st_arr[sn_cand * size + v] - st_arr[u * size + v]
                if ds < best_pos_steps:
                    best_pos_steps = ds
                    best_pos_trial = pos
            if best_pos_trial is None:
                continue
            trial = nodes[:best_pos_trial] + [sn_cand] + nodes[best_pos_trial:]
            ns, nf, nsm, ncm = _eval_leg(mat, trial)
            if ns > s_cap or nf > f_cap:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns, nf, nsm, ncm
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns, nf, nsm, ncm
            sc = compute_score()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score = sc
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old_vals

        elif op < 40:
            # Op 2: Remove interior node
            nodes, fixed_end, mat, s_cap, f_cap = get_leg_info(pi, leg_id)
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi < lo:
                continue
            rm_idx = rng.randint(lo, hi)
            trial = nodes[:rm_idx] + nodes[rm_idx + 1 :]
            ns, nf, nsm, ncm = _eval_leg(mat, trial)
            if ns > s_cap or nf > f_cap:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns, nf, nsm, ncm
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns, nf, nsm, ncm
            sc = compute_score()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score = sc
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old_vals

        elif op < 58:
            # Op 3: Replace interior node with unvisited spot at cheapest slot
            nodes, fixed_end, mat, s_cap, f_cap = get_leg_info(pi, leg_id)
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi < lo:
                continue
            rm_idx = rng.randint(lo, hi)
            sn_cand = spot_nodes[rng.randrange(len(spot_nodes))]
            if sn_cand == nodes[rm_idx] or ((l1_sm[pi] | l2_sm[pi]) & ctx.node_own_spot_bit[sn_cand]):
                continue
            reduced = nodes[:rm_idx] + nodes[rm_idx + 1 :]
            max_pos = len(reduced) - 1 if fixed_end else len(reduced)
            size = mat.size
            st_arr = mat.steps
            best_pos = 1
            best_ds = INF_COST
            for pos in range(1, max_pos + 1):
                u = reduced[pos - 1]
                ds = st_arr[u * size + sn_cand]
                if pos < len(reduced):
                    v = reduced[pos]
                    ds += st_arr[sn_cand * size + v] - st_arr[u * size + v]
                if ds < best_ds:
                    best_ds = ds
                    best_pos = pos
            trial = reduced[:best_pos] + [sn_cand] + reduced[best_pos:]
            ns, nf, nsm, ncm = _eval_leg(mat, trial)
            if ns > s_cap or nf > f_cap:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns, nf, nsm, ncm
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns, nf, nsm, ncm
            sc = compute_score()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score = sc
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old_vals

        elif op < 70:
            # Op 4: 2-Opt segment reversal preserving anchors
            nodes, fixed_end, mat, s_cap, f_cap = get_leg_info(pi, leg_id)
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi - lo < 1:
                continue
            i = rng.randint(lo, hi - 1)
            j = rng.randint(i + 1, hi)
            trial = nodes[:i] + nodes[i : j + 1][::-1] + nodes[j + 1 :]
            ns, nf, nsm, ncm = _eval_leg(mat, trial)
            if ns > s_cap or nf > f_cap:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns, nf, nsm, ncm
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns, nf, nsm, ncm
            sc = compute_score()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score = sc
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old_vals

        elif op < 80:
            # Op 5: Or-Opt-1 relocate within same leg
            nodes, fixed_end, mat, s_cap, f_cap = get_leg_info(pi, leg_id)
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi - lo < 1:
                continue
            src_i = rng.randint(lo, hi)
            val_node = nodes[src_i]
            reduced = nodes[:src_i] + nodes[src_i + 1 :]
            max_pos = len(reduced) - 1 if fixed_end else len(reduced)
            dst_i = rng.randint(1, max_pos)
            if dst_i == src_i:
                continue
            trial = reduced[:dst_i] + [val_node] + reduced[dst_i:]
            ns, nf, nsm, ncm = _eval_leg(mat, trial)
            if ns > s_cap or nf > f_cap:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns, nf, nsm, ncm
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns, nf, nsm, ncm
            sc = compute_score()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score = sc
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old_vals

        elif op < 90 and P >= 2:
            # Op 6: Cross-Patrol Relocate (move interior node from pi to pj)
            pj = (pi + 1 + rng.randrange(P - 1)) % P
            leg_b = 2 if (has_leg2[pj] and rng.random() < 0.5) else 1
            nodes_a, fe_a, mat_a, sc_a, fc_a = get_leg_info(pi, leg_id)
            lo_a, hi_a = interior_bounds(nodes_a, fe_a)
            if hi_a < lo_a:
                continue
            rm_a = rng.randint(lo_a, hi_a)
            moved_n = nodes_a[rm_a]
            if (l1_sm[pj] | l2_sm[pj]) & ctx.node_own_spot_bit[moved_n]:
                continue
            nodes_b, fe_b, mat_b, sc_b, fc_b = get_leg_info(pj, leg_b)
            trial_a = nodes_a[:rm_a] + nodes_a[rm_a + 1 :]
            ns_a, nf_a, nsm_a, ncm_a = _eval_leg(mat_a, trial_a)
            if ns_a > sc_a or nf_a > fc_a:
                continue
            max_pos_b = len(nodes_b) - 1 if fe_b else len(nodes_b)
            size_b = mat_b.size
            st_b = mat_b.steps
            best_pb = 1
            best_dsb = INF_COST
            for pos in range(1, max_pos_b + 1):
                u = nodes_b[pos - 1]
                ds = st_b[u * size_b + moved_n]
                if pos < len(nodes_b):
                    v = nodes_b[pos]
                    ds += st_b[moved_n * size_b + v] - st_b[u * size_b + v]
                if ds < best_dsb:
                    best_dsb = ds
                    best_pb = pos
            trial_b = nodes_b[:best_pb] + [moved_n] + nodes_b[best_pb:]
            ns_b, nf_b, nsm_b, ncm_b = _eval_leg(mat_b, trial_b)
            if ns_b > sc_b or nf_b > fc_b:
                continue
            old_a = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
            old_b = (l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj]) if leg_b == 1 else (l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns_a, nf_a, nsm_a, ncm_a
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns_a, nf_a, nsm_a, ncm_a
            if leg_b == 1:
                l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj] = ns_b, nf_b, nsm_b, ncm_b
            else:
                l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj] = ns_b, nf_b, nsm_b, ncm_b
            sc = compute_score()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial_a
                else:
                    leg2_list[pi] = trial_a
                if leg_b == 1:
                    leg1_list[pj] = trial_b
                else:
                    leg2_list[pj] = trial_b
                cur_score = sc
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old_a
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old_a
                if leg_b == 1:
                    l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj] = old_b
                else:
                    l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj] = old_b

        elif op < 96 and P >= 2:
            # Op 7: Cross-Patrol 2-Swap
            pj = (pi + 1 + rng.randrange(P - 1)) % P
            leg_b = 2 if (has_leg2[pj] and rng.random() < 0.5) else 1
            nodes_a, fe_a, mat_a, sc_a, fc_a = get_leg_info(pi, leg_id)
            nodes_b, fe_b, mat_b, sc_b, fc_b = get_leg_info(pj, leg_b)
            lo_a, hi_a = interior_bounds(nodes_a, fe_a)
            lo_b, hi_b = interior_bounds(nodes_b, fe_b)
            if hi_a < lo_a or hi_b < lo_b:
                continue
            ia = rng.randint(lo_a, hi_a)
            ib = rng.randint(lo_b, hi_b)
            na, nb = nodes_a[ia], nodes_b[ib]
            if na == nb:
                continue
            trial_a = nodes_a[:ia] + [nb] + nodes_a[ia + 1 :]
            trial_b = nodes_b[:ib] + [na] + nodes_b[ib + 1 :]
            ns_a, nf_a, nsm_a, ncm_a = _eval_leg(mat_a, trial_a)
            if ns_a > sc_a or nf_a > fc_a:
                continue
            ns_b, nf_b, nsm_b, ncm_b = _eval_leg(mat_b, trial_b)
            if ns_b > sc_b or nf_b > fc_b:
                continue
            old_a = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
            old_b = (l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj]) if leg_b == 1 else (l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns_a, nf_a, nsm_a, ncm_a
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns_a, nf_a, nsm_a, ncm_a
            if leg_b == 1:
                l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj] = ns_b, nf_b, nsm_b, ncm_b
            else:
                l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj] = ns_b, nf_b, nsm_b, ncm_b
            sc = compute_score()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial_a
                else:
                    leg2_list[pi] = trial_a
                if leg_b == 1:
                    leg1_list[pj] = trial_b
                else:
                    leg2_list[pj] = trial_b
                cur_score = sc
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old_a
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old_a
                if leg_b == 1:
                    l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj] = old_b
                else:
                    l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj] = old_b

        elif has_leg2[pi]:
            # Op 8: Cross-Leg Transfer (shift spot between pre-refuel leg1 and post-refuel leg2)
            src_leg = leg_id
            dst_leg = 2 if src_leg == 1 else 1
            nodes_s, fe_s, mat_s, sc_s, fc_s = get_leg_info(pi, src_leg)
            nodes_d, fe_d, mat_d, sc_d, fc_d = get_leg_info(pi, dst_leg)
            lo_s, hi_s = interior_bounds(nodes_s, fe_s)
            if hi_s < lo_s:
                continue
            rm_s = rng.randint(lo_s, hi_s)
            mv_n = nodes_s[rm_s]
            trial_s = nodes_s[:rm_s] + nodes_s[rm_s + 1 :]
            ns_s, nf_s, nsm_s, ncm_s = _eval_leg(mat_s, trial_s)
            if ns_s > sc_s or nf_s > fc_s:
                continue
            max_pd = len(nodes_d) - 1 if fe_d else len(nodes_d)
            dst_pos = rng.randint(1, max_pd)
            trial_d = nodes_d[:dst_pos] + [mv_n] + nodes_d[dst_pos:]
            ns_d, nf_d, nsm_d, ncm_d = _eval_leg(mat_d, trial_d)
            if ns_d > sc_d or nf_d > fc_d:
                continue
            old1 = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi])
            old2 = (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi])
            if src_leg == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns_s, nf_s, nsm_s, ncm_s
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns_d, nf_d, nsm_d, ncm_d
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = ns_s, nf_s, nsm_s, ncm_s
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = ns_d, nf_d, nsm_d, ncm_d
            sc = compute_score()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if src_leg == 1:
                    leg1_list[pi], leg2_list[pi] = trial_s, trial_d
                else:
                    leg2_list[pi], leg1_list[pi] = trial_s, trial_d
                cur_score = sc
            else:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi] = old1
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi] = old2

        if cur_score > best_score:
            best_score = cur_score
            best_l1 = [x[:] for x in leg1_list]
            best_l2 = [x[:] for x in leg2_list]

    return (
        {
            patrols[pi].agent_id: (best_l1[pi], best_l2[pi], leg1_mat_list[pi], leg2_mat_list[pi])
            for pi in range(P)
        },
        best_score,
    )


def _expand_leg_moves(mat: FlatModeMatrix, nodes: List[int]) -> Tuple[List[AgentAction], int, int]:
    """Expands node list into MOVE AgentActions and returns (actions, exact_steps, exact_fuel)."""
    if len(nodes) <= 1:
        return [], 0, 0
    size = mat.size
    paths = mat.paths
    st_arr = mat.steps
    fl_arr = mat.fuel
    acts: List[AgentAction] = []
    tot_s = 0
    tot_f = 0
    prev = nodes[0]
    for i in range(1, len(nodes)):
        cur = nodes[i]
        if cur == prev:
            continue
        e = prev * size + cur
        p = paths[e]
        tot_s += st_arr[e]
        tot_f += fl_arr[e]
        for cell_id in p[1:]:
            acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=cell_id))
        prev = cur
    return acts, tot_s, tot_f


def materialize_schedule_plan(
    ctx: DayBitmaskContext,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    schedule: TankerSchedule,
    patrol_tours: Dict[int, Tuple[List[int], List[int], FlatModeMatrix, FlatModeMatrix]],
    day_steps: int,
    is_final_day: bool,
) -> Dict[int, List[AgentAction]]:
    """Converts synchronized TankerSchedule + two-leg patrol tours into a padded valid action dictionary."""
    plan: Dict[int, List[AgentAction]] = {}

    # 1. Materialize tanker trajectories across synchronized stops
    t_mat = ctx.tanker
    m = ctx.num_nodes
    for aid, ag in agents.items():
        if ag.agent_type != AgentType.REFUEL:
            continue
        stops = schedule.tanker_stops.get(aid, [])
        acts: List[AgentAction] = []
        used_s = 0
        cur_node = ctx.cell_to_node[ag.cell_id]
        for st in stops:
            leg_acts, ls, _ = _expand_leg_moves(t_mat, [cur_node, st.hub_node])
            acts.extend(leg_acts)
            used_s += ls
            if used_s < st.sync_step:
                w = st.sync_step - used_s
                acts.append(AgentAction(AgentActionType.WAIT, wait_steps=w))
                used_s += w
            cur_node = st.hub_node
        # If tanker finishes before day_steps and happens to stand on a ROAD cell (e.g. empty stop list),
        # step off onto an adjacent PLAIN cell so it contributes 0 road stays!
        cur_cell = ctx.node_cells[cur_node]
        if used_s < day_steps and game_map.terrain_grid[cur_cell] == TerrainType.ROAD:
            mc = game_map.get_movement_cost(cur_cell)
            if used_s + mc.steps <= day_steps:
                for nb in game_map.get_neighbors(cur_cell):
                    if game_map.terrain_grid[nb] == TerrainType.PLAIN:
                        acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=nb))
                        used_s += mc.steps
                        break
        plan[aid] = acts

    # 2. Materialize patrol trajectories
    for aid, ag in agents.items():
        if ag.agent_type != AgentType.PATROL:
            continue
        asg = schedule.patrol_assignments[aid]
        leg1, leg2, m1, m2 = patrol_tours[aid]
        acts1, s1, f1 = _expand_leg_moves(m1, leg1)
        if asg.kind == PatrolTourKind.MID_SPLIT:
            acts_total = list(acts1)
            used = s1
            if used < asg.mid_step:
                w = asg.mid_step - used
                acts_total.append(AgentAction(AgentActionType.WAIT, wait_steps=w))
                used = asg.mid_step
            acts2, s2, f2 = _expand_leg_moves(m2, leg2)
            acts_total.extend(acts2)
            used += s2
            end_node = leg2[-1]
            rem_f = ag.max_fuel - f2
            unlocked_tail = asg.eod_hub_node < 0
        elif asg.kind == PatrolTourKind.EOD_HUB:
            acts_total = list(acts1)
            used = s1
            end_node = leg1[-1]
            rem_f = ag.fuel - f1
            unlocked_tail = False
        else:
            acts_total = list(acts1)
            used = s1
            end_node = leg1[-1]
            rem_f = ag.fuel - f1
            unlocked_tail = True

        # For unlocked patrols ending on a ROAD cell on non-final days, step off onto adjacent PLAIN/Spot
        if unlocked_tail and not is_final_day and used < day_steps:
            end_cell = ctx.node_cells[end_node]
            if game_map.terrain_grid[end_cell] == TerrainType.ROAD:
                mc = game_map.get_movement_cost(end_cell)
                if used + mc.steps <= day_steps and rem_f >= mc.fuel:
                    best_nb = None
                    for nb in game_map.get_neighbors(end_cell):
                        if game_map.terrain_grid[nb] == TerrainType.PLAIN:
                            best_nb = nb
                            if nb in game_map.spots:
                                break
                    if best_nb is not None:
                        acts_total.append(AgentAction(AgentActionType.MOVE, target_cell_id=best_nb))

        plan[aid] = acts_total

    return pad_plan(game_map, agents, plan, day_steps)


def _solve_schedule_worker(
    ctx: DayBitmaskContext,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    schedule: TankerSchedule,
    day_steps: int,
    current_day: int,
    match_days: int,
    budget_sec: float,
    seed: int,
) -> Dict[int, List[AgentAction]]:
    deadline = time.perf_counter() + max(0.005, budget_sec)
    tours, _ = run_two_leg_bitmask_sa(
        ctx,
        game_map,
        agents,
        schedule,
        day_steps,
        current_day,
        match_days,
        deadline,
        seed,
    )
    return materialize_schedule_plan(
        ctx,
        game_map,
        agents,
        schedule,
        tours,
        day_steps,
        is_final_day=(current_day >= match_days),
    )


def _canonical_plan_rank_key(
    r: DayResult,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    all_collected_chains: Set[int],
    current_day: int,
    match_days: int,
) -> Tuple[int, int, int, int, int]:
    """
    Canonical ground-truth comparator over `simulate_day(..., strict=True)` result:
    1. New all-time chains
    2. Daily unique chains
    3. Zero critical fleet fuel starvation on non-final days
    4. Total Udons collected today
    5. Overnight distinct spot-chain parking + healthy fleet fuel reserve
    """
    new_all = len(r.chains - all_collected_chains)
    daily_c = len(r.chains)
    if current_day >= match_days:
        return (new_all, daily_c, 0, r.udons, 0)

    patrol_ids = [aid for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    if not patrol_ids:
        return (new_all, daily_c, 0, r.udons, 0)

    max_f = agents[patrol_ids[0]].max_fuel
    has_tankers = any(a.agent_type == AgentType.REFUEL for a in agents.values())
    crit_floor, healthy_target = _compute_fuel_thresholds(max_f, has_tankers, current_day, match_days)

    crit_def = 0
    safe_f = 0
    min_ef = max_f
    parked_chains: Set[int] = set()
    for pid in patrol_ids:
        ef = r.fuels[pid]
        if ef < crit_floor:
            crit_def += crit_floor - ef
        safe_f += min(ef, healthy_target)
        if ef < min_ef:
            min_ef = ef
        sp = game_map.spots.get(r.cells[pid])
        if sp is not None:
            parked_chains.add(sp.chain_id)

    return (
        new_all,
        daily_c,
        -crit_def,
        r.udons,
        len(parked_chains) * 40 + safe_f + min_ef,
    )


class BiLevelVRPSolver:
    """
    Standalone next-generation HEXUDON solver implementing Bi-Level Tanker-Schedule Portfolio
    + Bitmask Two-Leg Simulated Annealing with strict PreFlightValidator guarantees.
    """

    name = "bilevel"

    def __init__(
        self,
        time_budget_sec: float = 2.0,
        workers: int = 1,
        busy_threshold: float = 2.0,
        jam_threshold: float = 4.0,
        players: int = 2,
        seed: int = 2026,
        include_legacy_baseline: bool = True,
    ):
        self.time_budget_sec = float(time_budget_sec)
        self.workers = max(1, int(workers))
        self.busy_threshold = float(busy_threshold)
        self.jam_threshold = float(jam_threshold)
        self.players = max(1, int(players))
        self.seed = int(seed)
        self.include_legacy_baseline = bool(include_legacy_baseline)
        self._daily_road_stays: Dict[int, Dict[int, int]] = {}
        self._legacy_client: Optional[ProconClient] = ProconClient() if include_legacy_baseline else None
        self._pool: Optional[ProcessPoolExecutor] = None

    def configure_match(self, busy: float, jammed: float, players: int) -> None:
        self.busy_threshold = float(busy)
        self.jam_threshold = float(jammed)
        self.players = max(1, int(players))
        self._daily_road_stays.clear()

    def _ensure_pool(self) -> ProcessPoolExecutor:
        if self._pool is None:
            self._pool = ProcessPoolExecutor(max_workers=self.workers)
            atexit.register(self.close)
        return self._pool

    def close(self) -> None:
        if self._pool is not None:
            try:
                self._pool.shutdown(wait=False, cancel_futures=True)
            except Exception:
                pass
            self._pool = None

    def _record_plan_road_stays(
        self,
        day: int,
        game_map: GameMap,
        r: DayResult,
    ) -> None:
        terrain = game_map.terrain_grid
        self._daily_road_stays[day] = {
            cid: cnt for cid, cnt in r.stays.items() if cnt > 0 and terrain[cid] == TerrainType.ROAD
        }

    def commit_after_day(
        self,
        day: int,
        plan: Dict[int, List[AgentAction]],
        game_map: GameMap,
        agents: Dict[int, AgentState],
        day_steps: int,
    ) -> None:
        padded = pad_plan(game_map, agents, plan, day_steps)
        r = simulate_day(game_map, agents, padded, day_steps, strict=False)
        self._record_plan_road_stays(day, game_map, r)

    def plan_day(self, engine: SimulationEngine) -> Dict[int, List[AgentAction]]:
        t0 = time.perf_counter()
        day = engine.current_day
        if day <= 1:
            self._daily_road_stays.clear()

        match_days = engine.match_days
        day_steps = engine.steps_per_day[day - 1]
        gm = engine.game_map
        agents = engine.agents
        all_chains = set(engine.all_collected_chains)

        busy_th = float(getattr(engine, "busy_threshold", self.busy_threshold))
        jam_th = float(getattr(engine, "jam_threshold", self.jam_threshold))
        players = int(getattr(engine, "players", self.players))
        prev_stays = self._daily_road_stays.get(day - 1)

        candidates: List[Dict[int, List[AgentAction]]] = []

        # Candidate 0: Fast legacy Phase 1 (+ tiny Phase 2 slice) for strict baseline safety
        if self._legacy_client is not None and self.time_budget_sec >= 0.08:
            try:
                self._legacy_client.engine = engine
                _, p1_plan, _ = self._legacy_client.compute_phase_1()
                if isinstance(p1_plan, dict):
                    candidates.append(pad_plan(gm, agents, p1_plan, day_steps))
            except Exception:
                pass

        ctx = build_day_bitmask_context(
            gm,
            agents,
            all_chains,
            current_day=day,
            match_days=match_days,
            prev_day_road_stays=prev_stays,
            busy_threshold=busy_th,
            jam_threshold=jam_th,
            players=players,
        )

        schedules = generate_tanker_schedules(
            ctx,
            gm,
            agents,
            day_steps=day_steps,
            is_final_day=(day >= match_days),
        )

        elapsed = time.perf_counter() - t0
        rem_budget = max(0.02, self.time_budget_sec - elapsed - 0.015)

        if self.workers > 1 and len(schedules) > 1 and rem_budget >= 0.65:
            pool = self._ensure_pool()
            # In parallel portfolio execution, each worker gets nearly the full remaining wall-clock budget!
            waves = math.ceil(len(schedules) / self.workers)
            per_sched_budget = max(0.05, (rem_budget * 0.90) / max(1, waves))
            futs = [
                pool.submit(
                    _solve_schedule_worker,
                    ctx,
                    gm,
                    agents,
                    sched,
                    day_steps,
                    day,
                    match_days,
                    per_sched_budget,
                    self.seed + day * 97 + idx * 13,
                )
                for idx, sched in enumerate(schedules)
            ]
            for fut in futs:
                try:
                    candidates.append(fut.result())
                except Exception:
                    pass
        else:
            # Deterministic in-process time-slicing across candidate schedules
            n_s = max(1, len(schedules))
            for idx, sched in enumerate(schedules):
                now = time.perf_counter()
                left = max(0.01, (t0 + self.time_budget_sec - 0.01) - now)
                slice_b = left / (n_s - idx)
                cand = _solve_schedule_worker(
                    ctx,
                    gm,
                    agents,
                    sched,
                    day_steps,
                    day,
                    match_days,
                    slice_b,
                    self.seed + day * 97 + idx * 13,
                )
                candidates.append(cand)

        # Emergency stationary WAIT fallback guarantees 100% validity even in adversarial edge cases
        emergency_wait = {
            aid: [AgentAction(AgentActionType.WAIT, wait_steps=day_steps)]
            for aid in agents
        }
        candidates.append(emergency_wait)

        best_plan = emergency_wait
        best_res: Optional[DayResult] = None
        best_key: Optional[Tuple[int, int, int, int, int]] = None

        for cand in candidates:
            ok, _ = PreFlightValidator.validate_actions(gm, agents, cand, day_steps)
            if not ok:
                continue
            padded = pad_plan(gm, agents, cand, day_steps)
            r = simulate_day(gm, agents, padded, day_steps, strict=True)
            if not r.valid:
                continue
            rk = _canonical_plan_rank_key(r, gm, agents, all_chains, day, match_days)
            if best_key is None or rk > best_key:
                best_key = rk
                best_plan = padded
                best_res = r

        if best_res is not None:
            self._record_plan_road_stays(day, gm, best_res)

        return best_plan
