#![allow(non_snake_case, dead_code, clippy::too_many_arguments)]

pub mod arena;
pub mod beam;
pub mod cluster;
pub mod gpu_mc;
pub mod grid;
pub mod http_client;
pub mod json;
pub mod polish;
pub mod pool;
pub mod repr;
pub mod roles;
pub mod seeder;
pub mod sim;
pub mod solver;
pub mod wire;

use crate::grid::{compute_sssp_mode, GridInfo, MAX_AGENTS, MAX_CELLS};
use crate::solver::solve_day_v2_entry;

// ======================= EXTERN C ABI EXPORTS =======================

#[no_mangle]
pub extern "C" fn hx_version() -> i32 {
    2
}

#[no_mangle]
pub unsafe extern "C" fn hx_simulate_day(
    width: i32,
    height: i32,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: i32,
    num_agents: i32,
    strict: i32,
    terrain: *const i32,
    road_state: *const i32,
    cell_spot: *const i32,
    spot_chain: *const i32,
    spot_stock_in: *const i32,
    agent_type: *const i32,
    agent_cell_in: *const i32,
    agent_fuel_in: *const i32,
    agent_daily_coll_in: *const u8,
    act_offsets: *const i32,
    act_kind: *const i32,
    act_val: *const i32,
    out_valid: *mut i32,
    out_error_code: *mut i32,
    out_cells: *mut i32,
    out_fuels: *mut i32,
    out_udons: *mut i32,
    out_daily_chains: *mut i32,
    out_collected_spots: *mut u8,
    out_spot_stock: *mut i32,
    out_stays: *mut i32,
) -> i32 {
    if width <= 0
        || height <= 0
        || (width * height) as usize > MAX_CELLS
        || num_agents <= 0
        || (num_agents as usize) > MAX_AGENTS
        || num_spots < 0
        || terrain.is_null()
        || road_state.is_null()
        || cell_spot.is_null()
        || agent_type.is_null()
        || agent_cell_in.is_null()
        || agent_fuel_in.is_null()
        || act_offsets.is_null()
        || out_valid.is_null()
        || out_error_code.is_null()
        || out_cells.is_null()
        || out_fuels.is_null()
        || out_udons.is_null()
        || out_daily_chains.is_null()
    {
        return -1;
    }
    if num_spots > 0 && (spot_chain.is_null() || spot_stock_in.is_null()) {
        return -1;
    }

    let n = (width * height) as usize;
    let na = num_agents as usize;
    let ns = num_spots as usize;
    let terrain_s = std::slice::from_raw_parts(terrain, n);
    let road_s = std::slice::from_raw_parts(road_state, n);
    let cspot_s = std::slice::from_raw_parts(cell_spot, n);
    let atype_s = std::slice::from_raw_parts(agent_type, na);
    let acell_s = std::slice::from_raw_parts(agent_cell_in, na);
    let afuel_s = std::slice::from_raw_parts(agent_fuel_in, na);
    let off_s = std::slice::from_raw_parts(act_offsets, na + 1);
    let total_acts = off_s[na].max(0) as usize;
    let kind_s = if total_acts > 0 && !act_kind.is_null() {
        std::slice::from_raw_parts(act_kind, total_acts)
    } else {
        &[]
    };
    let val_s = if total_acts > 0 && !act_val.is_null() {
        std::slice::from_raw_parts(act_val, total_acts)
    } else {
        &[]
    };

    let g = GridInfo::new(width, height, terrain_s, road_s);
    let mut cell = [0i32; MAX_AGENTS];
    let mut fuel = [0i32; MAX_AGENTS];
    let mut free_at = [0i32; MAX_AGENTS];
    let mut act_idx = [0usize; MAX_AGENTS];
    let mut act_end = [0usize; MAX_AGENTS];
    let mut target = [-1i32; MAX_AGENTS];
    let mut pend_fuel = [0i32; MAX_AGENTS];
    let mut moving = [false; MAX_AGENTS];
    for a in 0..na {
        cell[a] = acell_s[a];
        fuel[a] = afuel_s[a];
        act_idx[a] = off_s[a] as usize;
        act_end[a] = off_s[a + 1] as usize;
    }

    let mut agent_coll = vec![0u8; na * ns.max(1)];
    if !agent_daily_coll_in.is_null() && ns > 0 {
        let src = std::slice::from_raw_parts(agent_daily_coll_in, na * ns);
        agent_coll[..na * ns].copy_from_slice(src);
    }
    let schain_s = if ns > 0 { std::slice::from_raw_parts(spot_chain, ns) } else { &[] };
    let sstock_in = if ns > 0 { std::slice::from_raw_parts(spot_stock_in, ns) } else { &[] };
    let mut stock = sstock_in.to_vec();

    let max_chain = schain_s.iter().copied().max().unwrap_or(-1);
    let mut daily_chains = vec![0u8; (max_chain + 1).max(1) as usize];
    let mut coll_spots = vec![0u8; ns.max(1)];
    let stays_out = if !out_stays.is_null() {
        let s = std::slice::from_raw_parts_mut(out_stays, n);
        s.fill(0);
        Some(s)
    } else {
        None
    };
    let mut stays_local = [0i32; MAX_CELLS];

    *out_valid = 1;
    *out_error_code = 0;
    *out_udons = 0;
    *out_daily_chains = 0;
    let is_strict = strict != 0;

    for t in 0..=day_steps {
        if t > 0 {
            for a in 0..na {
                if moving[a] && free_at[a] == t {
                    moving[a] = false;
                    if atype_s[a] == 0 {
                        if fuel[a] < pend_fuel[a] {
                            if is_strict {
                                *out_valid = 0;
                                *out_error_code = 2;
                                return 0;
                            }
                            continue;
                        }
                        fuel[a] -= pend_fuel[a];
                    }
                    cell[a] = target[a];
                }
            }
            for a in 0..na {
                if atype_s[a] != 0 {
                    continue;
                }
                let sp = cspot_s[cell[a] as usize];
                if sp >= 0 && (sp as usize) < ns {
                    let spu = sp as usize;
                    let idx = a * ns + spu;
                    if agent_coll[idx] == 0 && stock[spu] > 0 {
                        stock[spu] -= 1;
                        agent_coll[idx] = 1;
                        coll_spots[spu] = 1;
                        *out_udons += 1;
                        if schain_s[spu] >= 0 {
                            daily_chains[schain_s[spu] as usize] = 1;
                        }
                    }
                }
            }
            for r in 0..na {
                if atype_s[r] != 1 {
                    continue;
                }
                let rc = cell[r];
                for a in 0..na {
                    if atype_s[a] == 0 && cell[a] == rc {
                        fuel[a] = fuel_limit;
                    }
                }
            }
            for a in 0..na {
                stays_local[cell[a] as usize] += 1;
            }
        }
        if t == day_steps {
            break;
        }

        for a in 0..na {
            if free_at[a] != t {
                continue;
            }
            if act_idx[a] >= act_end[a] {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 5;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            let p = act_idx[a];
            act_idx[a] += 1;
            let kind = kind_s[p];
            let mut val = val_s[p];
            if kind == 1 {
                if val <= 0 || t + val > day_steps {
                    if is_strict {
                        *out_valid = 0;
                        *out_error_code = 4;
                        return 0;
                    }
                    val = 1.max(val.min(day_steps - t));
                }
                free_at[a] = t + val;
                continue;
            }
            if kind != 0 {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 6;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            if val < 0 || val >= 6 {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 1;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            let cu = cell[a] as usize;
            if g.is_pond[cu] != 0 {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 1;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            let nb = g.neigh[cu][val as usize];
            if nb < 0 {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 1;
                    return 0;
                }
                free_at[a] = t + 1;
                continue;
            }
            let sc = g.step_cost[cu] as i32;
            let fc = if atype_s[a] == 1 { 0 } else { g.fuel_cost[cu] as i32 };
            if t + sc > day_steps {
                if is_strict {
                    *out_valid = 0;
                    *out_error_code = 3;
                    return 0;
                }
                free_at[a] = day_steps;
                continue;
            }
            moving[a] = true;
            target[a] = nb;
            pend_fuel[a] = fc;
            free_at[a] = t + sc;
        }
    }
    if is_strict {
        for a in 0..na {
            if act_idx[a] < act_end[a] {
                *out_valid = 0;
                *out_error_code = 3;
                return 0;
            }
        }
    }

    std::slice::from_raw_parts_mut(out_cells, na).copy_from_slice(&cell[..na]);
    std::slice::from_raw_parts_mut(out_fuels, na).copy_from_slice(&fuel[..na]);
    *out_daily_chains = daily_chains.iter().map(|&b| b as i32).sum();
    if !out_collected_spots.is_null() && ns > 0 {
        std::slice::from_raw_parts_mut(out_collected_spots, ns).copy_from_slice(&coll_spots[..ns]);
    }
    if !out_spot_stock.is_null() && ns > 0 {
        std::slice::from_raw_parts_mut(out_spot_stock, ns).copy_from_slice(&stock[..ns]);
    }
    if let Some(st_out) = stays_out {
        st_out.copy_from_slice(&stays_local[..n]);
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn hx_compute_apsp(
    width: i32,
    height: i32,
    terrain: *const i32,
    road_state: *const i32,
    out_dist_steps: *mut i32,
    out_dist_fuel: *mut i32,
    out_first_dir: *mut i8,
) -> i32 {
    if width <= 0
        || height <= 0
        || (width * height) as usize > MAX_CELLS
        || terrain.is_null()
        || road_state.is_null()
        || out_dist_steps.is_null()
        || out_dist_fuel.is_null()
    {
        return -1;
    }
    let n = (width * height) as usize;
    let g = GridInfo::new(
        width,
        height,
        std::slice::from_raw_parts(terrain, n),
        std::slice::from_raw_parts(road_state, n),
    );
    let ds_slice = std::slice::from_raw_parts_mut(out_dist_steps, 3 * n * n);
    let df_slice = std::slice::from_raw_parts_mut(out_dist_fuel, 3 * n * n);
    let mut tmp_dir = vec![0i8; n];
    let mut dir_opt = if !out_first_dir.is_null() {
        Some(std::slice::from_raw_parts_mut(out_first_dir, 3 * n * n))
    } else {
        None
    };
    let z = [0u64; MAX_CELLS];

    for m in 0..3 {
        for s in 0..n {
            let off = (m * n + s) * n;
            let dslice = match dir_opt {
                Some(ref mut full) => &mut full[off..off + n],
                None => &mut tmp_dir[..],
            };
            compute_sssp_mode(
                &g,
                s,
                m as i32,
                &z,
                &z,
                &mut ds_slice[off..off + n],
                &mut df_slice[off..off + n],
                dslice,
            );
        }
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn hx_solve_day_v2(
    width: i32,
    height: i32,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: i32,
    num_chains: i32,
    num_agents: i32,
    current_day: i32,
    total_days: i32,
    terrain: *const i32,
    road_state: *const i32,
    cell_spot: *const i32,
    spot_cell: *const i32,
    spot_chain: *const i32,
    spot_stock: *const i32,
    match_chain_collected: *const u8,
    agent_type: *const i32,
    agent_cell: *const i32,
    agent_fuel: *const i32,
    agent_daily_coll: *const u8,
    future_day_steps: *const i32,
    warm1_offsets: *const i32,
    warm1_spots: *const i32,
    warm2_offsets: *const i32,
    warm2_spots: *const i32,
    prev_road_stays: *const i32,
    busy_threshold: f64,
    jam_threshold: f64,
    players: i32,
    time_budget_ms: f64,
    seed: u64,
    num_threads: i32,
    out_score: *mut i32,
    out_iterations: *mut u64,
    out_act_offsets: *mut i32,
    out_act_kind: *mut i32,
    out_act_val: *mut i32,
    max_actions: i32,
) -> i32 {
    solve_day_v2_entry(
        width,
        height,
        day_steps,
        fuel_limit,
        num_spots,
        num_chains,
        num_agents,
        current_day,
        total_days,
        terrain,
        road_state,
        cell_spot,
        spot_cell,
        spot_chain,
        spot_stock,
        match_chain_collected,
        agent_type,
        agent_cell,
        agent_fuel,
        agent_daily_coll,
        future_day_steps,
        warm1_offsets,
        warm1_spots,
        warm2_offsets,
        warm2_spots,
        prev_road_stays,
        busy_threshold,
        jam_threshold,
        players,
        time_budget_ms,
        seed,
        num_threads,
        out_score,
        out_iterations,
        out_act_offsets,
        out_act_kind,
        out_act_val,
        max_actions,
    )
}

#[no_mangle]
pub unsafe extern "C" fn hx_solve_day(
    width: i32,
    height: i32,
    day_steps: i32,
    fuel_limit: i32,
    num_spots: i32,
    num_chains: i32,
    num_agents: i32,
    current_day: i32,
    total_days: i32,
    terrain: *const i32,
    road_state: *const i32,
    cell_spot: *const i32,
    spot_cell: *const i32,
    spot_chain: *const i32,
    spot_stock: *const i32,
    match_chain_collected: *const u8,
    agent_type: *const i32,
    agent_cell: *const i32,
    agent_fuel: *const i32,
    agent_daily_coll: *const u8,
    future_day_steps: *const i32,
    warm_order_offsets: *const i32,
    warm_order_spots: *const i32,
    time_budget_ms: f64,
    seed: u64,
    num_threads: i32,
    out_score: *mut i32,
    out_iterations: *mut u64,
    out_act_offsets: *mut i32,
    out_act_kind: *mut i32,
    out_act_val: *mut i32,
    max_actions: i32,
) -> i32 {
    hx_solve_day_v2(
        width,
        height,
        day_steps,
        fuel_limit,
        num_spots,
        num_chains,
        num_agents,
        current_day,
        total_days,
        terrain,
        road_state,
        cell_spot,
        spot_cell,
        spot_chain,
        spot_stock,
        match_chain_collected,
        agent_type,
        agent_cell,
        agent_fuel,
        agent_daily_coll,
        future_day_steps,
        warm_order_offsets,
        warm_order_spots,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        4.0,
        8.0,
        2,
        time_budget_ms,
        seed,
        num_threads,
        out_score,
        out_iterations,
        out_act_offsets,
        out_act_kind,
        out_act_val,
        max_actions,
    )
}
