"""
Bi-Level Tanker-Schedule Portfolio & Closed-Loop Bitmask Two-Leg Simulated Annealing Solver.

Combines:
  1. Flat 1D RAM bitmask tables (`ctx.fast` + per-edge minimal `ctx.eco` fuel-trimming swaps).
  2. Multi-stop Tanker Schedule Portfolio (`S0_minimal_rescue`, `S1_mid_rescue`, `S2_mid_2eod`,
     `S3_triple_shuttle`) + `plan_dynamic_intercepts` cell-level on-the-fly chasing + `CrossDayPositioner`.
  3. Stage 2 Closed-Loop Free-Fuel Udon Explosion: traces exact `(step, cell)` refuel co-locations
     achieved in Stage 1 (or `LivePipeline`), locks the tanker trajectory, converts every refueled
     patrol into `MID_SPLIT(cell_ref, t_ref)` (100% free pre-refuel fuel + 100% full tank on leg2),
     and runs nearest-spot-guided Bitmask SA to pack maximum `stocks = 5` Udons.
"""
from __future__ import annotations

import atexit
from concurrent.futures import ProcessPoolExecutor
from dataclasses import dataclass
import math
import random
import time
from typing import Dict, List, Optional, Set, Tuple

from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.map import GameMap
from core.match_cache import PreFlightValidator
from core.simulator import DayResult, SimulationEngine, pad_plan, simulate_day
from core.terrain import TerrainType
from solver.cross_day_positioner import CrossDayPositioner
from solver.dynamic_intercept_planner import plan_dynamic_intercepts
from solver.flat_bitmask_tables import (
    DayBitmaskContext,
    FlatModeMatrix,
    INF_COST,
    build_day_bitmask_context,
    compute_cell_shortest_path,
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
    fixed_tanker_plans: Optional[Dict[int, List[AgentAction]]] = None


def _eval_leg_hybrid(
    fast_mat: FlatModeMatrix,
    eco_mat: FlatModeMatrix,
    nodes: List[int],
    s_cap: int,
    f_cap: int,
) -> Tuple[int, int, int, int, int]:
    """
    Evaluates `nodes` on `fast_mat` (100% highway speed).
    If `tot_s <= s_cap` and `tot_f <= f_cap`, returns `(tot_s, tot_f, sm, cm, 0)` immediately.
    If `tot_s <= s_cap` and `tot_f > f_cap`, greedily swaps minimal edges to `eco_mat` (`PLAIN`)
    in ascending `(extra_steps * 16 - fuel_saved)` order, returning `eco_edge_mask` bitmask.
    """
    n = len(nodes)
    if n <= 1:
        return 0, 0, 0, 0, 0
    size = fast_mat.size
    fst = fast_mat.steps
    ffl = fast_mat.fuel
    fsm = fast_mat.pass_spot_mask
    fcm = fast_mat.pass_chain_mask

    tot_s = 0
    tot_f = 0
    sm = 0
    cm = 0
    prev = nodes[0]
    for i in range(1, n):
        cur = nodes[i]
        e = prev * size + cur
        s = fst[e]
        if s >= INF_COST:
            return INF_COST, INF_COST, 0, 0, 0
        tot_s += s
        if tot_s > s_cap:
            return INF_COST, INF_COST, 0, 0, 0
        tot_f += ffl[e]
        sm |= fsm[e]
        cm |= fcm[e]
        prev = cur

    if tot_f <= f_cap:
        return tot_s, tot_f, sm, cm, 0

    est = eco_mat.steps
    efl = eco_mat.fuel
    swaps: List[Tuple[int, int, int, int]] = []
    max_save = 0
    prev = nodes[0]
    for i in range(1, n):
        cur = nodes[i]
        e = prev * size + cur
        df = ffl[e] - efl[e]
        if df > 0 and est[e] < INF_COST:
            ds = est[e] - fst[e]
            if tot_s + ds <= s_cap:
                swaps.append((ds * 16 - df, i - 1, ds, df))
                max_save += df
        prev = cur

    if tot_f - max_save > f_cap:
        return INF_COST, INF_COST, 0, 0, 0

    swaps.sort()
    cur_s = tot_s
    cur_f = tot_f
    eco_mask = 0
    for _, edge_idx, ds, df in swaps:
        if cur_f <= f_cap:
            break
        if cur_s + ds <= s_cap:
            cur_s += ds
            cur_f -= df
            eco_mask |= 1 << edge_idx

    if cur_f > f_cap:
        return INF_COST, INF_COST, 0, 0, 0

    # Recompute exact intermediate spot/chain masks with swapped edges
    esm = eco_mat.pass_spot_mask
    ecm = eco_mat.pass_chain_mask
    sm2 = 0
    cm2 = 0
    prev = nodes[0]
    for i in range(1, n):
        cur = nodes[i]
        e = prev * size + cur
        if eco_mask & (1 << (i - 1)):
            sm2 |= esm[e]
            cm2 |= ecm[e]
        else:
            sm2 |= fsm[e]
            cm2 |= fcm[e]
        prev = cur

    return cur_s, cur_f, sm2, cm2, eco_mask


def _cheapest_insert_pos(mat: FlatModeMatrix, nodes: List[int], fixed_end: bool, cand: int) -> int:
    max_pos = len(nodes) - 1 if fixed_end else len(nodes)
    size = mat.size
    st_arr = mat.steps
    best_pos = 1
    best_ds = INF_COST
    for pos in range(1, max_pos + 1):
        u = nodes[pos - 1]
        ds = st_arr[u * size + cand]
        if pos < len(nodes):
            v = nodes[pos]
            ds += st_arr[cand * size + v] - st_arr[u * size + v]
        if ds < best_ds:
            best_ds = ds
            best_pos = pos
    return best_pos


def _two_opt_tighten_leg(
    fast_mat: FlatModeMatrix,
    eco_mat: FlatModeMatrix,
    nodes: List[int],
    fixed_end: bool,
    s_cap: int,
    f_cap: int,
) -> List[int]:
    hi = len(nodes) - 2 if fixed_end else len(nodes) - 1
    if hi < 2:
        return nodes
    cur = nodes[:]
    cur_s, cur_f, _, _, _ = _eval_leg_hybrid(fast_mat, eco_mat, cur, s_cap, f_cap)
    if cur_s >= INF_COST:
        return nodes
    improved = True
    while improved:
        improved = False
        for i in range(1, hi):
            for j in range(i + 1, hi + 1):
                trial = cur[:i] + cur[i : j + 1][::-1] + cur[j + 1 :]
                ns, nf, _, _, _ = _eval_leg_hybrid(fast_mat, eco_mat, trial, s_cap, f_cap)
                if ns < cur_s or (ns == cur_s and nf < cur_f):
                    cur = trial
                    cur_s, cur_f = ns, nf
                    improved = True
                    break
            if improved:
                break
    return cur


def _score_hub_density(ctx: DayBitmaskContext, hub_node: int, radius_steps: int = 16) -> int:
    m = ctx.num_nodes
    base = hub_node * m
    b_steps = ctx.bal.steps
    score = 35 if ctx.node_own_spot_bit[hub_node] else 0
    for s_node in ctx.spot_node_indices:
        d = b_steps[base + s_node]
        if d <= radius_steps:
            score += 10 + (18 if (ctx.node_own_chain_bit[s_node] & ctx.unseen_chains_mask) else 0)
    return score


def _build_regional_schedules_for_tanker(
    ctx: DayBitmaskContext,
    game_map: GameMap,
    tanker: AgentState,
    patrols: List[AgentState],
    day_steps: int,
    is_final_day: bool,
) -> List[Tuple[str, List[TankerStop], Dict[int, PatrolAssignment]]]:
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
        if pn not in hubs and p.fuel < game_map.get_movement_cost(p.cell_id).fuel:
            hubs.append(pn)
        return hubs

    patrols_urgent = sorted(
        patrols,
        key=lambda p: (
            p.fuel,
            -max(
                (hub_density.get(h, 0) for h in ctx.hub_node_indices if eco_fuel[p_nodes[p.agent_id] * m + h] <= p.fuel),
                default=0,
            ),
            p.agent_id,
        ),
    )

    def all_unassisted() -> Dict[int, PatrolAssignment]:
        return {p.agent_id: PatrolAssignment(p.agent_id, PatrolTourKind.UNASSISTED) for p in patrols}

    out: List[Tuple[str, List[TankerStop], Dict[int, PatrolAssignment]]] = []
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

    # S0: Minimal Rescue (rescues starving patrols `< 45%` of day_steps; leaves all other patrols free,
    # then `plan_dynamic_intercepts` + Stage 2 Free-Fuel Boost chases 2..3 patrols automatically!)
    s0_asg = all_unassisted()
    s0_stops: List[TankerStop] = []
    cur_r_node = r_node
    cur_r_step = 0
    low_cut = max(22, int(day_steps * 0.45))
    for p_cand in patrols_urgent[:2]:
        if p_cand.fuel < low_cut:
            cap_t = max(cur_r_step + 2, min(day_steps - 10, int(day_steps * (0.38 if not s0_stops else 0.68))))
            ms = pick_mid_stop(p_cand, cur_r_node, cur_r_step, cap_t, slack_bias=6)
            if ms is not None:
                hm, tm = ms
                s0_asg[p_cand.agent_id] = PatrolAssignment(
                    p_cand.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=hm, mid_step=tm
                )
                s0_stops.append(TankerStop(hm, tm))
                cur_r_node, cur_r_step = hm, tm
    out.append(("S0_minimal_rescue", s0_stops, s0_asg))

    if is_final_day:
        if s0_stops:
            out.append(("final_pure_sprint", [], all_unassisted()))
        p0 = patrols_urgent[0]
        if not s0_stops and p0.fuel < int(day_steps * 1.35):
            ms1 = pick_mid_stop(p0, r_node, 0, max(2, int(day_steps * 0.56)), slack_bias=12)
            if ms1 is not None:
                h1, t1 = ms1
                asg = all_unassisted()
                asg[p0.agent_id] = PatrolAssignment(p0.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=h1, mid_step=t1)
                out.append(("final_mid_pitstop", [TankerStop(h1, t1)], asg))
        return out

    p0 = patrols_urgent[0]
    mid_cap_1 = max(4, min(day_steps - 10, int(day_steps * 0.46)))

    # S1: Mid-Day Intercept ONLY (leaves remaining tanker steps `[t1 .. T]` open so `plan_dynamic_intercepts`
    # chases 1..2 other patrols on the fly without pulling corner hunters back to center!)
    ms1 = pick_mid_stop(p0, r_node, 0, mid_cap_1, slack_bias=12)
    if ms1 is not None:
        h1, t1 = ms1
        asg_1 = all_unassisted()
        asg_1[p0.agent_id] = PatrolAssignment(p0.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=h1, mid_step=t1)
        out.append(("S1_mid_plus_dyn_chase", [TankerStop(h1, t1)], asg_1))

        # S2: Mid-Day Intercept + 2 EOD Hub Convergence (explicit 3-refuel anchor!)
        others = [p for p in patrols_urgent if p.agent_id != p0.agent_id]
        eod_cnt = min(2, max(1, len(others) - (1 if len(patrols) >= 4 else 0)))
        eod_2 = pick_eod_hub(h1, t1, others, desired_count=eod_cnt)
        if eod_2 is not None:
            he2, ce2 = eod_2
            asg_2 = all_unassisted()
            asg_2[p0.agent_id] = PatrolAssignment(p0.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=h1, mid_step=t1)
            for ep in ce2:
                asg_2[ep.agent_id] = PatrolAssignment(ep.agent_id, PatrolTourKind.EOD_HUB, eod_hub_node=he2)
            out.append(("S2_mid_plus_eod_hub", [TankerStop(h1, t1), TankerStop(he2, day_steps)], asg_2))

    # S3: Double Mid-Day Shuttle (`p0` at `t1`, `p1` at `t2`, plus dynamic chase in `[t2 .. T]`!)
    if len(patrols_urgent) >= 3 and day_steps >= 56:
        t1_cap = max(4, int(day_steps * 0.36))
        ms_a = pick_mid_stop(p0, r_node, 0, t1_cap, slack_bias=8)
        if ms_a is not None:
            ha, ta = ms_a
            p1 = patrols_urgent[1]
            t2_cap = max(ta + 4, min(day_steps - 8, int(day_steps * 0.68)))
            ms_b = pick_mid_stop(p1, ha, ta, t2_cap, slack_bias=14)
            if ms_b is not None:
                hb, tb = ms_b
                asg3 = all_unassisted()
                asg3[p0.agent_id] = PatrolAssignment(p0.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=ha, mid_step=ta)
                asg3[p1.agent_id] = PatrolAssignment(p1.agent_id, PatrolTourKind.MID_SPLIT, mid_hub_node=hb, mid_step=tb)
                out.append(("S3_double_mid_dyn", [TankerStop(ha, ta), TankerStop(hb, tb)], asg3))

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
            sig = tuple((aid, a.kind, a.mid_hub_node, a.mid_step, a.eod_hub_node) for aid, a in sorted(asg.items()))
            if sig not in seen_sigs:
                seen_sigs.add(sig)
                schedules.append(TankerSchedule(name=name, tanker_stops={r.agent_id: stops}, patrol_assignments=asg))
        return schedules[:4]

    m = ctx.num_nodes
    clusters: Dict[int, List[AgentState]] = {r.agent_id: [] for r in refuels}
    for p in patrols:
        pn = ctx.cell_to_node[p.cell_id]
        best_r = min(
            refuels,
            key=lambda r: (
                ctx.tanker.steps[ctx.cell_to_node[r.cell_id] * m + pn],
                len(clusters[r.agent_id]),
                r.agent_id,
            ),
        )
        clusters[best_r.agent_id].append(p)

    per_r = {
        r.agent_id: _build_regional_schedules_for_tanker(ctx, game_map, r, clusters[r.agent_id], day_steps, is_final_day)
        for r in refuels
    }
    max_len = max(len(v) for v in per_r.values())
    schedules = []
    seen_sigs = set()
    for idx in range(min(4, max_len)):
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


def _fuel_scoring_params(max_fuel: int, has_tankers: bool, current_day: int, match_days: int) -> Tuple[int, int, int]:
    """Returns (crit_floor, reserve_cap, fuel_unit_weight) calibrated for multi-day sustainability + Udons."""
    if current_day >= match_days:
        return 0, 0, 0
    rem_frac = (match_days - current_day) / max(1, match_days - 1)
    if has_tankers:
        crit = max(10, int(round(max_fuel * 0.18 * (0.45 + 0.55 * rem_frac))))
        res_cap = max(crit + 12, int(round(max_fuel * 0.80)))
        # ~27 fuel == 1 Udon on Day 1: guarantees +75 tanker refuel beats +2 Udons, while 2..8 fuel detours grab +1 Udon!
        f_w = int(round(3_600 * (0.35 + 0.65 * rem_frac)))
    else:
        crit = max(8, int(round(max_fuel * 0.16 * (0.45 + 0.55 * rem_frac))))
        res_cap = max(crit + 10, int(round(max_fuel * 0.65)))
        f_w = int(round(4_200 * (0.40 + 0.60 * rem_frac)))
    return crit, res_cap, f_w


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
    warm_tours: Optional[Dict[int, Tuple[List[int], List[int]]]] = None,
) -> Tuple[Dict[int, Tuple[List[int], List[int], int, int]], int]:
    """
    Optimizes `(leg1, leg2)` tours using `ctx.fast` + automatic minimal `ctx.eco` plain-edge swaps.
    Returns `({agent_id: (leg1, leg2, l1_eco_mask, l2_eco_mask)}, best_score)`.
    """
    rng = random.Random(seed)
    is_final_day = current_day >= match_days
    has_tankers = any(a.agent_type == AgentType.REFUEL for a in agents.values())
    patrols = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    P = len(patrols)
    if P == 0:
        return {}, 0

    max_fuel = patrols[0].max_fuel
    crit_floor, reserve_cap, fuel_unit_w = _fuel_scoring_params(max_fuel, has_tankers, current_day, match_days)

    fast_mat = ctx.fast
    eco_mat = ctx.eco

    leg1_list: List[List[int]] = []
    leg2_list: List[List[int]] = []
    leg1_fixed_end: List[bool] = []
    leg2_fixed_end: List[bool] = []
    has_leg2: List[bool] = []
    leg1_step_cap: List[int] = []
    leg1_fuel_cap: List[int] = []
    leg2_step_cap: List[int] = []
    leg2_fuel_cap: List[int] = []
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
            rem_s = max(0, day_steps - asg.mid_step)
            eod_h = asg.eod_hub_node
            def_l1 = [sn, asg.mid_hub_node]
            def_l2 = [asg.mid_hub_node, eod_h] if eod_h >= 0 else [asg.mid_hub_node]
            leg1_fixed_end.append(True)
            leg2_fixed_end.append(eod_h >= 0)
            has_leg2.append(True)
            leg1_step_cap.append(asg.mid_step)
            leg1_fuel_cap.append(p.fuel)
            leg2_step_cap.append(rem_s)
            leg2_fuel_cap.append(p.max_fuel)
            eod_refueled.append(eod_h >= 0 or rem_s == 0)
        elif asg.kind == PatrolTourKind.EOD_HUB:
            def_l1 = [sn, asg.eod_hub_node]
            def_l2 = []
            leg1_fixed_end.append(True)
            leg2_fixed_end.append(False)
            has_leg2.append(False)
            leg1_step_cap.append(day_steps)
            leg1_fuel_cap.append(p.fuel)
            leg2_step_cap.append(0)
            leg2_fuel_cap.append(0)
            eod_refueled.append(True)
        else:
            def_l1 = [sn]
            def_l2 = []
            leg1_fixed_end.append(False)
            leg2_fixed_end.append(False)
            has_leg2.append(False)
            leg1_step_cap.append(day_steps)
            leg1_fuel_cap.append(p.fuel)
            leg2_step_cap.append(0)
            leg2_fuel_cap.append(0)
            eod_refueled.append(False)

        if warm_tours and p.agent_id in warm_tours:
            wl1, wl2 = warm_tours[p.agent_id]
            s_chk1, f_chk1, _, _, _ = _eval_leg_hybrid(fast_mat, eco_mat, wl1, leg1_step_cap[-1], leg1_fuel_cap[-1])
            s_chk2, f_chk2, _, _, _ = (
                _eval_leg_hybrid(fast_mat, eco_mat, wl2, leg2_step_cap[-1], leg2_fuel_cap[-1])
                if has_leg2[-1]
                else (0, 0, 0, 0, 0)
            )
            if s_chk1 < INF_COST and s_chk2 < INF_COST:
                def_l1, def_l2 = wl1[:], wl2[:]

        leg1_list.append(def_l1)
        leg2_list.append(def_l2)

    l1_steps = [0] * P
    l1_fuel = [0] * P
    l1_sm = [0] * P
    l1_cm = [0] * P
    l1_em = [0] * P
    l2_steps = [0] * P
    l2_fuel = [0] * P
    l2_sm = [0] * P
    l2_cm = [0] * P
    l2_em = [0] * P

    for pi in range(P):
        l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = _eval_leg_hybrid(
            fast_mat, eco_mat, leg1_list[pi], leg1_step_cap[pi], leg1_fuel_cap[pi]
        )
        if has_leg2[pi]:
            l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = _eval_leg_hybrid(
                fast_mat, eco_mat, leg2_list[pi], leg2_step_cap[pi], leg2_fuel_cap[pi]
            )

    unseen_mask = ctx.unseen_chains_mask
    all_chains_mask = ctx.all_chains_mask
    abundant = ctx.all_stocks_abundant and all(fb == 0 for fb in forbid_spot_mask)
    spot_stocks = ctx.spot_stocks
    node_own_spot_bit = ctx.node_own_spot_bit
    node_own_chain_bit = ctx.node_own_chain_bit
    nearest_spots = ctx.nearest_spots

    def compute_score_and_mask() -> Tuple[int, int]:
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
            if s1 >= INF_COST:
                return -10**18, 0
            f1 = l1_fuel[pi]
            if has_leg2[pi]:
                s2 = l2_steps[pi]
                if s2 >= INF_COST:
                    return -10**18, 0
                f2 = l2_fuel[pi]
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
                safe_f += ef if ef < reserve_cap else reserve_cap
                if ef < min_ef:
                    min_ef = ef
                parked_cm |= node_own_chain_bit[last_n]

        if not abundant and p_masks is not None:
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
            sc = new_all * 10_000_000_000 + daily_c * 100_000_000 + tot_udons * 100_000 - tot_s * 5
        else:
            sc = (
                new_all * 10_000_000_000
                + daily_c * 100_000_000
                - crit_def * 800_000
                + tot_udons * 100_000
                + (safe_f + min_ef) * fuel_unit_w
                + parked_cm.bit_count() * 8_000
                - tot_s * 5
            )
        return sc, team_cm

    cur_score, cur_team_cm = compute_score_and_mask()
    spot_nodes = ctx.spot_node_indices
    if not spot_nodes or cur_score < -10**17:
        return (
            {patrols[pi].agent_id: (leg1_list[pi][:], leg2_list[pi][:], l1_em[pi], l2_em[pi]) for pi in range(P)},
            cur_score,
        )

    def greedy_insert_pass(chains_only: bool) -> None:
        nonlocal cur_score, cur_team_cm
        while time.perf_counter() < deadline:
            missing_cm = all_chains_mask & ~cur_team_cm
            if chains_only and missing_cm == 0:
                break
            target_spots = (
                [s for s in spot_nodes if node_own_chain_bit[s] & missing_cm]
                if chains_only
                else spot_nodes
            )
            if not target_spots:
                break
            best_key = None
            best_ins = None
            for pi in range(P):
                cur_psm = l1_sm[pi] | l2_sm[pi]
                for leg_id in (1, 2):
                    if leg_id == 2 and not has_leg2[pi]:
                        continue
                    nodes = leg1_list[pi] if leg_id == 1 else leg2_list[pi]
                    fixed_end = leg1_fixed_end[pi] if leg_id == 1 else leg2_fixed_end[pi]
                    s_cap = leg1_step_cap[pi] if leg_id == 1 else leg2_step_cap[pi]
                    f_cap = leg1_fuel_cap[pi] if leg_id == 1 else leg2_fuel_cap[pi]
                    cur_ls = l1_steps[pi] if leg_id == 1 else l2_steps[pi]
                    if s_cap <= 0:
                        continue
                    max_pos = len(nodes) - 1 if fixed_end else len(nodes)
                    for sn_cand in target_spots:
                        if cur_psm & node_own_spot_bit[sn_cand]:
                            continue
                        pos = _cheapest_insert_pos(fast_mat, nodes, fixed_end, sn_cand)
                        if pos < 1 or pos > max_pos:
                            continue
                        trial = nodes[:pos] + [sn_cand] + nodes[pos:]
                        ns, nf, nsm, ncm, nem = _eval_leg_hybrid(fast_mat, eco_mat, trial, s_cap, f_cap)
                        if ns >= INF_COST:
                            continue
                        if leg_id == 1:
                            old = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi])
                            l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns, nf, nsm, ncm, nem
                            sc, tcm = compute_score_and_mask()
                            l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old
                        else:
                            old = (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
                            l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns, nf, nsm, ncm, nem
                            sc, tcm = compute_score_and_mask()
                            l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old
                        gain = sc - cur_score
                        if gain <= 0:
                            continue
                        ds = max(1, ns - cur_ls)
                        key = (gain // ds, gain) if chains_only else (gain, -ds)
                        if best_key is None or key > best_key:
                            best_key = key
                            best_ins = (pi, leg_id, pos, sn_cand, ns, nf, nsm, ncm, nem, sc, tcm)
            if best_ins is None:
                break
            pi, leg_id, pos, sn_cand, ns, nf, nsm, ncm, nem, sc, tcm = best_ins
            if leg_id == 1:
                leg1_list[pi].insert(pos, sn_cand)
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns, nf, nsm, ncm, nem
            else:
                leg2_list[pi].insert(pos, sn_cand)
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns, nf, nsm, ncm, nem
            cur_score, cur_team_cm = sc, tcm

    if warm_tours is None:
        greedy_insert_pass(chains_only=True)
    for pi in range(P):
        leg1_list[pi] = _two_opt_tighten_leg(
            fast_mat, eco_mat, leg1_list[pi], leg1_fixed_end[pi], leg1_step_cap[pi], leg1_fuel_cap[pi]
        )
        l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = _eval_leg_hybrid(
            fast_mat, eco_mat, leg1_list[pi], leg1_step_cap[pi], leg1_fuel_cap[pi]
        )
        if has_leg2[pi]:
            leg2_list[pi] = _two_opt_tighten_leg(
                fast_mat, eco_mat, leg2_list[pi], leg2_fixed_end[pi], leg2_step_cap[pi], leg2_fuel_cap[pi]
            )
            l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = _eval_leg_hybrid(
                fast_mat, eco_mat, leg2_list[pi], leg2_step_cap[pi], leg2_fuel_cap[pi]
            )
    cur_score, cur_team_cm = compute_score_and_mask()
    greedy_insert_pass(chains_only=True)
    greedy_insert_pass(chains_only=False)

    best_score = cur_score
    best_l1 = [x[:] for x in leg1_list]
    best_l2 = [x[:] for x in leg2_list]
    best_em1 = l1_em[:]
    best_em2 = l2_em[:]

    t_start = time.perf_counter()
    total_dur = max(0.002, deadline - t_start)
    temp_init = 2_400_000.0
    temp_final = 800.0
    temp = temp_init
    iters = 0
    reheated = False

    def get_leg_info(pi: int, leg_id: int):
        if leg_id == 1:
            return leg1_list[pi], leg1_fixed_end[pi], leg1_step_cap[pi], leg1_fuel_cap[pi]
        return leg2_list[pi], leg2_fixed_end[pi], leg2_step_cap[pi], leg2_fuel_cap[pi]

    def interior_bounds(nodes: List[int], fixed_end: bool) -> Tuple[int, int]:
        hi = len(nodes) - 2 if fixed_end else len(nodes) - 1
        return 1, hi

    def pick_candidate_spot(nodes: List[int], pi_mask: int) -> int:
        anchor = nodes[rng.randrange(len(nodes))]
        near = nearest_spots[anchor]
        missing_cm = all_chains_mask & ~cur_team_cm
        if missing_cm and rng.random() < 0.72:
            for s in near:
                if (node_own_chain_bit[s] & missing_cm) and not (pi_mask & node_own_spot_bit[s]):
                    if rng.random() < 0.75:
                        return s
        if rng.random() < 0.78:
            # Pick among top 5 nearest unvisited spots to `anchor`!
            k_found = 0
            last_s = -1
            for s in near:
                if not (pi_mask & node_own_spot_bit[s]):
                    last_s = s
                    if rng.random() < 0.45 or k_found >= 4:
                        return s
                    k_found += 1
            if last_s >= 0:
                return last_s
        return spot_nodes[rng.randrange(len(spot_nodes))]

    while True:
        if (iters & 63) == 0:
            now = time.perf_counter()
            if now >= deadline:
                break
            frac = min(1.0, (now - t_start) / total_dur)
            if frac >= 0.65 and not reheated:
                reheated = True
                for pi in range(P):
                    leg1_list[pi] = best_l1[pi][:]
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = _eval_leg_hybrid(
                        fast_mat, eco_mat, leg1_list[pi], leg1_step_cap[pi], leg1_fuel_cap[pi]
                    )
                    if has_leg2[pi]:
                        leg2_list[pi] = best_l2[pi][:]
                        l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = _eval_leg_hybrid(
                            fast_mat, eco_mat, leg2_list[pi], leg2_step_cap[pi], leg2_fuel_cap[pi]
                        )
                cur_score, cur_team_cm = compute_score_and_mask()
            temp = temp_init * ((temp_final / temp_init) ** frac)
        iters += 1

        op = rng.randrange(100)
        pi = rng.randrange(P)
        leg_id = 2 if (has_leg2[pi] and leg2_step_cap[pi] > 0 and rng.random() < 0.5) else 1
        nodes, fixed_end, s_cap, f_cap = get_leg_info(pi, leg_id)
        if s_cap <= 0:
            continue

        if op < 26:
            # Op 1: Nearest-Neighbor Guided Cheapest-Slot Insert
            p_mask = l1_sm[pi] | l2_sm[pi]
            sn_cand = pick_candidate_spot(nodes, p_mask)
            if p_mask & node_own_spot_bit[sn_cand]:
                continue
            pos = _cheapest_insert_pos(fast_mat, nodes, fixed_end, sn_cand)
            trial = nodes[:pos] + [sn_cand] + nodes[pos:]
            ns, nf, nsm, ncm, nem = _eval_leg_hybrid(fast_mat, eco_mat, trial, s_cap, f_cap)
            if ns >= INF_COST:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns, nf, nsm, ncm, nem
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns, nf, nsm, ncm, nem
            sc, tcm = compute_score_and_mask()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score, cur_team_cm = sc, tcm
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old_vals

        elif op < 35:
            # Op 2: Remove interior node
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi < lo:
                continue
            rm_idx = rng.randint(lo, hi)
            trial = nodes[:rm_idx] + nodes[rm_idx + 1 :]
            ns, nf, nsm, ncm, nem = _eval_leg_hybrid(fast_mat, eco_mat, trial, s_cap, f_cap)
            if ns >= INF_COST:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns, nf, nsm, ncm, nem
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns, nf, nsm, ncm, nem
            sc, tcm = compute_score_and_mask()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score, cur_team_cm = sc, tcm
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old_vals

        elif op < 52:
            # Op 3: Guided Replace
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi < lo:
                continue
            rm_idx = rng.randint(lo, hi)
            reduced = nodes[:rm_idx] + nodes[rm_idx + 1 :]
            p_mask = l1_sm[pi] | l2_sm[pi]
            sn_cand = pick_candidate_spot(reduced, p_mask)
            if sn_cand == nodes[rm_idx] or (p_mask & node_own_spot_bit[sn_cand]):
                continue
            best_pos = _cheapest_insert_pos(fast_mat, reduced, fixed_end, sn_cand)
            trial = reduced[:best_pos] + [sn_cand] + reduced[best_pos:]
            ns, nf, nsm, ncm, nem = _eval_leg_hybrid(fast_mat, eco_mat, trial, s_cap, f_cap)
            if ns >= INF_COST:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns, nf, nsm, ncm, nem
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns, nf, nsm, ncm, nem
            sc, tcm = compute_score_and_mask()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score, cur_team_cm = sc, tcm
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old_vals

        elif op < 64:
            # Op 4: 2-Opt (+ opportunistic Udon fill when steps saved!)
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi - lo < 1:
                continue
            i = rng.randint(lo, hi - 1)
            j = rng.randint(i + 1, hi)
            trial = nodes[:i] + nodes[i : j + 1][::-1] + nodes[j + 1 :]
            cur_ls = l1_steps[pi] if leg_id == 1 else l2_steps[pi]
            ns, nf, nsm, ncm, nem = _eval_leg_hybrid(fast_mat, eco_mat, trial, s_cap, f_cap)
            if ns >= INF_COST:
                continue
            if ns < cur_ls and rng.random() < 0.55:
                other_sm = l2_sm[pi] if leg_id == 1 else l1_sm[pi]
                sn_c = pick_candidate_spot(trial, nsm | other_sm)
                if not ((nsm | other_sm) & node_own_spot_bit[sn_c]):
                    bp = _cheapest_insert_pos(fast_mat, trial, fixed_end, sn_c)
                    t2 = trial[:bp] + [sn_c] + trial[bp:]
                    ns2, nf2, nsm2, ncm2, nem2 = _eval_leg_hybrid(fast_mat, eco_mat, t2, s_cap, f_cap)
                    if ns2 < INF_COST:
                        trial, ns, nf, nsm, ncm, nem = t2, ns2, nf2, nsm2, ncm2, nem2
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns, nf, nsm, ncm, nem
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns, nf, nsm, ncm, nem
            sc, tcm = compute_score_and_mask()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score, cur_team_cm = sc, tcm
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old_vals

        elif op < 73:
            # Op 5: Or-Opt-1 relocate at cheapest slot
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi - lo < 1:
                continue
            src_i = rng.randint(lo, hi)
            val_node = nodes[src_i]
            reduced = nodes[:src_i] + nodes[src_i + 1 :]
            dst_i = _cheapest_insert_pos(fast_mat, reduced, fixed_end, val_node)
            if dst_i == src_i:
                max_pos = len(reduced) - 1 if fixed_end else len(reduced)
                dst_i = rng.randint(1, max_pos)
            trial = reduced[:dst_i] + [val_node] + reduced[dst_i:]
            ns, nf, nsm, ncm, nem = _eval_leg_hybrid(fast_mat, eco_mat, trial, s_cap, f_cap)
            if ns >= INF_COST:
                continue
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns, nf, nsm, ncm, nem
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns, nf, nsm, ncm, nem
            sc, tcm = compute_score_and_mask()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score, cur_team_cm = sc, tcm
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old_vals

        elif op < 83 and P >= 2:
            # Op 6: Cross-Patrol Relocate
            pj = (pi + 1 + rng.randrange(P - 1)) % P
            leg_b = 2 if (has_leg2[pj] and leg2_step_cap[pj] > 0 and rng.random() < 0.5) else 1
            lo_a, hi_a = interior_bounds(nodes, fixed_end)
            if hi_a < lo_a:
                continue
            rm_a = rng.randint(lo_a, hi_a)
            moved_n = nodes[rm_a]
            if (l1_sm[pj] | l2_sm[pj]) & node_own_spot_bit[moved_n]:
                continue
            nodes_b, fe_b, sc_b, fc_b = get_leg_info(pj, leg_b)
            if sc_b <= 0:
                continue
            trial_a = nodes[:rm_a] + nodes[rm_a + 1 :]
            ns_a, nf_a, nsm_a, ncm_a, nem_a = _eval_leg_hybrid(fast_mat, eco_mat, trial_a, s_cap, f_cap)
            if ns_a >= INF_COST:
                continue
            best_pb = _cheapest_insert_pos(fast_mat, nodes_b, fe_b, moved_n)
            trial_b = nodes_b[:best_pb] + [moved_n] + nodes_b[best_pb:]
            ns_b, nf_b, nsm_b, ncm_b, nem_b = _eval_leg_hybrid(fast_mat, eco_mat, trial_b, sc_b, fc_b)
            if ns_b >= INF_COST:
                continue
            old_a = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            old_b = (l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj], l1_em[pj]) if leg_b == 1 else (l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj], l2_em[pj])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns_a, nf_a, nsm_a, ncm_a, nem_a
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns_a, nf_a, nsm_a, ncm_a, nem_a
            if leg_b == 1:
                l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj], l1_em[pj] = ns_b, nf_b, nsm_b, ncm_b, nem_b
            else:
                l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj], l2_em[pj] = ns_b, nf_b, nsm_b, ncm_b, nem_b
            sc, tcm = compute_score_and_mask()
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
                cur_score, cur_team_cm = sc, tcm
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old_a
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old_a
                if leg_b == 1:
                    l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj], l1_em[pj] = old_b
                else:
                    l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj], l2_em[pj] = old_b

        elif op < 90 and P >= 2:
            # Op 7: Cross-Patrol 2-Swap with Cheapest-Position Reinsertion!
            pj = (pi + 1 + rng.randrange(P - 1)) % P
            leg_b = 2 if (has_leg2[pj] and leg2_step_cap[pj] > 0 and rng.random() < 0.5) else 1
            nodes_b, fe_b, sc_b, fc_b = get_leg_info(pj, leg_b)
            if sc_b <= 0:
                continue
            lo_a, hi_a = interior_bounds(nodes, fixed_end)
            lo_b, hi_b = interior_bounds(nodes_b, fe_b)
            if hi_a < lo_a or hi_b < lo_b:
                continue
            ia = rng.randint(lo_a, hi_a)
            ib = rng.randint(lo_b, hi_b)
            na, nb = nodes[ia], nodes_b[ib]
            if na == nb:
                continue
            red_a = nodes[:ia] + nodes[ia + 1 :]
            red_b = nodes_b[:ib] + nodes_b[ib + 1 :]
            pa = _cheapest_insert_pos(fast_mat, red_a, fixed_end, nb)
            pb = _cheapest_insert_pos(fast_mat, red_b, fe_b, na)
            trial_a = red_a[:pa] + [nb] + red_a[pa:]
            trial_b = red_b[:pb] + [na] + red_b[pb:]
            ns_a, nf_a, nsm_a, ncm_a, nem_a = _eval_leg_hybrid(fast_mat, eco_mat, trial_a, s_cap, f_cap)
            if ns_a >= INF_COST:
                continue
            ns_b, nf_b, nsm_b, ncm_b, nem_b = _eval_leg_hybrid(fast_mat, eco_mat, trial_b, sc_b, fc_b)
            if ns_b >= INF_COST:
                continue
            old_a = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            old_b = (l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj], l1_em[pj]) if leg_b == 1 else (l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj], l2_em[pj])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns_a, nf_a, nsm_a, ncm_a, nem_a
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns_a, nf_a, nsm_a, ncm_a, nem_a
            if leg_b == 1:
                l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj], l1_em[pj] = ns_b, nf_b, nsm_b, ncm_b, nem_b
            else:
                l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj], l2_em[pj] = ns_b, nf_b, nsm_b, ncm_b, nem_b
            sc, tcm = compute_score_and_mask()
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
                cur_score, cur_team_cm = sc, tcm
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old_a
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old_a
                if leg_b == 1:
                    l1_steps[pj], l1_fuel[pj], l1_sm[pj], l1_cm[pj], l1_em[pj] = old_b
                else:
                    l2_steps[pj], l2_fuel[pj], l2_sm[pj], l2_cm[pj], l2_em[pj] = old_b

        elif op < 95 and has_leg2[pi] and leg2_step_cap[pi] > 0:
            # Op 8: Cross-Leg Transfer with Cheapest-Position Reinsertion
            src_leg = leg_id
            dst_leg = 2 if src_leg == 1 else 1
            nodes_d, fe_d, sc_d, fc_d = get_leg_info(pi, dst_leg)
            if sc_d <= 0:
                continue
            lo_s, hi_s = interior_bounds(nodes, fixed_end)
            if hi_s < lo_s:
                continue
            rm_s = rng.randint(lo_s, hi_s)
            mv_n = nodes[rm_s]
            trial_s = nodes[:rm_s] + nodes[rm_s + 1 :]
            ns_s, nf_s, nsm_s, ncm_s, nem_s = _eval_leg_hybrid(fast_mat, eco_mat, trial_s, s_cap, f_cap)
            if ns_s >= INF_COST:
                continue
            dst_pos = _cheapest_insert_pos(fast_mat, nodes_d, fe_d, mv_n)
            trial_d = nodes_d[:dst_pos] + [mv_n] + nodes_d[dst_pos:]
            ns_d, nf_d, nsm_d, ncm_d, nem_d = _eval_leg_hybrid(fast_mat, eco_mat, trial_d, sc_d, fc_d)
            if ns_d >= INF_COST:
                continue
            old1 = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi])
            old2 = (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            if src_leg == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns_s, nf_s, nsm_s, ncm_s, nem_s
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns_d, nf_d, nsm_d, ncm_d, nem_d
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns_s, nf_s, nsm_s, ncm_s, nem_s
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns_d, nf_d, nsm_d, ncm_d, nem_d
            sc, tcm = compute_score_and_mask()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if src_leg == 1:
                    leg1_list[pi], leg2_list[pi] = trial_s, trial_d
                else:
                    leg2_list[pi], leg1_list[pi] = trial_s, trial_d
                cur_score, cur_team_cm = sc, tcm
            else:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old1
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old2

        else:
            # Op 9: LNS Ruin-and-Recreate (removes 2..3 interior nodes + re-packs missing chains & nearby Udons)
            lo, hi = interior_bounds(nodes, fixed_end)
            if hi - lo < 1:
                continue
            k_rm = min(hi - lo + 1, rng.randint(2, 3))
            start_rm = rng.randint(lo, hi - k_rm + 1)
            trial = nodes[:start_rm] + nodes[start_rm + k_rm :]
            ns, nf, nsm, ncm, nem = _eval_leg_hybrid(fast_mat, eco_mat, trial, s_cap, f_cap)
            if ns >= INF_COST:
                continue
            other_leg_sm = l2_sm[pi] if leg_id == 1 else l1_sm[pi]
            missing_cm = all_chains_mask & ~cur_team_cm
            anchor = trial[min(start_rm, len(trial) - 1)]
            near = nearest_spots[anchor]
            cands_lns = [s for s in near if not ((nsm | other_leg_sm) & node_own_spot_bit[s])]
            if missing_cm:
                cands_lns.sort(key=lambda s: 0 if (node_own_chain_bit[s] & missing_cm) else 1)
            for sn_cand in cands_lns[:8]:
                if (nsm | other_leg_sm) & node_own_spot_bit[sn_cand]:
                    continue
                bp = _cheapest_insert_pos(fast_mat, trial, fixed_end, sn_cand)
                cand_t = trial[:bp] + [sn_cand] + trial[bp:]
                cs, cf, csm, ccm, cem = _eval_leg_hybrid(fast_mat, eco_mat, cand_t, s_cap, f_cap)
                if cs < INF_COST:
                    trial, ns, nf, nsm, ncm, nem = cand_t, cs, cf, csm, ccm, cem
            old_vals = (l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi]) if leg_id == 1 else (l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi])
            if leg_id == 1:
                l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = ns, nf, nsm, ncm, nem
            else:
                l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = ns, nf, nsm, ncm, nem
            sc, tcm = compute_score_and_mask()
            delta = sc - cur_score
            if delta >= 0 or rng.random() < math.exp(max(-50.0, delta / temp)):
                if leg_id == 1:
                    leg1_list[pi] = trial
                else:
                    leg2_list[pi] = trial
                cur_score, cur_team_cm = sc, tcm
            else:
                if leg_id == 1:
                    l1_steps[pi], l1_fuel[pi], l1_sm[pi], l1_cm[pi], l1_em[pi] = old_vals
                else:
                    l2_steps[pi], l2_fuel[pi], l2_sm[pi], l2_cm[pi], l2_em[pi] = old_vals

        if cur_score > best_score:
            best_score = cur_score
            best_l1 = [x[:] for x in leg1_list]
            best_l2 = [x[:] for x in leg2_list]
            best_em1 = l1_em[:]
            best_em2 = l2_em[:]

    return (
        {
            patrols[pi].agent_id: (best_l1[pi], best_l2[pi], best_em1[pi], best_em2[pi])
            for pi in range(P)
        },
        best_score,
    )


def _expand_leg_moves_hybrid(
    fast_mat: FlatModeMatrix,
    eco_mat: FlatModeMatrix,
    nodes: List[int],
    eco_edge_mask: int,
) -> Tuple[List[AgentAction], int, int]:
    if len(nodes) <= 1:
        return [], 0, 0
    size = fast_mat.size
    acts: List[AgentAction] = []
    tot_s = 0
    tot_f = 0
    prev = nodes[0]
    for i in range(1, len(nodes)):
        cur = nodes[i]
        if cur == prev:
            continue
        e = prev * size + cur
        mat = eco_mat if (eco_edge_mask & (1 << (i - 1))) else fast_mat
        tot_s += mat.steps[e]
        tot_f += mat.fuel[e]
        for cell_id in mat.paths[e][1:]:
            acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=cell_id))
        prev = cur
    return acts, tot_s, tot_f


def materialize_schedule_plan(
    ctx: DayBitmaskContext,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    schedule: TankerSchedule,
    patrol_tours: Dict[int, Tuple[List[int], List[int], int, int]],
    day_steps: int,
    current_day: int,
    match_days: int,
    steps_per_day: List[int],
    all_collected_chains: Set[int],
) -> Dict[int, List[AgentAction]]:
    is_final_day = current_day >= match_days
    raw_plan: Dict[int, List[AgentAction]] = {}
    patrols = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    refuels = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.REFUEL]
    locked_patrols: Set[int] = set()

    # 1. Materialize patrol trajectories
    for ag in patrols:
        aid = ag.agent_id
        asg = schedule.patrol_assignments[aid]
        leg1, leg2, em1, em2 = patrol_tours[aid]
        acts1, s1, _ = _expand_leg_moves_hybrid(ctx.fast, ctx.eco, leg1, em1)
        if asg.kind == PatrolTourKind.MID_SPLIT:
            acts_total = list(acts1)
            used = s1
            if used < asg.mid_step:
                w = asg.mid_step - used
                acts_total.append(AgentAction(AgentActionType.WAIT, wait_steps=w))
                used = asg.mid_step
            acts2, s2, _ = _expand_leg_moves_hybrid(ctx.fast, ctx.eco, leg2, em2)
            acts_total.extend(acts2)
            used += s2
            if asg.eod_hub_node >= 0:
                locked_patrols.add(aid)
        elif asg.kind == PatrolTourKind.EOD_HUB:
            acts_total = list(acts1)
            locked_patrols.add(aid)
        else:
            acts_total = list(acts1)
        raw_plan[aid] = acts_total

    # 2. Materialize tanker trajectories & chain `plan_dynamic_intercepts` on any remaining tanker steps!
    if schedule.fixed_tanker_plans is not None:
        for r in refuels:
            raw_plan[r.agent_id] = list(schedule.fixed_tanker_plans.get(r.agent_id, []))
    elif refuels:
        locked_prefixes: Dict[int, Tuple[List[AgentAction], int, int, Set[int]]] = {}
        all_full_eod = True
        for r in refuels:
            rid = r.agent_id
            stops = schedule.tanker_stops.get(rid, [])
            acts_r: List[AgentAction] = []
            used_r = 0
            cur_node = ctx.cell_to_node[r.cell_id]
            serviced: Set[int] = set()
            for st in stops:
                leg_acts, ls, _ = _expand_leg_moves_hybrid(ctx.tanker, ctx.tanker, [cur_node, st.hub_node], 0)
                acts_r.extend(leg_acts)
                used_r += ls
                if used_r < st.sync_step:
                    w = st.sync_step - used_r
                    acts_r.append(AgentAction(AgentActionType.WAIT, wait_steps=w))
                    used_r += w
                cur_node = st.hub_node
                for pid, pa in schedule.patrol_assignments.items():
                    if (pa.kind == PatrolTourKind.MID_SPLIT and pa.mid_hub_node == st.hub_node and pa.mid_step == st.sync_step) or (
                        pa.kind == PatrolTourKind.EOD_HUB and pa.eod_hub_node == st.hub_node and st.sync_step == day_steps
                    ):
                        serviced.add(pid)
            raw_plan[rid] = acts_r
            end_rc = ctx.node_cells[cur_node]
            if stops:
                locked_prefixes[rid] = (acts_r, end_rc, used_r, serviced)
            if used_r < day_steps:
                all_full_eod = False

        if not all_full_eod:
            try:
                dyn_r = plan_dynamic_intercepts(
                    game_map=game_map,
                    refuels=refuels,
                    patrols=patrols,
                    patrol_plans=raw_plan,
                    max_steps=day_steps,
                    locked_prefixes=locked_prefixes if locked_prefixes else None,
                )
                for rid, r_acts in dyn_r.items():
                    raw_plan[rid] = r_acts
            except Exception:
                pass

    # 3. Apply `CrossDayPositioner` ONLY when no patrol has a locked EOD hub (or preserve locked EOD patrols!)
    if not locked_patrols:
        try:
            all_map_chains = {s.chain_id for s in game_map.spots.values() if s.max_stock > 0}
            unseen = all_map_chains - all_collected_chains
            ext = CrossDayPositioner.extend_daily_plans(
                game_map=game_map,
                agents=agents,
                base_plans=raw_plan,
                max_steps=day_steps,
                current_day=current_day,
                match_days=match_days,
                next_day_chains=unseen if unseen else all_map_chains,
                steps_per_day=steps_per_day,
            )
            padded_ext = pad_plan(game_map, agents, ext, day_steps)
            r_ext = simulate_day(game_map, agents, padded_ext, day_steps, strict=True)
            if r_ext.valid:
                return padded_ext
        except Exception:
            pass

    return pad_plan(game_map, agents, raw_plan, day_steps)


def _extract_stage2_boost_from_plan(
    base_plan: Dict[int, List[AgentAction]],
    game_map: GameMap,
    agents: Dict[int, AgentState],
    all_collected_chains: Set[int],
    day_steps: int,
    current_day: int,
    match_days: int,
    steps_per_day: List[int],
    prev_stays: Optional[Dict[int, int]],
    busy_th: float,
    jam_th: float,
    players: int,
    budget_sec: float,
    seed: int,
    existing_ctx: Optional[DayBitmaskContext] = None,
) -> Optional[Dict[int, List[AgentAction]]]:
    """
    Stage 2 Closed-Loop Free-Fuel Udon Explosion:
    Traces exact `(step, cell_id)` tanker-patrol co-locations from `base_plan`, locks the tanker
    trajectory verbatim, converts every refueled patrol into `MID_SPLIT(cell_ref, t_ref)` so all
    pre-refuel fuel is 100% free and `leg2` starts at `max_fuel`, and warm-starts Bitmask SA!
    """
    t_s2_start = time.perf_counter()
    s2_deadline = t_s2_start + budget_sec
    if budget_sec < 0.03:
        return None
    refuels = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.REFUEL]
    patrols = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    if not refuels or not patrols:
        return None

    padded_base = pad_plan(game_map, agents, base_plan, day_steps)
    r_trace = simulate_day(game_map, agents, padded_base, day_steps, strict=True, record_trace=True)
    if not r_trace.valid or not r_trace.trace:
        return None

    # Find each patrol's latest refuel co-location `(t_ref, cell_ref)` across `t = 1 .. day_steps`
    r_ids = [r.agent_id for r in refuels]
    last_refuel: Dict[int, Tuple[int, int]] = {}
    for t_idx, frame in enumerate(r_trace.trace):
        t_step = t_idx + 1
        t_cells = {frame[rid][0] for rid in r_ids}
        for p in patrols:
            pc, _ = frame[p.agent_id]
            if pc in t_cells:
                last_refuel[p.agent_id] = (t_step, pc)

    if not last_refuel:
        return None

    extra_cells = list({c for _, c in last_refuel.values()})
    if (
        existing_ctx is not None
        and all(c in existing_ctx.cell_to_node for c in extra_cells)
        and all(p.cell_id in existing_ctx.cell_to_node for p in patrols)
    ):
        ctx2 = existing_ctx
    else:
        ctx2 = build_day_bitmask_context(
            game_map,
            agents,
            all_collected_chains,
            current_day=current_day,
            match_days=match_days,
            prev_day_road_stays=prev_stays,
            busy_threshold=busy_th,
            jam_threshold=jam_th,
            players=players,
            max_plain_hubs=0,
            extra_hub_cells=extra_cells,
            fast_eco_only=True,
        )
    if time.perf_counter() + 0.012 >= s2_deadline:
        return None

    # Extract ordered spot nodes visited by each patrol before and after `t_ref` for warm-starting
    asg2: Dict[int, PatrolAssignment] = {}
    warm2: Dict[int, Tuple[List[int], List[int]]] = {}
    for p in patrols:
        pid = p.agent_id
        sn = ctx2.cell_to_node[p.cell_id]
        if pid in last_refuel:
            t_ref, c_ref = last_refuel[pid]
            h_node = ctx2.cell_to_node[c_ref]
            pre_spots: List[int] = [sn]
            post_spots: List[int] = [h_node]
            seen_s: Set[int] = set()
            for t_idx, frame in enumerate(r_trace.trace):
                t_step = t_idx + 1
                pc, _ = frame[pid]
                if pc in game_map.spots and pc in ctx2.cell_to_node and pc not in seen_s:
                    seen_s.add(pc)
                    s_node = ctx2.cell_to_node[pc]
                    if t_step <= t_ref:
                        if s_node != pre_spots[-1]:
                            pre_spots.append(s_node)
                    else:
                        if s_node != post_spots[-1]:
                            post_spots.append(s_node)
            if pre_spots[-1] != h_node:
                pre_spots.append(h_node)
            asg2[pid] = PatrolAssignment(pid, PatrolTourKind.MID_SPLIT, mid_hub_node=h_node, mid_step=t_ref)
            warm2[pid] = (pre_spots, post_spots)
        else:
            u_spots: List[int] = [sn]
            seen_u: Set[int] = set()
            for frame in r_trace.trace:
                pc, _ = frame[pid]
                if pc in game_map.spots and pc in ctx2.cell_to_node and pc not in seen_u:
                    seen_u.add(pc)
                    s_node = ctx2.cell_to_node[pc]
                    if s_node != u_spots[-1]:
                        u_spots.append(s_node)
            asg2[pid] = PatrolAssignment(pid, PatrolTourKind.UNASSISTED)
            warm2[pid] = (u_spots, [])

    fixed_t_plans = {r.agent_id: list(padded_base[r.agent_id]) for r in refuels}
    sched2 = TankerSchedule(
        name="stage2_free_fuel_boost",
        tanker_stops={r.agent_id: [] for r in refuels},
        patrol_assignments=asg2,
        fixed_tanker_plans=fixed_t_plans,
    )
    tours2, _ = run_two_leg_bitmask_sa(
        ctx2,
        game_map,
        agents,
        sched2,
        day_steps,
        current_day,
        match_days,
        s2_deadline,
        seed,
        warm_tours=warm2,
    )
    return materialize_schedule_plan(
        ctx2,
        game_map,
        agents,
        sched2,
        tours2,
        day_steps,
        current_day,
        match_days,
        steps_per_day,
        all_collected_chains,
    )


def _solve_schedule_worker(
    ctx: DayBitmaskContext,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    schedule: TankerSchedule,
    day_steps: int,
    current_day: int,
    match_days: int,
    steps_per_day: List[int],
    all_collected_chains: Set[int],
    prev_stays: Optional[Dict[int, int]],
    busy_th: float,
    jam_th: float,
    players: int,
    budget_sec: float,
    seed: int,
) -> List[Dict[int, List[AgentAction]]]:
    t0 = time.perf_counter()
    use_stage2 = (current_day < match_days or any(a.agent_type == AgentType.REFUEL for a in agents.values())) and budget_sec >= 0.10 and schedule.name in (
        "S0_minimal_rescue",
        "S1_mid_plus_dyn_chase",
    )
    b1 = budget_sec * (0.48 if use_stage2 else 1.0)
    tours, _ = run_two_leg_bitmask_sa(
        ctx, game_map, agents, schedule, day_steps, current_day, match_days, t0 + max(0.005, b1), seed
    )
    plan1 = materialize_schedule_plan(
        ctx,
        game_map,
        agents,
        schedule,
        tours,
        day_steps,
        current_day,
        match_days,
        steps_per_day,
        all_collected_chains,
    )
    out = [plan1]
    if use_stage2:
        rem = (t0 + budget_sec) - time.perf_counter()
        if rem >= 0.04:
            boosted = _extract_stage2_boost_from_plan(
                plan1,
                game_map,
                agents,
                all_collected_chains,
                day_steps,
                current_day,
                match_days,
                steps_per_day,
                prev_stays,
                busy_th,
                jam_th,
                players,
                rem,
                seed + 7919,
            )
            if boosted is not None:
                out.append(boosted)
    return out


def _get_native_engine(allow_legacy_fallback: bool = True):
    try:
        from solver.rust_v2_bridge import get_rust_v2_engine

        v2 = get_rust_v2_engine()
        if v2 is not None:
            return v2
    except Exception:
        pass
    if allow_legacy_fallback:
        try:
            from fast_core.bridge import get_winner_engine

            return get_winner_engine()
        except Exception:
            return None
    return None


def _extract_dense_spot_tours_from_plan(
    game_map: GameMap,
    agents: Dict[int, AgentState],
    plan: Dict[int, List[AgentAction]],
    spot_id_to_dense: Dict[int, int],
) -> List[List[int]]:
    tours: List[List[int]] = []
    for aid in sorted(agents):
        ag = agents[aid]
        if ag.agent_type != AgentType.PATROL:
            tours.append([])
            continue
        cur = ag.cell_id
        seen_spots = set(ag.daily_collected_spots)
        seq: List[int] = []
        sp0 = game_map.spots.get(cur)
        if sp0 is not None and sp0.current_stock > 0 and sp0.spot_id not in seen_spots:
            dense = spot_id_to_dense.get(sp0.spot_id)
            if dense is not None:
                seq.append(dense)
                seen_spots.add(sp0.spot_id)
        for act in plan.get(aid, []):
            if act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                cur = act.target_cell_id
                sp = game_map.spots.get(cur)
                if sp is not None and sp.current_stock > 0 and sp.spot_id not in seen_spots:
                    dense = spot_id_to_dense.get(sp.spot_id)
                    if dense is not None:
                        seq.append(dense)
                        seen_spots.add(sp.spot_id)
        tours.append(seq)
    return tours


def _extract_step_aligned_prefix(
    game_map: GameMap,
    start_cell: int,
    actions: List[AgentAction],
    target_step: int,
) -> Tuple[List[AgentAction], int, int]:
    """
    Exact Q6 action-phase slicer: returns `(prefix_actions, cell_at_target_step, used_steps)`
    such that `cell[aid]` at EVERY Reflect step `1 .. target_step` matches `actions` 100%,
    and `free_at[aid] == target_step`.
    """
    if target_step <= 0:
        return [], start_cell, 0
    prefix: List[AgentAction] = []
    cur_cell = start_cell
    t = 0
    for act in actions:
        if t >= target_step:
            break
        if act.action_type == AgentActionType.WAIT:
            n = max(1, int(act.wait_steps or 1))
            if t + n <= target_step:
                prefix.append(AgentAction(AgentActionType.WAIT, wait_steps=n))
                t += n
            else:
                prefix.append(AgentAction(AgentActionType.WAIT, wait_steps=target_step - t))
                t = target_step
                break
        elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
            sc = game_map.get_movement_cost(cur_cell).steps
            if t + sc <= target_step:
                prefix.append(AgentAction(AgentActionType.MOVE, target_cell_id=act.target_cell_id))
                t += sc
                cur_cell = act.target_cell_id
            else:
                # Move had arrive_step = t + sc > target_step, so cell remained cur_cell through target_step!
                prefix.append(AgentAction(AgentActionType.WAIT, wait_steps=target_step - t))
                t = target_step
                break
    if t < target_step:
        prefix.append(AgentAction(AgentActionType.WAIT, wait_steps=target_step - t))
        t = target_step
    return prefix, cur_cell, t


def _extract_move_prefix_info(
    game_map: GameMap,
    start_cell: int,
    actions: List[AgentAction],
) -> Tuple[List[AgentAction], int, int]:
    """Strips trailing `WAIT`s and returns `(acts_up_to_last_move, end_cell, stop_step)`."""
    last_move_idx = -1
    for i, act in enumerate(actions):
        if act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
            last_move_idx = i
    if last_move_idx < 0:
        return [], start_cell, 0
    kept = list(actions[: last_move_idx + 1])
    cur = start_cell
    t = 0
    for act in kept:
        if act.action_type == AgentActionType.WAIT:
            t += max(1, int(act.wait_steps or 1))
        elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
            t += game_map.get_movement_cost(cur).steps
            cur = act.target_cell_id
    return kept, cur, t


def _exact_eod_parked_sweep(
    game_map: GameMap,
    refuels: List[AgentState],
    patrols: List[AgentState],
    tanker_prefixes: Dict[int, Tuple[List[AgentAction], int, int]],
    patrol_stops: Dict[int, Tuple[int, int, int]],
    already_full_patrols: Set[int],
    day_steps: int,
    danger_line: int,
    avoid_roads_slack: bool = True,
    path_cache: Optional[Dict[Tuple[int, int, bool], Tuple[int, int, int, Tuple[int, ...]]]] = None,
) -> Tuple[Dict[int, List[AgentAction]], Set[int]]:
    """
    Exact multi-patrol EOD sweep (`4! = 24` permutations for 4 patrols, `< 0.2ms`):
    Visits up to ALL 4 parked patrols sequentially (`t_meet = max(1, t_arr, stop_step[p])`)
    with ZERO wasted wait steps after each co-location, then steps off any road cell!
    Returns `(tanker_plans, claimed_patrol_ids)`.
    """
    terrain = game_map.terrain_grid
    cache = path_cache if path_cache is not None else {}

    def _tk_path(u: int, v: int, offroad: bool = False) -> Tuple[int, Tuple[int, ...]]:
        key = (u, v, offroad)
        res = cache.get(key)
        if res is None:
            res = compute_cell_shortest_path(game_map, u, v, zero_fuel=True, avoid_roads=offroad)
            cache[key] = res
        return res[0], res[3]

    cand_pids = [
        p.agent_id
        for p in patrols
        if p.agent_id not in already_full_patrols and (p.max_fuel - patrol_stops[p.agent_id][2]) > 2
    ]
    patrol_max_f = {p.agent_id: p.max_fuel for p in patrols}

    claimed: Set[int] = set()
    result_plans: Dict[int, List[AgentAction]] = {}

    for r in refuels:
        rid = r.agent_id
        pref_acts, start_c, start_t = tanker_prefixes[rid]
        avail = [pid for pid in cand_pids if pid not in claimed]

        best_val = 0
        best_seq: Tuple[int, ...] = ()

        def _dfs(cur_c: int, cur_t: int, visited: Tuple[int, ...], cur_val: int) -> None:
            nonlocal best_val, best_seq
            # Add road penalty tie-break if ending on road with 0 steps left to escape
            eff_val = cur_val
            if visited and terrain[cur_c] == TerrainType.ROAD and cur_t >= day_steps:
                eff_val -= 2500
            if eff_val > best_val:
                best_val = eff_val
                best_seq = visited

            for pid in avail:
                if pid in visited:
                    continue
                end_c, stop_t, pre_f = patrol_stops[pid]
                ds, _ = _tk_path(cur_c, end_c, False)
                if ds >= INF_COST:
                    continue
                t_meet = max(1, cur_t + ds, stop_t)
                if t_meet > day_steps:
                    continue
                # Instant co-location bonus: ANY other available patrol already parked at `end_c` by `t_meet`
                gain = 0
                co_pids: List[int] = []
                for pj in avail:
                    if pj not in visited:
                        ec_j, st_j, pf_j = patrol_stops[pj]
                        if ec_j == end_c and st_j <= t_meet:
                            deficit = max(0, patrol_max_f[pj] - pf_j)
                            mult = 320 if pf_j < danger_line else 95
                            gain += deficit * mult + (8000 if pf_j == 0 else 0)
                            co_pids.append(pj)
                if not co_pids:
                    continue
                _dfs(end_c, t_meet, visited + tuple(co_pids), cur_val + gain)

        if start_t <= day_steps and avail:
            _dfs(start_c, start_t, (), 0)

        acts_r = list(pref_acts)
        cur_c = start_c
        cur_t = start_t
        emitted: Set[int] = set()
        for pid in best_seq:
            if pid in emitted:
                continue
            end_c, stop_t, _ = patrol_stops[pid]
            ds_fast, cells_fast = _tk_path(cur_c, end_c, False)
            chosen_ds, chosen_cells = ds_fast, cells_fast
            if avoid_roads_slack:
                # Check if off-road path still arrives on time before `max(stop_t, cur_t + ds_fast)` or fits slack!
                ds_off, cells_off = _tk_path(cur_c, end_c, True)
                if ds_off < INF_COST and cur_t + ds_off <= max(stop_t, cur_t + ds_fast):
                    chosen_ds, chosen_cells = ds_off, cells_off
            for nxt_c in chosen_cells[1:]:
                acts_r.append(AgentAction(AgentActionType.MOVE, target_cell_id=nxt_c))
            cur_t += chosen_ds
            cur_c = end_c
            t_meet = max(1, cur_t, stop_t)
            if cur_t < t_meet:
                acts_r.append(AgentAction(AgentActionType.WAIT, wait_steps=t_meet - cur_t))
                cur_t = t_meet
            for pj in avail:
                ec_j, st_j, _ = patrol_stops[pj]
                if ec_j == end_c and st_j <= t_meet:
                    emitted.add(pj)
                    claimed.add(pj)

        # Escape road at EOD if spare step exists
        if terrain[cur_c] == TerrainType.ROAD:
            sc = game_map.get_movement_cost(cur_c).steps
            if cur_t + sc <= day_steps:
                for nb in game_map.get_neighbors(cur_c):
                    if terrain[nb] != TerrainType.POND and terrain[nb] != TerrainType.ROAD:
                        acts_r.append(AgentAction(AgentActionType.MOVE, target_cell_id=nb))
                        cur_t += sc
                        cur_c = nb
                        break

        if cur_t < day_steps:
            acts_r.append(AgentAction(AgentActionType.WAIT, wait_steps=day_steps - cur_t))
        result_plans[rid] = acts_r

    return result_plans, claimed


def _upgrade_tanker_multi_sweep_and_chase(
    base_plan: Dict[int, List[AgentAction]],
    game_map: GameMap,
    agents: Dict[int, AgentState],
    day_steps: int,
    danger_line: int,
    is_final_day: bool,
) -> List[Dict[int, List[AgentAction]]]:
    """
    Takes ANY valid plan, locks mandatory mid-day refuels (`t <= stop_step[patrol]`), and upgrades
    the tanker suffix `[t_lock .. day_steps]` to sweep 2..4 parked patrols and/or dynamic-chase!
    """
    if is_final_day:
        return []
    refuels = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.REFUEL]
    patrols = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    if not refuels or not patrols:
        return []

    padded = pad_plan(game_map, agents, base_plan, day_steps)
    r0 = simulate_day(game_map, agents, padded, day_steps, strict=True, record_trace=True)
    if not r0.valid or not r0.trace:
        return []

    p_move_info: Dict[int, Tuple[List[AgentAction], int, int]] = {}
    for p in patrols:
        p_move_info[p.agent_id] = _extract_move_prefix_info(game_map, p.cell_id, padded[p.agent_id])

    # Identify latest mandatory mid-day lock step per tanker (any co-location where patrol moves AFTER t!)
    t_lock: Dict[int, int] = {r.agent_id: 0 for r in refuels}
    mid_serviced: Dict[int, Set[int]] = {r.agent_id: set() for r in refuels}
    for t_idx, frame in enumerate(r0.trace):
        t_step = t_idx + 1
        for r in refuels:
            rc = frame[r.agent_id][0]
            for p in patrols:
                pid = p.agent_id
                pc = frame[pid][0]
                _, _, stop_t = p_move_info[pid]
                if pc == rc and t_step < stop_t:
                    t_lock[r.agent_id] = max(t_lock[r.agent_id], t_step)
                    mid_serviced[r.agent_id].add(pid)

    # Simulate patrols with ONLY locked tanker prefixes (tankers moved to isolated non-interfering wait? No:
    # simulate patrols with tankers doing prefix + WAIT? Careful: if tanker waits at lock_cell, a patrol passing
    # lock_cell gets refueled only if tanker stays there; to know true `fuel_without_eod_refuel`, check fuel of
    # each patrol right at `max(1, stop_t)` BEFORE any EOD tanker arrives, or at `stop_t` in `r0.trace`!)
    patrol_stops: Dict[int, Tuple[int, int, int]] = {}
    already_full: Set[int] = set()
    tk_prefixes: Dict[int, Tuple[List[AgentAction], int, int]] = {}
    for r in refuels:
        rid = r.agent_id
        tk_prefixes[rid] = _extract_step_aligned_prefix(game_map, r.cell_id, padded[rid], t_lock[rid])

    for p in patrols:
        pid = p.agent_id
        _, end_c, stop_t = p_move_info[pid]
        if stop_t == 0:
            pre_f = p.fuel
        else:
            # Check if `pid` co-located with any tanker strictly after `t_lock` at `stop_t`:
            # Its fuel at `stop_t` BEFORE EOD tanker co-location is `frame[stop_t - 1]` minus last move fuel if EOD tanker met right at `stop_t`
            pre_f = r0.trace[stop_t - 1][pid][1]
            # Verify whether a tanker was on `end_c` at `stop_t` while `stop_t > t_lock[rid]`
            met_after_lock = any(
                r0.trace[stop_t - 1][r.agent_id][0] == end_c and stop_t > t_lock[r.agent_id] for r in refuels
            )
            if met_after_lock:
                # Recompute exact patrol fuel at `stop_t` from its latest mid-day refuel <= min(stop_t - 1, max_lock)
                cur_c = p.cell_id
                cur_f = p.fuel
                cur_t = 0
                for act in p_move_info[pid][0]:
                    if act.action_type == AgentActionType.WAIT:
                        n = max(1, int(act.wait_steps or 1))
                        for s_sub in range(1, n + 1):
                            tau = cur_t + s_sub
                            if any(
                                tau <= t_lock[r.agent_id] and r0.trace[tau - 1][r.agent_id][0] == cur_c
                                for r in refuels
                            ):
                                cur_f = p.max_fuel
                        cur_t += n
                    elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                        mc = game_map.get_movement_cost(cur_c)
                        for s_sub in range(1, mc.steps):
                            tau = cur_t + s_sub
                            if any(
                                tau <= t_lock[r.agent_id] and r0.trace[tau - 1][r.agent_id][0] == cur_c
                                for r in refuels
                            ):
                                cur_f = p.max_fuel
                        cur_t += mc.steps
                        cur_f -= mc.fuel
                        cur_c = act.target_cell_id
                        if any(
                            cur_t <= t_lock[r.agent_id] and r0.trace[cur_t - 1][r.agent_id][0] == cur_c
                            for r in refuels
                        ):
                            cur_f = p.max_fuel
                pre_f = max(0, cur_f)
        patrol_stops[pid] = (end_c, stop_t, pre_f)
        if pre_f >= p.max_fuel:
            already_full.add(pid)

    variants: List[Dict[int, List[AgentAction]]] = []

    # Variant A: Exact Multi-Patrol Parked EOD Sweep
    shared_tk_cache: Dict[Tuple[int, int, bool], Tuple[int, int, int, Tuple[int, ...]]] = {}
    swept_r, _ = _exact_eod_parked_sweep(
        game_map, refuels, patrols, tk_prefixes, patrol_stops, already_full, day_steps, danger_line, path_cache=shared_tk_cache
    )
    cand_a = dict(padded)
    cand_a.update(swept_r)
    variants.append(pad_plan(game_map, agents, cand_a, day_steps))

    # Variant B: Dynamic In-Flight Chase + Post-Chase EOD Parked Sweep!
    try:
        locked_for_dyn: Dict[int, Tuple[List[AgentAction], int, int, Set[int]]] = {}
        for r in refuels:
            rid = r.agent_id
            if t_lock[rid] > 0:
                pref_a, lc, lt = tk_prefixes[rid]
                locked_for_dyn[rid] = (pref_a, lc, lt, set(mid_serviced[rid]))
        dyn_r = plan_dynamic_intercepts(
            game_map=game_map,
            refuels=refuels,
            patrols=patrols,
            patrol_plans={p.agent_id: p_move_info[p.agent_id][0] for p in patrols},
            max_steps=day_steps,
            locked_prefixes=locked_for_dyn if locked_for_dyn else None,
        )
        cand_b = dict(padded)
        cand_b.update(dyn_r)
        padded_b = pad_plan(game_map, agents, cand_b, day_steps)
        rb = simulate_day(game_map, agents, padded_b, day_steps, strict=True, record_trace=True)
        if rb.valid and rb.trace:
            variants.append(padded_b)
            # Also sweep any STILL-unrefueled parked patrols after `dyn_r`'s last refuel!
            tk_pref_b: Dict[int, Tuple[List[AgentAction], int, int]] = {}
            full_b: Set[int] = set(already_full)
            p_stops_b = dict(patrol_stops)
            for r in refuels:
                rid = r.agent_id
                last_useful_t = t_lock[rid]
                for t_idx, frame in enumerate(rb.trace):
                    ts = t_idx + 1
                    rc = frame[rid][0]
                    for p in patrols:
                        if frame[p.agent_id][0] == rc:
                            last_useful_t = max(last_useful_t, ts)
                            if ts >= p_move_info[p.agent_id][2]:
                                full_b.add(p.agent_id)
                                p_stops_b[p.agent_id] = (p_stops_b[p.agent_id][0], p_stops_b[p.agent_id][1], p.max_fuel)
                tk_pref_b[rid] = _extract_step_aligned_prefix(game_map, r.cell_id, padded_b[rid], last_useful_t)
            swept_b2, _ = _exact_eod_parked_sweep(
                game_map, refuels, patrols, tk_pref_b, p_stops_b, full_b, day_steps, danger_line, path_cache=shared_tk_cache
            )
            cand_b2 = dict(padded_b)
            cand_b2.update(swept_b2)
            variants.append(pad_plan(game_map, agents, cand_b2, day_steps))
    except Exception:
        pass

    return variants


def _scavenge_patrol_tails_and_resweep(
    base_plan: Dict[int, List[AgentAction]],
    ctx: DayBitmaskContext,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    all_collected_chains: Set[int],
    day_steps: int,
    current_day: int,
    match_days: int,
    danger_line: int,
    eve_of_bottleneck: bool = False,
    fragile_roads: bool = False,
) -> Optional[Dict[int, List[AgentAction]]]:
    """
    Deterministic Tail Scavenger + EOD Re-Sweep:
    Uses leftover `WAIT` steps at the end of each patrol's day (`stop_step .. day_steps`) to execute:
      - On final day: greedy multi-spot Udon/Chain extensions!
      - On non-final days: 1-spot or out-and-back `end_cell -> s1 -> s_park` loops (`A -> B -> A`!)
        that harvest +1..+2 extra Udons while preserving (or increasing!) distinct-chain overnight
        spot parking AND checking whether `_exact_eod_parked_sweep` still refuels `pid` to 100%!
    """
    is_final_day = current_day >= match_days
    patrols = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    refuels = [agents[aid] for aid in sorted(agents) if agents[aid].agent_type == AgentType.REFUEL]
    if not patrols:
        return None

    padded = pad_plan(game_map, agents, base_plan, day_steps)
    r0 = simulate_day(game_map, agents, padded, day_steps, strict=True, record_trace=True)
    if not r0.valid:
        return None

    # Track remaining stock per spot cell
    left_stock: Dict[int, int] = {cid: sp.current_stock for cid, sp in game_map.spots.items()}
    by_id = {sp.spot_id: sp for sp in game_map.spots.values()}
    for pid, sids in r0.collected.items():
        for sid in sids - agents[pid].daily_collected_spots:
            sp = by_id.get(sid)
            if sp is not None:
                left_stock[sp.cell_id] = max(0, left_stock.get(sp.cell_id, 0) - 1)

    p_moves: Dict[int, List[AgentAction]] = {}
    p_end_c: Dict[int, int] = {}
    p_stop_t: Dict[int, int] = {}
    p_pre_f: Dict[int, int] = {}

    # Compute mandatory tanker lock prefixes
    t_lock: Dict[int, int] = {r.agent_id: 0 for r in refuels}
    for p in patrols:
        acts_m, ec, st = _extract_move_prefix_info(game_map, p.cell_id, padded[p.agent_id])
        p_moves[p.agent_id] = acts_m
        p_end_c[p.agent_id] = ec
        p_stop_t[p.agent_id] = st

    if r0.trace and refuels:
        for t_idx, frame in enumerate(r0.trace):
            ts = t_idx + 1
            for r in refuels:
                rc = frame[r.agent_id][0]
                for p in patrols:
                    if frame[p.agent_id][0] == rc and ts < p_stop_t[p.agent_id]:
                        t_lock[r.agent_id] = max(t_lock[r.agent_id], ts)

    tk_prefixes = {
        r.agent_id: _extract_step_aligned_prefix(game_map, r.cell_id, padded[r.agent_id], t_lock[r.agent_id])
        for r in refuels
    }

    # Exact pre-EOD-refuel fuel for each patrol at `p_stop_t[pid]`
    for p in patrols:
        pid = p.agent_id
        st = p_stop_t[pid]
        if st == 0:
            p_pre_f[pid] = p.fuel
        elif r0.trace:
            cur_c = p.cell_id
            cur_f = p.fuel
            cur_t = 0
            for act in p_moves[pid]:
                if act.action_type == AgentActionType.WAIT:
                    n = max(1, int(act.wait_steps or 1))
                    for s_sub in range(1, n + 1):
                        tau = cur_t + s_sub
                        if any(tau <= t_lock[r.agent_id] and r0.trace[tau - 1][r.agent_id][0] == cur_c for r in refuels):
                            cur_f = p.max_fuel
                    cur_t += n
                elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                    mc = game_map.get_movement_cost(cur_c)
                    for s_sub in range(1, mc.steps):
                        tau = cur_t + s_sub
                        if any(tau <= t_lock[r.agent_id] and r0.trace[tau - 1][r.agent_id][0] == cur_c for r in refuels):
                            cur_f = p.max_fuel
                    cur_t += mc.steps
                    cur_f -= mc.fuel
                    cur_c = act.target_cell_id
                    if any(cur_t <= t_lock[r.agent_id] and r0.trace[cur_t - 1][r.agent_id][0] == cur_c for r in refuels):
                        cur_f = p.max_fuel
            p_pre_f[pid] = max(0, cur_f)
        else:
            p_pre_f[pid] = r0.fuels[pid]

    changed = False
    covered_chains = set(r0.chains)
    collected_by_p = {p.agent_id: set(r0.collected[p.agent_id]) for p in patrols}

    if is_final_day:
        # Greedily extend every patrol until steps or fuel run out!
        for p in patrols:
            pid = p.agent_id
            while True:
                rem_s = day_steps - p_stop_t[pid]
                rem_f = p_pre_f[pid]
                if rem_s < 1 or rem_f < 1:
                    break
                cur_c = p_end_c[pid]
                best_ext = None
                best_key = None
                for sc_cell, sp in game_map.spots.items():
                    if left_stock.get(sc_cell, 0) <= 0 or sp.spot_id in collected_by_p[pid]:
                        continue
                    for offroad in (False, True):
                        ds, df, _, path_c = compute_cell_shortest_path(
                            game_map, cur_c, sc_cell, zero_fuel=False, avoid_roads=offroad
                        )
                        if ds <= rem_s and df <= rem_f and ds < INF_COST:
                            new_ch = 1 if sp.chain_id not in covered_chains else 0
                            new_all = 1 if (new_ch and sp.chain_id not in all_collected_chains) else 0
                            key = (new_all, new_ch, -ds, -df)
                            if best_key is None or key > best_key:
                                best_key = key
                                best_ext = (sp, ds, df, path_c)
                if best_ext is None:
                    break
                sp, ds, df, path_c = best_ext
                for nxt_c in path_c[1:]:
                    p_moves[pid].append(AgentAction(AgentActionType.MOVE, target_cell_id=nxt_c))
                    sp_mid = game_map.spots.get(nxt_c)
                    if sp_mid is not None and left_stock.get(nxt_c, 0) > 0 and sp_mid.spot_id not in collected_by_p[pid]:
                        left_stock[nxt_c] -= 1
                        collected_by_p[pid].add(sp_mid.spot_id)
                        covered_chains.add(sp_mid.chain_id)
                p_stop_t[pid] += ds
                p_pre_f[pid] -= df
                p_end_c[pid] = sp.cell_id
                changed = True
    else:
        tk_scav_cache: Dict[Tuple[int, int, bool], Tuple[int, int, int, Tuple[int, ...]]] = {}
        init_stops = {q.agent_id: (p_end_c[q.agent_id], p_stop_t[q.agent_id], p_pre_f[q.agent_id]) for q in patrols}
        init_full = {q.agent_id for q in patrols if p_pre_f[q.agent_id] >= q.max_fuel}
        _, orig_claimed = (
            _exact_eod_parked_sweep(
                game_map, refuels, patrols, tk_prefixes, init_stops, init_full, day_steps, danger_line, path_cache=tk_scav_cache
            )
            if refuels
            else ({}, set())
        )
        must_keep_claimed = {
            q.agent_id
            for q in patrols
            if q.agent_id in orig_claimed and p_pre_f[q.agent_id] < max(danger_line, (q.max_fuel * 58) // 100)
        }
        # Non-final day: up to 4 greedy extensions per patrol (`cur -> s1` OR `cur -> s1 -> s_park`, incl. `A -> B -> A`!)
        for _round_idx in range(4):
            round_changed = False
            for p in patrols:
                pid = p.agent_id
                rem_s = day_steps - p_stop_t[pid]
                rem_f = p_pre_f[pid]
                if rem_s < 2 or rem_f < 2:
                    continue
                cur_c = p_end_c[pid]
                if cur_c not in ctx.cell_to_node:
                    continue
                u_node = ctx.cell_to_node[cur_c]
                other_parked_chains = {
                    game_map.spots[p_end_c[q.agent_id]].chain_id
                    for q in patrols
                    if q.agent_id != pid and p_end_c[q.agent_id] in game_map.spots
                }
                orig_has_unique_park = (
                    cur_c in game_map.spots and game_map.spots[cur_c].chain_id not in other_parked_chains
                )

                best_loop = None
                best_loop_gain = 0

                near_s1 = [
                    sn
                    for sn in ctx.nearest_spots[u_node][:14]
                    if left_stock.get(ctx.node_cells[sn], 0) > 0
                    and game_map.spots[ctx.node_cells[sn]].spot_id not in collected_by_p[pid]
                ]
                for s1_node in near_s1:
                    s1_cell = ctx.node_cells[s1_node]
                    s1_sp = game_map.spots[s1_cell]
                    park_cands = [s1_node]
                    if cur_c in game_map.spots and u_node not in park_cands:
                        park_cands.append(u_node)
                    for sp_n in ctx.nearest_spots[s1_node][:6]:
                        sp_c = ctx.node_cells[sp_n]
                        if sp_c in game_map.spots and game_map.spots[sp_c].chain_id not in other_parked_chains:
                            if sp_n not in park_cands:
                                park_cands.append(sp_n)

                    for spk_node in park_cands:
                        spk_cell = ctx.node_cells[spk_node]
                        spk_chain = game_map.spots[spk_cell].chain_id
                        new_has_unique_park = spk_chain not in other_parked_chains
                        if orig_has_unique_park and not new_has_unique_park:
                            continue

                        leg_seq = [u_node, s1_node] if spk_node == s1_node else [u_node, s1_node, spk_node]
                        ds, df, _, _, em = _eval_leg_hybrid(ctx.fast, ctx.eco, leg_seq, rem_s, rem_f)
                        if ds >= INF_COST:
                            continue
                        after_f = rem_f - df
                        can_eod_refuel = False
                        if refuels:
                            trial_stops = {
                                q.agent_id: (
                                    (spk_cell, p_stop_t[pid] + ds, after_f)
                                    if q.agent_id == pid
                                    else (p_end_c[q.agent_id], p_stop_t[q.agent_id], p_pre_f[q.agent_id])
                                )
                                for q in patrols
                            }
                            trial_full = {q.agent_id for q in patrols if trial_stops[q.agent_id][2] >= q.max_fuel}
                            _, claimed_try = _exact_eod_parked_sweep(
                                game_map,
                                refuels,
                                patrols,
                                tk_prefixes,
                                trial_stops,
                                trial_full,
                                day_steps,
                                danger_line,
                                path_cache=tk_scav_cache,
                            )
                            covered_after = claimed_try | trial_full
                            if not (must_keep_claimed - {pid}).issubset(covered_after):
                                continue
                            if pid in covered_after:
                                can_eod_refuel = True
                            elif pid in must_keep_claimed and after_f < max(danger_line, (p.max_fuel * 58) // 100):
                                continue

                        new_chain_bonus = 100_000_000 if s1_sp.chain_id not in covered_chains else 0
                        tight_horizon = p.max_fuel < 85
                        is_park_upgrade = new_has_unique_park and not orig_has_unique_park
                        if not can_eod_refuel:
                            if after_f < max(4, danger_line) or df > 10:
                                continue
                            if tight_horizon and new_chain_bonus == 0 and not (is_park_upgrade and df <= 3):
                                continue

                        if (eve_of_bottleneck or fragile_roads) and new_chain_bonus == 0 and not (fragile_roads and is_park_upgrade and not eve_of_bottleneck):
                            # On bottleneck eve or hyper-fragile roads, force off-road eco edges
                            # and skip any redundant-Udon loop that still touches a ROAD cell!
                            all_eco_mask = (1 << (len(leg_seq) - 1)) - 1
                            eco_acts, eco_s, eco_f = _expand_leg_moves_hybrid(ctx.fast, ctx.eco, leg_seq, all_eco_mask)
                            if eco_s > rem_s or eco_f > rem_f:
                                continue
                            if any(
                                act.target_cell_id is not None
                                and game_map.terrain_grid[act.target_cell_id] == TerrainType.ROAD
                                for act in eco_acts
                            ):
                                continue
                            ds, df, em = eco_s, eco_f, all_eco_mask
                            after_f = rem_f - df
                            if not can_eod_refuel and (after_f < max(4, danger_line) or df > 8):
                                continue

                        extra_udons = 1
                        if spk_node != s1_node:
                            spk_sp = game_map.spots[spk_cell]
                            if left_stock.get(spk_cell, 0) > 0 and spk_sp.spot_id not in collected_by_p[pid]:
                                extra_udons += 1
                        park_upgrade = 135_000 if is_park_upgrade else 0
                        udon_scav_w = 24_000 if tight_horizon else (45_000 if fragile_roads else 90_000)
                        fuel_cost_pen = 0 if can_eod_refuel else df * (5_000 if tight_horizon else 3_500)
                        gain = new_chain_bonus + extra_udons * udon_scav_w + park_upgrade - fuel_cost_pen - ds * 20
                        if gain > best_loop_gain:
                            best_loop_gain = gain
                            best_loop = (leg_seq, em, ds, df, spk_cell)

                if best_loop is not None:
                    leg_seq, em, ds, df, spk_cell = best_loop
                    leg_acts, _, _ = _expand_leg_moves_hybrid(ctx.fast, ctx.eco, leg_seq, em)
                    cur_walk = p_end_c[pid]
                    for act in leg_acts:
                        p_moves[pid].append(act)
                        if act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                            cur_walk = act.target_cell_id
                            sp_w = game_map.spots.get(cur_walk)
                            if sp_w is not None and left_stock.get(cur_walk, 0) > 0 and sp_w.spot_id not in collected_by_p[pid]:
                                left_stock[cur_walk] -= 1
                                collected_by_p[pid].add(sp_w.spot_id)
                                covered_chains.add(sp_w.chain_id)
                    p_stop_t[pid] += ds
                    p_pre_f[pid] = max(0, p_pre_f[pid] - df)
                    p_end_c[pid] = spk_cell
                    changed = True
                    round_changed = True
            if not round_changed:
                break

    if not changed:
        return None

    out_plan: Dict[int, List[AgentAction]] = {p.agent_id: p_moves[p.agent_id] for p in patrols}
    if refuels and not is_final_day:
        final_stops = {p.agent_id: (p_end_c[p.agent_id], p_stop_t[p.agent_id], p_pre_f[p.agent_id]) for p in patrols}
        final_full = {p.agent_id for p in patrols if p_pre_f[p.agent_id] >= p.max_fuel}
        swept_final, _ = _exact_eod_parked_sweep(
            game_map, refuels, patrols, tk_prefixes, final_stops, final_full, day_steps, danger_line, path_cache=tk_scav_cache
        )
        out_plan.update(swept_final)
    else:
        for r in refuels:
            out_plan[r.agent_id] = padded[r.agent_id]

    return pad_plan(game_map, agents, out_plan, day_steps)


def _decongest_plan_for_tomorrow(
    base_plan: Dict[int, List[AgentAction]],
    game_map: GameMap,
    agents: Dict[int, AgentState],
    day_steps: int,
    current_day: int,
    match_days: int,
    danger_line: int,
    prev_stays: Optional[Dict[int, int]] = None,
    busy_th: float = 4.0,
    players: int = 2,
) -> Optional[Dict[int, List[AgentAction]]]:
    """
    Checkpoint-Exact Off-Road Rerouter (`< 3ms`):
    Preserves 100% of `(t_ref, cell_ref)` refuel checkpoints, 100% of collected spots, and 100% of
    EOD parked cells, while swapping sub-legs `(u -> v)` that step on genuinely threatened road cells
    (`(prev_stays + stays_today) / players >= busy_th`) onto off-road `PLAIN` paths whenever slack allows!
    """
    if current_day >= match_days:
        return None
    padded = pad_plan(game_map, agents, base_plan, day_steps)
    r0 = simulate_day(game_map, agents, padded, day_steps, strict=True, record_trace=True)
    if not r0.valid or not r0.trace:
        return None

    terrain = game_map.terrain_grid
    eff_players = max(1, int(players))
    risky_roads: Set[int] = {
        cid
        for cid, cnt in r0.stays.items()
        if cnt > 0
        and terrain[cid] == TerrainType.ROAD
        and ((prev_stays.get(cid, 0) if (prev_stays and current_day >= 2) else 0) + cnt) / eff_players >= busy_th
    }
    if not risky_roads:
        return None

    refuel_ids = [aid for aid in sorted(agents) if agents[aid].agent_type == AgentType.REFUEL]
    patrol_ids = [aid for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]

    # Identify exact co-location checkpoints `(t_step, cell_id)` for each agent
    agent_Syncs: Dict[int, List[Tuple[int, int]]] = {aid: [] for aid in agents}
    for t_idx, frame in enumerate(r0.trace):
        ts = t_idx + 1
        for rid in refuel_ids:
            rc = frame[rid][0]
            for pid in patrol_ids:
                if frame[pid][0] == rc:
                    # Only record transition / meaningful refuel checkpoints (deduplicate consecutive wait frames)
                    if not agent_Syncs[pid] or agent_Syncs[pid][-1][1] != rc or ts - agent_Syncs[pid][-1][0] > 1:
                        agent_Syncs[pid].append((ts, rc))
                    if not agent_Syncs[rid] or agent_Syncs[rid][-1][1] != rc or ts - agent_Syncs[rid][-1][0] > 1:
                        agent_Syncs[rid].append((ts, rc))

    path_cache: Dict[Tuple[int, int, bool], Tuple[int, int, int, Tuple[int, ...]]] = {}

    def _off_path(u: int, v: int, zf: bool) -> Tuple[int, int, int, Tuple[int, ...]]:
        key = (u, v, zf)
        res = path_cache.get(key)
        if res is None:
            res = compute_cell_shortest_path(game_map, u, v, zero_fuel=zf, avoid_roads=True)
            path_cache[key] = res
        return res

    new_plan: Dict[int, List[AgentAction]] = {}
    any_swapped = False

    for aid in sorted(agents):
        ag = agents[aid]
        is_tk = ag.agent_type == AgentType.REFUEL
        sync_steps = {ts for ts, _ in agent_Syncs[aid]}

        # Walk `padded[aid]` step-by-step to split into segments separated by `sync_steps`!
        # Within each segment, record exact sub-legs between mandatory waypoints (spots + segment end cell).
        segments: List[Tuple[int, int, List[Tuple[int, int, int, int, int, List[AgentAction]]], int, bool]] = []
        # Each segment: `(t_seg_start, t_seg_end_cap, sublegs[(u, v, orig_s, orig_f, orig_rs, orig_acts)], wait_at_end, ends_at_refuel)`
        cur_c = ag.cell_id
        cur_t = 0
        seen_spots = set(ag.daily_collected_spots)
        sp0 = game_map.spots.get(cur_c)
        if not is_tk and sp0 is not None and sp0.spot_id in r0.collected[aid]:
            seen_spots.add(sp0.spot_id)

        # Expand WAITs into 1-step atomic items ONLY across sync boundaries so boundaries split cleanly
        expanded_acts: List[AgentAction] = []
        t_scan = 0
        c_scan = ag.cell_id
        for act in padded[aid]:
            if act.action_type == AgentActionType.WAIT:
                n = max(1, int(act.wait_steps or 1))
                rem_n = n
                while rem_n > 0:
                    # Find next sync strictly inside `(t_scan, t_scan + rem_n]`
                    nxt_syncs = [s for s in sync_steps if t_scan < s <= t_scan + rem_n]
                    if nxt_syncs:
                        cut = min(nxt_syncs) - t_scan
                        expanded_acts.append(AgentAction(AgentActionType.WAIT, wait_steps=cut))
                        t_scan += cut
                        rem_n -= cut
                    else:
                        expanded_acts.append(AgentAction(AgentActionType.WAIT, wait_steps=rem_n))
                        t_scan += rem_n
                        rem_n = 0
            elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                expanded_acts.append(act)
                t_scan += game_map.get_movement_cost(c_scan).steps
                c_scan = act.target_cell_id

        seg_start_t = 0
        sublegs: List[Tuple[int, int, int, int, int, List[AgentAction]]] = []
        leg_u = cur_c
        leg_s = 0
        leg_f = 0
        leg_rs = 0
        leg_acts: List[AgentAction] = []
        trailing_wait = 0

        for act in expanded_acts:
            if act.action_type == AgentActionType.WAIT:
                w = max(1, int(act.wait_steps or 1))
                trailing_wait += w
                cur_t += w
            elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                if trailing_wait > 0:
                    # Intermediate wait inside segment: flush as fixed boundary to preserve exact timing
                    if leg_acts:
                        sublegs.append((leg_u, cur_c, leg_s, leg_f, leg_rs, leg_acts))
                        leg_u, leg_s, leg_f, leg_rs, leg_acts = cur_c, 0, 0, 0, []
                    segments.append((seg_start_t, cur_t, sublegs, trailing_wait, False))
                    seg_start_t = cur_t
                    sublegs = []
                    trailing_wait = 0
                mc = game_map.get_movement_cost(cur_c)
                nxt = act.target_cell_id
                leg_acts.append(act)
                leg_s += mc.steps
                if not is_tk:
                    leg_f += mc.fuel
                if nxt in risky_roads:
                    leg_rs += game_map.get_movement_cost(nxt).steps
                cur_t += mc.steps
                cur_c = nxt
                sp = game_map.spots.get(cur_c) if not is_tk else None
                if sp is not None and sp.spot_id in r0.collected[aid] and sp.spot_id not in seen_spots:
                    seen_spots.add(sp.spot_id)
                    sublegs.append((leg_u, cur_c, leg_s, leg_f, leg_rs, leg_acts))
                    leg_u, leg_s, leg_f, leg_rs, leg_acts = cur_c, 0, 0, 0, []

            if cur_t in sync_steps:
                if leg_acts:
                    sublegs.append((leg_u, cur_c, leg_s, leg_f, leg_rs, leg_acts))
                    leg_u, leg_s, leg_f, leg_rs, leg_acts = cur_c, 0, 0, 0, []
                segments.append((seg_start_t, cur_t, sublegs, trailing_wait, True))
                seg_start_t = cur_t
                sublegs = []
                trailing_wait = 0

        if seg_start_t < day_steps or sublegs or leg_acts or trailing_wait > 0:
            if leg_acts:
                sublegs.append((leg_u, cur_c, leg_s, leg_f, leg_rs, leg_acts))
            segments.append((seg_start_t, day_steps, sublegs, trailing_wait, False))

        # Reconstruct actions for `aid`, swapping road sub-legs when `trailing_wait > 0`!
        rebuilt: List[AgentAction] = []
        rem_eod_fuel_slack = 999999 if is_tk else max(0, r0.fuels[aid] - max(4, danger_line))
        for t_beg, t_end, s_legs, w_slack, ends_at_refuel in segments:
            cur_step_slack = w_slack
            # If this segment ends at a refuel co-location, check actual fuel headroom before refuel!
            seg_fuel_slack = rem_eod_fuel_slack
            if not is_tk and ends_at_refuel and t_beg < t_end:
                # Fuel right before `t_end` refuel in `r0` is bounded by `start_fuel_of_seg - sum(orig_f)`
                start_f_seg = ag.fuel if t_beg == 0 else r0.trace[t_beg - 1][aid][1]
                seg_fuel_slack = max(0, start_f_seg - sum(x[3] for x in s_legs))

            # Prioritize swapping sub-legs with the best `(road_stays_saved * 10 - extra_steps)`
            chosen_acts_per_leg = [x[5] for x in s_legs]
            if cur_step_slack > 0 and s_legs:
                candidates_swap: List[Tuple[int, int, int, int, List[AgentAction]]] = []
                for idx_l, (u, v, os, of, ors, _) in enumerate(s_legs):
                    if ors <= 0 or u == v:
                        continue
                    ns, nf, nrs, path_c = _off_path(u, v, is_tk)
                    if ns >= INF_COST or nrs >= ors:
                        continue
                    ds = ns - os
                    df = max(0, nf - of)
                    if ds <= cur_step_slack and df <= seg_fuel_slack:
                        acts_new = [AgentAction(AgentActionType.MOVE, target_cell_id=c) for c in path_c[1:]]
                        candidates_swap.append(((ors - nrs) * 12 - max(0, ds), idx_l, ds, df, acts_new))
                candidates_swap.sort(reverse=True)
                for _, idx_l, ds, df, acts_new in candidates_swap:
                    if ds <= cur_step_slack and df <= seg_fuel_slack:
                        chosen_acts_per_leg[idx_l] = acts_new
                        cur_step_slack -= ds
                        seg_fuel_slack -= df
                        if not ends_at_refuel and not is_tk:
                            rem_eod_fuel_slack = max(0, rem_eod_fuel_slack - df)
                        any_swapped = True

            for leg_a in chosen_acts_per_leg:
                rebuilt.extend(leg_a)
            if cur_step_slack > 0:
                rebuilt.append(AgentAction(AgentActionType.WAIT, wait_steps=cur_step_slack))

        new_plan[aid] = rebuilt

    if not any_swapped:
        return None

    padded_new = pad_plan(game_map, agents, new_plan, day_steps)
    r_new = simulate_day(game_map, agents, padded_new, day_steps, strict=True)
    if not r_new.valid:
        return None
    if len(r_new.chains) < len(r0.chains) or r_new.udons < r0.udons:
        return None
    return padded_new


def _canonical_plan_score(
    r: DayResult,
    game_map: GameMap,
    agents: Dict[int, AgentState],
    all_collected_chains: Set[int],
    current_day: int,
    match_days: int,
    steps_per_day: Optional[List[int]] = None,
    prev_stays: Optional[Dict[int, int]] = None,
    busy_th: float = 4.0,
    jam_th: float = 8.0,
    players: int = 2,
) -> int:
    new_all = len(r.chains - all_collected_chains)
    daily_c = len(r.chains)
    if current_day >= match_days:
        return new_all * 10_000_000_000 + daily_c * 100_000_000 + r.udons * 100_000

    patrol_ids = [aid for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
    if not patrol_ids:
        return new_all * 10_000_000_000 + daily_c * 100_000_000 + r.udons * 100_000

    max_f = agents[patrol_ids[0]].max_fuel
    cur_steps = steps_per_day[current_day - 1] if (steps_per_day and 1 <= current_day <= len(steps_per_day)) else 75
    next_steps = steps_per_day[current_day] if (steps_per_day and current_day < len(steps_per_day)) else 75
    fut_sum = sum(steps_per_day[current_day:]) if (steps_per_day and current_day < len(steps_per_day)) else next_steps * (match_days - current_day)

    eff_players = max(1, int(players))
    fragile_roads = (busy_th * eff_players <= 2.5) and (jam_th * eff_players > 2.5)
    tight_horizon = max_f < 85
    if tight_horizon:
        udon_w = 24_000
    elif fragile_roads:
        udon_w = 40_000 if next_steps <= 75 else 68_000
    else:
        udon_w = 90_000
    low_f_w = 15_500
    mid_f_w = 4_200 if tight_horizon else 1_800

    danger_line = min(max_f, max(6, (next_steps * 45) // 100))
    starve_line = min(danger_line, min(20, max(6, (next_steps * 24) // 100)))
    safe_line = min(max_f, max(danger_line + 10, (fut_sum * 55) // 100))

    terrain = game_map.terrain_grid
    fuel_score = 0
    min_ef = max_f
    zero_fuel_cnt = 0
    parked_all_chains: Set[int] = set()
    parked_new_chains: Set[int] = set()
    parked_spots_cnt = 0
    road_end_cnt = 0

    for pid in patrol_ids:
        ef = r.fuels[pid]
        if ef < min_ef:
            min_ef = ef
        if ef < starve_line:
            fuel_score += ef * 28_000
        elif ef < danger_line:
            fuel_score += starve_line * 28_000 + (ef - starve_line) * low_f_w
        elif ef < safe_line:
            fuel_score += (
                starve_line * 28_000
                + (danger_line - starve_line) * low_f_w
                + (ef - danger_line) * mid_f_w
            )
        else:
            fuel_score += (
                starve_line * 28_000
                + (danger_line - starve_line) * low_f_w
                + (safe_line - danger_line) * mid_f_w
                + (ef - safe_line) * 120
            )
        if ef == 0:
            zero_fuel_cnt += 1
        end_c = r.cells[pid]
        if terrain[end_c] == TerrainType.ROAD:
            road_end_cnt += 1
        sp = game_map.spots.get(end_c)
        if sp is not None and ef >= 1 and sp.max_stock > 0:
            parked_spots_cnt += 1
            parked_all_chains.add(sp.chain_id)
            if sp.chain_id not in all_collected_chains and sp.chain_id not in r.chains:
                parked_new_chains.add(sp.chain_id)

    for aid, ag in agents.items():
        if ag.agent_type == AgentType.REFUEL and terrain[r.cells[aid]] == TerrainType.ROAD:
            road_end_cnt += 1

    extra_same_chain_spots = max(0, parked_spots_cnt - len(parked_all_chains))

    # Exact 2-day TrafficTracker self-congestion / self-jam penalty for tomorrow (`current_day + 1`)
    newly_jammed = 0
    newly_busy = 0
    road_stay_sum = 0
    for cid, cnt in r.stays.items():
        if cnt > 0 and terrain[cid] == TerrainType.ROAD:
            road_stay_sum += cnt
            prev_c = prev_stays.get(cid, 0) if (prev_stays and current_day >= 2) else 0
            flow_base = prev_c / eff_players
            flow_after = (prev_c + cnt) / eff_players
            if flow_after >= jam_th and flow_base < jam_th:
                newly_jammed += 1
            elif flow_after >= busy_th and flow_base < busy_th:
                newly_busy += 1

    # Tighter tomorrow step budget or hyper-fragile road thresholds -> higher cost of jamming highways!
    eve_bottleneck = (busy_th * eff_players <= 6.5) and (next_steps <= 75)
    if fragile_roads and next_steps <= 75:
        jam_unit_pen = 62_000
        busy_unit_pen = 16_500
        road_stay_unit = 360
    elif fragile_roads:
        jam_unit_pen = 68_000
        busy_unit_pen = 9_500
        road_stay_unit = 240
    elif eve_bottleneck:
        jam_unit_pen = 36_000
        busy_unit_pen = 7_500
        road_stay_unit = 220
    else:
        jam_unit_pen = 14_000 if next_steps < 80 else 8_000
        busy_unit_pen = 2_200 if next_steps < 80 else 1_100
        road_stay_unit = 90
    traffic_pen = newly_jammed * jam_unit_pen + newly_busy * busy_unit_pen + road_stay_sum * road_stay_unit

    return (
        new_all * 10_000_000_000
        + daily_c * 100_000_000
        + len(parked_new_chains) * 220_000
        + len(parked_all_chains) * 145_000
        + extra_same_chain_spots * 45_000
        + r.udons * udon_w
        + fuel_score
        + min_ef * 1_500
        - zero_fuel_cnt * 180_000
        - road_end_cnt * 120_000
        - traffic_pen
    )


class BiLevelVRPSolver:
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

    def _record_plan_road_stays(self, day: int, game_map: GameMap, r: DayResult) -> None:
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

    def _run_closed_loop_upgrades(
        self,
        seed_plans: List[Dict[int, List[AgentAction]]],
        ctx: DayBitmaskContext,
        gm: GameMap,
        agents: Dict[int, AgentState],
        all_chains: Set[int],
        day_steps: int,
        day: int,
        match_days: int,
        danger_line: int,
        prev_stays: Optional[Dict[int, int]] = None,
        busy_th: float = 4.0,
        players: int = 2,
    ) -> List[Dict[int, List[AgentAction]]]:
        """Applies Multi-Patrol EOD Sweep + Dynamic Chase + Tail Udon/Spot-Park Scavenge + Off-Road Decongest."""
        upgraded: List[Dict[int, List[AgentAction]]] = []
        is_final = day >= match_days
        for bp in seed_plans:
            upgraded.append(bp)
            swept_list = _upgrade_tanker_multi_sweep_and_chase(bp, gm, agents, day_steps, danger_line, is_final)
            upgraded.extend(swept_list)

            scav_inputs = [bp] + (swept_list[:2] if swept_list else [])
            scav_outputs: List[Dict[int, List[AgentAction]]] = []
            for sp_in in scav_inputs:
                scav = _scavenge_patrol_tails_and_resweep(
                    sp_in, ctx, gm, agents, all_chains, day_steps, day, match_days, danger_line
                )
                if scav is not None:
                    scav_outputs.append(scav)
                    upgraded.append(scav)

            if not is_final:
                for cand_d in [bp] + swept_list[:2] + scav_outputs:
                    dec = _decongest_plan_for_tomorrow(
                        cand_d,
                        gm,
                        agents,
                        day_steps,
                        day,
                        match_days,
                        danger_line,
                        prev_stays=prev_stays,
                        busy_th=busy_th,
                        players=players,
                    )
                    if dec is not None:
                        upgraded.append(dec)
        return upgraded

    def plan_day(self, engine: SimulationEngine) -> Dict[int, List[AgentAction]]:
        t0 = time.perf_counter()
        day = engine.current_day
        if day <= 1:
            self._daily_road_stays.clear()

        match_days = engine.match_days
        steps_per_day = list(engine.steps_per_day)
        day_steps = steps_per_day[day - 1]
        gm = engine.game_map
        agents = engine.agents
        all_chains = set(engine.all_collected_chains)

        busy_th = float(getattr(engine, "busy_threshold", self.busy_threshold))
        jam_th = float(getattr(engine, "jam_threshold", self.jam_threshold))
        players = int(getattr(engine, "players", self.players))
        prev_stays = self._daily_road_stays.get(day - 1)

        patrol_ids = [aid for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
        max_f = agents[patrol_ids[0]].max_fuel if patrol_ids else 100
        next_steps = steps_per_day[day] if day < len(steps_per_day) else 75
        eff_pl = max(1, players)
        fragile_roads = (day < match_days) and (busy_th * eff_pl <= 2.5) and (jam_th * eff_pl > 2.5)
        danger_line = min(max_f, max(6, (next_steps * 45) // 100)) if day < match_days else 0

        candidates: List[Dict[int, List[AgentAction]]] = []
        native_eng = _get_native_engine(allow_legacy_fallback=self.include_legacy_baseline)
        elapsed = time.perf_counter() - t0
        rem_budget = max(0.02, self.time_budget_sec - elapsed - 0.015)

        if native_eng is not None and rem_budget >= 0.16 and len(gm.spots) > 0:
            fut_steps = steps_per_day[day:]
            has_v2 = hasattr(native_eng, "solve_day_v2")
            (
                spots_list,
                spot_id_to_dense,
                chains_sorted,
                chain_to_dense,
                *_rest,
            ) = native_eng.pack_map(gm)

            # 1. Sub-2ms Hungarian MCMF + Flying Rendezvous seed (`ApexChampionSolver`, zero upfront Dijkstra lag!)
            alpha_plan: Optional[Dict[int, List[AgentAction]]] = None
            alpha_warm: Optional[List[List[int]]] = None
            raw_alpha_warm: Optional[List[List[int]]] = None
            try:
                from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode

                raw_alpha = ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ).plan_day(
                    engine, apply_positioning=False
                )
                raw_alpha_warm = _extract_dense_spot_tours_from_plan(gm, agents, raw_alpha, spot_id_to_dense)
                alpha_plan = CrossDayPositioner.extend_daily_plans(
                    game_map=gm,
                    agents=agents,
                    current_day=day,
                    match_days=match_days,
                    steps_per_day=steps_per_day,
                    base_plans=raw_alpha,
                    all_collected_chains=all_chains,
                )
                alpha_warm = _extract_dense_spot_tours_from_plan(gm, agents, alpha_plan, spot_id_to_dense)
            except Exception:
                alpha_plan = None
                alpha_warm = None
                raw_alpha_warm = None

            # 2. Full-Depth Primary Native Rust v2 Island ALNS/SA Wave 1
            eve_of_bottleneck = (day < match_days) and (busy_th * max(1, players) <= 6.5) and (next_steps <= 75)
            tight_today = day_steps <= 75
            num_active_chains = len({s.chain_id for s in spots_list if s.current_stock > 0})
            post_reserve = min(0.22, max(0.12, self.time_budget_sec * 0.12))
            left_now = max(0.04, (t0 + self.time_budget_sec - post_reserve) - time.perf_counter())
            if left_now < 0.45:
                w1_frac = 0.88
            elif tight_today:
                # Leave >=0.45s for MILP + Wave 2 rescue when today's step budget is tight!
                w1_frac = 0.72
            else:
                w1_frac = 0.80
            w1_ms = max(20.0, left_now * w1_frac * 1000.0)
            if has_v2:
                nat_plan_1, nat_meta_1 = native_eng.solve_day_v2(
                    gm,
                    agents,
                    day_steps,
                    day,
                    match_days,
                    future_day_steps=fut_steps,
                    warm_tours=alpha_warm,
                    warm_tours_2=raw_alpha_warm if raw_alpha_warm != alpha_warm else None,
                    all_collected_chains=all_chains,
                    prev_road_stays=prev_stays if day >= 2 else None,
                    busy_threshold=busy_th,
                    jam_threshold=jam_th,
                    players=players,
                    time_budget_ms=w1_ms,
                    seed=self.seed + day * 97,
                    num_threads=0,
                )
            else:
                nat_plan_1, nat_meta_1 = native_eng.solve_day(
                    gm,
                    agents,
                    day_steps,
                    day,
                    match_days,
                    future_day_steps=fut_steps,
                    warm_tours=alpha_warm,
                    all_collected_chains=all_chains,
                    time_budget_ms=w1_ms,
                    seed=self.seed + day * 97,
                    num_threads=0,
                )

            raw_seeds: List[Dict[int, List[AgentAction]]] = []
            if alpha_plan is not None:
                raw_seeds.append(alpha_plan)
            raw_seeds.append(nat_plan_1)
            w1_daily_chains = (
                int(nat_meta_1.get("daily_chains", 0))
                if isinstance(nat_meta_1, dict)
                else len(simulate_day(gm, agents, nat_plan_1, day_steps, strict=False).chains)
            )

            # 3. Conditional Tight-Day Chain Rescue Wave 2 (when chains < active ceiling!)
            left_w2 = (t0 + self.time_budget_sec - post_reserve) - time.perf_counter()
            if w1_daily_chains < num_active_chains and left_w2 >= 0.09:
                milp_warm = None
                if left_w2 >= 0.20 and len(spots_list) >= 6:
                    try:
                        from solver_exact.milp_seeder import generate_milp_warm_tours

                        agent_list = [agents[k] for k in sorted(agents)]
                        milp_warm = generate_milp_warm_tours(
                            game_map=gm,
                            agents=agent_list,
                            day_steps=day_steps,
                            match_collected_chains=all_chains,
                            spot_ids_sorted=[s.spot_id for s in spots_list],
                            spot_cell_arr=[s.cell_id for s in spots_list],
                            spot_chain_idx_arr=[chain_to_dense[s.chain_id] for s in spots_list],
                            spot_stock_arr=[s.current_stock for s in spots_list],
                            num_chains=len(chains_sorted),
                            chain_id_to_idx=chain_to_dense,
                            time_limit_sec=min(0.035, left_w2 * 0.18),
                        )
                    except Exception:
                        milp_warm = None
                w2_ms = max(20.0, ((t0 + self.time_budget_sec - post_reserve) - time.perf_counter()) * 1000.0)
                if w2_ms >= 25.0:
                    if has_v2:
                        nat_plan_2, _ = native_eng.solve_day_v2(
                            gm,
                            agents,
                            day_steps,
                            day,
                            match_days,
                            future_day_steps=fut_steps,
                            warm_tours=milp_warm,
                            warm_tours_2=alpha_warm,
                            all_collected_chains=all_chains,
                            prev_road_stays=prev_stays if day >= 2 else None,
                            busy_threshold=busy_th,
                            jam_threshold=jam_th,
                            players=players,
                            time_budget_ms=w2_ms,
                            seed=self.seed + day * 9973 + 41,
                            num_threads=0,
                        )
                    else:
                        nat_plan_2, _ = native_eng.solve_day(
                            gm,
                            agents,
                            day_steps,
                            day,
                            match_days,
                            future_day_steps=fut_steps,
                            warm_tours=milp_warm,
                            all_collected_chains=all_chains,
                            time_budget_ms=w2_ms,
                            seed=self.seed + day * 9973 + 41,
                            num_threads=0,
                        )
                    raw_seeds.append(nat_plan_2)

            # 4. Pre-Sweep Tankers FIRST (`< 3ms`) so ONE fast 2-mode `ctx` covers ALL refuel & patrol end cells!
            is_final = day >= match_days
            pre_swept: List[Dict[int, List[AgentAction]]] = []
            extra_cells_set: Set[int] = set()
            for sp_seed in raw_seeds:
                pre_swept.append(sp_seed)
                pre_swept.extend(_upgrade_tanker_multi_sweep_and_chase(sp_seed, gm, agents, day_steps, danger_line, is_final))

            r_ids_list = [aid for aid in sorted(agents) if agents[aid].agent_type == AgentType.REFUEL]
            p_ids_list = [aid for aid in sorted(agents) if agents[aid].agent_type == AgentType.PATROL]
            for cand_s in pre_swept:
                rs = simulate_day(gm, agents, pad_plan(gm, agents, cand_s, day_steps), day_steps, strict=False, record_trace=True)
                if rs.valid:
                    for pid in p_ids_list:
                        extra_cells_set.add(rs.cells[pid])
                    if rs.trace and r_ids_list:
                        for frame in rs.trace:
                            t_cs = {frame[rid][0] for rid in r_ids_list}
                            for pid in p_ids_list:
                                if frame[pid][0] in t_cs:
                                    extra_cells_set.add(frame[pid][0])

            # Single fast 2-mode (`fast` + `eco`) bitmask table build (`~110ms`, reused by Scavenger AND Stage 2!)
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
                max_plain_hubs=0,
                extra_hub_cells=sorted(extra_cells_set),
                fast_eco_only=True,
            )

            # 5. Multi-Iteration Tail Udon/Spot-Park Scavenger + Off-Road Decongest (`< 6ms`)
            for cand_s in pre_swept:
                candidates.append(cand_s)
                scav = _scavenge_patrol_tails_and_resweep(
                    cand_s,
                    ctx,
                    gm,
                    agents,
                    all_chains,
                    day_steps,
                    day,
                    match_days,
                    danger_line,
                    eve_of_bottleneck=eve_of_bottleneck,
                    fragile_roads=fragile_roads,
                )
                if scav is not None:
                    candidates.append(scav)
                if not is_final:
                    for cd in ([cand_s, scav] if scav is not None else [cand_s]):
                        dec = _decongest_plan_for_tomorrow(
                            cd, gm, agents, day_steps, day, match_days, danger_line, prev_stays=prev_stays, busy_th=busy_th, players=players
                        )
                        if dec is not None:
                            candidates.append(dec)

            # 6. Stage 2 Closed-Loop Free-Fuel Udon Explosion (skipped on tight-fuel/bottleneck non-final days!)
            skip_s2 = (not is_final) and (eve_of_bottleneck or max_f < 85)
            left_s2 = (t0 + self.time_budget_sec - 0.015) - time.perf_counter()
            if not skip_s2 and left_s2 >= 0.035 and candidates:
                best_mid = nat_plan_1
                best_mid_sc = None
                for c in candidates:
                    rm = simulate_day(gm, agents, c, day_steps, strict=True)
                    if rm.valid:
                        scm = _canonical_plan_score(
                            rm, gm, agents, all_chains, day, match_days, steps_per_day, prev_stays, busy_th, jam_th, players
                        )
                        if best_mid_sc is None or scm > best_mid_sc:
                            best_mid_sc = scm
                            best_mid = c
                boosted = _extract_stage2_boost_from_plan(
                    best_mid,
                    gm,
                    agents,
                    all_chains,
                    day_steps,
                    day,
                    match_days,
                    steps_per_day,
                    prev_stays,
                    busy_th,
                    jam_th,
                    players,
                    left_s2,
                    self.seed + day * 15401,
                    existing_ctx=ctx,
                )
                if boosted is not None:
                    candidates.extend(
                        self._run_closed_loop_upgrades(
                            [boosted],
                            ctx,
                            gm,
                            agents,
                            all_chains,
                            day_steps,
                            day,
                            match_days,
                            danger_line,
                            prev_stays=prev_stays,
                            busy_th=busy_th,
                            players=players,
                        )
                    )
        else:
            # Pure-Python Multi-Schedule Portfolio Fallback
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
                ctx, gm, agents, day_steps=day_steps, is_final_day=(day >= match_days)
            )
            n_s = max(1, len(schedules))
            target_end = t0 + self.time_budget_sec - 0.02
            py_seeds: List[Dict[int, List[AgentAction]]] = []
            for idx, sched in enumerate(schedules):
                now = time.perf_counter()
                left = max(0.01, target_end - now)
                slice_b = left / (n_s - idx)
                py_seeds.extend(
                    _solve_schedule_worker(
                        ctx,
                        gm,
                        agents,
                        sched,
                        day_steps,
                        day,
                        match_days,
                        steps_per_day,
                        all_chains,
                        prev_stays,
                        busy_th,
                        jam_th,
                        players,
                        slice_b,
                        self.seed + day * 97 + idx * 13,
                    )
                )
            candidates.extend(
                self._run_closed_loop_upgrades(
                    py_seeds,
                    ctx,
                    gm,
                    agents,
                    all_chains,
                    day_steps,
                    day,
                    match_days,
                    danger_line,
                    prev_stays=prev_stays,
                    busy_th=busy_th,
                    players=players,
                )
            )

        emergency_wait = {
            aid: [AgentAction(AgentActionType.WAIT, wait_steps=day_steps)]
            for aid in agents
        }
        candidates.append(emergency_wait)

        best_plan = emergency_wait
        best_res: Optional[DayResult] = None
        best_score: Optional[int] = None

        for cand in candidates:
            ok, _ = PreFlightValidator.validate_actions(gm, agents, cand, day_steps)
            if not ok:
                continue
            padded = pad_plan(gm, agents, cand, day_steps)
            r = simulate_day(gm, agents, padded, day_steps, strict=True)
            if not r.valid:
                continue
            sc = _canonical_plan_score(
                r,
                gm,
                agents,
                all_chains,
                day,
                match_days,
                steps_per_day=steps_per_day,
                prev_stays=prev_stays,
                busy_th=busy_th,
                jam_th=jam_th,
                players=players,
            )
            if best_score is None or sc > best_score:
                best_score = sc
                best_plan = padded
                best_res = r

        if best_res is not None:
            self._record_plan_road_stays(day, gm, best_res)

        return best_plan
