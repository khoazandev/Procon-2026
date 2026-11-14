"""ctypes FFI bridge to isolated Native Rust v2 HEXUDON engine (`rust_v2/bin/hexudon_v2.dll`)."""
from __future__ import annotations

import ctypes
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple, Union

import numpy as np

from core.agent import AgentAction, AgentActionType, AgentState
from core.coordinates import cell_id_to_xy, neighbor_in_direction, xy_to_cell_id
from core.map import GameMap
from core.simulator import pad_plan
from core.terrain import RoadState

_REPO_ROOT = Path(__file__).resolve().parent.parent
_DLL_PATH = _REPO_ROOT / "rust_v2" / "bin" / "hexudon_v2.dll"

_C_I32_P = ctypes.POINTER(ctypes.c_int32)
_C_U8_P = ctypes.POINTER(ctypes.c_uint8)
_C_I8_P = ctypes.POINTER(ctypes.c_int8)
_C_U64_P = ctypes.POINTER(ctypes.c_uint64)


def _pack_warm_tours(
    warm_tours: Optional[List[List[int]]],
    num_agents: int,
) -> Tuple[Optional[np.ndarray], Optional[np.ndarray], Optional[_C_I32_P], Optional[_C_I32_P]]:
    if warm_tours is None or len(warm_tours) != num_agents:
        return None, None, None, None
    offs = [0]
    flat_sp: List[int] = []
    for row in warm_tours:
        flat_sp.extend(int(s) for s in row)
        offs.append(len(flat_sp))
    warm_off = np.array(offs, dtype=np.int32)
    warm_sp = np.array(flat_sp if flat_sp else [0], dtype=np.int32)
    return (
        warm_off,
        warm_sp,
        warm_off.ctypes.data_as(_C_I32_P),
        warm_sp.ctypes.data_as(_C_I32_P) if flat_sp else None,
    )


class RustV2Engine:
    """Loaded Native Rust v2 engine exposing Q6 simulator, APSP, and traffic/sweep-aware Island ALNS/SA."""

    def __init__(self, dll_path: Path):
        self.lang = "rust_v2"
        self.dll_path = dll_path
        self.lib = ctypes.CDLL(str(dll_path))
        self._bind_signatures()
        if self.lib.hx_version() != 2:
            raise RuntimeError(f"Incompatible Rust v2 ABI version in {dll_path}")

    def _bind_signatures(self) -> None:
        self.lib.hx_version.argtypes = []
        self.lib.hx_version.restype = ctypes.c_int32

        self.lib.hx_simulate_day.argtypes = [
            ctypes.c_int32, ctypes.c_int32, ctypes.c_int32, ctypes.c_int32,
            ctypes.c_int32, ctypes.c_int32, ctypes.c_int32,
            _C_I32_P, _C_I32_P, _C_I32_P, _C_I32_P, _C_I32_P,
            _C_I32_P, _C_I32_P, _C_I32_P, _C_U8_P,
            _C_I32_P, _C_I32_P, _C_I32_P,
            _C_I32_P, _C_I32_P, _C_I32_P, _C_I32_P, _C_I32_P, _C_I32_P,
            _C_U8_P, _C_I32_P, _C_I32_P,
        ]
        self.lib.hx_simulate_day.restype = ctypes.c_int32

        self.lib.hx_compute_apsp.argtypes = [
            ctypes.c_int32, ctypes.c_int32,
            _C_I32_P, _C_I32_P,
            _C_I32_P, _C_I32_P, _C_I8_P,
        ]
        self.lib.hx_compute_apsp.restype = ctypes.c_int32

        self.lib.hx_solve_day_v2.argtypes = [
            ctypes.c_int32, ctypes.c_int32, ctypes.c_int32, ctypes.c_int32,
            ctypes.c_int32, ctypes.c_int32, ctypes.c_int32,
            ctypes.c_int32, ctypes.c_int32,
            _C_I32_P, _C_I32_P, _C_I32_P, _C_I32_P, _C_I32_P, _C_I32_P, _C_U8_P,
            _C_I32_P, _C_I32_P, _C_I32_P, _C_U8_P,
            _C_I32_P,
            _C_I32_P, _C_I32_P,
            _C_I32_P, _C_I32_P,
            _C_I32_P,
            ctypes.c_double, ctypes.c_double, ctypes.c_int32,
            ctypes.c_double, ctypes.c_uint64, ctypes.c_int32,
            _C_I32_P, _C_U64_P, _C_I32_P, _C_I32_P, _C_I32_P, ctypes.c_int32,
        ]
        self.lib.hx_solve_day_v2.restype = ctypes.c_int32

    @staticmethod
    def pack_map(game_map: GameMap, stock: Optional[Dict[int, int]] = None):
        n = game_map.width * game_map.height
        terrain = np.array([int(t) for t in game_map.terrain_grid], dtype=np.int32)
        road_state = np.array(
            [int(game_map.road_states.get(c, RoadState.SMOOTH)) for c in range(n)],
            dtype=np.int32,
        )
        spots_list = sorted(game_map.spots.values(), key=lambda s: (s.spot_id, s.cell_id))
        spot_id_to_dense = {sp.spot_id: i for i, sp in enumerate(spots_list)}
        chains_sorted = sorted({sp.chain_id for sp in spots_list})
        chain_to_dense = {cid: i for i, cid in enumerate(chains_sorted)}

        cell_spot = np.full(n, -1, dtype=np.int32)
        num_spots = len(spots_list)
        spot_cell = np.zeros(max(1, num_spots), dtype=np.int32)
        spot_chain = np.zeros(max(1, num_spots), dtype=np.int32)
        spot_stock = np.zeros(max(1, num_spots), dtype=np.int32)

        for i, sp in enumerate(spots_list):
            cell_spot[sp.cell_id] = i
            spot_cell[i] = sp.cell_id
            spot_chain[i] = chain_to_dense[sp.chain_id]
            if stock is not None:
                spot_stock[i] = stock.get(sp.cell_id, stock.get(sp.spot_id, sp.current_stock))
            else:
                spot_stock[i] = sp.current_stock

        return (
            spots_list,
            spot_id_to_dense,
            chains_sorted,
            chain_to_dense,
            terrain,
            road_state,
            cell_spot,
            spot_cell,
            spot_chain,
            spot_stock,
        )

    def simulate_raw(
        self,
        game_map: GameMap,
        agents: Union[Dict[int, AgentState], Sequence[AgentState]],
        day_steps: int,
        act_offsets: np.ndarray,
        act_kind: np.ndarray,
        act_val: np.ndarray,
        *,
        stock: Optional[Dict[int, int]] = None,
        strict: bool = True,
    ) -> dict:
        agent_list = [agents[k] for k in sorted(agents)] if isinstance(agents, dict) else list(agents)
        (
            spots_list, spot_id_to_dense, _, _,
            terrain, road_state, cell_spot, _, spot_chain, spot_stock,
        ) = self.pack_map(game_map, stock=stock)

        n = game_map.width * game_map.height
        num_spots = len(spots_list)
        num_agents = len(agent_list)
        fuel_limit = agent_list[0].max_fuel if num_agents > 0 else 0

        atype = np.array([int(a.agent_type) for a in agent_list], dtype=np.int32)
        acell = np.array([int(a.cell_id) for a in agent_list], dtype=np.int32)
        afuel = np.array([int(a.fuel) for a in agent_list], dtype=np.int32)

        daily_coll = np.zeros((num_agents, max(1, num_spots)), dtype=np.uint8)
        for ai, a in enumerate(agent_list):
            for sid in a.daily_collected_spots:
                if sid in spot_id_to_dense:
                    daily_coll[ai, spot_id_to_dense[sid]] = 1

        out_valid = np.zeros(1, dtype=np.int32)
        out_err = np.zeros(1, dtype=np.int32)
        out_cells = np.zeros(num_agents, dtype=np.int32)
        out_fuels = np.zeros(num_agents, dtype=np.int32)
        out_udons = np.zeros(1, dtype=np.int32)
        out_daily_chains = np.zeros(1, dtype=np.int32)
        out_coll_spots = np.zeros(max(1, num_spots), dtype=np.uint8)
        out_spot_stock = np.zeros(max(1, num_spots), dtype=np.int32)
        out_stays = np.zeros(n, dtype=np.int32)

        ak_ptr = act_kind.ctypes.data_as(_C_I32_P) if act_kind.size > 0 else None
        av_ptr = act_val.ctypes.data_as(_C_I32_P) if act_val.size > 0 else None

        rc = self.lib.hx_simulate_day(
            game_map.width, game_map.height, day_steps, fuel_limit,
            num_spots, num_agents, 1 if strict else 0,
            terrain.ctypes.data_as(_C_I32_P),
            road_state.ctypes.data_as(_C_I32_P),
            cell_spot.ctypes.data_as(_C_I32_P),
            spot_chain.ctypes.data_as(_C_I32_P) if num_spots > 0 else None,
            spot_stock.ctypes.data_as(_C_I32_P) if num_spots > 0 else None,
            atype.ctypes.data_as(_C_I32_P),
            acell.ctypes.data_as(_C_I32_P),
            afuel.ctypes.data_as(_C_I32_P),
            daily_coll.ctypes.data_as(_C_U8_P) if num_spots > 0 else None,
            act_offsets.ctypes.data_as(_C_I32_P),
            ak_ptr, av_ptr,
            out_valid.ctypes.data_as(_C_I32_P),
            out_err.ctypes.data_as(_C_I32_P),
            out_cells.ctypes.data_as(_C_I32_P),
            out_fuels.ctypes.data_as(_C_I32_P),
            out_udons.ctypes.data_as(_C_I32_P),
            out_daily_chains.ctypes.data_as(_C_I32_P),
            out_coll_spots.ctypes.data_as(_C_U8_P) if num_spots > 0 else None,
            out_spot_stock.ctypes.data_as(_C_I32_P) if num_spots > 0 else None,
            out_stays.ctypes.data_as(_C_I32_P),
        )
        if rc != 0:
            raise RuntimeError(f"hx_simulate_day internal arg error rc={rc}")

        return {
            "valid": bool(out_valid[0]),
            "error_code": int(out_err[0]),
            "cells": {agent_list[i].agent_id: int(out_cells[i]) for i in range(num_agents)},
            "fuels": {agent_list[i].agent_id: int(out_fuels[i]) for i in range(num_agents)},
            "udons": int(out_udons[0]),
            "daily_chains": int(out_daily_chains[0]),
            "collected_spots": {spots_list[i].spot_id for i in range(num_spots) if out_coll_spots[i]},
            "spot_stock": {spots_list[i].spot_id: int(out_spot_stock[i]) for i in range(num_spots)},
            "stays": {c: int(out_stays[c]) for c in range(n) if out_stays[c] > 0},
        }

    def compute_apsp(self, game_map: GameMap) -> Tuple[np.ndarray, np.ndarray, np.ndarray]:
        n = game_map.width * game_map.height
        terrain = np.array([int(t) for t in game_map.terrain_grid], dtype=np.int32)
        road_state = np.array(
            [int(game_map.road_states.get(c, RoadState.SMOOTH)) for c in range(n)],
            dtype=np.int32,
        )
        ds = np.zeros((3, n, n), dtype=np.int32)
        df = np.zeros((3, n, n), dtype=np.int32)
        fd = np.full((3, n, n), -1, dtype=np.int8)
        rc = self.lib.hx_compute_apsp(
            game_map.width, game_map.height,
            terrain.ctypes.data_as(_C_I32_P),
            road_state.ctypes.data_as(_C_I32_P),
            ds.ctypes.data_as(_C_I32_P),
            df.ctypes.data_as(_C_I32_P),
            fd.ctypes.data_as(_C_I8_P),
        )
        if rc != 0:
            raise RuntimeError(f"hx_compute_apsp failed rc={rc}")
        return ds, df, fd

    def solve_day_v2(
        self,
        game_map: GameMap,
        agents: Union[Dict[int, AgentState], Sequence[AgentState]],
        day_steps: int,
        current_day: int,
        total_days: int,
        future_day_steps: Optional[Sequence[int]] = None,
        warm_tours: Optional[List[List[int]]] = None,
        warm_tours_2: Optional[List[List[int]]] = None,
        all_collected_chains: Optional[set[int]] = None,
        prev_road_stays: Optional[Dict[int, int]] = None,
        busy_threshold: float = 4.0,
        jam_threshold: float = 8.0,
        players: int = 2,
        time_budget_ms: float = 1500.0,
        seed: int = 42,
        num_threads: int = 0,
    ) -> Tuple[Dict[int, List[AgentAction]], Dict[str, int]]:
        agent_list = [agents[k] for k in sorted(agents)] if isinstance(agents, dict) else list(agents)
        agent_dict = agents if isinstance(agents, dict) else {a.agent_id: a for a in agent_list}
        (
            spots_list, spot_id_to_dense, chains_sorted, chain_to_dense,
            terrain, road_state, cell_spot, spot_cell, spot_chain, spot_stock,
        ) = self.pack_map(game_map)

        n = game_map.width * game_map.height
        num_spots = len(spots_list)
        num_chains = len(chains_sorted)
        num_agents = len(agent_list)
        fuel_limit = agent_list[0].max_fuel if num_agents > 0 else 0

        match_coll = np.zeros(max(1, num_chains), dtype=np.uint8)
        for a in agent_list:
            for cid in a.collected_chains:
                if cid in chain_to_dense:
                    match_coll[chain_to_dense[cid]] = 1
        if all_collected_chains:
            for cid in all_collected_chains:
                if cid in chain_to_dense:
                    match_coll[chain_to_dense[cid]] = 1

        atype = np.array([int(a.agent_type) for a in agent_list], dtype=np.int32)
        acell = np.array([int(a.cell_id) for a in agent_list], dtype=np.int32)
        afuel = np.array([int(a.fuel) for a in agent_list], dtype=np.int32)
        daily_coll = np.zeros((num_agents, max(1, num_spots)), dtype=np.uint8)
        for ai, a in enumerate(agent_list):
            for sid in a.daily_collected_spots:
                if sid in spot_id_to_dense:
                    daily_coll[ai, spot_id_to_dense[sid]] = 1

        fut_arr = (
            np.array([int(s) for s in future_day_steps], dtype=np.int32)
            if future_day_steps
            else np.zeros(1, dtype=np.int32)
        )
        fut_ptr = fut_arr.ctypes.data_as(_C_I32_P) if future_day_steps else None

        _w1_o, _w1_s, w1_off_ptr, w1_sp_ptr = _pack_warm_tours(warm_tours, num_agents)
        _w2_o, _w2_s, w2_off_ptr, w2_sp_ptr = _pack_warm_tours(warm_tours_2, num_agents)

        prev_arr = None
        prev_ptr = None
        if prev_road_stays:
            prev_arr = np.zeros(n, dtype=np.int32)
            for cid, cnt in prev_road_stays.items():
                if 0 <= cid < n and cnt > 0:
                    prev_arr[cid] = int(cnt)
            prev_ptr = prev_arr.ctypes.data_as(_C_I32_P)

        max_actions = max(64, num_agents * (day_steps + 2))
        out_score = np.zeros(5, dtype=np.int32)
        out_iters = np.zeros(1, dtype=np.uint64)
        out_off = np.zeros(num_agents + 1, dtype=np.int32)
        out_kind = np.zeros(max_actions, dtype=np.int32)
        out_val = np.zeros(max_actions, dtype=np.int32)

        rc = self.lib.hx_solve_day_v2(
            game_map.width, game_map.height, day_steps, fuel_limit,
            num_spots, num_chains, num_agents,
            current_day, total_days,
            terrain.ctypes.data_as(_C_I32_P),
            road_state.ctypes.data_as(_C_I32_P),
            cell_spot.ctypes.data_as(_C_I32_P),
            spot_cell.ctypes.data_as(_C_I32_P) if num_spots > 0 else None,
            spot_chain.ctypes.data_as(_C_I32_P) if num_spots > 0 else None,
            spot_stock.ctypes.data_as(_C_I32_P) if num_spots > 0 else None,
            match_coll.ctypes.data_as(_C_U8_P) if num_chains > 0 else None,
            atype.ctypes.data_as(_C_I32_P),
            acell.ctypes.data_as(_C_I32_P),
            afuel.ctypes.data_as(_C_I32_P),
            daily_coll.ctypes.data_as(_C_U8_P) if num_spots > 0 else None,
            fut_ptr,
            w1_off_ptr, w1_sp_ptr,
            w2_off_ptr, w2_sp_ptr,
            prev_ptr,
            float(busy_threshold), float(jam_threshold), int(players),
            float(time_budget_ms), int(seed), int(num_threads),
            out_score.ctypes.data_as(_C_I32_P),
            out_iters.ctypes.data_as(_C_U64_P),
            out_off.ctypes.data_as(_C_I32_P),
            out_kind.ctypes.data_as(_C_I32_P),
            out_val.ctypes.data_as(_C_I32_P),
            max_actions,
        )
        if rc != 0:
            raise RuntimeError(f"hx_solve_day_v2 failed rc={rc}")

        w, h = game_map.width, game_map.height
        plan: Dict[int, List[AgentAction]] = {}
        for ai, ag in enumerate(agent_list):
            acts: List[AgentAction] = []
            cur = ag.cell_id
            beg, end = int(out_off[ai]), int(out_off[ai + 1])
            for k in range(beg, end):
                kind = int(out_kind[k])
                val = int(out_val[k])
                if kind == 1:
                    if val > 0:
                        acts.append(AgentAction(AgentActionType.WAIT, wait_steps=val))
                else:
                    nxt = neighbor_in_direction(*cell_id_to_xy(cur, w), val, w, h)
                    if nxt is None:
                        raise RuntimeError(f"Invalid direction {val} from cell {cur}")
                    nc = xy_to_cell_id(*nxt, w)
                    acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=nc))
                    cur = nc
            plan[ag.agent_id] = acts

        plan = pad_plan(game_map, agent_dict, plan, day_steps)
        meta = {
            "new_match_chains": int(out_score[0]),
            "daily_chains": int(out_score[1]),
            "udons": int(out_score[2]),
            "park_bonus": int(out_score[3]),
            "end_fuel_sum": int(out_score[4]),
            "iterations": int(out_iters[0]),
            "lang": self.lang,
        }
        return plan, meta

    def solve_day(
        self,
        game_map: GameMap,
        agents: Union[Dict[int, AgentState], Sequence[AgentState]],
        day_steps: int,
        current_day: int,
        total_days: int,
        future_day_steps: Optional[Sequence[int]] = None,
        warm_tours: Optional[List[List[int]]] = None,
        all_collected_chains: Optional[set[int]] = None,
        time_budget_ms: float = 1500.0,
        seed: int = 42,
        num_threads: int = 0,
    ) -> Tuple[Dict[int, List[AgentAction]], Dict[str, int]]:
        return self.solve_day_v2(
            game_map=game_map,
            agents=agents,
            day_steps=day_steps,
            current_day=current_day,
            total_days=total_days,
            future_day_steps=future_day_steps,
            warm_tours=warm_tours,
            all_collected_chains=all_collected_chains,
            time_budget_ms=time_budget_ms,
            seed=seed,
            num_threads=num_threads,
        )


_V2_CACHE: Dict[str, Optional[RustV2Engine]] = {}


def get_rust_v2_engine() -> Optional[RustV2Engine]:
    """Load and cache isolated `rust_v2/bin/hexudon_v2.dll`, or None if missing."""
    if "v2" in _V2_CACHE:
        return _V2_CACHE["v2"]
    if not _DLL_PATH.is_file():
        _V2_CACHE["v2"] = None
        return None
    try:
        eng = RustV2Engine(_DLL_PATH)
    except Exception:
        _V2_CACHE["v2"] = None
        return None
    _V2_CACHE["v2"] = eng
    return eng
