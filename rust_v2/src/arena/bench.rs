use super::*;

pub fn apply_ref_leaderboard(row: &mut MapBenchRow, lb: &[(i32, i32, i32)]) {
    if lb.is_empty() {
        return;
    }
    let (_, d1, u1) = lb.iter().copied().max().unwrap();
    row.ref_top1_daily = Some(d1);
    row.ref_top1_udons = Some(u1);
    let ours = (row.unique_chains, row.daily_sum, row.udons);
    let better = lb.iter().filter(|&&t| t > ours).count() as i32;
    row.ref_rank = Some(1 + better);
    row.ref_teams = Some(lb.len() as i32);
}

pub fn parse_vn_leaderboard(entry: &JsonVal) -> Vec<(i32, i32, i32)> {
    entry
        .get("leaderboard")
        .and_then(|v| v.as_arr())
        .unwrap_or(&[])
        .iter()
        .filter_map(|item| {
            let c = item.get("chains")?.as_i32()?;
            let d = item.get("daily")?.as_i32()?;
            let u = item.get("udons").and_then(|x| x.as_i32()).unwrap_or(0);
            Some((c, d, u))
        })
        .collect()
}

pub fn parse_jp_leaderboard(tops_doc: Option<&JsonVal>, stem: &str) -> Vec<(i32, i32, i32)> {
    tops_doc
        .and_then(|doc| doc.get(stem))
        .and_then(|v| v.as_arr())
        .unwrap_or(&[])
        .iter()
        .filter_map(|r| {
            let cols = r.as_arr()?;
            let c = cols.get(2)?.as_i32()?;
            let d = cols.get(3)?.as_i32()?;
            let u = cols.get(4).and_then(|x| x.as_i32()).unwrap_or(0);
            Some((c, d, u))
        })
        .collect()
}

pub(super) fn format_real_rank(row: &MapBenchRow) -> Option<String> {
    match (row.ref_rank, row.ref_teams) {
        (Some(k), Some(n)) => Some(format!("real #{}/{}", k, n)),
        (Some(k), None) => Some(format!("real #{}", k)),
        _ => None,
    }
}

pub(super) fn suite_deficit_to_top1(rows: &[&MapBenchRow]) -> i32 {
    rows.iter()
        .filter_map(|r| r.ref_top1_daily.map(|d1| (d1 - r.daily_sum).max(0)))
        .sum()
}

pub(super) fn format_roles_short(roles: &[i32]) -> String {
    roles
        .iter()
        .map(|&r| if r == 1 { 'T' } else { 'P' })
        .collect()
}

pub(super) fn print_table_header(title: &str) {
    println!("\n=== {} ===", title);
    println!(
        "{:<16} | {:>5} | {:>5} | {:<8} | {:>7} | {:>10} | {:>6} | {:>6} | {:>9} | {:>5} | {:>10} | {:>3} | {:>7}",
        "map", "size", "teams", "roles", "chains", "daily/ceil", "%ceil", "udons", "ref#1", "arena", "real", "inv", "time"
    );
    println!(
        "{:-<16}-+-{:-<5}-+-{:-<5}-+-{:-<8}-+-{:-<7}-+-{:-<10}-+-{:-<6}-+-{:-<6}-+-{:-<9}-+-{:-<5}-+-{:-<10}-+-{:-<3}-+-{:-<7}",
        "", "", "", "", "", "", "", "", "", "", "", "", ""
    );
    let _ = stdout().flush();
}

pub(super) fn print_table_row(row: &MapBenchRow, width: i32, height: i32) {
    let size_s = format!("{}x{}", width, height);
    let roles_s = format_roles_short(&row.roles);
    let chains_s = format!("{}/{}", row.unique_chains, row.num_chains);
    let daily_s = format!("{}/{}", row.daily_sum, row.ceiling);
    let pct_s = format!("{:.1}%", row.pct_ceiling);
    let ref_s = match (row.ref_top1_daily, row.ref_top1_udons) {
        (Some(d), Some(u)) => format!("{}/{}", d, u),
        (Some(d), None) => format!("{}", d),
        _ => "-".to_string(),
    };
    let arena_s = format!("#{}", row.rank);
    let real_s = format_real_rank(row).unwrap_or_else(|| "-".to_string());
    let time_s = format!("{:.2}s", row.elapsed_sec);
    println!(
        "{:<16} | {:>5} | {:>5} | {:<8} | {:>7} | {:>10} | {:>6} | {:>6} | {:>9} | {:>5} | {:>10} | {:>3} | {:>7}",
        row.map_name,
        size_s,
        row.teams,
        roles_s,
        chains_s,
        daily_s,
        pct_s,
        row.udons,
        ref_s,
        arena_s,
        real_s,
        row.invalid_days,
        time_s
    );
    let _ = stdout().flush();
}

pub(super) fn print_suite_footer(suite_label: &str, rows: &[MapBenchRow]) {
    if rows.is_empty() {
        println!("--- {}: 0 maps matched filter ---", suite_label);
        return;
    }
    let refs: Vec<&MapBenchRow> = rows.iter().collect();
    let tot_chains: i32 = rows.iter().map(|r| r.unique_chains).sum();
    let max_chains: i32 = rows.iter().map(|r| r.num_chains).sum();
    let tot_daily: i32 = rows.iter().map(|r| r.daily_sum).sum();
    let tot_ceil: i32 = rows.iter().map(|r| r.ceiling).sum();
    let mean_pct: f64 = rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (rows.len() as f64);
    let tot_udons: i32 = rows.iter().map(|r| r.udons).sum();
    let arena1_cnt = rows.iter().filter(|r| r.rank == 1).count();
    let real_maps = rows.iter().filter(|r| r.ref_rank.is_some()).count();
    let real1_cnt = rows.iter().filter(|r| r.ref_rank == Some(1)).count();
    let deficit = suite_deficit_to_top1(&refs);
    let tot_inv: i32 = rows.iter().map(|r| r.invalid_days).sum();
    let tot_sec: f64 = rows.iter().map(|r| r.elapsed_sec).sum();
    println!(
        "--- {} TOTAL ({} maps): chains={}/{}, daily={}/{}, mean_%ceil={:.2}%, udons={}, arena_#1={}/{}, real_#1={}/{}, deficit_to_top1={}, inv={}, time={:.2}s ---",
        suite_label,
        rows.len(),
        tot_chains,
        max_chains,
        tot_daily,
        tot_ceil,
        mean_pct,
        tot_udons,
        arena1_cnt,
        rows.len(),
        real1_cnt,
        real_maps,
        deficit,
        tot_inv,
        tot_sec
    );
    let _ = stdout().flush();
}

pub(super) fn extract_top1_pair(entry: &JsonVal) -> Option<(i32, i32)> {
    let t1 = entry.get("top1")?;
    if t1.is_null() {
        return None;
    }
    let d = t1.get("daily").and_then(|v| v.as_i32())?;
    let u = t1.get("udons").and_then(|v| v.as_i32()).unwrap_or(0);
    if d <= 0 && u <= 0 && t1.get("team_name").and_then(|s| s.as_str()) == Some("None") {
        return None;
    }
    Some((d, u))
}

pub fn bench_vn_mock_contest(
    repo_root: &Path,
    budget_sec: f64,
    threads: usize,
    filter: Option<&str>,
    verbose_days: bool,
) -> Result<Vec<MapBenchRow>, String> {
    // HEXUDON_MOCK_MAPS=<file> (default off): bench another map set in the same format,
    // e.g. the generated VKU 2026 contest categories (.bench/vn2026/maps.json).
    let path = std::env::var_os("HEXUDON_MOCK_MAPS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| repo_root.join("official/vn/maps/mock_contest_maps.json"));
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;
    let doc = parse_json(&raw)
        .map_err(|e| format!("failed to parse {}: {}", path.display(), e))?;
    let maps = doc
        .get("maps")
        .and_then(|v| v.as_arr())
        .ok_or_else(|| format!("missing 'maps' array in {}", path.display()))?;

    let eff_threads = resolve_threads(threads);
    print_table_header(&format!(
        "VN Mock Contest 20-Team Arena (budget={:.2}s/day, threads={})",
        budget_sec, eff_threads
    ));

    let mut rows = Vec::new();
    for entry in maps {
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "map entry missing 'name'".to_string())?;
        if !matches_map_filter(name, filter) {
            continue;
        }
        let cfg_val = entry
            .get("config")
            .ok_or_else(|| format!("map {} missing 'config'", name))?;
        let cfg = parse_match_config(cfg_val)
            .map_err(|e| format!("map {} invalid config: {}", name, e))?;
        let ref_top1 = extract_top1_pair(entry);
        let num_teams = cfg.players.max(2);
        let row = run_multi_team_arena_map(
            "mock",
            name,
            &cfg,
            num_teams,
            budget_sec,
            eff_threads,
            ref_top1,
            verbose_days,
        );
        print_table_row(&row, cfg.width, cfg.height);
        rows.push(row);
    }

    print_suite_footer("MOCK", &rows);
    Ok(rows)
}

pub fn bench_vn_practice(
    repo_root: &Path,
    budget_sec: f64,
    threads: usize,
    filter: Option<&str>,
    verbose_days: bool,
) -> Result<Vec<MapBenchRow>, String> {
    bench_vn_practice_with_retries(repo_root, budget_sec, threads, filter, verbose_days, 0)
}

pub fn bench_vn_practice_with_retries(
    repo_root: &Path,
    budget_sec: f64,
    threads: usize,
    filter: Option<&str>,
    verbose_days: bool,
    coverage_retries: usize,
) -> Result<Vec<MapBenchRow>, String> {
    let path = repo_root.join("official/vn/maps/practice_maps.json");
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;
    let doc = parse_json(&raw)
        .map_err(|e| format!("failed to parse {}: {}", path.display(), e))?;
    let maps = doc
        .get("maps")
        .and_then(|v| v.as_arr())
        .ok_or_else(|| format!("missing 'maps' array in {}", path.display()))?;

    let eff_threads = resolve_threads(threads);
    print_table_header(&format!(
        "VN Practice Solo Benchmark (budget={:.2}s/day, threads={})",
        budget_sec, eff_threads
    ));

    let mut rows = Vec::new();
    for entry in maps {
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "map entry missing 'name'".to_string())?;
        if !matches_map_filter(name, filter) {
            continue;
        }
        let cfg_val = entry
            .get("config")
            .ok_or_else(|| format!("map {} missing 'config'", name))?;
        let cfg = parse_match_config(cfg_val)
            .map_err(|e| format!("map {} invalid config: {}", name, e))?;
        let ref_top1 = extract_top1_pair(entry);
        let mut row = run_vn_practice_map_with_retries(
            name,
            &cfg,
            budget_sec,
            eff_threads,
            ref_top1,
            verbose_days,
            coverage_retries,
        );
        apply_ref_leaderboard(&mut row, &parse_vn_leaderboard(entry));

        print_table_row(&row, cfg.width, cfg.height);
        rows.push(row);
    }

    print_suite_footer("VN PRACTICE", &rows);
    Ok(rows)
}

pub fn bench_jp_official(
    repo_root: &Path,
    budget_sec: f64,
    threads: usize,
    teams_override: Option<i32>,
    filter: Option<&str>,
    verbose_days: bool,
) -> Result<Vec<MapBenchRow>, String> {
    let maps_dir = repo_root.join("official/jp/maps");
    let rd = fs::read_dir(&maps_dir)
        .map_err(|e| format!("failed to list {}: {}", maps_dir.display(), e))?;

    let mut map_files = Vec::new();
    for item in rd {
        let entry = item.map_err(|e| format!("dir entry error: {}", e))?;
        let p = entry.path();
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.to_ascii_lowercase().ends_with(".json")
            || fname.eq_ignore_ascii_case("example_config.json")
        {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        map_files.push((stem.to_string(), p));
    }
    map_files.sort_by(|a, b| a.0.cmp(&b.0));

    let tops_path = repo_root.join("official/jp/results/top_scores.json");
    let tops_doc = fs::read_to_string(&tops_path)
        .ok()
        .and_then(|s| parse_json(&s).ok());

    let teams = teams_override.unwrap_or(10).max(1);
    let eff_threads = resolve_threads(threads);
    print_table_header(&format!(
        "JP Official 18-Map Benchmark (teams={}, budget={:.2}s/day, threads={})",
        teams, budget_sec, eff_threads
    ));

    let mut rows = Vec::new();
    for (stem, path) in &map_files {
        if !matches_map_filter(stem, filter) {
            continue;
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;
        let val = parse_json(&raw)
            .map_err(|e| format!("failed to parse {}: {}", path.display(), e))?;
        let cfg = parse_match_config(&val)
            .map_err(|e| format!("map {} invalid config: {}", stem, e))?;

        let lb = parse_jp_leaderboard(tops_doc.as_ref(), stem);
        let ref_top1 = lb.first().map(|&(_, d, u)| (d, u));

        let mut row = run_multi_team_arena_map(
            "jp",
            stem,
            &cfg,
            teams,
            budget_sec,
            eff_threads,
            ref_top1,
            verbose_days,
        );
        apply_ref_leaderboard(&mut row, &lb);
        print_table_row(&row, cfg.width, cfg.height);
        rows.push(row);
    }

    print_suite_footer("JP OFFICIAL", &rows);
    Ok(rows)
}

pub(super) fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

pub(super) fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

pub(super) fn format_utc_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", year, m, d, hh, mm, ss)
}

pub(super) fn row_to_json(r: &MapBenchRow) -> JsonVal {
    JsonVal::Obj(vec![
        ("suite".to_string(), JsonVal::Str(r.suite.clone())),
        ("map_name".to_string(), JsonVal::Str(r.map_name.clone())),
        ("teams".to_string(), JsonVal::Num(r.teams as f64)),
        (
            "unique_chains".to_string(),
            JsonVal::Num(r.unique_chains as f64),
        ),
        ("num_chains".to_string(), JsonVal::Num(r.num_chains as f64)),
        ("daily_sum".to_string(), JsonVal::Num(r.daily_sum as f64)),
        ("ceiling".to_string(), JsonVal::Num(r.ceiling as f64)),
        ("pct_ceiling".to_string(), JsonVal::Num(round2(r.pct_ceiling))),
        ("udons".to_string(), JsonVal::Num(r.udons as f64)),
        ("arena_rank".to_string(), JsonVal::Num(r.rank as f64)),
        (
            "ref_rank".to_string(),
            r.ref_rank
                .map(|v| JsonVal::Num(v as f64))
                .unwrap_or(JsonVal::Null),
        ),
        (
            "ref_teams".to_string(),
            r.ref_teams
                .map(|v| JsonVal::Num(v as f64))
                .unwrap_or(JsonVal::Null),
        ),
        (
            "real_rank".to_string(),
            format_real_rank(r)
                .map(JsonVal::Str)
                .unwrap_or(JsonVal::Null),
        ),
        (
            "ref_top1_daily".to_string(),
            r.ref_top1_daily
                .map(|v| JsonVal::Num(v as f64))
                .unwrap_or(JsonVal::Null),
        ),
        (
            "ref_top1_udons".to_string(),
            r.ref_top1_udons
                .map(|v| JsonVal::Num(v as f64))
                .unwrap_or(JsonVal::Null),
        ),
        (
            "invalid_days".to_string(),
            JsonVal::Num(r.invalid_days as f64),
        ),
        (
            "elapsed_sec".to_string(),
            JsonVal::Num(round3(r.elapsed_sec)),
        ),
        (
            "roles".to_string(),
            JsonVal::Arr(r.roles.iter().map(|&v| JsonVal::Num(v as f64)).collect()),
        ),
    ])
}

pub(super) fn suite_summary_json(rows: &[&MapBenchRow]) -> JsonVal {
    let count = rows.len();
    let chains: i32 = rows.iter().map(|r| r.unique_chains).sum();
    let max_chains: i32 = rows.iter().map(|r| r.num_chains).sum();
    let daily: i32 = rows.iter().map(|r| r.daily_sum).sum();
    let ceiling: i32 = rows.iter().map(|r| r.ceiling).sum();
    let mean_pct = if count > 0 {
        round2(rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (count as f64))
    } else {
        0.0
    };
    let udons: i32 = rows.iter().map(|r| r.udons).sum();
    let arena_rank1 = rows.iter().filter(|r| r.rank == 1).count();
    let ref_maps = rows.iter().filter(|r| r.ref_rank.is_some()).count();
    let ref_rank1 = rows.iter().filter(|r| r.ref_rank == Some(1)).count();
    let deficit = suite_deficit_to_top1(rows);
    let inv: i32 = rows.iter().map(|r| r.invalid_days).sum();
    let sec = round3(rows.iter().map(|r| r.elapsed_sec).sum::<f64>());
    JsonVal::Obj(vec![
        ("maps".to_string(), JsonVal::Num(count as f64)),
        ("chains".to_string(), JsonVal::Num(chains as f64)),
        ("max_chains".to_string(), JsonVal::Num(max_chains as f64)),
        ("daily_sum".to_string(), JsonVal::Num(daily as f64)),
        ("ceiling".to_string(), JsonVal::Num(ceiling as f64)),
        ("mean_pct_ceiling".to_string(), JsonVal::Num(mean_pct)),
        ("udons".to_string(), JsonVal::Num(udons as f64)),
        ("arena_rank1_count".to_string(), JsonVal::Num(arena_rank1 as f64)),
        ("ref_maps".to_string(), JsonVal::Num(ref_maps as f64)),
        ("ref_rank1_count".to_string(), JsonVal::Num(ref_rank1 as f64)),
        ("deficit_to_top1".to_string(), JsonVal::Num(deficit as f64)),
        ("invalid_days".to_string(), JsonVal::Num(inv as f64)),
        ("elapsed_sec".to_string(), JsonVal::Num(sec)),
    ])
}

pub(super) fn write_pretty_json(val: &JsonVal, indent: usize, out: &mut String) {
    match val {
        JsonVal::Null | JsonVal::Bool(_) | JsonVal::Num(_) | JsonVal::Str(_) => {
            out.push_str(&to_json_string(val));
        }
        JsonVal::Arr(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            let all_primitives = items.iter().all(|v| {
                matches!(
                    v,
                    JsonVal::Null | JsonVal::Bool(_) | JsonVal::Num(_) | JsonVal::Str(_)
                )
            });
            if all_primitives && items.len() <= 16 {
                out.push_str(&to_json_string(val));
                return;
            }
            out.push_str("[\n");
            let child_pad = " ".repeat(indent + 2);
            for (i, item) in items.iter().enumerate() {
                out.push_str(&child_pad);
                write_pretty_json(item, indent + 2, out);
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        JsonVal::Obj(pairs) => {
            if pairs.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            let child_pad = " ".repeat(indent + 2);
            for (i, (k, v)) in pairs.iter().enumerate() {
                out.push_str(&child_pad);
                out.push_str(&to_json_string(&JsonVal::Str(k.clone())));
                out.push_str(": ");
                write_pretty_json(v, indent + 2, out);
                if i + 1 < pairs.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
    }
}

pub fn write_bench_results_with_budget(
    repo_root: &Path,
    out_path: &Path,
    rows: &[MapBenchRow],
    budget_sec: Option<f64>,
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {}", parent.display(), e))?;
        }
    }

    let ts = format_utc_iso8601();
    let total_inv: i32 = rows.iter().map(|r| r.invalid_days).sum();
    let total_sec = round3(rows.iter().map(|r| r.elapsed_sec).sum::<f64>());
    let mock_rows: Vec<&MapBenchRow> = rows.iter().filter(|r| r.suite == "mock").collect();
    let vn_rows: Vec<&MapBenchRow> = rows.iter().filter(|r| r.suite == "vn").collect();
    let jp_rows: Vec<&MapBenchRow> = rows.iter().filter(|r| r.suite == "jp").collect();

    let eff_budget = budget_sec.unwrap_or(0.0);

    let mut root_pairs = vec![
        ("timestamp".to_string(), JsonVal::Str(ts.clone())),
        (
            "solver".to_string(),
            JsonVal::Str("rust_v2_standalone".to_string()),
        ),
        ("budget_sec".to_string(), JsonVal::Num(round3(eff_budget))),
        ("total_maps".to_string(), JsonVal::Num(rows.len() as f64)),
        ("invalid_days".to_string(), JsonVal::Num(total_inv as f64)),
        ("elapsed_sec".to_string(), JsonVal::Num(total_sec)),
    ];
    if !mock_rows.is_empty() {
        root_pairs.push(("mock_summary".to_string(), suite_summary_json(&mock_rows)));
    }
    if !vn_rows.is_empty() {
        root_pairs.push(("vn_summary".to_string(), suite_summary_json(&vn_rows)));
    }
    if !jp_rows.is_empty() {
        root_pairs.push(("jp_summary".to_string(), suite_summary_json(&jp_rows)));
    }
    root_pairs.push((
        "rows".to_string(),
        JsonVal::Arr(rows.iter().map(row_to_json).collect()),
    ));

    let doc = JsonVal::Obj(root_pairs);
    let mut pretty = String::new();
    write_pretty_json(&doc, 0, &mut pretty);
    pretty.push('\n');
    fs::write(out_path, pretty.as_bytes())
        .map_err(|e| format!("failed to write {}: {}", out_path.display(), e))?;

    let collab_dir = repo_root.join(".collab");
    fs::create_dir_all(&collab_dir)
        .map_err(|e| format!("failed to create {}: {}", collab_dir.display(), e))?;
    let sb_path = collab_dir.join("scoreboard.jsonl");

    let mut sb_pairs = vec![
        ("timestamp".to_string(), JsonVal::Str(ts)),
        (
            "solver".to_string(),
            JsonVal::Str("rust_v2_standalone".to_string()),
        ),
        ("budget_sec".to_string(), JsonVal::Num(round3(eff_budget))),
        ("invalid_days".to_string(), JsonVal::Num(total_inv as f64)),
    ];
    if !mock_rows.is_empty() {
        let mc: i32 = mock_rows.iter().map(|r| r.unique_chains).sum();
        let md: i32 = mock_rows.iter().map(|r| r.daily_sum).sum();
        let mceil: i32 = mock_rows.iter().map(|r| r.ceiling).sum();
        let mu: i32 = mock_rows.iter().map(|r| r.udons).sum();
        let mpct = round2(
            mock_rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (mock_rows.len() as f64),
        );
        let mr1 = mock_rows.iter().filter(|r| r.rank == 1).count();
        let minv: i32 = mock_rows.iter().map(|r| r.invalid_days).sum();
        sb_pairs.push(("mock_maps".to_string(), JsonVal::Num(mock_rows.len() as f64)));
        sb_pairs.push(("mock_chains".to_string(), JsonVal::Num(mc as f64)));
        sb_pairs.push(("mock_daily".to_string(), JsonVal::Num(md as f64)));
        sb_pairs.push(("mock_ceiling".to_string(), JsonVal::Num(mceil as f64)));
        sb_pairs.push(("mock_mean_pct".to_string(), JsonVal::Num(mpct)));
        sb_pairs.push(("mock_udons".to_string(), JsonVal::Num(mu as f64)));
        sb_pairs.push(("mock_rank1".to_string(), JsonVal::Num(mr1 as f64)));
        sb_pairs.push(("mock_invalid_days".to_string(), JsonVal::Num(minv as f64)));
    }
    if !vn_rows.is_empty() {
        let vc: i32 = vn_rows.iter().map(|r| r.unique_chains).sum();
        let vd: i32 = vn_rows.iter().map(|r| r.daily_sum).sum();
        let vceil: i32 = vn_rows.iter().map(|r| r.ceiling).sum();
        let vu: i32 = vn_rows.iter().map(|r| r.udons).sum();
        let vpct = round2(
            vn_rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (vn_rows.len() as f64),
        );
        let vr1 = vn_rows.iter().filter(|r| r.rank == 1).count();
        let vrr1 = vn_rows.iter().filter(|r| r.ref_rank == Some(1)).count();
        let vdef = suite_deficit_to_top1(&vn_rows);
        let vinv: i32 = vn_rows.iter().map(|r| r.invalid_days).sum();
        sb_pairs.push(("vn_maps".to_string(), JsonVal::Num(vn_rows.len() as f64)));
        sb_pairs.push(("vn_chains".to_string(), JsonVal::Num(vc as f64)));
        sb_pairs.push(("vn_daily".to_string(), JsonVal::Num(vd as f64)));
        sb_pairs.push(("vn_ceiling".to_string(), JsonVal::Num(vceil as f64)));
        sb_pairs.push(("vn_mean_pct".to_string(), JsonVal::Num(vpct)));
        sb_pairs.push(("vn_udons".to_string(), JsonVal::Num(vu as f64)));
        sb_pairs.push(("vn_arena_rank1".to_string(), JsonVal::Num(vr1 as f64)));
        sb_pairs.push(("vn_real_rank1".to_string(), JsonVal::Num(vrr1 as f64)));
        sb_pairs.push(("vn_deficit_to_top1".to_string(), JsonVal::Num(vdef as f64)));
        sb_pairs.push(("vn_invalid_days".to_string(), JsonVal::Num(vinv as f64)));
    }
    if !jp_rows.is_empty() {
        let jc: i32 = jp_rows.iter().map(|r| r.unique_chains).sum();
        let jd: i32 = jp_rows.iter().map(|r| r.daily_sum).sum();
        let jceil: i32 = jp_rows.iter().map(|r| r.ceiling).sum();
        let ju: i32 = jp_rows.iter().map(|r| r.udons).sum();
        let jpct = round2(
            jp_rows.iter().map(|r| r.pct_ceiling).sum::<f64>() / (jp_rows.len() as f64),
        );
        let jr1 = jp_rows.iter().filter(|r| r.rank == 1).count();
        let jrr1 = jp_rows.iter().filter(|r| r.ref_rank == Some(1)).count();
        let jdef = suite_deficit_to_top1(&jp_rows);
        let jinv: i32 = jp_rows.iter().map(|r| r.invalid_days).sum();
        sb_pairs.push(("jp_maps".to_string(), JsonVal::Num(jp_rows.len() as f64)));
        sb_pairs.push(("jp_chains".to_string(), JsonVal::Num(jc as f64)));
        sb_pairs.push(("jp_daily".to_string(), JsonVal::Num(jd as f64)));
        sb_pairs.push(("jp_ceiling".to_string(), JsonVal::Num(jceil as f64)));
        sb_pairs.push(("jp_mean_pct".to_string(), JsonVal::Num(jpct)));
        sb_pairs.push(("jp_udons".to_string(), JsonVal::Num(ju as f64)));
        sb_pairs.push(("jp_arena_rank1".to_string(), JsonVal::Num(jr1 as f64)));
        sb_pairs.push(("jp_real_rank1".to_string(), JsonVal::Num(jrr1 as f64)));
        sb_pairs.push(("jp_deficit_to_top1".to_string(), JsonVal::Num(jdef as f64)));
        sb_pairs.push(("jp_invalid_days".to_string(), JsonVal::Num(jinv as f64)));
    }

    let per_map_pairs: Vec<(String, JsonVal)> = rows
        .iter()
        .map(|r| {
            let mut key = String::new();
            if rows.iter().any(|o| o.map_name == r.map_name && o.suite != r.suite) {
                let _ = write!(key, "{}:{}", r.suite, r.map_name);
            } else {
                key.push_str(&r.map_name);
            }
            let mut mp = vec![
                ("daily".to_string(), JsonVal::Num(r.daily_sum as f64)),
                ("udons".to_string(), JsonVal::Num(r.udons as f64)),
                ("arena_rank".to_string(), JsonVal::Num(r.rank as f64)),
            ];
            if let Some(rr) = r.ref_rank {
                mp.push(("ref_rank".to_string(), JsonVal::Num(rr as f64)));
            }
            (key, JsonVal::Obj(mp))
        })
        .collect();
    sb_pairs.push(("per_map".to_string(), JsonVal::Obj(per_map_pairs)));

    let mut line = to_json_string(&JsonVal::Obj(sb_pairs));
    line.push('\n');
    let mut fh = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&sb_path)
        .map_err(|e| format!("failed to open {}: {}", sb_path.display(), e))?;
    fh.write_all(line.as_bytes())
        .map_err(|e| format!("failed to append {}: {}", sb_path.display(), e))?;

    Ok(())
}

pub fn write_bench_results(
    repo_root: &Path,
    out_path: &Path,
    rows: &[MapBenchRow],
) -> Result<(), String> {
    write_bench_results_with_budget(repo_root, out_path, rows, None)
}
