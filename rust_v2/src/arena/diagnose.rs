use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossClass {
    UnreachableSteps,
    UnreachableFuel,
    ReachableMissed,
}

impl LossClass {
    pub fn as_str(self) -> &'static str {
        match self {
            LossClass::UnreachableSteps => "UNREACHABLE_STEPS",
            LossClass::UnreachableFuel => "UNREACHABLE_FUEL",
            LossClass::ReachableMissed => "REACHABLE_MISSED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissedChainDiag {
    pub chain_idx: usize,
    pub brand: i32,
    pub class: LossClass,
    pub min_steps: Option<i32>,
    pub min_fuel_deficit: Option<i32>,
    pub tanker_rescuable: bool,
}

pub(super) fn propagate_step_fuel_dp(grid: &GridInfo, ds: usize, tanker_mode: bool, dp: &mut [i32]) {
    let n = grid.n;
    for t in 0..ds {
        let row_t = t * n;
        let row_next = (t + 1) * n;
        for u in 0..n {
            if dp[row_t + u] < dp[row_next + u] {
                dp[row_next + u] = dp[row_t + u];
            }
        }
        for u in 0..n {
            let cur_f = dp[row_t + u];
            if cur_f >= INF_DIST || grid.is_pond[u] != 0 {
                continue;
            }
            let sc = grid.step_cost[u].max(1) as usize;
            if t + sc > ds {
                continue;
            }
            let fc = if tanker_mode { 0 } else { grid.fuel_cost[u] as i32 };
            let nf = cur_f + fc;
            let dst_row = (t + sc) * n;
            for dir in 0..6 {
                let nb = grid.neigh[u][dir];
                if nb >= 0 {
                    let v = nb as usize;
                    if nf < dp[dst_row + v] {
                        dp[dst_row + v] = nf;
                    }
                }
            }
        }
    }
}

/// Exact step/fuel DP classifier for every chain not in `collected_mask`.
pub fn classify_day_missed_chains(
    cfg: &MatchConfig,
    grid: &GridInfo,
    day_steps: i32,
    roles: &[i32],
    start_cells: &[i32],
    start_fuels: &[i32],
    collected_mask: &BitMask256,
) -> Vec<MissedChainDiag> {
    let ds = day_steps.max(0) as usize;
    let n = grid.n;
    let na = cfg.num_agents.min(roles.len()).min(start_cells.len()).min(start_fuels.len());

    let mut tanker_dp = vec![INF_DIST; (ds + 1) * n];
    let mut any_tanker = false;
    for r in 0..na {
        if roles[r] == 1 && start_cells[r] >= 0 && (start_cells[r] as usize) < n {
            tanker_dp[start_cells[r] as usize] = 0;
            any_tanker = true;
        }
    }
    if any_tanker {
        propagate_step_fuel_dp(grid, ds, true, &mut tanker_dp);
    }

    struct PatrolReach {
        init_fuel: i32,
        solo_dp: Vec<i32>,
        rescued: Vec<bool>,
    }
    let mut patrols = Vec::new();
    for a in 0..na {
        if roles[a] != 0 || start_cells[a] < 0 || (start_cells[a] as usize) >= n {
            continue;
        }
        let coloc = (0..na).any(|r| roles[r] == 1 && start_cells[r] == start_cells[a]);
        let init_fuel = if coloc { cfg.fuel_limit } else { start_fuels[a] };
        let mut solo_dp = vec![INF_DIST; (ds + 1) * n];
        solo_dp[start_cells[a] as usize] = 0;
        propagate_step_fuel_dp(grid, ds, false, &mut solo_dp);

        let mut rescued = vec![false; n];
        for v in 0..n {
            if solo_dp[ds * n + v] <= init_fuel {
                rescued[v] = true;
            }
        }
        if any_tanker {
            let mut cur_dp = solo_dp.clone();
            let mut cur_cap = init_fuel;
            for _ in 0..2 {
                let mut next_dp = vec![INF_DIST; (ds + 1) * n];
                for t in 0..=ds {
                    let off = t * n;
                    for m in 0..n {
                        if cur_dp[off + m] <= cur_cap && tanker_dp[off + m] == 0 {
                            next_dp[off + m] = 0;
                        }
                    }
                }
                propagate_step_fuel_dp(grid, ds, false, &mut next_dp);
                for v in 0..n {
                    if next_dp[ds * n + v] <= cfg.fuel_limit {
                        rescued[v] = true;
                    }
                }
                cur_dp = next_dp;
                cur_cap = cfg.fuel_limit;
            }
        }
        patrols.push(PatrolReach {
            init_fuel,
            solo_dp,
            rescued,
        });
    }

    let mut out = Vec::new();
    for c in 0..cfg.num_chains {
        if collected_mask.get(c as i32) {
            continue;
        }
        let brand = cfg.chain_ids_sorted.get(c).copied().unwrap_or(c as i32);
        let mut min_steps: Option<i32> = None;
        let mut solo_ok = false;
        let mut tanker_ok = false;
        let mut min_deficit: Option<i32> = None;

        for sp in 0..cfg.num_spots {
            if cfg.spot_chain[sp] != c as i32 || cfg.spot_stock[sp] <= 0 {
                continue;
            }
            let v = cfg.spot_cell[sp] as usize;
            for p in &patrols {
                if p.solo_dp[ds * n + v] >= INF_DIST {
                    continue;
                }
                if let Some(ts) = (0..=ds).find(|&t| p.solo_dp[t * n + v] < INF_DIST) {
                    min_steps = Some(min_steps.map_or(ts as i32, |m| m.min(ts as i32)));
                }
                let f_need = p.solo_dp[ds * n + v];
                if f_need <= p.init_fuel {
                    solo_ok = true;
                } else {
                    let def = f_need - p.init_fuel;
                    min_deficit = Some(min_deficit.map_or(def, |m| m.min(def)));
                }
                if p.rescued[v] {
                    tanker_ok = true;
                }
            }
        }

        let class = if min_steps.is_none() {
            LossClass::UnreachableSteps
        } else if solo_ok {
            LossClass::ReachableMissed
        } else {
            LossClass::UnreachableFuel
        };
        out.push(MissedChainDiag {
            chain_idx: c,
            brand,
            class,
            min_steps,
            min_fuel_deficit: if class == LossClass::UnreachableFuel { min_deficit } else { None },
            tanker_rescuable: class == LossClass::UnreachableFuel && tanker_ok,
        });
    }
    out
}

pub fn diagnose_map(
    repo_root: &Path,
    map_name: &str,
    cfg_json: &JsonVal,
    teams: i32,
    budget_sec: f64,
    threads: usize,
    out_path: &Path,
) -> Result<(), String> {
    diagnose_map_ext(
        repo_root, map_name, cfg_json, teams, budget_sec, threads, out_path, 1, None, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn diagnose_map_ext(
    repo_root: &Path,
    map_name: &str,
    cfg_json: &JsonVal,
    teams: i32,
    budget_sec: f64,
    threads: usize,
    out_path: &Path,
    from_day: usize,
    to_day: Option<usize>,
    state_in: Option<&Path>,
) -> Result<(), String> {
    let cfg = parse_match_config(cfg_json).map_err(|e| format!("{}: {}", map_name, e))?;
    let n_days = cfg.day_steps.len();
    let end_day = to_day.unwrap_or(n_days);
    if from_day == 0 || end_day == 0 || from_day > end_day || end_day > n_days {
        return Err(format!(
            "invalid day window {}..={} for {}-day map {}",
            from_day, end_day, n_days, map_name
        ));
    }
    if from_day > 1 && state_in.is_none() {
        return Err("diagnose --from-day > 1 requires --state-in <FILE>".to_string());
    }
    let eff_teams = teams.max(1);
    let windowed = from_day > 1 || to_day.is_some() || state_in.is_some();
    if windowed && eff_teams != 1 {
        return Err("windowed replay currently supports solo VN (--teams 1) only".to_string());
    }

    let tops_doc = fs::read_to_string(repo_root.join("official/jp/results/top_scores.json"))
        .ok()
        .and_then(|s| parse_json(&s).ok());
    let jp_lb = parse_jp_leaderboard(tops_doc.as_ref(), map_name);
    let ref_top1 = jp_lb.first().map(|&(_, d, u)| (d, u));

    let mut cp_jsons: Vec<JsonVal> = Vec::new();
    let mut day_actions_jsons: Vec<Option<JsonVal>> = Vec::new();
    let mut prefix_summary_opt: Option<(i32, i32)> = None;
    let mut window_summary_opt: Option<(usize, usize, i32, i32, i32)> = None;
    let mut map_hash_opt: Option<String> = None;

    let (mut row, detail, solved_start_day) = if eff_teams == 1 {
        let t_start = Instant::now();
        let eff_threads = resolve_threads(threads);
        let mut eff_cfg = cfg.clone();
        eff_cfg.players = 1;
        let na = eff_cfg.num_agents;
        let map_hash = compute_map_hash(&eff_cfg);
        map_hash_opt = Some(map_hash.clone());

        let (roles, mut tracker, mut team, mut invalid_days, mut spot_tours) =
            if let Some(in_path) = state_in {
                let raw_in = fs::read_to_string(in_path)
                    .map_err(|e| format!("read {}: {}", in_path.display(), e))?;
                let in_doc = parse_json(&raw_in)
                    .map_err(|e| format!("parse {}: {}", in_path.display(), e))?;
                let cp = find_checkpoint_in_doc(&in_doc, from_day)?;
                cp.restore(&eff_cfg, &map_hash)?
            } else {
                let r = crate::roles::allocate_fleet_roles_offline(&eff_cfg);
                (
                    r,
                    TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed),
                    TeamRuntimeState::new(&eff_cfg),
                    0i32,
                    None,
                )
            };

        let prefix_daily = team.daily_sum;
        let prefix_udons = team.udons;
        prefix_summary_opt = Some((prefix_daily, prefix_udons));

        let mut detail = ArenaMatchDetail {
            day_road_states: Vec::with_capacity(end_day - from_day + 1),
            total_road_stays_per_day: Vec::with_capacity(end_day - from_day + 1),
            day_snaps: Vec::with_capacity(end_day - from_day + 1),
        };

        for d in from_day..=end_day {
            let road_state = tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, 1);
            let cp = SoloDayCheckpoint::capture(
                &eff_cfg,
                &map_hash,
                d,
                &roles,
                &tracker,
                &team,
                invalid_days,
                spot_tours.as_deref(),
                &road_state,
            );
            cp_jsons.push(cp.to_json());

            let grid = Box::new(GridInfo::new(
                eff_cfg.width,
                eff_cfg.height,
                &eff_cfg.terrain,
                &road_state,
            ));
            let prev_stays_opt = tracker.daily_stops.get(d.saturating_sub(1)).map(Vec::as_slice);
            let (t0_trace, t0_plan, _t0_score, was_invalid, _t0_ms) = solve_team0_day(
                &eff_cfg,
                &grid,
                &road_state,
                prev_stays_opt,
                &roles,
                &team,
                d,
                budget_sec,
                eff_threads,
                0,
                spot_tours.as_deref(),
                None,
            );

            let mut stays_sum = 0i64;
            for c in 0..eff_cfg.num_cells.min(t0_trace.stays.len()) {
                if eff_cfg.is_road[c] != 0 {
                    stays_sum += t0_trace.stays[c] as i64;
                }
            }
            detail.day_road_states.push(road_state);
            detail.total_road_stays_per_day.push(stays_sum);
            detail.day_snaps.push(DayTraceSnap {
                start_cells: team.agent_cells.clone(),
                start_fuels: team.agent_fuels.clone(),
                collected_mask: t0_trace.daily_chain_mask,
                daily_chains: t0_trace.daily_chains,
                udons: t0_trace.udons,
            });
            let wire_enc = encode_wire_plan(na, &t0_plan);
            day_actions_jsons.push(Some(JsonVal::Arr(
                wire_enc
                    .iter()
                    .map(|seq| JsonVal::Arr(seq.iter().map(|&v| JsonVal::Num(v as f64)).collect()))
                    .collect(),
            )));

            spot_tours = extract_solo_spot_tours(&eff_cfg, &t0_trace);
            invalid_days += i32::from(was_invalid);
            tracker.record_stays(d, &t0_trace.stays, &eff_cfg.is_road);
            team.apply_trace(na, &t0_trace);
        }

        if end_day < n_days {
            let next_d = end_day + 1;
            let next_rs =
                tracker.compute_road_state(next_d, eff_cfg.num_cells, &eff_cfg.is_road, 1);
            let next_cp = SoloDayCheckpoint::capture(
                &eff_cfg,
                &map_hash,
                next_d,
                &roles,
                &tracker,
                &team,
                invalid_days,
                spot_tours.as_deref(),
                &next_rs,
            );
            cp_jsons.push(next_cp.to_json());
        }

        let win_days = (end_day - from_day + 1) as i32;
        let win_ceil = (eff_cfg.num_chains as i32) * win_days;
        let win_daily = team.daily_sum - prefix_daily;
        let win_udons = team.udons - prefix_udons;
        window_summary_opt = Some((from_day, end_day, win_daily, win_ceil, win_udons));

        let unique_chains = team.match_chains.popcount();
        let num_chains = eff_cfg.num_chains as i32;
        let total_days_eval = end_day as i32;
        let ceiling = num_chains * total_days_eval;
        let pct_ceiling = if ceiling > 0 {
            100.0 * (team.daily_sum as f64) / (ceiling as f64)
        } else {
            100.0
        };
        let row = MapBenchRow {
            suite: "diagnose".to_string(),
            map_name: map_name.to_string(),
            teams: 1,
            unique_chains,
            num_chains,
            daily_sum: team.daily_sum,
            ceiling,
            pct_ceiling,
            udons: team.udons,
            rank: 1,
            ref_rank: None,
            ref_teams: None,
            ref_top1_daily: ref_top1.map(|x| x.0),
            ref_top1_udons: ref_top1.map(|x| x.1),
            invalid_days,
            elapsed_sec: t_start.elapsed().as_secs_f64(),
            roles,
        };
        (row, detail, from_day)
    } else {
        let (r, det) = run_multi_team_arena_with_detail(
            "diagnose",
            map_name,
            &cfg,
            eff_teams,
            budget_sec,
            threads,
            ref_top1,
            false,
        );
        day_actions_jsons.resize(det.day_snaps.len(), None);
        (r, det, 1usize)
    };
    apply_ref_leaderboard(&mut row, &jp_lb);

    let real_s = format_real_rank(&row).unwrap_or_else(|| "-".to_string());
    println!(
        "\n=== DIAGNOSE {} ({}x{}, chains={}, days={}..={}, teams={}, roles={}, budget={:.2}s) ===",
        map_name,
        cfg.width,
        cfg.height,
        cfg.num_chains,
        solved_start_day,
        end_day,
        eff_teams,
        format_roles_short(&row.roles),
        budget_sec
    );
    println!(
        "Result: chains={}/{}, daily={}/{} ({:.1}%), udons={}, ref#1={:?}, rank={} ({}), elapsed={:.3}s",
        row.unique_chains,
        row.num_chains,
        row.daily_sum,
        row.ceiling,
        row.pct_ceiling,
        row.udons,
        row.ref_top1_daily,
        row.rank,
        real_s,
        row.elapsed_sec
    );
    if let (Some((p_d, p_u)), Some((wf, wt, w_d, w_c, w_u))) =
        (prefix_summary_opt, window_summary_opt)
    {
        println!(
            "Window (days {}..={}): daily={}/{}, udons={} | Prefix (days 1..{}): daily={}, udons={}",
            wf, wt, w_d, w_c, w_u, wf, p_d, p_u
        );
    }
    println!(
        "{:>3} | {:>5} | {:>8} | {:>10} | {:>7} | {:>13} | {:>18} | {:>12}",
        "day", "steps", "busy/jam", "p_fuel", "got/tot", "unreach_steps", "unreach_fuel(tank)", "reach_missed"
    );
    println!(
        "{:-<3}-+-{:-<5}-+-{:-<8}-+-{:-<10}-+-{:-<7}-+-{:-<13}-+-{:-<18}-+-{:-<12}",
        "", "", "", "", "", "", "", ""
    );

    let mut tot_steps = 0usize;
    let mut tot_fuel = 0usize;
    let mut tot_tanker_resc = 0usize;
    let mut tot_missed = 0usize;
    let mut day_jsons = Vec::with_capacity(detail.day_snaps.len());

    for (idx, snap) in detail.day_snaps.iter().enumerate() {
        let day_1idx = solved_start_day + idx;
        let ds = cfg.day_steps[day_1idx - 1];
        let rs = &detail.day_road_states[idx];
        let busy = rs.iter().filter(|&&s| s == 1).count();
        let jams = rs.iter().filter(|&&s| s == 2).count();
        let grid = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, rs);
        let diags = classify_day_missed_chains(
            &cfg,
            &grid,
            ds,
            &row.roles,
            &snap.start_cells,
            &snap.start_fuels,
            &snap.collected_mask,
        );

        let u_steps = diags.iter().filter(|x| x.class == LossClass::UnreachableSteps).count();
        let u_fuel = diags.iter().filter(|x| x.class == LossClass::UnreachableFuel).count();
        let u_tank = diags.iter().filter(|x| x.tanker_rescuable).count();
        let r_miss = diags.iter().filter(|x| x.class == LossClass::ReachableMissed).count();
        tot_steps += u_steps;
        tot_fuel += u_fuel;
        tot_tanker_resc += u_tank;
        tot_missed += r_miss;

        let p_fuels: Vec<i32> = (0..cfg.num_agents)
            .filter(|&a| row.roles[a] == 0)
            .map(|a| snap.start_fuels[a])
            .collect();
        let f_min = p_fuels.iter().copied().min().unwrap_or(0);
        let f_max = p_fuels.iter().copied().max().unwrap_or(0);

        println!(
            "{:>3} | {:>5} | {:>8} | {:>10} | {:>7} | {:>13} | {:>18} | {:>12}",
            day_1idx,
            ds,
            format!("{}/{}", busy, jams),
            format!("{}..{}", f_min, f_max),
            format!("{}/{}", snap.daily_chains, cfg.num_chains),
            u_steps,
            format!("{} ({})", u_fuel, u_tank),
            r_miss
        );

        let missed_arr: Vec<JsonVal> = diags
            .iter()
            .map(|m| {
                JsonVal::Obj(vec![
                    ("chain_idx".to_string(), JsonVal::Num(m.chain_idx as f64)),
                    ("brand".to_string(), JsonVal::Num(m.brand as f64)),
                    ("class".to_string(), JsonVal::Str(m.class.as_str().to_string())),
                    (
                        "min_steps".to_string(),
                        m.min_steps.map(|v| JsonVal::Num(v as f64)).unwrap_or(JsonVal::Null),
                    ),
                    (
                        "min_fuel_deficit".to_string(),
                        m.min_fuel_deficit.map(|v| JsonVal::Num(v as f64)).unwrap_or(JsonVal::Null),
                    ),
                    ("tanker_rescuable".to_string(), JsonVal::Bool(m.tanker_rescuable)),
                ])
            })
            .collect();
        let mut day_fields = vec![
            ("day".to_string(), JsonVal::Num(day_1idx as f64)),
            ("day_steps".to_string(), JsonVal::Num(ds as f64)),
            ("busy_roads".to_string(), JsonVal::Num(busy as f64)),
            ("jammed_roads".to_string(), JsonVal::Num(jams as f64)),
            (
                "start_cells".to_string(),
                JsonVal::Arr(snap.start_cells.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
            ),
            (
                "start_fuels".to_string(),
                JsonVal::Arr(snap.start_fuels.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
            ),
            ("patrol_fuel_min".to_string(), JsonVal::Num(f_min as f64)),
            ("patrol_fuel_max".to_string(), JsonVal::Num(f_max as f64)),
            ("collected_chains".to_string(), JsonVal::Num(snap.daily_chains as f64)),
            ("udons".to_string(), JsonVal::Num(snap.udons as f64)),
            ("unreachable_steps".to_string(), JsonVal::Num(u_steps as f64)),
            ("unreachable_fuel".to_string(), JsonVal::Num(u_fuel as f64)),
            ("tanker_rescuable".to_string(), JsonVal::Num(u_tank as f64)),
            ("reachable_missed".to_string(), JsonVal::Num(r_miss as f64)),
            ("missed_chains".to_string(), JsonVal::Arr(missed_arr)),
        ];
        if let Some(Some(acts_j)) = day_actions_jsons.get(idx) {
            day_fields.push(("accepted_actions".to_string(), acts_j.clone()));
        }
        day_jsons.push(JsonVal::Obj(day_fields));
    }

    let dominant = [
        (tot_steps, "UNREACHABLE_STEPS"),
        (tot_fuel, "UNREACHABLE_FUEL"),
        (tot_missed, "REACHABLE_MISSED"),
    ]
    .into_iter()
    .max_by_key(|x| x.0)
    .map(|x| x.1)
    .unwrap_or("NONE");

    println!(
        "--- TOTAL MISSED CHAIN-DAYS = {} : UNREACHABLE_STEPS={} | UNREACHABLE_FUEL={} (tanker_rescuable={}) | REACHABLE_MISSED={} -> dominant={} ---",
        tot_steps + tot_fuel + tot_missed,
        tot_steps,
        tot_fuel,
        tot_tanker_resc,
        tot_missed,
        dominant
    );

    if let Some(p) = out_path.parent() {
        if !p.as_os_str().is_empty() {
            let _ = fs::create_dir_all(p);
        }
    }
    let mut top_fields = vec![
        ("version".to_string(), JsonVal::Num(CHECKPOINT_SCHEMA_VERSION as f64)),
        ("map_name".to_string(), JsonVal::Str(map_name.to_string())),
        ("budget_sec".to_string(), JsonVal::Num(round3(budget_sec))),
        ("teams".to_string(), JsonVal::Num(eff_teams as f64)),
        ("from_day".to_string(), JsonVal::Num(solved_start_day as f64)),
        ("to_day".to_string(), JsonVal::Num(end_day as f64)),
        ("bench_row".to_string(), row_to_json(&row)),
    ];
    if let Some(mh) = map_hash_opt {
        top_fields.push(("map_hash".to_string(), JsonVal::Str(mh)));
    }
    if let Some((p_d, p_u)) = prefix_summary_opt {
        top_fields.push((
            "prefix".to_string(),
            JsonVal::Obj(vec![
                ("days_before".to_string(), JsonVal::Num(solved_start_day.saturating_sub(1) as f64)),
                ("daily_sum".to_string(), JsonVal::Num(p_d as f64)),
                ("udons".to_string(), JsonVal::Num(p_u as f64)),
            ]),
        ));
    }
    if let Some((wf, wt, w_d, w_c, w_u)) = window_summary_opt {
        top_fields.push((
            "window".to_string(),
            JsonVal::Obj(vec![
                ("from_day".to_string(), JsonVal::Num(wf as f64)),
                ("to_day".to_string(), JsonVal::Num(wt as f64)),
                ("days_solved".to_string(), JsonVal::Num((wt - wf + 1) as f64)),
                ("daily_sum".to_string(), JsonVal::Num(w_d as f64)),
                ("ceiling".to_string(), JsonVal::Num(w_c as f64)),
                ("udons".to_string(), JsonVal::Num(w_u as f64)),
            ]),
        ));
    }
    top_fields.push((
        "totals".to_string(),
        JsonVal::Obj(vec![
            ("missed_chain_days".to_string(), JsonVal::Num((tot_steps + tot_fuel + tot_missed) as f64)),
            ("unreachable_steps".to_string(), JsonVal::Num(tot_steps as f64)),
            ("unreachable_fuel".to_string(), JsonVal::Num(tot_fuel as f64)),
            ("tanker_rescuable".to_string(), JsonVal::Num(tot_tanker_resc as f64)),
            ("reachable_missed".to_string(), JsonVal::Num(tot_missed as f64)),
            ("dominant_class".to_string(), JsonVal::Str(dominant.to_string())),
        ]),
    ));
    if !cp_jsons.is_empty() {
        top_fields.push(("checkpoints".to_string(), JsonVal::Arr(cp_jsons)));
    }
    top_fields.push(("days".to_string(), JsonVal::Arr(day_jsons)));

    let doc = JsonVal::Obj(top_fields);
    let mut pretty = String::new();
    write_pretty_json(&doc, 0, &mut pretty);
    pretty.push('\n');
    fs::write(out_path, pretty.as_bytes())
        .map_err(|e| format!("write {}: {}", out_path.display(), e))?;
    println!("Saved diagnostics -> {}", out_path.display());
    Ok(())
}
