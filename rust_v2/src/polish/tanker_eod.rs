use super::*;

pub(super) fn push_coalesced_act(acts: &mut Vec<(i32, i32)>, kind: i32, val: i32) {
    if kind == 1 {
        if val <= 0 {
            return;
        }
        if let Some(last) = acts.last_mut() {
            if last.0 == 1 {
                last.1 += val;
                return;
            }
        }
        acts.push((1, val));
    } else if kind == 0 {
        acts.push((0, val));
    }
}

pub(crate) fn pack_and_pad_plan(
    grid: &GridInfo,
    num_agents: usize,
    day_steps: i32,
    agent_cells: &[i32],
    acts_per_agent: &[impl AsRef<[(i32, i32)]>],
) -> Option<FlatPlan> {
    let mut plan = FlatPlan::default();
    let mut cursor = 0usize;
    let cap = plan.kinds.len().min(plan.vals.len());

    for a in 0..num_agents {
        plan.offsets[a] = cursor as i32;
        let mut cur_c = agent_cells[a];
        let mut cur_t = 0i32;
        let mut a_cnt = 0usize;

        for &(k, v) in acts_per_agent[a].as_ref() {
            if k == 1 {
                if v <= 0 {
                    continue;
                }
                if cur_t + v > day_steps {
                    return None;
                }
                if a_cnt > 0 && plan.kinds[cursor - 1] == 1 {
                    plan.vals[cursor - 1] += v;
                } else {
                    if a_cnt >= ACT_SAFE_CAP || cursor >= cap {
                        return None;
                    }
                    plan.kinds[cursor] = 1;
                    plan.vals[cursor] = v;
                    cursor += 1;
                    a_cnt += 1;
                }
                cur_t += v;
            } else if k == 0 {
                if !(0..6).contains(&v) || cur_c < 0 || (cur_c as usize) >= grid.n {
                    return None;
                }
                let cu = cur_c as usize;
                let nb = grid.neigh[cu][v as usize];
                let sc = grid.step_cost[cu] as i32;
                if nb < 0 || cur_t + sc > day_steps || a_cnt >= ACT_SAFE_CAP || cursor >= cap {
                    return None;
                }
                plan.kinds[cursor] = 0;
                plan.vals[cursor] = v;
                cursor += 1;
                a_cnt += 1;
                cur_t += sc;
                cur_c = nb;
            } else {
                return None;
            }
        }

        if cur_t < day_steps {
            let rem = day_steps - cur_t;
            if a_cnt > 0 && plan.kinds[cursor - 1] == 1 {
                plan.vals[cursor - 1] += rem;
            } else {
                if a_cnt >= ACT_SAFE_CAP || cursor >= cap {
                    return None;
                }
                plan.kinds[cursor] = 1;
                plan.vals[cursor] = rem;
                cursor += 1;
            }
        }
    }
    plan.offsets[num_agents] = cursor as i32;
    plan.total_len = cursor;
    Some(plan)
}

pub(super) fn extract_step_aligned_prefix(
    grid: &GridInfo,
    start_cell: i32,
    actions: &[(i32, i32)],
    target_step: i32,
) -> (Vec<(i32, i32)>, i32, i32) {
    if target_step <= 0 {
        return (Vec::new(), start_cell, 0);
    }
    let mut prefix = Vec::new();
    let mut cur_c = start_cell;
    let mut t = 0i32;

    for &(k, v) in actions {
        if t >= target_step {
            break;
        }
        if k == 1 {
            let n = v.max(1);
            if t + n <= target_step {
                push_coalesced_act(&mut prefix, 1, n);
                t += n;
            } else {
                push_coalesced_act(&mut prefix, 1, target_step - t);
                t = target_step;
                break;
            }
        } else if k == 0 && (0..6).contains(&v) {
            let cu = cur_c as usize;
            let sc = grid.step_cost[cu] as i32;
            let nb = grid.neigh[cu][v as usize];
            if nb >= 0 && t + sc <= target_step {
                push_coalesced_act(&mut prefix, 0, v);
                t += sc;
                cur_c = nb;
            } else {
                push_coalesced_act(&mut prefix, 1, target_step - t);
                t = target_step;
                break;
            }
        }
    }
    if t < target_step {
        push_coalesced_act(&mut prefix, 1, target_step - t);
        t = target_step;
    }
    (prefix, cur_c, t)
}

pub(super) fn extract_move_prefix_info(
    prob: &SolverProblem,
    aid: usize,
    actions: &[(i32, i32)],
    trace: &SimTraceResult,
) -> (Vec<(i32, i32)>, i32, i32) {
    let start_c = prob.agent_cell[aid];
    let mut last_move_idx: Option<usize> = None;
    for (i, &(k, _)) in actions.iter().enumerate() {
        if k == 0 {
            last_move_idx = Some(i);
        }
    }
    let Some(lmi) = last_move_idx else {
        // Preserve 1-step t=0 standing harvest on a smooth-road spot when agent never moved
        let cu = start_c as usize;
        if prob.day_steps >= 1 && prob.grid.step_cost[cu] == 1 {
            let sp = prob.cell_spot[cu];
            if sp >= 0
                && trace.agent_collected_spots[aid].get(sp)
                && !prob.agent_daily_coll[aid].get(sp)
            {
                return (vec![(1, 1)], start_c, 1);
            }
        }
        return (Vec::new(), start_c, 0);
    };

    let mut kept = Vec::with_capacity(lmi + 1);
    let mut cur = start_c;
    let mut t = 0i32;
    for &(k, v) in &actions[..=lmi] {
        if k == 1 {
            let w = v.max(1);
            push_coalesced_act(&mut kept, 1, w);
            t += w;
        } else if k == 0 {
            let cu = cur as usize;
            let sc = prob.grid.step_cost[cu] as i32;
            let nb = prob.grid.neigh[cu][v as usize];
            if nb >= 0 {
                push_coalesced_act(&mut kept, 0, v);
                t += sc;
                cur = nb;
            }
        }
    }
    (kept, cur, t)
}

pub(super) fn required_tanker_prefixes(
    prob: &SolverProblem,
    trace: &SimTraceResult,
    patrol_stop: &[i32; MAX_AGENTS],
) -> [i32; MAX_AGENTS] {
    let mut locked = [0; MAX_AGENTS];
    for t in 1..trace.trace_cells.len() {
        for &patrol in &prob.patrol_ids[..prob.num_patrols] {
            if t as i32 >= patrol_stop[patrol] {
                continue;
            }
            let cell = trace.trace_cells[t][patrol];
            let before = trace.trace_cells[t - 1][patrol];
            let spent = if cell == before { 0 } else { i32::from(prob.grid.fuel_cost[before as usize]) };
            if trace.trace_fuels[t][patrol] <= trace.trace_fuels[t - 1][patrol] - spent {
                continue;
            }
            for (tanker_slot, &tanker) in prob.tanker_ids[..prob.num_tankers].iter().enumerate() {
                if trace.trace_cells[t][tanker] == cell {
                    locked[tanker_slot] = t as i32;
                }
            }
        }
    }
    locked
}

pub(super) fn compute_pre_eod_fuel(
    prob: &SolverProblem,
    aid: usize,
    p_moves: &[(i32, i32)],
    stop_t: i32,
    t_lock: &[i32; MAX_AGENTS],
    trace: &SimTraceResult,
) -> i32 {
    if stop_t <= 0 {
        return prob.agent_fuel[aid];
    }
    let mut cur_c = prob.agent_cell[aid];
    let mut cur_f = prob.agent_fuel[aid];
    let mut cur_t = 0i32;

    let locked_tk_at = |tau: i32, cell: i32| -> bool {
        if tau <= 0 || (tau as usize) >= trace.trace_cells.len() {
            return false;
        }
        for ti in 0..prob.num_tankers {
            let tid = prob.tanker_ids[ti];
            if tau <= t_lock[ti] && trace.trace_cells[tau as usize][tid] == cell {
                return true;
            }
        }
        false
    };

    for &(k, v) in p_moves {
        if k == 1 {
            let n = v.max(1);
            for sub in 1..=n {
                if locked_tk_at(cur_t + sub, cur_c) {
                    cur_f = prob.fuel_limit;
                }
            }
            cur_t += n;
        } else if k == 0 {
            let cu = cur_c as usize;
            let sc = prob.grid.step_cost[cu] as i32;
            let fc = prob.grid.fuel_cost[cu] as i32;
            let nb = prob.grid.neigh[cu][v as usize];
            if nb < 0 {
                break;
            }
            for sub in 1..sc {
                if locked_tk_at(cur_t + sub, cur_c) {
                    cur_f = prob.fuel_limit;
                }
            }
            cur_t += sc;
            cur_f -= fc;
            cur_c = nb;
            if locked_tk_at(cur_t, cur_c) {
                cur_f = prob.fuel_limit;
            }
        }
    }
    cur_f.max(0)
}

pub(super) fn append_tk_path_vec(
    prob: &SolverProblem,
    start_c: i32,
    target_c: i32,
    deadline_t: i32,
    cur_t: &mut i32,
    acts: &mut Vec<(i32, i32)>,
) -> i32 {
    let mut cur = start_c;
    let lim_t = deadline_t.min(prob.day_steps);
    let try_offroad = !prob.is_last_day && (prob.fragile_roads || prob.eve_of_bottleneck);
    while cur != target_c && acts.len() < ACT_SAFE_CAP {
        let d = if prob.has_tanker_detour_paths()
            && ((try_offroad && *cur_t + prob.p_steps(3, cur, target_c) <= lim_t)
                || prob.p_steps(3, cur, target_c) <= prob.t_steps(cur, target_c))
        {
            prob.p_dir(3, cur, target_c)
        } else {
            prob.t_dir(cur, target_c)
        };
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps {
            break;
        }
        acts.push((0, d as i32));
        *cur_t += sc;
        cur = nb;
    }
    cur
}

pub(super) fn escape_road_at_eod_tk(prob: &SolverProblem, cur_c: &mut i32, cur_t: &mut i32, acts: &mut Vec<(i32, i32)>) {
    let cu = *cur_c as usize;
    if cu < prob.grid.n && prob.grid.is_road[cu] != 0 && acts.len() < ACT_SAFE_CAP {
        let sc = prob.grid.step_cost[cu] as i32;
        if *cur_t + sc <= prob.day_steps {
            for d in 0..6 {
                let nb = prob.grid.neigh[cu][d];
                if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                    acts.push((0, d as i32));
                    *cur_t += sc;
                    *cur_c = nb;
                    break;
                }
            }
        }
    }
}

pub(super) fn stage_tanker_eod_vec(
    prob: &SolverProblem,
    tc: &mut i32,
    tt: &mut i32,
    acts: &mut Vec<(i32, i32)>,
    claimed: &[bool; MAX_AGENTS],
    p_cell: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
) {
    if prob.is_last_day || *tt >= prob.day_steps {
        return;
    }
    let mut pc_arr = [0i32; MAX_AGENTS];
    let mut pf_arr = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        pc_arr[pi] = p_cell[aid];
        pf_arr[pi] = if claimed[aid] { prob.fuel_limit } else { p_pre_f[aid] };
    }
    let stg = pick_eod_tanker_stage_target(
        prob,
        *tc,
        &pc_arr[..prob.num_patrols],
        &pf_arr[..prob.num_patrols],
    );
    if stg >= 0 && stg != *tc {
        let emerg_starve = prob.matheuristic_mode
            && pf_arr[..prob.num_patrols]
                .iter()
                .zip(pc_arr[..prob.num_patrols].iter())
                .any(|(&ef, &pc)| pc == stg && ef <= prob.starve_fuel_line.max(16));
        let avoid_roads = !emerg_starve
            && !prob.is_last_day
            && (prob.fragile_roads || prob.eve_of_bottleneck);
        while *tc != stg && acts.len() < ACT_SAFE_CAP {
            let d = if prob.has_tanker_detour_paths()
                && (avoid_roads || prob.p_steps(3, *tc, stg) <= prob.t_steps(*tc, stg))
            {
                prob.p_dir(3, *tc, stg)
            } else {
                prob.t_dir(*tc, stg)
            };
            if d < 0 {
                break;
            }
            let cu = *tc as usize;
            let sc = prob.grid.step_cost[cu] as i32;
            let nb = prob.grid.neigh[cu][d as usize];
            if nb < 0 || *tt + sc > prob.day_steps {
                break;
            }
            if prob.grid.is_road[nb as usize] != 0 && *tt + sc + 4 > prob.day_steps {
                break;
            }
            acts.push((0, d as i32));
            *tt += sc;
            *tc = nb;
        }
    }
}

pub(super) type TankerPrefix = (Vec<(i32, i32)>, i32, i32);

#[derive(Clone, Copy)]
pub(super) struct Sweep {
    pub(super) value: i64,
    pub(super) visits: [usize; MAX_AGENTS],
    pub(super) len: usize,
}

pub(super) fn trace_joint_eod() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("HEXUDON_PHASE_TRACE").as_deref() == Some("1".as_ref()))
}

#[allow(dead_code)]
pub(super) fn pair_eod_sweeps(
    prob: &SolverProblem,
    prefixes: &[TankerPrefix],
    cells: &[i32; MAX_AGENTS],
    ready: &[i32; MAX_AGENTS],
    fuel: &[i32; MAX_AGENTS],
) -> [Sweep; 2] {
    pair_eod_sweeps_until(prob, prefixes, cells, ready, fuel, None).unwrap_or(
        [Sweep { value: 0, visits: [0; MAX_AGENTS], len: 0 }; 2],
    )
}

pub(super) fn pair_eod_sweeps_until(
    prob: &SolverProblem,
    prefixes: &[TankerPrefix],
    cells: &[i32; MAX_AGENTS],
    ready: &[i32; MAX_AGENTS],
    fuel: &[i32; MAX_AGENTS],
    deadline: Option<Instant>,
) -> Option<[Sweep; 2]> {
    if deadline.is_some_and(|dl| Instant::now() >= dl) {
        return None;
    }
    let started = trace_joint_eod().then(Instant::now);
    let mut patrols = [0usize; MAX_AGENTS];
    let mut len = 0;
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        if prob.fuel_limit - fuel[aid] > 2 {
            patrols[len] = aid;
            len += 1;
        }
    }
    let n_masks = 1 << len;
    let empty = Sweep { value: 0, visits: [0; MAX_AGENTS], len: 0 };
    let build = |tanker: usize| -> Option<Vec<Sweep>> {
        let mut table = vec![Sweep { value: i64::MIN / 4, ..empty }; n_masks];
        table[0] = empty;
        let (_, cell, start) = &prefixes[tanker];
        let mut nodes = 0u32;
        let completed = visit_eod_sweeps_until(
            prob,
            *cell,
            *start,
            &patrols[..len],
            cells,
            ready,
            fuel,
            0,
            0,
            &[0; MAX_AGENTS],
            0,
            deadline,
            &mut nodes,
            &mut |mask, value, path| {
                let row = &mut table[mask as usize];
                if value > row.value {
                    row.value = value;
                    row.len = path.len();
                    row.visits[..path.len()].copy_from_slice(path);
                }
            },
        );
        completed.then_some(table)
    };
    let left = build(0)?;
    let mut right = build(1)?;
    if deadline.is_some_and(|dl| Instant::now() >= dl) {
        return None;
    }
    let generated = started.map(|_| Instant::now());
    for bit in 0..len {
        for mask in 0..n_masks {
            if mask & (1 << bit) != 0 {
                let less = right[mask ^ (1 << bit)];
                if less.value > right[mask].value {
                    right[mask] = less;
                }
            }
        }
    }
    let all = n_masks - 1;
    let mut best = [empty; 2];
    for (mask, &sweep) in left.iter().enumerate() {
        let other = right[all ^ mask];
        if sweep.value + other.value > best[0].value + best[1].value {
            best = [sweep, other];
        }
    }
    if let Some((started, generated)) = started.zip(generated) {
        eprintln!(
            "[tanker-eod] day={} targets={len} generation_ns={} merge_ns={}",
            prob.current_day,
            generated.duration_since(started).as_nanos(),
            generated.elapsed().as_nanos(),
        );
    }
    Some(best)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dfs_eod_sweep_offroad_until(
    prob: &SolverProblem,
    cur_c: i32,
    cur_t: i32,
    avail: &[usize],
    p_cell: &[i32; MAX_AGENTS],
    p_t: &[i32; MAX_AGENTS],
    p_f: &[i32; MAX_AGENTS],
    vis_mask: u8,
    cur_val: i64,
    seq: &[usize; MAX_AGENTS],
    seq_len: usize,
    best_val: &mut i64,
    best_seq: &mut [usize; MAX_AGENTS],
    best_len: &mut usize,
    deadline: Option<Instant>,
    nodes: &mut u32,
) -> bool {
    *nodes = nodes.wrapping_add(1);
    if (*nodes & 63) == 0 && deadline.is_some_and(|dl| Instant::now() >= dl) {
        return false;
    }
    if seq_len > 0 {
        let mut eff_val = cur_val;
        if prob.grid.is_road[cur_c as usize] != 0 && cur_t >= prob.day_steps {
            eff_val -= 25_000;
        }
        if eff_val > *best_val {
            *best_val = eff_val;
            *best_len = seq_len;
            best_seq[..seq_len].copy_from_slice(&seq[..seq_len]);
        }
    }
    for idx in 0..avail.len() {
        if (vis_mask & (1u8 << idx)) != 0 {
            continue;
        }
        let aid = avail[idx];
        let end_c = p_cell[aid];
        let stop_t = p_t[aid];
        let ds = prob.p_steps(3, cur_c, end_c);
        if ds >= INF_DIST {
            continue;
        }
        let arr_tk = cur_t + ds;
        let t_meet = 1.max(arr_tk.max(stop_t));
        if t_meet > prob.day_steps {
            continue;
        }
        if prob.num_tankers == 1
            && !prob.is_last_day
            && prob.next_day_steps <= 72
            && prob.grid.w >= 20
            && (p_f[aid] >= prob.starve_fuel_line
                || (prob.matheuristic_mode && prob.next_day_steps <= 68 && p_f[aid] >= 12))
        {
            let max_hub_d = if prob.matheuristic_mode && prob.next_day_steps <= 70 {
                let hungry_line = if prob.current_day >= 2 {
                    (prob.danger_fuel_line + 14).min(44)
                } else {
                    prob.danger_fuel_line
                };
                if p_f[aid] < hungry_line {
                    (prob.grid.w * 2) / 5
                } else {
                    prob.grid.w / 5
                }
            } else if prob.next_day_steps <= 70 {
                prob.grid.w / 4
            } else {
                (prob.grid.w * 7) / 20
            };
            let d_hub = crate::solver::hex_cell_dist(prob.grid.w, end_c, prob.tanker_hub_cell);
            let req_ret = (d_hub - max_hub_d).max(0) * 2;
            if t_meet + req_ret > prob.day_steps {
                continue;
            }
        }
        if prob.grid.is_road[end_c as usize] != 0 && arr_tk < t_meet {
            continue;
        }
        let mut gain = 0i64;
        let mut co_mask = 0u8;
        let hungry_line = if prob.current_day >= 2 {
            (prob.danger_fuel_line + 14).min(44)
        } else {
            prob.danger_fuel_line.max(40)
        };
        for j in 0..avail.len() {
            if (vis_mask & (1u8 << j)) == 0 {
                let aj = avail[j];
                if p_cell[aj] == end_c && p_t[aj] <= t_meet {
                    let deficit = (prob.fuel_limit - p_f[aj]).max(0) as i64;
                    let mult = if p_f[aj] < prob.starve_fuel_line {
                        1_800
                    } else if p_f[aj] < hungry_line {
                        if prob.current_day >= 2 { 580 } else { 520 }
                    } else {
                        140
                    };
                    gain += deficit * mult;
                    co_mask |= 1u8 << j;
                }
            }
        }
        if co_mask == 0 {
            continue;
        }
        let mut nxt_seq = *seq;
        nxt_seq[seq_len] = aid;
        if !dfs_eod_sweep_offroad_until(
            prob,
            end_c,
            t_meet,
            avail,
            p_cell,
            p_t,
            p_f,
            vis_mask | co_mask,
            cur_val + gain,
            &nxt_seq,
            seq_len + 1,
            best_val,
            best_seq,
            best_len,
            deadline,
            nodes,
        ) {
            return false;
        }
    }
    true
}

#[allow(dead_code)]
pub(super) fn run_multi_tanker_eod_sweep(
    prob: &SolverProblem,
    tk_prefixes: &[TankerPrefix],
    p_cell: &[i32; MAX_AGENTS],
    p_stop_t: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
) -> (Vec<Vec<(i32, i32)>>, [bool; MAX_AGENTS]) {
    run_multi_tanker_eod_sweep_until(prob, tk_prefixes, p_cell, p_stop_t, p_pre_f, None)
}

pub(super) fn run_multi_tanker_eod_sweep_until(
    prob: &SolverProblem,
    tk_prefixes: &[TankerPrefix],
    p_cell: &[i32; MAX_AGENTS],
    p_stop_t: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
    deadline: Option<Instant>,
) -> (Vec<Vec<(i32, i32)>>, [bool; MAX_AGENTS]) {
    emit_tanker_eod_sweep_until(
        prob,
        tk_prefixes,
        p_cell,
        p_stop_t,
        p_pre_f,
        true,
        false,
        deadline,
    )
}

#[allow(dead_code)]
pub(super) fn emit_tanker_eod_sweep(
    prob: &SolverProblem,
    tk_prefixes: &[TankerPrefix],
    p_cell: &[i32; MAX_AGENTS],
    p_stop_t: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
    joint: bool,
    offroad_only: bool,
) -> (Vec<Vec<(i32, i32)>>, [bool; MAX_AGENTS]) {
    emit_tanker_eod_sweep_until(
        prob,
        tk_prefixes,
        p_cell,
        p_stop_t,
        p_pre_f,
        joint,
        offroad_only,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_tanker_eod_sweep_until(
    prob: &SolverProblem,
    tk_prefixes: &[TankerPrefix],
    p_cell: &[i32; MAX_AGENTS],
    p_stop_t: &[i32; MAX_AGENTS],
    p_pre_f: &[i32; MAX_AGENTS],
    joint: bool,
    offroad_only: bool,
    deadline: Option<Instant>,
) -> (Vec<Vec<(i32, i32)>>, [bool; MAX_AGENTS]) {
    let mut claimed = [false; MAX_AGENTS];
    let mut tk_plans = Vec::with_capacity(prob.num_tankers);
    let joint_plan = if joint && !offroad_only && tk_prefixes.len() == 2 {
        pair_eod_sweeps_until(prob, tk_prefixes, p_cell, p_stop_t, p_pre_f, deadline)
    } else {
        None
    };

    for (ti, (pref_acts, start_c, start_t)) in tk_prefixes.iter().enumerate() {
        let mut acts = pref_acts.clone();
        let mut tc = *start_c;
        let mut tt = *start_t;

        if tt < prob.day_steps && !deadline.is_some_and(|dl| Instant::now() >= dl) {
            let mut avail = [0usize; MAX_AGENTS];
            let mut avail_len = 0usize;
            for pi in 0..prob.num_patrols {
                let aid = prob.patrol_ids[pi];
                if !claimed[aid] && (prob.fuel_limit - p_pre_f[aid]) > 2 {
                    avail[avail_len] = aid;
                    avail_len += 1;
                }
            }

            let mut best_val = 0i64;
            let mut best_seq = [0usize; MAX_AGENTS];
            let mut best_len = 0usize;
            if let Some(pair) = joint_plan {
                best_seq = pair[ti].visits;
                best_len = pair[ti].len;
            } else if avail_len > 0 && avail_len <= 8 {
                let empty_seq = [0usize; MAX_AGENTS];
                if offroad_only {
                    let mut nodes = 0u32;
                    let _ = dfs_eod_sweep_offroad_until(
                        prob,
                        tc,
                        tt,
                        &avail[..avail_len],
                        p_cell,
                        p_stop_t,
                        p_pre_f,
                        0u8,
                        0i64,
                        &empty_seq,
                        0usize,
                        &mut best_val,
                        &mut best_seq,
                        &mut best_len,
                        deadline,
                        &mut nodes,
                    );
                } else {
                    dfs_eod_sweep_until(
                        prob,
                        tc,
                        tt,
                        &avail[..avail_len],
                        p_cell,
                        p_stop_t,
                        p_pre_f,
                        0u8,
                        0i64,
                        &empty_seq,
                        0usize,
                        &mut best_val,
                        &mut best_seq,
                        &mut best_len,
                        deadline,
                    );
                }
            }

            for (seq_idx, &aid) in best_seq[..best_len].iter().enumerate() {
                if claimed[aid] {
                    continue;
                }
                let target_c = p_cell[aid];
                let stop_t = p_stop_t[aid];
                if offroad_only {
                    while tc != target_c && acts.len() < ACT_SAFE_CAP {
                        let d = prob.p_dir(3, tc, target_c);
                        if d < 0 {
                            break;
                        }
                        let cu = tc as usize;
                        let sc = prob.grid.step_cost[cu] as i32;
                        let nb = prob.grid.neigh[cu][d as usize];
                        if nb < 0 || tt + sc > prob.day_steps {
                            break;
                        }
                        acts.push((0, d as i32));
                        tt += sc;
                        tc = nb;
                    }
                } else {
                    let earliest_m = stop_t.max(tt + prob.t_steps(tc, target_c)).min(prob.day_steps);
                    let dl = if seq_idx + 1 == best_len {
                        if prob.matheuristic_mode
                            && prob.current_day >= 2
                            && prob.num_tankers == 1
                            && !prob.is_last_day
                            && prob.next_day_steps <= 72
                            && prob.tanker_hub_cell >= 0
                        {
                            let ret_s = (crate::solver::hex_cell_dist(
                                prob.grid.w,
                                target_c,
                                prob.tanker_hub_cell,
                            ) - prob.grid.w / 5)
                                .max(0)
                                * 2;
                            (prob.day_steps - ret_s).max(earliest_m).min(prob.day_steps)
                        } else {
                            prob.day_steps
                        }
                    } else {
                        earliest_m
                    };
                    tc = append_tk_path_vec(prob, tc, target_c, dl, &mut tt, &mut acts);
                }
                if tc == target_c {
                    let t_meet = 1.max(tt.max(stop_t));
                    if t_meet <= prob.day_steps {
                        if tt < t_meet {
                            push_coalesced_act(&mut acts, 1, t_meet - tt);
                            tt = t_meet;
                        }
                        for &aj in &avail[..avail_len] {
                            if !claimed[aj] && p_cell[aj] == target_c && p_stop_t[aj] <= t_meet {
                                claimed[aj] = true;
                            }
                        }
                    }
                }
            }

            if !prob.is_last_day {
                stage_tanker_eod_vec(prob, &mut tc, &mut tt, &mut acts, &claimed, p_cell, p_pre_f);
                escape_road_at_eod_tk(prob, &mut tc, &mut tt, &mut acts);
            }
        }
        tk_plans.push(acts);
    }

    (tk_plans, claimed)
}

pub(super) fn build_late_aligned_eod_sweep(prob: &SolverProblem, base_plan: &FlatPlan) -> Option<FlatPlan> {
    if prob.is_last_day || prob.num_tankers == 0 || prob.num_patrols == 0 {
        return None;
    }
    let tr0 = simulate_prob_trace(prob, base_plan);
    if !tr0.valid || tr0.trace_cells.len() <= 1 {
        return None;
    }

    let mut base_acts: Vec<Vec<(i32, i32)>> = (0..prob.num_agents)
        .map(|a| unpack_agent_actions(base_plan, a))
        .collect();

    let mut p_moves: Vec<Vec<(i32, i32)>> = vec![Vec::new(); MAX_AGENTS];
    let mut p_end_c = [0i32; MAX_AGENTS];
    let mut p_stop_t = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        let (mv, ec, st) = extract_move_prefix_info(prob, aid, &base_acts[aid], &tr0);
        p_moves[aid] = mv;
        p_end_c[aid] = ec;
        p_stop_t[aid] = st;
    }

    let t_lock = required_tanker_prefixes(prob, &tr0, &p_stop_t);

    let mut tk_prefixes = Vec::with_capacity(prob.num_tankers);
    for ti in 0..prob.num_tankers {
        let tid = prob.tanker_ids[ti];
        tk_prefixes.push(extract_step_aligned_prefix(
            &prob.grid,
            prob.agent_cell[tid],
            &base_acts[tid],
            t_lock[ti],
        ));
    }

    let mut p_pre_f = [0i32; MAX_AGENTS];
    for pi in 0..prob.num_patrols {
        let aid = prob.patrol_ids[pi];
        p_pre_f[aid] = compute_pre_eod_fuel(prob, aid, &p_moves[aid], p_stop_t[aid], &t_lock, &tr0);
    }

    let mut claimed = [false; MAX_AGENTS];
    let mut any_delayed = false;

    for (ti, (pref_acts, start_c, start_t)) in tk_prefixes.iter().enumerate() {
        let tc0 = *start_c;
        let tt0 = *start_t;
        if tt0 >= prob.day_steps {
            continue;
        }
        let mut avail = [0usize; MAX_AGENTS];
        let mut avail_len = 0usize;
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            if !claimed[aid] && (prob.fuel_limit - p_pre_f[aid]) > 2 {
                avail[avail_len] = aid;
                avail_len += 1;
            }
        }
        let mut best_val = 0i64;
        let mut best_seq = [0usize; MAX_AGENTS];
        let mut best_len = 0usize;
        if avail_len > 0 && avail_len <= 8 {
            let empty_seq = [0usize; MAX_AGENTS];
            dfs_eod_sweep(
                prob,
                tc0,
                tt0,
                &avail[..avail_len],
                &p_end_c,
                &p_stop_t,
                &p_pre_f,
                0u8,
                0i64,
                &empty_seq,
                0usize,
                &mut best_val,
                &mut best_seq,
                &mut best_len,
            );
        }
        if best_len == 0 {
            continue;
        }

        let (wait_c, pre_dir, pre_step) = if prob.grid.is_road[tc0 as usize] == 0 {
            (tc0, -1i32, 0i32)
        } else {
            let sc_u = prob.grid.step_cost[tc0 as usize] as i32;
            let mut best_nb: Option<(i32, i32, i32)> = None;
            if tt0 + sc_u <= prob.day_steps {
                for d in 0..6 {
                    let nb = prob.grid.neigh[tc0 as usize][d];
                    if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                        let sc_nb = prob.grid.step_cost[nb as usize] as i32;
                        if best_nb.map_or(true, |(_, _, b)| sc_nb < b) {
                            best_nb = Some((nb, d as i32, sc_nb));
                        }
                    }
                }
            }
            if let Some((nb, d, _)) = best_nb {
                (nb, d, sc_u)
            } else {
                (tc0, -1i32, 0i32)
            }
        };

        let sim_delay = |delay: i32| -> Option<(Vec<(i32, i32)>, [bool; MAX_AGENTS])> {
            let mut acts = pref_acts.clone();
            let mut tc = tc0;
            let mut tt = tt0;
            if delay > 0 {
                if prob.grid.is_road[wait_c as usize] != 0 {
                    return None;
                }
                if pre_dir >= 0 {
                    acts.push((0, pre_dir));
                    tt += pre_step;
                    tc = wait_c;
                }
                push_coalesced_act(&mut acts, 1, delay);
                tt += delay;
            }
            let mut loc_claimed = claimed;
            for (seq_idx, &aid) in best_seq[..best_len].iter().enumerate() {
                if loc_claimed[aid] {
                    continue;
                }
                let target_c = p_end_c[aid];
                let stop_t = p_stop_t[aid];
                let dl = if seq_idx + 1 == best_len {
                    prob.day_steps
                } else {
                    stop_t.max(tt + prob.t_steps(tc, target_c)).min(prob.day_steps)
                };
                tc = append_tk_path_vec(prob, tc, target_c, dl, &mut tt, &mut acts);
                if tc != target_c {
                    return None;
                }
                let t_meet = 1.max(tt.max(stop_t));
                if t_meet > prob.day_steps {
                    return None;
                }
                if tt < t_meet {
                    push_coalesced_act(&mut acts, 1, t_meet - tt);
                    tt = t_meet;
                }
                for &aj in &avail[..avail_len] {
                    if !loc_claimed[aj] && p_end_c[aj] == target_c && p_stop_t[aj] <= t_meet {
                        loc_claimed[aj] = true;
                    }
                }
            }
            let ended_on_road = prob.grid.is_road[tc as usize] != 0;
            if ended_on_road {
                escape_road_at_eod_tk(prob, &mut tc, &mut tt, &mut acts);
                if delay > 0 && prob.grid.is_road[tc as usize] != 0 {
                    return None;
                }
            }
            if tt > prob.day_steps {
                return None;
            }
            for &aid in &best_seq[..best_len] {
                if !loc_claimed[aid] {
                    return None;
                }
            }
            Some((acts, loc_claimed))
        };

        let Some((mut best_acts_ti, mut best_claimed_ti)) = sim_delay(0) else {
            continue;
        };
        let mut reserve_stage = 0i32;
        let end_sweep_c = p_end_c[best_seq[best_len - 1]];
        for pi in 0..prob.num_patrols {
            let aid = prob.patrol_ids[pi];
            if !best_claimed_ti[aid] && p_pre_f[aid] < prob.danger_fuel_line {
                let d_after = prob.t_steps(end_sweep_c, p_end_c[aid]);
                if d_after < INF_DIST {
                    reserve_stage = reserve_stage.max(d_after.min(18));
                }
            }
        }
        if prob.num_tankers == 1
            && !prob.is_last_day
            && prob.next_day_steps <= 74
            && prob.grid.w >= 20
        {
            if prob.matheuristic_mode && prob.next_day_steps <= 70 && prob.grid.w >= 24 {
                let mut pc_stg = [0i32; MAX_AGENTS];
                let mut pf_stg = [0i32; MAX_AGENTS];
                for pi in 0..prob.num_patrols {
                    let aid_p = prob.patrol_ids[pi];
                    pc_stg[pi] = p_end_c[aid_p];
                    pf_stg[pi] = if best_claimed_ti[aid_p] {
                        prob.fuel_limit
                    } else {
                        p_pre_f[aid_p]
                    };
                }
                let stg_t = pick_eod_tanker_stage_target(
                    prob,
                    end_sweep_c,
                    &pc_stg[..prob.num_patrols],
                    &pf_stg[..prob.num_patrols],
                );
                let tgt_c = if stg_t >= 0 { stg_t } else { prob.tanker_hub_cell };
                if tgt_c >= 0 {
                    let d_stg = crate::solver::hex_cell_dist(prob.grid.w, end_sweep_c, tgt_c);
                    reserve_stage = reserve_stage.max((d_stg * 2).min(28));
                }
            } else {
                let max_hub_d = if prob.next_day_steps <= 70 {
                    prob.grid.w / 4
                } else {
                    (prob.grid.w * 7) / 20
                };
                let d_hub = crate::solver::hex_cell_dist(prob.grid.w, end_sweep_c, prob.tanker_hub_cell);
                let hub_ret = ((d_hub - max_hub_d).max(0) * 2).min(34);
                reserve_stage = reserve_stage.max(hub_ret);
            }
        }
        let mut best_d = 0i32;
        if prob.grid.is_road[wait_c as usize] == 0 {
            let mut lo = 1i32;
            let mut hi = (prob.day_steps - tt0 - pre_step - reserve_stage).max(0);
            while lo <= hi {
                let mid = (lo + hi) / 2;
                if let Some((acts_m, cl_m)) = sim_delay(mid) {
                    best_d = mid;
                    best_acts_ti = acts_m;
                    best_claimed_ti = cl_m;
                    lo = mid + 1;
                } else {
                    hi = mid - 1;
                }
            }
        }
        if !prob.is_last_day {
            let tid = prob.tanker_ids[ti];
            let mut tc_end = prob.agent_cell[tid];
            let mut tt_end = 0i32;
            for &(k, v) in &best_acts_ti {
                if k == 0 {
                    let sc = prob.grid.step_cost[tc_end as usize] as i32;
                    let nb = prob.grid.neigh[tc_end as usize][v as usize];
                    if nb < 0 {
                        break;
                    }
                    tt_end += sc;
                    tc_end = nb;
                } else {
                    tt_end += v;
                }
            }
            let tc_before = tc_end;
            stage_tanker_eod_vec(
                prob,
                &mut tc_end,
                &mut tt_end,
                &mut best_acts_ti,
                &best_claimed_ti,
                &p_end_c,
                &p_pre_f,
            );
            escape_road_at_eod_tk(prob, &mut tc_end, &mut tt_end, &mut best_acts_ti);
            if tc_end != tc_before {
                any_delayed = true;
            }
        }
        claimed = best_claimed_ti;
        base_acts[prob.tanker_ids[ti]] = best_acts_ti;
        if best_d >= 3 {
            any_delayed = true;
        }
    }

    if !any_delayed {
        return None;
    }
    pack_and_pad_plan(
        &prob.grid,
        prob.num_agents,
        prob.day_steps,
        &prob.agent_cell[..prob.num_agents],
        &base_acts,
    )
}
