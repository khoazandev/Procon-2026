use super::*;

impl ChokudaiBeamEngine {
    /// Generates anchored patrol columns forced to visit each chain in `target_chains`,
    /// followed by greedy multi-chain extensions so `ExactSetPackingStitcher` can swap in
    /// sparse/missed chains without dropping cluster coverage.
    pub fn seed_uncovered_chain_columns(
        prob: &SolverProblem,
        repr: Option<&DayRepresentation>,
        target_chains: &BitMask256,
        source_tag: u8,
    ) -> Vec<PatrolColumn> {
        Self::seed_uncovered_chain_columns_until(prob, repr, target_chains, source_tag, None)
    }

    pub(crate) fn seed_uncovered_chain_columns_until(
        prob: &SolverProblem,
        repr: Option<&DayRepresentation>,
        target_chains: &BitMask256,
        source_tag: u8,
        deadline: Option<Instant>,
    ) -> Vec<PatrolColumn> {
        let expired = || deadline.is_some_and(|end| Instant::now() >= end);
        if prob.num_patrols == 0
            || prob.day_steps <= 0
            || prob.apsp_steps.is_empty()
            || target_chains.popcount() == 0
            || expired()
        {
            return Vec::new();
        }

        fn mark_visit(
            prob: &SolverProblem,
            aid: usize,
            cell: i32,
            vis_spots: &mut BitMask256,
            vis_chains: &mut BitMask256,
        ) {
            if cell < 0 || (cell as usize) >= prob.grid.n {
                return;
            }
            let sp = prob.cell_spot[cell as usize];
            if sp >= 0
                && (sp as usize) < prob.num_spots
                && prob.spot_stock[sp as usize] > 0
                && !prob.agent_daily_coll[aid].get(sp)
                && !vis_spots.get(sp)
            {
                vis_spots.set(sp);
                vis_chains.set(prob.spot_chain[sp as usize]);
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn walk_leg(
            prob: &SolverProblem,
            aid: usize,
            mode: usize,
            dst: i32,
            cur_c: &mut i32,
            cur_t: &mut i32,
            cur_f: &mut i32,
            kinds: &mut Vec<u8>,
            vals: &mut Vec<i16>,
            vis_spots: &mut BitMask256,
            vis_chains: &mut BitMask256,
        ) -> bool {
            let mut guard = 0usize;
            while *cur_c != dst && kinds.len() + 2 <= ACT_SAFE_CAP && guard < prob.grid.n {
                guard += 1;
                let d = prob.p_dir(mode, *cur_c, dst);
                if d < 0 {
                    return false;
                }
                let cu = *cur_c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                let nb = prob.grid.neigh[cu][d as usize];
                if nb < 0 || *cur_t + sc > prob.day_steps || *cur_f < fc {
                    return false;
                }
                if *cur_t == 0 && kinds.is_empty() && sc >= 2 {
                    mark_visit(prob, aid, *cur_c, vis_spots, vis_chains);
                }
                push_col_act(kinds, vals, 0, d as i32);
                *cur_t += sc;
                *cur_f -= fc;
                *cur_c = nb;
                mark_visit(prob, aid, *cur_c, vis_spots, vis_chains);
            }
            *cur_c == dst
        }

        #[allow(clippy::too_many_arguments)]
        fn finish_col(
            prob: &SolverProblem,
            repr: Option<&DayRepresentation>,
            p_slot: usize,
            mut kinds: Vec<u8>,
            mut vals: Vec<i16>,
            end_c: i32,
            mut end_t: i32,
            end_f: i32,
            refuel_src: RefuelSource<'_>,
            source_tag: u8,
        ) -> Option<PatrolColumn> {
            if !prob.is_last_day
                && end_t < prob.day_steps
                && prob.grid.is_road[end_c as usize] != 0
                && prob.cell_spot[end_c as usize] < 0
                && kinds.len() + 2 <= ACT_SAFE_CAP
            {
                let cu = end_c as usize;
                let sc = prob.grid.step_cost[cu] as i32;
                let fc = prob.grid.fuel_cost[cu] as i32;
                if end_t + sc <= prob.day_steps && end_f - fc >= prob.starve_fuel_line.max(1) {
                    for dir in 0..6 {
                        let nb = prob.grid.neigh[cu][dir];
                        if nb >= 0 && prob.grid.is_road[nb as usize] == 0 {
                            push_col_act(&mut kinds, &mut vals, 0, dir as i32);
                            end_t += sc;
                            break;
                        }
                    }
                }
            }
            if end_t < prob.day_steps {
                push_col_act(&mut kinds, &mut vals, 1, prob.day_steps - end_t);
            }
            build_column_from_actions(prob, repr, p_slot, kinds, vals, refuel_src, source_tag)
        }

        #[allow(clippy::too_many_arguments)]
        fn extend_and_emit(
            prob: &SolverProblem,
            repr: Option<&DayRepresentation>,
            target_chains: &BitMask256,
            p_slot: usize,
            aid: usize,
            mode: usize,
            mut cur_c: i32,
            mut cur_t: i32,
            mut cur_f: i32,
            mut kinds: Vec<u8>,
            mut vals: Vec<i16>,
            mut vis_spots: BitMask256,
            mut vis_chains: BitMask256,
            req_cell: Option<i32>,
            source_tag: u8,
            out: &mut Vec<PatrolColumn>,
            deadline: Option<Instant>,
        ) {
            let expired = || deadline.is_some_and(|end| Instant::now() >= end);
            if expired() {
                return;
            }
            let rsrc = || match req_cell {
                Some(rc) => RefuelSource::PlannedCell(rc),
                None => RefuelSource::None,
            };
            if let Some(col) = finish_col(
                prob,
                repr,
                p_slot,
                kinds.clone(),
                vals.clone(),
                cur_c,
                cur_t,
                cur_f,
                rsrc(),
                source_tag,
            ) {
                out.push(col);
            }
            for _ in 0..11 {
                let rem_s = prob.day_steps - cur_t;
                if rem_s <= 0 || expired() {
                    break;
                }
                let mut best_next: Option<(usize, usize)> = None;
                let mut best_sc = i64::MIN;
                for s in 0..prob.num_spots {
                    if prob.spot_stock[s] <= 0
                        || vis_spots.get(s as i32)
                        || prob.agent_daily_coll[aid].get(s as i32)
                    {
                        continue;
                    }
                    let dst = prob.spot_cell[s];
                    for m in [mode, 1usize, 0] {
                        let ds = prob.p_steps(m, cur_c, dst);
                        let df = prob.p_fuel(m, cur_c, dst);
                        if ds <= 0 || ds > rem_s || df > cur_f {
                            continue;
                        }
                        let ch = prob.spot_chain[s];
                        let is_new_daily = !vis_chains.get(ch);
                        if !is_new_daily && !prob.is_last_day && cur_f - df < prob.starve_fuel_line {
                            continue;
                        }
                        let mut sc = 8_000i64 - (ds as i64) * 900 - (df as i64) * 450;
                        if is_new_daily {
                            sc += 450_000;
                            if target_chains.get(ch) {
                                sc += 4_500_000;
                            }
                            if !prob.match_chain_mask.get(ch) {
                                sc += 1_200_000;
                            }
                        }
                        if !prob.is_last_day && cur_f - df < prob.starve_fuel_line {
                            let g = (prob.starve_fuel_line - (cur_f - df)) as i64;
                            sc -= g * g * 1_800;
                        }
                        if sc > best_sc {
                            best_sc = sc;
                            best_next = Some((s, m));
                        }
                    }
                }
                let Some((s_nxt, m_nxt)) = best_next else { break };
                let prev_c_cnt = vis_chains.popcount();
                let dst = prob.spot_cell[s_nxt];
                if !walk_leg(
                    prob,
                    aid,
                    m_nxt,
                    dst,
                    &mut cur_c,
                    &mut cur_t,
                    &mut cur_f,
                    &mut kinds,
                    &mut vals,
                    &mut vis_spots,
                    &mut vis_chains,
                ) {
                    break;
                }
                if vis_chains.popcount() > prev_c_cnt {
                    if let Some(col) = finish_col(
                        prob,
                        repr,
                        p_slot,
                        kinds.clone(),
                        vals.clone(),
                        cur_c,
                        cur_t,
                        cur_f,
                        rsrc(),
                        source_tag,
                    ) {
                        out.push(col);
                    }
                }
            }
        }

        let mut out = Vec::new();
        let mut r_cands = Vec::new();
        if prob.num_tankers > 0 {
            if prob.tanker_hub_cell >= 0 {
                r_cands.push(prob.tanker_hub_cell);
            }
            for p_slot in 0..prob.num_patrols {
                r_cands.push(prob.agent_cell[prob.patrol_ids[p_slot]]);
            }
            for ti in 0..prob.num_tankers {
                r_cands.push(prob.agent_cell[prob.tanker_ids[ti]]);
            }
            for rci in 0..prob.relay_cnt {
                r_cands.push(prob.relay_cells[rci]);
            }
            for s in 0..prob.num_spots {
                r_cands.push(prob.spot_cell[s]);
            }
            r_cands.sort_unstable();
            r_cands.dedup();
        }

        'chains: for ch in 0..prob.num_chains.min(MAX_CHAINS) {
            if !target_chains.get(ch as i32) {
                continue;
            }
            for s0 in 0..prob.num_spots {
                if prob.spot_chain[s0] != ch as i32 || prob.spot_stock[s0] <= 0 {
                    continue;
                }
                let dst0 = prob.spot_cell[s0];
                for p_slot in 0..prob.num_patrols {
                    if expired() {
                        break 'chains;
                    }
                    let aid = prob.patrol_ids[p_slot];
                    if prob.agent_daily_coll[aid].get(s0 as i32) {
                        continue;
                    }
                    let start_c = prob.agent_cell[aid];
                    let init_f = prob.agent_fuel[aid];

                    let mut any_solo = false;
                    for m in [0usize, 1, 3] {
                        if expired() {
                            break 'chains;
                        }
                        let ds = prob.p_steps(m, start_c, dst0);
                        let df = prob.p_fuel(m, start_c, dst0);
                        if ds < 0 || ds > prob.day_steps || df > init_f {
                            continue;
                        }
                        let mut cur_c = start_c;
                        let mut cur_t = 0i32;
                        let mut cur_f = init_f;
                        let mut kinds = Vec::with_capacity(48);
                        let mut vals = Vec::with_capacity(48);
                        let mut vis_spots = BitMask256::default();
                        let mut vis_chains = BitMask256::default();
                        if dst0 == start_c {
                            mark_visit(prob, aid, start_c, &mut vis_spots, &mut vis_chains);
                        } else if !walk_leg(
                            prob,
                            aid,
                            m,
                            dst0,
                            &mut cur_c,
                            &mut cur_t,
                            &mut cur_f,
                            &mut kinds,
                            &mut vals,
                            &mut vis_spots,
                            &mut vis_chains,
                        ) {
                            continue;
                        }
                        any_solo = true;
                        extend_and_emit(
                            prob,
                            repr,
                            target_chains,
                            p_slot,
                            aid,
                            m,
                            cur_c,
                            cur_t,
                            cur_f,
                            kinds,
                            vals,
                            vis_spots,
                            vis_chains,
                            None,
                            source_tag,
                            &mut out,
                            deadline,
                        );
                    }

                    if expired() {
                        break 'chains;
                    }

                    // En-route 2-stop harvest (start_c -> s_mid -> dst0) for distant anchors (>= 14 steps)
                    let ds_direct = prob.p_steps(0, start_c, dst0);
                    if ds_direct >= 14 && ds_direct <= prob.day_steps {
                        let mut best_mid: Option<(usize, usize)> = None;
                        let mut best_mid_sc = i32::MAX;
                        for s_mid in 0..prob.num_spots {
                            if s_mid == s0
                                || prob.spot_stock[s_mid] <= 0
                                || prob.spot_chain[s_mid] == ch as i32
                                || prob.agent_daily_coll[aid].get(s_mid as i32)
                            {
                                continue;
                            }
                            let c_mid = prob.spot_cell[s_mid];
                            if c_mid == start_c || c_mid == dst0 {
                                continue;
                            }
                            for m in [0usize, 1] {
                                let d1 = prob.p_steps(m, start_c, c_mid);
                                let d2 = prob.p_steps(m, c_mid, dst0);
                                let f1 = prob.p_fuel(m, start_c, c_mid);
                                let f2 = prob.p_fuel(m, c_mid, dst0);
                                if d1 <= 0
                                    || d2 <= 0
                                    || d1 + d2 > prob.day_steps
                                    || d1 + d2 > prob.p_steps(m, start_c, dst0).saturating_add(6)
                                    || f1 + f2 > init_f
                                {
                                    continue;
                                }
                                let det_sc = (d1 + d2) * 10
                                    - if target_chains.get(prob.spot_chain[s_mid]) {
                                        60
                                    } else {
                                        0
                                    };
                                if det_sc < best_mid_sc {
                                    best_mid_sc = det_sc;
                                    best_mid = Some((s_mid, m));
                                }
                            }
                        }
                        if let Some((s_mid, m_mid)) = best_mid {
                            let c_mid = prob.spot_cell[s_mid];
                            let mut cur_c = start_c;
                            let mut cur_t = 0i32;
                            let mut cur_f = init_f;
                            let mut kinds = Vec::with_capacity(48);
                            let mut vals = Vec::with_capacity(48);
                            let mut vis_spots = BitMask256::default();
                            let mut vis_chains = BitMask256::default();
                            if walk_leg(
                                prob,
                                aid,
                                m_mid,
                                c_mid,
                                &mut cur_c,
                                &mut cur_t,
                                &mut cur_f,
                                &mut kinds,
                                &mut vals,
                                &mut vis_spots,
                                &mut vis_chains,
                            ) && walk_leg(
                                prob,
                                aid,
                                m_mid,
                                dst0,
                                &mut cur_c,
                                &mut cur_t,
                                &mut cur_f,
                                &mut kinds,
                                &mut vals,
                                &mut vis_spots,
                                &mut vis_chains,
                            ) {
                                extend_and_emit(
                                    prob,
                                    repr,
                                    target_chains,
                                    p_slot,
                                    aid,
                                    m_mid,
                                    cur_c,
                                    cur_t,
                                    cur_f,
                                    kinds,
                                    vals,
                                    vis_spots,
                                    vis_chains,
                                    None,
                                    source_tag,
                                    &mut out,
                                    deadline,
                                );
                            }
                        }
                    }

                    if (!any_solo || init_f < (prob.fuel_limit * 3) / 5)
                        && prob.num_tankers > 0
                        && !prob.tk_steps.is_empty()
                        && prob.p_steps(0, start_c, dst0) <= prob.day_steps
                    {
                        let mut best_rc: Option<(i32, i32)> = None;
                        let mut best_tot_t = INF_DIST;
                        for &rc in &r_cands {
                            if rc < 0 || (rc as usize) >= prob.grid.n || prob.grid.is_pond[rc as usize] != 0 {
                                continue;
                            }
                            let tk_d = (0..prob.num_tankers)
                                .map(|ti| prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], rc))
                                .min()
                                .unwrap_or(INF_DIST);
                            if tk_d >= INF_DIST {
                                continue;
                            }
                            let p_d1 = prob.p_steps(1, start_c, rc);
                            let p_f1 = prob.p_fuel(1, start_c, rc);
                            if p_d1 < 0 || p_f1 > init_f {
                                continue;
                            }
                            let t_meet = 1.max(tk_d.max(p_d1));
                            let p_d2 = prob.p_steps(0, rc, dst0);
                            let p_f2 = prob.p_fuel(0, rc, dst0);
                            if p_d2 < 0 || p_f2 > prob.fuel_limit || t_meet + p_d2 > prob.day_steps {
                                continue;
                            }
                            if t_meet + p_d2 < best_tot_t {
                                best_tot_t = t_meet + p_d2;
                                best_rc = Some((rc, t_meet));
                            }
                        }
                        if let Some((rc, t_meet)) = best_rc {
                            let mut cur_c = start_c;
                            let mut cur_t = 0i32;
                            let mut cur_f = init_f;
                            let mut kinds = Vec::with_capacity(48);
                            let mut vals = Vec::with_capacity(48);
                            let mut vis_spots = BitMask256::default();
                            let mut vis_chains = BitMask256::default();
                            if (rc == start_c
                                || walk_leg(
                                    prob,
                                    aid,
                                    1,
                                    rc,
                                    &mut cur_c,
                                    &mut cur_t,
                                    &mut cur_f,
                                    &mut kinds,
                                    &mut vals,
                                    &mut vis_spots,
                                    &mut vis_chains,
                                ))
                                && cur_t <= t_meet
                            {
                                if rc == start_c && prob.grid.step_cost[start_c as usize] >= 2 {
                                    mark_visit(prob, aid, start_c, &mut vis_spots, &mut vis_chains);
                                }
                                if cur_t < t_meet {
                                    push_col_act(&mut kinds, &mut vals, 1, t_meet - cur_t);
                                    cur_t = t_meet;
                                }
                                cur_f = prob.fuel_limit;
                                if walk_leg(
                                    prob,
                                    aid,
                                    0,
                                    dst0,
                                    &mut cur_c,
                                    &mut cur_t,
                                    &mut cur_f,
                                    &mut kinds,
                                    &mut vals,
                                    &mut vis_spots,
                                    &mut vis_chains,
                                ) {
                                    extend_and_emit(
                                        prob,
                                        repr,
                                        target_chains,
                                        p_slot,
                                        aid,
                                        0,
                                        cur_c,
                                        cur_t,
                                        cur_f,
                                        kinds,
                                        vals,
                                        vis_spots,
                                        vis_chains,
                                        Some(rc),
                                        source_tag,
                                        &mut out,
                                        deadline,
                                    );
                                }
                            }
                        }
                    }

                    // Post-Anchor Refuel: start -> dst0 -> nearest Tanker rendezvous -> harvest more chains
                    if any_solo
                        && prob.num_tankers > 0
                        && !prob.tk_steps.is_empty()
                        && dst0 != start_c
                    {
                        let ds0 = prob.p_steps(1, start_c, dst0);
                        let df0 = prob.p_fuel(1, start_c, dst0);
                        if ds0 > 0 && ds0 < prob.day_steps && df0 <= init_f && init_f - df0 < prob.safe_fuel_line.max(24) {
                            let mut best_post_rc: Option<(i32, i32)> = None;
                            let mut best_post_t = INF_DIST;
                            for &rc in &r_cands {
                                if rc < 0 || (rc as usize) >= prob.grid.n || prob.grid.is_pond[rc as usize] != 0 {
                                    continue;
                                }
                                let tk_d = (0..prob.num_tankers)
                                    .map(|ti| prob.t_steps(prob.agent_cell[prob.tanker_ids[ti]], rc))
                                    .min()
                                    .unwrap_or(INF_DIST);
                                let p_d2 = prob.p_steps(1, dst0, rc);
                                let p_f2 = prob.p_fuel(1, dst0, rc);
                                if tk_d >= INF_DIST || p_d2 < 0 || df0 + p_f2 > init_f {
                                    continue;
                                }
                                let t_meet = 1.max(tk_d.max(ds0 + p_d2));
                                if t_meet < prob.day_steps && t_meet < best_post_t {
                                    best_post_t = t_meet;
                                    best_post_rc = Some((rc, t_meet));
                                }
                            }
                            if let Some((rc, t_meet)) = best_post_rc {
                                let mut cur_c = start_c;
                                let mut cur_t = 0i32;
                                let mut cur_f = init_f;
                                let mut kinds = Vec::with_capacity(48);
                                let mut vals = Vec::with_capacity(48);
                                let mut vis_spots = BitMask256::default();
                                let mut vis_chains = BitMask256::default();
                                if walk_leg(
                                    prob,
                                    aid,
                                    1,
                                    dst0,
                                    &mut cur_c,
                                    &mut cur_t,
                                    &mut cur_f,
                                    &mut kinds,
                                    &mut vals,
                                    &mut vis_spots,
                                    &mut vis_chains,
                                ) && (rc == cur_c
                                    || walk_leg(
                                        prob,
                                        aid,
                                        1,
                                        rc,
                                        &mut cur_c,
                                        &mut cur_t,
                                        &mut cur_f,
                                        &mut kinds,
                                        &mut vals,
                                        &mut vis_spots,
                                        &mut vis_chains,
                                    ))
                                    && cur_t <= t_meet
                                {
                                    if cur_t < t_meet {
                                        push_col_act(&mut kinds, &mut vals, 1, t_meet - cur_t);
                                        cur_t = t_meet;
                                    }
                                    cur_f = prob.fuel_limit;
                                    extend_and_emit(
                                        prob,
                                        repr,
                                        target_chains,
                                        p_slot,
                                        aid,
                                        0,
                                        cur_c,
                                        cur_t,
                                        cur_f,
                                        kinds,
                                        vals,
                                        vis_spots,
                                        vis_chains,
                                        Some(rc),
                                        source_tag,
                                        &mut out,
                                        deadline,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }
}
