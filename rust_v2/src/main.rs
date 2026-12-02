use std::collections::HashMap;
use std::path::{Path, PathBuf};

use hexudon_v2::arena::{
    bench_jp_official, bench_vn_mock_contest, bench_vn_practice, bench_vn_practice_with_retries,
    diagnose_map_ext, resolve_threads,
    write_bench_results_with_budget, MapBenchRow,
};
use hexudon_v2::http_client::{
    run_live_match_with_cluster, vn_game_status, vn_list_games, vn_pick_game, vn_practice_reset,
    JpServerClient, MatchMode, MatchServerApi, VnServerClient,
};
use hexudon_v2::json::{parse_json, to_json_string, JsonVal};

const VN_DEFAULT_URL: &str = "https://hexudon.hairbui76.id.vn";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerKind {
    Jp,
    Vn,
}

/// Server URL + credentials. Each field falls back to env vars, then to the
/// key=value account file (default `.secrets/vn_account.txt`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AuthArgs {
    pub url: Option<String>,
    pub token: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub account: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayArgs {
    pub server: ServerKind,
    pub auth: AuthArgs,
    pub game_id: Option<String>,
    pub question: Option<String>,
    pub mode: Option<MatchMode>,
    pub margin_sec: f64,
    pub budget_sec: f64,
    pub threads: usize,
    pub cluster_bind: Option<String>,
    pub verbose: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiagnoseArgs {
    pub map: String,
    pub budget_sec: f64,
    pub teams: i32,
    pub threads: usize,
    pub out: Option<PathBuf>,
    pub from_day: usize,
    pub to_day: Option<usize>,
    pub state_in: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelfPlayArgs {
    pub map: String,
    pub clients: usize,
    pub bots: usize,
    pub budget_sec: f64,
    pub threads: usize,
    pub day_seconds: f64,
    pub out: PathBuf,
    pub verbose: bool,
    pub server: ServerKind,
    pub executables: Option<(PathBuf, PathBuf)>,
    pub swap_slots: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServeArgs {
    pub map: String,
    pub config: Option<PathBuf>,
    pub addr: String,
    pub teams: usize,
    pub bots: usize,
    pub practice: bool,
    pub day_seconds: Option<f64>,
    pub verbose: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PracticeAllArgs {
    pub auth: AuthArgs,
    pub maps: Option<String>,
    pub reset: bool,
    pub margin_sec: f64,
    pub budget_sec: f64,
    pub threads: usize,
    pub verbose: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerArgs {
    pub connect: String,
    pub threads: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BenchSuiteArgs {
    pub budget_sec: f64,
    pub teams: Option<i32>,
    pub threads: usize,
    pub maps: Option<String>,
    pub out: PathBuf,
    pub verbose_days: bool,
    pub coverage_retries: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CliCommand {
    Help,
    Version,
    Play(PlayArgs),
    Games(AuthArgs),
    PracticeAll(PracticeAllArgs),
    Serve(ServeArgs),
    SelfPlay(SelfPlayArgs),
    Diagnose(DiagnoseArgs),
    Worker(WorkerArgs),
    BenchMock(BenchSuiteArgs),
    BenchVn(BenchSuiteArgs),
    BenchJp(BenchSuiteArgs),
    BenchAll(BenchSuiteArgs),
}

fn expand_equals_flags<I, S>(args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::new();
    for raw in args {
        let s = raw.as_ref();
        if s.starts_with("--") {
            if let Some((k, v)) = s.split_once('=') {
                out.push(k.to_string());
                out.push(v.to_string());
                continue;
            }
        }
        out.push(s.to_string());
    }
    out
}

fn next_val<'a>(tokens: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, String> {
    if *idx + 1 >= tokens.len() {
        return Err(format!("missing value for flag '{}'", flag));
    }
    *idx += 1;
    Ok(tokens[*idx].as_str())
}

fn parse_f64_flag(val: &str, flag: &str) -> Result<f64, String> {
    let parsed = val
        .parse::<f64>()
        .map_err(|_| format!("invalid float '{}' for {}", val, flag))?;
    if !parsed.is_finite() || parsed < 0.0 {
        return Err(format!("flag {} must be a finite non-negative float", flag));
    }
    Ok(parsed)
}

fn parse_usize_flag(val: &str, flag: &str) -> Result<usize, String> {
    val.parse::<usize>()
        .map_err(|_| format!("invalid non-negative integer '{}' for {}", val, flag))
}

fn parse_i32_flag(val: &str, flag: &str) -> Result<i32, String> {
    let v = val
        .parse::<i32>()
        .map_err(|_| format!("invalid integer '{}' for {}", val, flag))?;
    if v <= 0 {
        return Err(format!("flag {} must be > 0", flag));
    }
    Ok(v)
}

fn parse_bench_args(
    tokens: &[String],
    default_out: &str,
    default_teams: Option<i32>,
    allow_teams: bool,
    allow_coverage: bool,
) -> Result<Option<BenchSuiteArgs>, String> {
    let mut budget_sec = 2.0f64;
    let mut teams = default_teams;
    let mut threads = 0usize;
    let mut maps: Option<String> = None;
    let mut out = PathBuf::from(default_out);
    let mut verbose_days = false;
    let mut coverage_retries = 0;

    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "-h" | "--help" => return Ok(None),
            "--budget" => {
                budget_sec = parse_f64_flag(next_val(tokens, &mut i, "--budget")?, "--budget")?;
            }
            "--threads" => {
                threads = parse_usize_flag(next_val(tokens, &mut i, "--threads")?, "--threads")?;
            }
            "--teams" if allow_teams => {
                teams = Some(parse_i32_flag(
                    next_val(tokens, &mut i, "--teams")?,
                    "--teams",
                )?);
            }
            "--maps" => {
                maps = Some(next_val(tokens, &mut i, "--maps")?.to_string());
            }
            "--out" => {
                out = PathBuf::from(next_val(tokens, &mut i, "--out")?);
            }
            "--verbose-days" | "--verbose" => {
                verbose_days = true;
            }
            "--coverage-retries" if allow_coverage => {
                coverage_retries = parse_usize_flag(
                    next_val(tokens, &mut i, "--coverage-retries")?, "--coverage-retries",
                )?;
            }
            other => return Err(format!("unknown option '{}' for benchmark subcommand", other)),
        }
        i += 1;
    }

    Ok(Some(BenchSuiteArgs {
        budget_sec,
        teams,
        threads,
        maps,
        out,
        verbose_days,
        coverage_retries,
    }))
}

fn parse_worker_args(tokens: &[String]) -> Result<CliCommand, String> {
    let mut connect: Option<String> = None;
    let mut threads = 0usize;

    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--connect" => {
                let c = next_val(tokens, &mut i, "--connect")?;
                if c.trim().is_empty() {
                    return Err("flag '--connect' must not be empty".to_string());
                }
                connect = Some(c.to_string());
            }
            "--threads" => {
                threads = parse_usize_flag(next_val(tokens, &mut i, "--threads")?, "--threads")?;
            }
            other => return Err(format!("unknown option '{}' for 'worker'", other)),
        }
        i += 1;
    }

    let conn = connect.ok_or_else(|| "missing required flag '--connect <IP:PORT>'".to_string())?;
    Ok(CliCommand::Worker(WorkerArgs {
        connect: conn,
        threads,
    }))
}

fn parse_mode(mv: &str) -> Result<MatchMode, String> {
    match mv.to_ascii_lowercase().as_str() {
        "live" => Ok(MatchMode::Live),
        "practice" => Ok(MatchMode::Practice),
        "competitive" => Ok(MatchMode::Competitive),
        _ => Err(format!(
            "invalid --mode '{}' (expected 'live', 'practice', or 'competitive')",
            mv
        )),
    }
}

/// Consumes one of `--url/--token/--username/--password/--account`; returns false otherwise.
fn parse_auth_flag(tokens: &[String], i: &mut usize, a: &mut AuthArgs) -> Result<bool, String> {
    let flag = tokens[*i].clone();
    let slot = match flag.as_str() {
        "--url" => &mut a.url,
        "--token" => &mut a.token,
        "--username" => &mut a.username,
        "--password" => &mut a.password,
        "--account" => {
            a.account = Some(PathBuf::from(next_val(tokens, i, &flag)?));
            return Ok(true);
        }
        _ => return Ok(false),
    };
    *slot = Some(next_val(tokens, i, &flag)?.to_string());
    Ok(true)
}

fn parse_play_args(tokens: &[String]) -> Result<CliCommand, String> {
    let mut server: Option<ServerKind> = None;
    let mut auth = AuthArgs::default();
    let mut game_id: Option<String> = None;
    let mut question: Option<String> = None;
    let mut mode: Option<MatchMode> = None;
    let mut margin_sec = 3.0f64;
    let mut budget_sec = 2.0f64;
    let mut threads = 0usize;
    let mut cluster_bind: Option<String> = None;
    let mut verbose = false;

    let mut i = 0usize;
    while i < tokens.len() {
        if parse_auth_flag(tokens, &mut i, &mut auth)? {
            i += 1;
            continue;
        }
        match tokens[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--server" => {
                let sv = next_val(tokens, &mut i, "--server")?;
                if sv.eq_ignore_ascii_case("jp") {
                    server = Some(ServerKind::Jp);
                } else if sv.eq_ignore_ascii_case("vn") {
                    server = Some(ServerKind::Vn);
                } else {
                    return Err(format!(
                        "invalid --server '{}' (expected 'jp' or 'vn')",
                        sv
                    ));
                }
            }
            "--game-id" => {
                game_id = Some(next_val(tokens, &mut i, "--game-id")?.to_string());
            }
            "--question" | "-q" => {
                question = Some(next_val(tokens, &mut i, "--question")?.to_string());
            }
            "--mode" => {
                mode = Some(parse_mode(next_val(tokens, &mut i, "--mode")?)?);
            }
            "--margin" => {
                margin_sec = parse_f64_flag(next_val(tokens, &mut i, "--margin")?, "--margin")?;
            }
            "--budget" => {
                budget_sec = parse_f64_flag(next_val(tokens, &mut i, "--budget")?, "--budget")?;
            }
            "--threads" => {
                threads = parse_usize_flag(next_val(tokens, &mut i, "--threads")?, "--threads")?;
            }
            "--cluster-bind" => {
                let b = next_val(tokens, &mut i, "--cluster-bind")?;
                if b.trim().is_empty() {
                    return Err("flag '--cluster-bind' must not be empty".to_string());
                }
                cluster_bind = Some(b.to_string());
            }
            "--verbose" => {
                verbose = true;
            }
            other => return Err(format!("unknown option '{}' for 'play'", other)),
        }
        i += 1;
    }

    // VN defaults to the official URL + account file, so only JP strictly needs --url.
    let srv = server.unwrap_or(ServerKind::Vn);
    if srv == ServerKind::Jp && auth.url.is_none() {
        return Err("missing required flag '--url <URL>' for '--server jp'".to_string());
    }

    Ok(CliCommand::Play(PlayArgs {
        server: srv,
        auth,
        game_id,
        question,
        mode,
        margin_sec,
        budget_sec,
        threads,
        cluster_bind,
        verbose,
    }))
}

fn parse_games_args(tokens: &[String]) -> Result<CliCommand, String> {
    let mut auth = AuthArgs::default();
    let mut i = 0usize;
    while i < tokens.len() {
        if !parse_auth_flag(tokens, &mut i, &mut auth)? {
            match tokens[i].as_str() {
                "-h" | "--help" => return Ok(CliCommand::Help),
                other => return Err(format!("unknown option '{}' for 'games'", other)),
            }
        }
        i += 1;
    }
    Ok(CliCommand::Games(auth))
}

fn parse_practice_all_args(tokens: &[String]) -> Result<CliCommand, String> {
    let mut a = PracticeAllArgs {
        auth: AuthArgs::default(),
        maps: None,
        reset: true,
        margin_sec: 3.0,
        budget_sec: 2.0,
        threads: 0,
        verbose: false,
    };
    let mut i = 0usize;
    while i < tokens.len() {
        if parse_auth_flag(tokens, &mut i, &mut a.auth)? {
            i += 1;
            continue;
        }
        match tokens[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--maps" => a.maps = Some(next_val(tokens, &mut i, "--maps")?.to_string()),
            "--no-reset" => a.reset = false,
            "--margin" => {
                a.margin_sec = parse_f64_flag(next_val(tokens, &mut i, "--margin")?, "--margin")?
            }
            "--budget" => {
                a.budget_sec = parse_f64_flag(next_val(tokens, &mut i, "--budget")?, "--budget")?
            }
            "--threads" => {
                a.threads = parse_usize_flag(next_val(tokens, &mut i, "--threads")?, "--threads")?
            }
            "--verbose" => a.verbose = true,
            other => return Err(format!("unknown option '{}' for 'practice-all'", other)),
        }
        i += 1;
    }
    Ok(CliCommand::PracticeAll(a))
}

fn parse_serve_args(tokens: &[String]) -> Result<CliCommand, String> {
    let mut a = ServeArgs {
        map: "Q1".to_string(),
        config: None,
        addr: "127.0.0.1:8080".to_string(),
        teams: 1,
        bots: 0,
        practice: false,
        day_seconds: None,
        verbose: false,
    };
    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--map" => a.map = next_val(tokens, &mut i, "--map")?.to_string(),
            "--config" => a.config = Some(PathBuf::from(next_val(tokens, &mut i, "--config")?)),
            "--addr" => a.addr = next_val(tokens, &mut i, "--addr")?.to_string(),
            "--teams" => a.teams = parse_usize_flag(next_val(tokens, &mut i, "--teams")?, "--teams")?.max(1),
            "--bots" => a.bots = parse_usize_flag(next_val(tokens, &mut i, "--bots")?, "--bots")?,
            "--practice" => a.practice = true,
            "--day-seconds" => {
                a.day_seconds = Some(parse_f64_flag(next_val(tokens, &mut i, "--day-seconds")?, "--day-seconds")?)
            }
            "--verbose" => a.verbose = true,
            other => return Err(format!("unknown option '{}' for 'serve'", other)),
        }
        i += 1;
    }
    Ok(CliCommand::Serve(a))
}

fn parse_selfplay_args(tokens: &[String]) -> Result<CliCommand, String> {
    let mut a = SelfPlayArgs {
        map: "Q01".to_string(),
        clients: 20,
        bots: 0,
        budget_sec: 0.5,
        threads: 1,
        day_seconds: 6.0,
        out: PathBuf::from(".bench/selfplay.json"),
        verbose: false,
        server: ServerKind::Vn,
        executables: None,
        swap_slots: false,
    };
    let (mut baseline, mut candidate) = (None, None);
    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--map" => a.map = next_val(tokens, &mut i, "--map")?.to_string(),
            "--clients" => {
                a.clients = parse_usize_flag(next_val(tokens, &mut i, "--clients")?, "--clients")?.max(1)
            }
            "--bots" => a.bots = parse_usize_flag(next_val(tokens, &mut i, "--bots")?, "--bots")?,
            "--budget" => {
                a.budget_sec = parse_f64_flag(next_val(tokens, &mut i, "--budget")?, "--budget")?
            }
            "--threads" => {
                a.threads = parse_usize_flag(next_val(tokens, &mut i, "--threads")?, "--threads")?.max(1)
            }
            "--day-seconds" => {
                let d = parse_f64_flag(next_val(tokens, &mut i, "--day-seconds")?, "--day-seconds")?;
                if d <= 0.0 {
                    return Err("flag --day-seconds must be > 0".to_string());
                }
                a.day_seconds = d;
            }
            "--out" => a.out = PathBuf::from(next_val(tokens, &mut i, "--out")?),
            "--server" => a.server = match next_val(tokens, &mut i, "--server")? {
                "vn" => ServerKind::Vn,
                "jp" => ServerKind::Jp,
                _ => return Err("selfplay --server must be vn or jp".into()),
            },
            "--baseline-exe" => baseline = Some(PathBuf::from(next_val(tokens, &mut i, "--baseline-exe")?)),
            "--candidate-exe" => candidate = Some(PathBuf::from(next_val(tokens, &mut i, "--candidate-exe")?)),
            "--swap-slots" => a.swap_slots = true,
            "--verbose" => a.verbose = true,
            other => return Err(format!("unknown option '{}' for 'selfplay'", other)),
        }
        i += 1;
    }
    a.executables = match (baseline, candidate) {
        (None, None) if !a.swap_slots => None,
        (Some(a_exe), Some(b_exe)) if a.clients >= 2 => Some((a_exe, b_exe)),
        _ => return Err("paired selfplay requires --baseline-exe and --candidate-exe, with at least two clients".into()),
    };
    Ok(CliCommand::SelfPlay(a))
}

fn parse_diagnose_args(tokens: &[String]) -> Result<CliCommand, String> {
    let mut a = DiagnoseArgs {
        map: "final_m1".to_string(),
        budget_sec: 2.0,
        teams: 10,
        threads: 0,
        out: None,
        from_day: 1,
        to_day: None,
        state_in: None,
    };
    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--map" => a.map = next_val(tokens, &mut i, "--map")?.to_string(),
            "--budget" => {
                a.budget_sec = parse_f64_flag(next_val(tokens, &mut i, "--budget")?, "--budget")?
            }
            "--teams" => a.teams = parse_i32_flag(next_val(tokens, &mut i, "--teams")?, "--teams")?,
            "--threads" => {
                a.threads = parse_usize_flag(next_val(tokens, &mut i, "--threads")?, "--threads")?
            }
            "--out" => a.out = Some(PathBuf::from(next_val(tokens, &mut i, "--out")?)),
            "--from-day" => {
                let fd = parse_usize_flag(next_val(tokens, &mut i, "--from-day")?, "--from-day")?;
                if fd == 0 {
                    return Err("--from-day must be >= 1".to_string());
                }
                a.from_day = fd;
            }
            "--to-day" => {
                let td = parse_usize_flag(next_val(tokens, &mut i, "--to-day")?, "--to-day")?;
                if td == 0 {
                    return Err("--to-day must be >= 1".to_string());
                }
                a.to_day = Some(td);
            }
            "--state-in" => {
                a.state_in = Some(PathBuf::from(next_val(tokens, &mut i, "--state-in")?));
            }
            other => return Err(format!("unknown option '{}' for 'diagnose'", other)),
        }
        i += 1;
    }
    if a.from_day > 1 && a.state_in.is_none() {
        return Err("--from-day > 1 requires --state-in <FILE>".to_string());
    }
    if let Some(td) = a.to_day {
        if td < a.from_day {
            return Err("--to-day must be >= --from-day".to_string());
        }
    }
    Ok(CliCommand::Diagnose(a))
}

pub fn parse_cli_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let tokens = expand_equals_flags(args);
    if tokens.len() <= 1 {
        return Ok(CliCommand::Help);
    }

    let sub = tokens[1].as_str();
    let rest = &tokens[2..];

    match sub {
        "-h" | "--help" | "help" => Ok(CliCommand::Help),
        "-V" | "--version" | "version" => Ok(CliCommand::Version),
        "play" => parse_play_args(rest),
        "games" => parse_games_args(rest),
        "practice-all" => parse_practice_all_args(rest),
        "serve" => parse_serve_args(rest),
        "selfplay" => parse_selfplay_args(rest),
        "diagnose" => parse_diagnose_args(rest),
        "worker" => parse_worker_args(rest),
        "bench-mock" => match parse_bench_args(rest, ".bench/mock_contest.json", None, false, false)? {
            Some(b) => Ok(CliCommand::BenchMock(b)),
            None => Ok(CliCommand::Help),
        },
        "bench-vn" => match parse_bench_args(rest, ".bench/vn_rust.json", None, false, true)? {
            Some(b) => Ok(CliCommand::BenchVn(b)),
            None => Ok(CliCommand::Help),
        },
        "bench-jp" => match parse_bench_args(rest, ".bench/jp_rust.json", Some(10), true, false)? {
            Some(b) => Ok(CliCommand::BenchJp(b)),
            None => Ok(CliCommand::Help),
        },
        "bench-all" => match parse_bench_args(rest, ".bench/rust_full_results.json", None, true, false)? {
            Some(b) => Ok(CliCommand::BenchAll(b)),
            None => Ok(CliCommand::Help),
        },
        other => Err(format!(
            "unknown subcommand '{}' (run 'hexudon --help' for usage)",
            other
        )),
    }
}

fn print_help() {
    println!(
        "\
hexudon v0.3.0 (native engine v{}) — Standalone Full-Rust HEXUDON Solver & 20-Team Arena

USAGE:
  hexudon <SUBCOMMAND> [OPTIONS]

SUBCOMMANDS:
  play         Connect to a live JP or VN HEXUDON match server (Two-Phase Blitz + Island ALNS/SA)
  games        List VN matches/questions with their game_id and open status
  practice-all Reset + play every open VN practice question, compare with captured top-1
  serve        Local match server (VN + JP API) with in-process bots, for offline testing
  selfplay     Multi-process self-play arena (N child 'play' clients vs local deadline server)
  diagnose     Classify every lost chain-day (UNREACHABLE_STEPS / UNREACHABLE_FUEL / REACHABLE_MISSED)
  worker       Run PC 2 Core i5 LAN Cluster Worker & Day d+1 Oracle (zero HTTP calls)
  bench-mock   Run 20-team parallel shared-traffic arena on VN Mock Contest maps (8 maps)
  bench-vn     Run solo VN Practice benchmark against captured VN leaderboard (5 maps: Q1..Q5)
  bench-jp     Run multi-team arena on Official JP Tournament maps (18 maps)
  bench-all    Run all three offline suites (VN Mock + VN Practice + JP Official = 31 maps)

VN CREDENTIALS (each: flag > env > account file, default .secrets/vn_account.txt):
  --url (HEXUDON_URL, url=)  --token (HEXUDON_TOKEN, token=)
  --username (HEXUDON_USER, username=)  --password (HEXUDON_PASS, password=)  --account <FILE>

PLAY OPTIONS:
  hexudon play [--server vn|jp] [--question Q1 | --game-id <ID>] [--mode live|practice|competitive]
               [--margin 3.0] [--budget 2.0] [--threads 0] [--cluster-bind <IP:PORT>] [--verbose]
  hexudon play --server jp --url <URL> --token <TOK> ...

GAMES / PRACTICE OPTIONS:
  hexudon games
  hexudon practice-all [--maps <SUBSTR>] [--no-reset] [--budget 2.0] [--margin 3.0] [--threads 0] [--verbose]

SERVE OPTIONS:
  hexudon serve [--map Q1 | --config <FILE.json>] [--addr 127.0.0.1:8080] [--teams 1] [--bots 0]
                [--practice] [--day-seconds S] [--verbose]
    --practice      a day resolves as soon as all human teams submitted (VN practice; not for JP client)
    --day-seconds   override day length in deadline mode (default: map daySeconds)

SELFPLAY OPTIONS:
  hexudon selfplay [--map Q01] [--clients 20] [--bots 0] [--budget 0.5] [--threads 1]
                   [--day-seconds 6] [--out .bench/selfplay.json] [--verbose]
                   [--server vn|jp] [--baseline-exe PATH --candidate-exe PATH [--swap-slots]]

DIAGNOSE OPTIONS:
  hexudon diagnose [--map final_m1] [--budget 2.0] [--teams 10] [--threads 0] [--out .bench/diagnose_<map>.json]

WORKER OPTIONS:
  hexudon worker --connect <IP:PORT> [--threads 0]

BENCHMARK OPTIONS:
  hexudon bench-mock [--budget 2.0] [--threads 0] [--maps <SUBSTR>] [--out .bench/mock_contest.json] [--verbose-days]
  hexudon bench-vn   [--budget 2.0] [--threads 0] [--maps <SUBSTR>] [--out .bench/vn_rust.json] [--verbose-days]
                     [--coverage-retries N]  Extra offline day solves per map for full daily coverage
  hexudon bench-jp   [--budget 2.0] [--teams 10] [--threads 0] [--maps <SUBSTR>] [--out .bench/jp_rust.json] [--verbose-days]
  hexudon bench-all  [--budget 2.0] [--threads 0] [--out .bench/rust_full_results.json] [--verbose-days]",
        hexudon_v2::ENGINE_VERSION
    );
}

fn detect_repo_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("official/jp/maps").exists() || cwd.join(".bench/vn").exists() {
        return cwd;
    }
    if cwd
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.eq_ignore_ascii_case("rust_v2"))
        .unwrap_or(false)
    {
        if let Some(parent) = cwd.parent() {
            return parent.to_path_buf();
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if anc.join("official/jp/maps").exists() || anc.join(".bench/vn").exists() {
                return anc.to_path_buf();
            }
        }
    }
    cwd
}

fn resolve_out_path(repo_root: &Path, out: &Path) -> PathBuf {
    if out.is_absolute() {
        out.to_path_buf()
    } else {
        repo_root.join(out)
    }
}

/// Parses `key=value` lines (ignores blanks, `#` comments and empty values).
fn parse_kv(text: &str) -> HashMap<String, String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect()
}

struct VnSession {
    url: String,
    token: String,
    file: HashMap<String, String>,
}

fn vn_session(a: &AuthArgs) -> Result<VnSession, String> {
    let path = a
        .account
        .clone()
        .unwrap_or_else(|| detect_repo_root().join(".secrets/vn_account.txt"));
    let file = match std::fs::read_to_string(&path) {
        Ok(t) => parse_kv(&t),
        Err(e) if a.account.is_some() => {
            return Err(format!("cannot read account file {}: {}", path.display(), e))
        }
        Err(_) => HashMap::new(),
    };
    let pick = |cli: &Option<String>, env: &str, key: &str| -> Option<String> {
        cli.clone()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var(env).ok().filter(|s| !s.is_empty()))
            .or_else(|| file.get(key).cloned())
    };
    let url = pick(&a.url, "HEXUDON_URL", "url").unwrap_or_else(|| VN_DEFAULT_URL.to_string());
    let token = match pick(&a.token, "HEXUDON_TOKEN", "token") {
        Some(t) => t,
        None => {
            let (u, p) = pick(&a.username, "HEXUDON_USER", "username")
                .zip(pick(&a.password, "HEXUDON_PASS", "password"))
                .ok_or_else(|| {
                    format!(
                        "missing VN credentials: fill username/password in {} or pass --username/--password",
                        path.display()
                    )
                })?;
            VnServerClient::login_vn(&url, &u, &p).map_err(|e| format!("VN signin failed: {}", e))?
        }
    };
    Ok(VnSession { url, token, file })
}

fn print_live_report(tag: &str, rep: &hexudon_v2::http_client::LiveMatchReport) {
    let role_line = JsonVal::Obj(vec![
        ("alloc_ms".into(), JsonVal::Num(rep.role_alloc_ms)),
        ("select_ms".into(), rep.role_select_ms.map_or(JsonVal::Null, JsonVal::Num)),
        ("accepted".into(), JsonVal::Bool(rep.role_accepted)),
        ("roles".into(), JsonVal::Arr(rep.roles.iter().map(|&r| JsonVal::Num(r as f64)).collect())),
    ]);
    println!("HEXUDON_ROLE {}", to_json_string(&role_line));
    for t in &rep.day_timings {
        let timing = JsonVal::Obj(vec![
            ("day".into(), JsonVal::Num(t.day as f64)),
            ("optimize_ms".into(), JsonVal::Num(t.optimize_ms)),
            ("ack_cutoff_slack_ms".into(), t.ack_cutoff_slack_ms.map_or(JsonVal::Null, JsonVal::Num)),
            ("kept_initial_plan".into(), JsonVal::Bool(t.kept_initial_plan)),
            ("uncertain_submission".into(), JsonVal::Bool(t.uncertain_submission)),
        ]);
        println!("HEXUDON_DAY {}", to_json_string(&timing));
    }
    println!(
        "{} match finished: days={} chains={} daily_sum={} udons={} mismatches={} score_verified={}",
        tag,
        rep.days_completed,
        rep.unique_chains,
        rep.daily_chains_sum,
        rep.total_udons,
        rep.mismatches.len(),
        rep.score_verified,
    );
}

fn run_play(args: PlayArgs) -> Result<(), String> {
    let threads = resolve_threads(args.threads);
    let commander = if let Some(ref bind_addr) = args.cluster_bind {
        Some(hexudon_v2::cluster::ClusterCommander::bind(bind_addr)?)
    } else {
        None
    };
    match args.server {
        ServerKind::Jp => {
            let url = args.auth.url.clone().unwrap_or_default();
            let token = args
                .auth
                .token
                .clone()
                .or_else(|| std::env::var("HEXUDON_TOKEN").ok().filter(|s| !s.is_empty()))
                .ok_or_else(|| {
                    "missing token for JP server (pass --token <TOK> or set HEXUDON_TOKEN)"
                        .to_string()
                })?;
            let mut client = JpServerClient::new(&url, &token, 100);
            let rep = run_live_match_with_cluster(
                &mut client,
                args.margin_sec,
                150,
                args.budget_sec,
                threads,
                args.verbose,
                commander.as_ref(),
            )
            .map_err(|e| format!("JP live match error: {}", e))?;
            print_live_report("JP", &rep);
            Ok(())
        }
        ServerKind::Vn => {
            let s = vn_session(&args.auth)?;
            let file_mode = s.file.get("mode").map(|m| parse_mode(m)).transpose()?;
            // --question > --game-id > file game_id > file question
            let question = args.question.clone().or_else(|| {
                if args.game_id.is_none() && !s.file.contains_key("game_id") {
                    s.file.get("question").cloned()
                } else {
                    None
                }
            });
            let (game_id, mode) = if let Some(q) = question {
                let games = vn_list_games(&s.url, &s.token).map_err(|e| format!("list games: {}", e))?;
                let prefer_practice = args.mode.or(file_mode) != Some(MatchMode::Live);
                let g = vn_pick_game(&games, &q, prefer_practice)
                    .ok_or_else(|| format!("question '{}' not found (run 'hexudon games')", q))?;
                let auto = if g.is_practice { MatchMode::Practice } else { MatchMode::Live };
                println!("[vn] {} / {} -> game_id={}", g.match_name, g.name, g.game_id);
                (g.game_id.clone(), args.mode.unwrap_or(auto))
            } else {
                let gid = args
                    .game_id
                    .clone()
                    .or_else(|| s.file.get("game_id").cloned())
                    .ok_or_else(|| "missing --question <Q1> or --game-id <ID> for VN".to_string())?;
                (gid, args.mode.or(file_mode).unwrap_or(MatchMode::Live))
            };

            let mut client = VnServerClient::new(&s.url, &s.token, &game_id, mode, 120);
            let rep = run_live_match_with_cluster(
                &mut client,
                args.margin_sec,
                200,
                args.budget_sec,
                threads,
                args.verbose,
                commander.as_ref(),
            )
            .map_err(|e| format!("VN match error: {}", e))?;
            print_live_report("VN", &rep);
            Ok(())
        }
    }
}

fn run_games(auth: AuthArgs) -> Result<(), String> {
    let s = vn_session(&auth)?;
    let games = vn_list_games(&s.url, &s.token).map_err(|e| format!("list games: {}", e))?;
    println!("{:<4} {:<22} {:<5} {:<9} {}", "MID", "MATCH", "Q", "STATUS", "GAME_ID");
    for g in &games {
        let status = if !g.active {
            "inactive".to_string()
        } else {
            match vn_game_status(&s.url, &s.token, &g.game_id) {
                200 => "open".to_string(),
                404 => "deleted".to_string(),
                403 | 409 => "not-open".to_string(),
                code => format!("http-{}", code),
            }
        };
        let kind = if g.is_practice { " (practice)" } else { "" };
        println!(
            "{:<4} {:<22} {:<5} {:<9} {}",
            g.match_id,
            format!("{}{}", g.match_name, kind),
            g.name,
            status,
            g.game_id
        );
    }
    Ok(())
}

/// Captured leaderboard top-1 `(chains, daily, udons)` keyed by question id.
fn load_practice_top1(root: &Path) -> HashMap<String, (i64, i64, i64)> {
    let Ok(text) = std::fs::read_to_string(root.join(".bench/vn/practice_maps.json")) else {
        return HashMap::new();
    };
    let Ok(doc) = parse_json(&text) else { return HashMap::new() };
    let num = |t: &JsonVal, k: &str| t.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    doc.get("maps")
        .and_then(|m| m.as_arr())
        .unwrap_or(&[])
        .iter()
        .filter_map(|m| {
            let t = m.get("top1")?;
            Some((
                m.get("qid")?.as_str()?.to_string(),
                (num(t, "chains"), num(t, "daily"), num(t, "udons")),
            ))
        })
        .collect()
}

/// Server-side score of our team from `GET /api/game/result` (practice has one team).
fn server_score(client: &mut VnServerClient) -> Option<(i64, i64, i64)> {
    let res = client.get_result().ok()??;
    let detail = res.get("detail")?.as_obj()?;
    let [(_, d)] = detail else { return None };
    let num = |k: &str| d.get(k).and_then(JsonVal::as_i64);
    Some((num("distinct_types")?, num("cumulative_daily_types")?, num("total_servings")?))
}

fn run_practice_all(a: PracticeAllArgs) -> Result<(), String> {
    let s = vn_session(&a.auth)?;
    let threads = resolve_threads(a.threads);
    let top1 = load_practice_top1(&detect_repo_root());
    let games = vn_list_games(&s.url, &s.token).map_err(|e| format!("list games: {}", e))?;
    let picked: Vec<_> = games
        .iter()
        .filter(|g| g.is_practice && g.active)
        .filter(|g| a.maps.as_deref().map_or(true, |m| g.name.contains(m)))
        .collect();
    if picked.is_empty() {
        return Err("no active practice questions found (run 'hexudon games')".to_string());
    }
    let mut rows = Vec::new();
    for g in picked {
        println!("=== {} / {} ({}) ===", g.match_name, g.name, g.game_id);
        if a.reset {
            if let Err(e) = vn_practice_reset(&s.url, &s.token, &g.game_id) {
                eprintln!("[practice-all] reset {} failed (continuing): {}", g.name, e);
            }
        }
        let mut client = VnServerClient::new(&s.url, &s.token, &g.game_id, MatchMode::Practice, 120);
        let row = match run_live_match_with_cluster(
            &mut client,
            a.margin_sec,
            200,
            a.budget_sec,
            threads,
            a.verbose,
            None,
        ) {
            Ok(rep) => {
                print_live_report("VN", &rep);
                let ours = rep.score_verified.then_some((
                    i64::from(rep.unique_chains), i64::from(rep.daily_chains_sum), i64::from(rep.total_udons),
                ));
                (g.name.clone(), ours, server_score(&mut client), top1.get(&g.game_id).copied())
            }
            Err(e) => {
                eprintln!("[practice-all] {} failed: {}", g.name, e);
                (g.name.clone(), None, None, top1.get(&g.game_id).copied())
            }
        };
        rows.push(row);
    }

    let fmt = |t: Option<(i64, i64, i64)>| t.map_or("-".to_string(), |(c, d, u)| format!("{}/{}/{}", c, d, u));
    println!("\n{:<5} {:<14} {:<14} {:<14} {}", "Q", "OURS", "SERVER", "TOP1", "VERDICT");
    for (name, ours, server, t1) in &rows {
        let score = server.or(*ours);
        let verdict = match (score, t1) {
            (None, _) => "FAILED",
            (Some(_), None) => "?",
            (Some(s), Some(t)) if s > *t => "BEAT #1",
            (Some(s), Some(t)) if s == *t => "TIE #1",
            _ => "below #1",
        };
        println!("{:<5} {:<14} {:<14} {:<14} {}", name, fmt(*ours), fmt(*server), fmt(*t1), verdict);
    }
    Ok(())
}

fn run_serve(a: ServeArgs) -> Result<(), String> {
    use hexudon_v2::server::{find_bench_map, serve_on, LocalMatch, ServeOptions};
    let (map_name, cfg_json) = match &a.config {
        Some(p) => {
            let text = std::fs::read_to_string(p).map_err(|e| format!("read {}: {}", p.display(), e))?;
            let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("custom").to_string();
            (name, parse_json(&text).map_err(|e| format!("{}: {}", p.display(), e))?)
        }
        None => (a.map.clone(), find_bench_map(&detect_repo_root(), &a.map)?),
    };
    let m = LocalMatch::new(ServeOptions {
        map_name: map_name.clone(),
        cfg_json,
        teams: a.teams,
        bots: a.bots,
        self_paced: a.practice,
        day_seconds: a.day_seconds,
        verbose: a.verbose,
    })?;
    let listener = std::net::TcpListener::bind(&a.addr).map_err(|e| format!("bind {}: {}", a.addr, e))?;
    println!(
        "[serve] map={} teams={} bots={} mode={} on http://{}",
        map_name,
        a.teams,
        a.bots,
        if a.practice { "practice (advance on submit)" } else { "deadline" },
        a.addr
    );
    println!("[serve] VN: hexudon play --url http://{} --username me --password x -q {} --mode practice", a.addr, map_name);
    println!("[serve] JP: hexudon play --server jp --url http://{} --token t1", a.addr);
    serve_on(listener, m);
    Ok(())
}

fn parse_live_finish_line(stdout: &str) -> Option<(i32, i32, i32, i32, i32, bool)> {
    for line in stdout.lines().rev() {
        let Some(rest) = line.split("match finished:").nth(1) else { continue };
        let mut kv = HashMap::new();
        let mut score_verified = false;
        for tok in rest.split_whitespace() {
            if let Some((k, v)) = tok.split_once('=') {
                if k == "score_verified" {
                    score_verified = v == "true";
                } else if let Ok(n) = v.parse::<i32>() {
                    kv.insert(k, n);
                }
            }
        }
        return Some((
            *kv.get("days")?,
            *kv.get("chains")?,
            *kv.get("daily_sum")?,
            *kv.get("udons")?,
            *kv.get("mismatches")?,
            score_verified,
        ));
    }
    None
}

fn median_sorted(xs: &[i32]) -> f64 {
    if xs.is_empty() {
        0.0
    } else if xs.len() % 2 == 1 {
        xs[xs.len() / 2] as f64
    } else {
        (xs[xs.len() / 2 - 1] + xs[xs.len() / 2]) as f64 * 0.5
    }
}

fn spread_json(vals: &mut [i32]) -> (i32, f64, i32, JsonVal) {
    vals.sort_unstable();
    let min = vals.first().copied().unwrap_or(0);
    let med = median_sorted(vals);
    let max = vals.last().copied().unwrap_or(0);
    let j = JsonVal::Obj(vec![
        ("min".to_string(), JsonVal::Num(min as f64)),
        ("median".to_string(), JsonVal::Num(med)),
        ("max".to_string(), JsonVal::Num(max as f64)),
    ]);
    (min, med, max, j)
}

fn compare_selfplay_pair(baseline: &JsonVal, candidate: &JsonVal) -> Option<(&'static str, &'static str)> {
    use std::cmp::Ordering;
    for key in ["distinct_types", "cumulative_daily_types", "total_servings"] {
        match candidate.get(key)?.as_i64()?.cmp(&baseline.get(key)?.as_i64()?) {
            Ordering::Greater => return Some(("win", key)),
            Ordering::Less => return Some(("loss", key)),
            Ordering::Equal => {}
        }
    }
    let a = baseline.get("cumulative_response_time")?.as_f64()?;
    let b = candidate.get("cumulative_response_time")?.as_f64()?;
    Some((match b.partial_cmp(&a)? {
        Ordering::Less => "win",
        Ordering::Greater => "loss",
        Ordering::Equal => "tie",
    }, "cumulative_response_time"))
}

const PAIRED_BASELINE_STRIP_ENVS: &[&str] = &[
    "HEXUDON_MIDDAY_BEAM",
    "HEXUDON_JOINT_EOD",
    "HEXUDON_ARCHIVE_TAIL",
    "HEXUDON_SHADOW_REJECT",
    "HEXUDON_FIX_COL_SPLIT",
    "HEXUDON_FIX_Q4_TIGHT76",
    "HEXUDON_FIX_CORNER_SPAN",
    "HEXUDON_FIX_SOLO_ALL",
    "HEXUDON_CAND_OUTLIER_PARK",
    "HEXUDON_CAND_HK_JAM_GUARD",
    "HEXUDON_CAND_SINGLE_OV_SPLIT",
    "HEXUDON_VN_COMBO",
    "HEXUDON_DISABLE_CROWD_ROLLOUT",
    "HEXUDON_DISABLE_VN_COMBO",
    "HEXUDON_ONLINE_FAST_ROLES",
];

fn run_selfplay(a: SelfPlayArgs) -> Result<(), String> {
    use hexudon_v2::server::{find_bench_map, spawn_server, LocalMatch, ServeOptions};
    use std::process::{Child, Command, Output, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    struct ChildRun {
        name: String,
        child: Child,
        stdout: PathBuf,
        stderr: PathBuf,
    }

    impl Drop for ChildRun {
        fn drop(&mut self) {
            if !matches!(self.child.try_wait(), Ok(Some(_))) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    let root = detect_repo_root();
    let out_path = resolve_out_path(&root, &a.out);
    let log_dir = out_path.with_extension("logs");
    std::fs::create_dir_all(&log_dir).map_err(|e| format!("create {}: {}", log_dir.display(), e))?;
    let pair = a.executables.as_ref().map(|(old, new)| {
        let resolve = |path: &Path| std::fs::canonicalize(path)
            .map_err(|e| format!("open executable {}: {}", path.display(), e));
        Ok::<_, String>((resolve(old)?, resolve(new)?))
    }).transpose()?;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {}", e))?;
    let client_specs: Vec<_> = (0..a.clients).map(|slot| {
        if let Some((old, new)) = &pair {
            if slot < 2 {
                return if (slot == 1) ^ a.swap_slots {
                    ("candidate".to_string(), new)
                } else {
                    ("baseline".to_string(), old)
                };
            }
        }
        (format!("c{}", slot + 1), &exe)
    }).collect();
    let cfg_json = find_bench_map(&root, &a.map)?;
    let mut lm = LocalMatch::new(ServeOptions {
        map_name: a.map.clone(),
        cfg_json,
        teams: a.clients,
        bots: a.bots,
        self_paced: false,
        day_seconds: Some(a.day_seconds),
        verbose: a.verbose,
    })?;
    if a.clients > 1 {
        lm.set_kind_wait_sec(5.0);
    }
    for (slot, (name, _)) in client_specs.iter().enumerate() {
        lm.reserve_client(slot, name, &format!("local-{}", name))?;
    }
    let n_days = lm.n_days() as i32;
    let m = Arc::new(Mutex::new(lm));
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("bind loopback: {}", e))?;
    let mut srv = spawn_server(listener, Arc::clone(&m))?;
    let base_url = srv.base_url();
    let game_id = format!("local-{}", a.map);
    let protocol = match a.server { ServerKind::Vn => "vn", ServerKind::Jp => "jp" };
    let margin = (a.day_seconds - a.budget_sec).clamp(0.2, (a.day_seconds - 0.2).max(0.2));

    println!(
        "=== SELF-PLAY ARENA: map={} clients={} bots={} days={} day_sec={:.1}s budget={:.2}s threads={} ===",
        a.map, a.clients, a.bots, n_days, a.day_seconds, a.budget_sec, a.threads
    );

    let t0 = Instant::now();
    let mut children = Vec::with_capacity(a.clients);
    for (cname, executable) in &client_specs {
        let stdout = log_dir.join(format!("{}.stdout.log", cname));
        let stderr = log_dir.join(format!("{}.stderr.log", cname));
        let mut cmd = Command::new(executable);
        cmd.args([
            "play",
            "--server",
            protocol,
            "--url",
            &base_url,
            "--token",
            &format!("local-{}", cname),
            "--mode",
            "live",
            "--margin",
            &format!("{:.3}", margin),
            "--budget",
            &format!("{:.3}", a.budget_sec),
            "--threads",
            &a.threads.to_string(),
        ])
        .stdout(Stdio::from(std::fs::File::create(&stdout).map_err(|e| format!("{}: {}", stdout.display(), e))?))
        .stderr(Stdio::from(std::fs::File::create(&stderr).map_err(|e| format!("{}: {}", stderr.display(), e))?));
        if pair.is_some() && cname != "candidate" {
            for &flag in PAIRED_BASELINE_STRIP_ENVS {
                cmd.env_remove(flag);
            }
        }
        if a.server == ServerKind::Vn {
            cmd.args(["--game-id", &game_id]);
        }
        if a.verbose {
            cmd.arg("--verbose");
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("spawn client {}: {}", cname, e))?;
        children.push(ChildRun { name: cname.clone(), child, stdout, stderr });
    }

    let child_budget = Duration::try_from_secs_f64(20.0 + n_days as f64 * a.day_seconds)
        .map_err(|_| "selfplay timeout is out of range")?;
    let mut timed_out = Vec::new();
    loop {
        let mut running = false;
        for run in &mut children {
            if run.child.try_wait().map_err(|e| format!("wait {}: {}", run.name, e))?.is_none() {
                if t0.elapsed() >= child_budget {
                    timed_out.push(run.name.clone());
                    let _ = run.child.kill();
                } else {
                    running = true;
                }
            }
        }
        if !running {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let outputs: Vec<_> = children.into_iter().map(|mut run| {
        let output = (|| -> std::io::Result<Output> {
            Ok(Output {
                status: run.child.wait()?,
                stdout: std::fs::read(&run.stdout)?,
                stderr: std::fs::read(&run.stderr)?,
            })
        })();
        (run.name.clone(), output)
    }).collect();

    // Clients exit right after submitting the final day; flush remaining day(s) before stopping.
    let res_str = {
        let mut g = m.lock().unwrap_or_else(|p| p.into_inner());
        g.finish_remaining_days();
        g.result_json()
    };
    srv.stop();
    let elapsed_sec = t0.elapsed().as_secs_f64();

    let server_res = parse_json(&res_str).map_err(|e| format!("server result_json: {}", e))?;
    let mut server_by_name: HashMap<String, &JsonVal> = HashMap::new();
    if let Some(det) = server_res.get("detail").and_then(|d| d.as_obj()) {
        for (_, v) in det {
            if let Some(nm) = v.get("name").and_then(|s| s.as_str()) {
                server_by_name.insert(nm.to_string(), v);
            }
        }
    }

    let mut crashes = 0usize;
    let mut mismatch_clients = 0usize;
    let mut missed_day_teams = 0usize;
    let mut unverified_score_clients = 0usize;
    let mut missed_selection_teams = 0usize;
    let mut rejected_role_clients = 0usize;
    let mut invalid_plans = 0i32;
    let mut late_plan_attempts = 0i32;
    let mut uncertain_submissions = 0usize;
    let mut dailies = Vec::new();
    let mut udons = Vec::new();
    let mut client_json = Vec::with_capacity(outputs.len());

    for (cname, out_res) in outputs {
        let srv_det = server_by_name.get(&cname).copied();
        let srv_days_sub = srv_det
            .and_then(|v| v.get("days_submitted"))
            .and_then(|x| x.as_i32())
            .unwrap_or(0);
        let srv_daily = srv_det
            .and_then(|v| v.get("cumulative_daily_types"))
            .and_then(|x| x.as_i32())
            .unwrap_or(0);
        let srv_chains = srv_det
            .and_then(|v| v.get("distinct_types"))
            .and_then(|x| x.as_i32())
            .unwrap_or(0);
        let srv_udons = srv_det
            .and_then(|v| v.get("total_servings"))
            .and_then(|x| x.as_i32())
            .unwrap_or(0);
        let bad_plans = srv_det.and_then(|v| v.get("invalid_plans"))
            .and_then(JsonVal::as_i32).unwrap_or(0);
        invalid_plans += bad_plans;
        let late = srv_det.and_then(|v| v.get("late_plan_attempts"))
            .and_then(JsonVal::as_i32).unwrap_or(0);
        late_plan_attempts += late;
        if srv_days_sub < n_days {
            missed_day_teams += 1;
        }
        let missed_selection = srv_det.and_then(|v| v.get("missed_selection"))
            .and_then(JsonVal::as_bool) == Some(true);
        missed_selection_teams += usize::from(missed_selection);

        match out_res {
            Ok(out) => {
                let code = out.status.code().unwrap_or(-1);
                let stdout_s = String::from_utf8_lossy(&out.stdout);
                let stderr_s = String::from_utf8_lossy(&out.stderr);
                if let Some((days, chains, dsum, u, mm, score_verified)) = parse_live_finish_line(&stdout_s) {
                    unverified_score_clients += usize::from(!score_verified);
                    let final_disagree = chains != srv_chains || dsum != srv_daily || u != srv_udons;
                    let tot_mm = mm + i32::from(final_disagree);
                    if !out.status.success() || days < n_days {
                        crashes += 1;
                    }
                    if tot_mm > 0 {
                        mismatch_clients += 1;
                    }
                    dailies.push(srv_daily);
                    udons.push(srv_udons);
                    let role_timing = stdout_s
                        .lines()
                        .find_map(|l| parse_json(l.strip_prefix("HEXUDON_ROLE ")?).ok());
                    let role_alloc_ms = role_timing
                        .as_ref()
                        .and_then(|r| r.get("alloc_ms"))
                        .cloned()
                        .unwrap_or(JsonVal::Null);
                    let role_select_ms = role_timing
                        .as_ref()
                        .and_then(|r| r.get("select_ms"))
                        .cloned()
                        .unwrap_or(JsonVal::Null);
                    let role_accepted = role_timing
                        .as_ref()
                        .and_then(|r| r.get("accepted"))
                        .cloned()
                        .unwrap_or(JsonVal::Null);
                    rejected_role_clients += usize::from(role_accepted.as_bool() == Some(false));
                    let roles_val = role_timing
                        .as_ref()
                        .and_then(|r| r.get("roles"))
                        .cloned()
                        .unwrap_or(JsonVal::Null);
                    let timings: Vec<_> = stdout_s.lines().filter_map(|line| {
                        parse_json(line.strip_prefix("HEXUDON_DAY ")?).ok()
                    }).collect();
                    let uncertain = timings.iter().filter(|t| {
                        t.get("uncertain_submission").and_then(JsonVal::as_bool) == Some(true)
                    }).count();
                    uncertain_submissions += uncertain;
                    let mut optimize_ms: Vec<_> = timings.iter().filter_map(|t| t.get("optimize_ms")?.as_f64()).collect();
                    optimize_ms.sort_by(f64::total_cmp);
                    let percentile = |percent: usize| if optimize_ms.is_empty() {
                        JsonVal::Null
                    } else {
                        JsonVal::Num(optimize_ms[(optimize_ms.len() * percent).div_ceil(100) - 1])
                    };
                    let min_receipt_slack = srv_det.and_then(|d| d.get("daily_responses"))
                        .and_then(JsonVal::as_arr).and_then(|rs| rs.iter().filter_map(|r| {
                            let elapsed = r.get("seconds")?.as_f64()?;
                            Some((a.day_seconds - elapsed) * 1_000.0)
                        }).min_by(f64::total_cmp)).map_or(JsonVal::Null, JsonVal::Num);
                    client_json.push(JsonVal::Obj(vec![
                        ("name".to_string(), JsonVal::Str(cname)),
                        ("exit_code".to_string(), JsonVal::Num(code as f64)),
                        ("days".to_string(), JsonVal::Num(days as f64)),
                        ("days_submitted".to_string(), JsonVal::Num(srv_days_sub as f64)),
                        ("invalid_plans".into(), JsonVal::Num(bad_plans as f64)),
                        ("late_plan_attempts".into(), JsonVal::Num(late as f64)),
                        ("chains".to_string(), JsonVal::Num(chains as f64)),
                        ("daily_sum".to_string(), JsonVal::Num(dsum as f64)),
                        ("server_daily_sum".to_string(), JsonVal::Num(srv_daily as f64)),
                        ("udons".to_string(), JsonVal::Num(u as f64)),
                        ("server_udons".to_string(), JsonVal::Num(srv_udons as f64)),
                        ("mismatches".to_string(), JsonVal::Num(tot_mm as f64)),
                        ("score_verified".into(), JsonVal::Bool(score_verified)),
                        ("missed_selection".into(), JsonVal::Bool(missed_selection)),
                        ("role_alloc_ms".into(), role_alloc_ms),
                        ("role_select_ms".into(), role_select_ms),
                        ("role_accepted".into(), role_accepted),
                        ("roles".into(), roles_val),
                        ("optimize_p95_ms".into(), percentile(95)),
                        ("uncertain_submissions".into(), JsonVal::Num(uncertain as f64)),
                        ("optimize_p99_ms".into(), percentile(99)),
                        ("min_server_receipt_slack_ms".into(), min_receipt_slack),
                        ("day_timings".into(), JsonVal::Arr(timings)),
                    ]));
                } else {
                    crashes += 1;
                    eprintln!(
                        "[selfplay] {} exited ({}) without finish line: {}",
                        cname,
                        code,
                        stderr_s.trim()
                    );
                    client_json.push(JsonVal::Obj(vec![
                        ("name".to_string(), JsonVal::Str(cname)),
                        ("exit_code".to_string(), JsonVal::Num(code as f64)),
                        ("error".to_string(), JsonVal::Str(stderr_s.trim().to_string())),
                    ]));
                }
            }
            Err(e) => {
                crashes += 1;
                client_json.push(JsonVal::Obj(vec![
                    ("name".to_string(), JsonVal::Str(cname)),
                    ("error".to_string(), JsonVal::Str(e.to_string())),
                ]));
            }
        }
    }

    let (d_min, d_med, d_max, d_spread) = spread_json(&mut dailies);
    let (u_min, u_med, u_max, u_spread) = spread_json(&mut udons);
    let days_arr = server_res
        .get("days")
        .cloned()
        .unwrap_or_else(|| JsonVal::Arr(Vec::new()));
    let peak_busy = days_arr
        .as_arr()
        .unwrap_or(&[])
        .iter()
        .filter_map(|d| d.get("busy").and_then(|x| x.as_i32()))
        .max()
        .unwrap_or(0);
    let peak_jams = days_arr
        .as_arr()
        .unwrap_or(&[])
        .iter()
        .filter_map(|d| d.get("jams").and_then(|x| x.as_i32()))
        .max()
        .unwrap_or(0);

    let valid_for_ranking = timed_out.is_empty()
        && crashes == 0 && mismatch_clients == 0 && missed_day_teams == 0
        && invalid_plans == 0 && late_plan_attempts == 0 && uncertain_submissions == 0
        && unverified_score_clients == 0 && missed_selection_teams == 0 && rejected_role_clients == 0;
    let paired_result = if valid_for_ranking {
        server_by_name.get("baseline").zip(server_by_name.get("candidate"))
            .and_then(|(baseline, candidate)| compare_selfplay_pair(baseline, candidate))
    } else {
        None
    };
    let pair_json = paired_result.map_or(JsonVal::Null, |(outcome, criterion)| {
        JsonVal::Obj(vec![
            ("candidate_outcome".into(), JsonVal::Str(outcome.into())),
            ("deciding_criterion".into(), JsonVal::Str(criterion.into())),
        ])
    });
    let assignments = client_specs.iter().enumerate().map(|(slot, (name, exe))| {
        JsonVal::Obj(vec![
            ("slot".into(), JsonVal::Num((slot + 1) as f64)),
            ("name".into(), JsonVal::Str(name.clone())),
            ("executable".into(), JsonVal::Str(exe.to_string_lossy().into_owned())),
        ])
    }).collect();

    let report = JsonVal::Obj(vec![
        ("map".to_string(), JsonVal::Str(a.map.clone())),
        ("clients".to_string(), JsonVal::Num(a.clients as f64)),
        ("bots".to_string(), JsonVal::Num(a.bots as f64)),
        ("n_days".to_string(), JsonVal::Num(n_days as f64)),
        ("day_seconds".to_string(), JsonVal::Num(a.day_seconds)),
        ("budget_sec".to_string(), JsonVal::Num(a.budget_sec)),
        ("threads".to_string(), JsonVal::Num(a.threads as f64)),
        ("protocol".into(), JsonVal::Str(protocol.into())),
        ("assignments".into(), JsonVal::Arr(assignments)),
        ("pair".into(), pair_json),
        ("valid_for_ranking".into(), JsonVal::Bool(valid_for_ranking)),
        ("timed_out_clients".into(), JsonVal::Arr(timed_out.iter().cloned().map(JsonVal::Str).collect())),
        ("elapsed_sec".to_string(), JsonVal::Num((elapsed_sec * 100.0).round() / 100.0)),
        ("crashes".to_string(), JsonVal::Num(crashes as f64)),
        ("mismatch_clients".to_string(), JsonVal::Num(mismatch_clients as f64)),
        ("missed_day_teams".to_string(), JsonVal::Num(missed_day_teams as f64)),
        ("unverified_score_clients".into(), JsonVal::Num(unverified_score_clients as f64)),
        ("missed_selection_teams".into(), JsonVal::Num(missed_selection_teams as f64)),
        ("rejected_role_clients".into(), JsonVal::Num(rejected_role_clients as f64)),
        ("invalid_plans".into(), JsonVal::Num(invalid_plans as f64)),
        ("late_plan_attempts".into(), JsonVal::Num(late_plan_attempts as f64)),
        ("uncertain_submissions".into(), JsonVal::Num(uncertain_submissions as f64)),
        ("peak_busy_roads".to_string(), JsonVal::Num(peak_busy as f64)),
        ("peak_jammed_roads".to_string(), JsonVal::Num(peak_jams as f64)),
        ("daily_spread".to_string(), d_spread),
        ("udons_spread".to_string(), u_spread),
        ("days".to_string(), days_arr),
        ("client_runs".to_string(), JsonVal::Arr(client_json)),
        ("server_result".to_string(), server_res),
    ]);

    if let Some(p) = out_path.parent() {
        if !p.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(p);
        }
    }
    std::fs::write(&out_path, format!("{}\n", to_json_string(&report)))
        .map_err(|e| format!("write {}: {}", out_path.display(), e))?;

    println!(
        "=== SELF-PLAY SUMMARY ({:.1}s) -> {} ===\n  crashes={} mismatch_clients={} missed_day_teams={} peak_busy={} peak_jams={}\n  daily min/med/max = {}/{:.1}/{}   udons min/med/max = {}/{:.1}/{}",
        elapsed_sec,
        out_path.display(),
        crashes,
        mismatch_clients,
        missed_day_teams,
        peak_busy,
        peak_jams,
        d_min,
        d_med,
        d_max,
        u_min,
        u_med,
        u_max
    );
    if let Some((outcome, criterion)) = paired_result {
        println!("  candidate {} by {}", outcome, criterion);
    }
    if !valid_for_ranking {
        return Err(format!(
            "selfplay failed pass criteria: crashes={} timed_out_clients={} mismatch_clients={} missed_day_teams={} invalid_plans={} late_plan_attempts={} uncertain_submissions={} unverified_score_clients={} missed_selection_teams={} rejected_role_clients={}",
            crashes, timed_out.len(), mismatch_clients, missed_day_teams, invalid_plans,
            late_plan_attempts, uncertain_submissions, unverified_score_clients, missed_selection_teams, rejected_role_clients
        ));
    }
    Ok(())
}

fn run_cli() -> Result<(), String> {
    let cmd = parse_cli_args(std::env::args())?;
    match cmd {
        CliCommand::Help => {
            print_help();
            Ok(())
        }
        CliCommand::Version => {
            println!("hexudon 0.3.0 (native engine v{})", hexudon_v2::ENGINE_VERSION);
            Ok(())
        }
        CliCommand::Play(args) => run_play(args),
        CliCommand::Games(auth) => run_games(auth),
        CliCommand::PracticeAll(a) => run_practice_all(a),
        CliCommand::Serve(a) => run_serve(a),
        CliCommand::SelfPlay(a) => run_selfplay(a),
        CliCommand::Diagnose(a) => {
            let root = detect_repo_root();
            let cfg_json = hexudon_v2::server::find_bench_map(&root, &a.map)?;
            let out_rel = a
                .out
                .unwrap_or_else(|| PathBuf::from(format!(".bench/diagnose_{}.json", a.map)));
            let out_path = resolve_out_path(&root, &out_rel);
            let state_in_path = a.state_in.as_ref().map(|p| resolve_out_path(&root, p));
            diagnose_map_ext(
                &root,
                &a.map,
                &cfg_json,
                a.teams,
                a.budget_sec,
                a.threads,
                &out_path,
                a.from_day,
                a.to_day,
                state_in_path.as_deref(),
            )
        }
        CliCommand::Worker(w) => {
            hexudon_v2::cluster::run_worker_blocking(&w.connect, resolve_threads(w.threads))
        }
        CliCommand::BenchMock(b) => {
            let root = detect_repo_root();
            let out_path = resolve_out_path(&root, &b.out);
            let rows = bench_vn_mock_contest(
                &root,
                b.budget_sec,
                b.threads,
                b.maps.as_deref(),
                b.verbose_days,
            )?;
            write_bench_results_with_budget(&root, &out_path, &rows, Some(b.budget_sec))?;
            println!("Saved {} rows -> {}", rows.len(), out_path.display());
            Ok(())
        }
        CliCommand::BenchVn(b) => {
            let root = detect_repo_root();
            let out_path = resolve_out_path(&root, &b.out);
            let rows = bench_vn_practice_with_retries(
                &root,
                b.budget_sec,
                b.threads,
                b.maps.as_deref(),
                b.verbose_days,
                b.coverage_retries,
            )?;
            write_bench_results_with_budget(&root, &out_path, &rows, Some(b.budget_sec))?;
            println!("Saved {} rows -> {}", rows.len(), out_path.display());
            if b.coverage_retries > 0 && (rows.is_empty() || rows.iter().any(|row| {
                row.daily_sum != row.ceiling || row.invalid_days > 0
            })) {
                return Err("full coverage was not reached on every selected VN map".into());
            }
            Ok(())
        }
        CliCommand::BenchJp(b) => {
            let root = detect_repo_root();
            let out_path = resolve_out_path(&root, &b.out);
            let rows = bench_jp_official(
                &root,
                b.budget_sec,
                b.threads,
                b.teams,
                b.maps.as_deref(),
                b.verbose_days,
            )?;
            write_bench_results_with_budget(&root, &out_path, &rows, Some(b.budget_sec))?;
            println!("Saved {} rows -> {}", rows.len(), out_path.display());
            Ok(())
        }
        CliCommand::BenchAll(b) => {
            let root = detect_repo_root();
            let out_path = resolve_out_path(&root, &b.out);
            let mut all_rows: Vec<MapBenchRow> = Vec::new();
            all_rows.extend(bench_vn_mock_contest(
                &root,
                b.budget_sec,
                b.threads,
                b.maps.as_deref(),
                b.verbose_days,
            )?);
            all_rows.extend(bench_vn_practice(
                &root,
                b.budget_sec,
                b.threads,
                b.maps.as_deref(),
                b.verbose_days,
            )?);
            all_rows.extend(bench_jp_official(
                &root,
                b.budget_sec,
                b.threads,
                b.teams,
                b.maps.as_deref(),
                b.verbose_days,
            )?);
            write_bench_results_with_budget(&root, &out_path, &all_rows, Some(b.budget_sec))?;
            let tot_inv: i32 = all_rows.iter().map(|r| r.invalid_days).sum();
            println!(
                "\n=== ALL SUITES COMPLETE ({} maps, invalid_days={}) -> {} ===",
                all_rows.len(),
                tot_inv,
                out_path.display()
            );
            Ok(())
        }
    }
}

fn main() {
    if let Err(err) = run_cli() {
        eprintln!("error: {}", err);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selfplay_accepts_paired_clients_and_protocol() {
        assert!(parse_cli_args([
            "hexudon", "selfplay", "--clients", "2", "--server", "jp",
            "--baseline-exe", "old.exe", "--candidate-exe", "new.exe", "--swap-slots",
        ]).is_ok());
        assert!(parse_cli_args(["hexudon", "selfplay", "--baseline-exe", "old.exe"]).is_err());
        assert!(parse_cli_args(["hexudon", "selfplay", "--candidate-exe", "new.exe"]).is_err());
        for req in [
            "HEXUDON_FIX_COL_SPLIT",
            "HEXUDON_FIX_Q4_TIGHT76",
            "HEXUDON_FIX_CORNER_SPAN",
            "HEXUDON_FIX_SOLO_ALL",
            "HEXUDON_CAND_OUTLIER_PARK",
            "HEXUDON_CAND_HK_JAM_GUARD",
            "HEXUDON_CAND_SINGLE_OV_SPLIT",
            "HEXUDON_VN_COMBO",
            "HEXUDON_DISABLE_CROWD_ROLLOUT",
            "HEXUDON_DISABLE_VN_COMBO",
        ] {
            assert!(PAIRED_BASELINE_STRIP_ENVS.contains(&req), "missing strip env {req}");
        }
    }

    #[test]
    fn test_cli_arg_parsing_all_subcommands() {
        let cmd_all = parse_cli_args([
            "hexudon",
            "bench-all",
            "--budget",
            "2.0",
            "--verbose-days",
        ])
        .expect("parse bench-all");
        assert_eq!(
            cmd_all,
            CliCommand::BenchAll(BenchSuiteArgs {
                budget_sec: 2.0,
                teams: None,
                threads: 0,
                maps: None,
                out: PathBuf::from(".bench/rust_full_results.json"),
                verbose_days: true,
                coverage_retries: 0,
            })
        );

        let cmd_play = parse_cli_args([
            "hexudon",
            "play",
            "--server",
            "vn",
            "--url",
            "https://hexudon.hairbui76.id.vn",
            "--token",
            "t",
            "--game-id",
            "g1",
            "--mode",
            "competitive",
        ])
        .expect("parse play vn");
        assert_eq!(
            cmd_play,
            CliCommand::Play(PlayArgs {
                server: ServerKind::Vn,
                auth: AuthArgs {
                    url: Some("https://hexudon.hairbui76.id.vn".to_string()),
                    token: Some("t".to_string()),
                    ..AuthArgs::default()
                },
                game_id: Some("g1".to_string()),
                question: None,
                mode: Some(MatchMode::Competitive),
                margin_sec: 3.0,
                budget_sec: 2.0,
                threads: 0,
                cluster_bind: None,
                verbose: false,
            })
        );

        let cmd_play_jp = parse_cli_args([
            "hexudon",
            "play",
            "--server=jp",
            "--url=http://127.0.0.1:8080",
            "--token=tok123",
            "--margin=2.5",
            "--budget=1.2",
            "--threads=4",
            "--cluster-bind=0.0.0.0:9737",
            "--verbose",
        ])
        .expect("parse play jp");
        assert_eq!(
            cmd_play_jp,
            CliCommand::Play(PlayArgs {
                server: ServerKind::Jp,
                auth: AuthArgs {
                    url: Some("http://127.0.0.1:8080".to_string()),
                    token: Some("tok123".to_string()),
                    ..AuthArgs::default()
                },
                game_id: None,
                question: None,
                mode: None,
                margin_sec: 2.5,
                budget_sec: 1.2,
                threads: 4,
                cluster_bind: Some("0.0.0.0:9737".to_string()),
                verbose: true,
            })
        );

        let cmd_worker_default = parse_cli_args([
            "hexudon",
            "worker",
            "--connect",
            "192.168.137.1:9737",
        ])
        .expect("parse worker default");
        assert_eq!(
            cmd_worker_default,
            CliCommand::Worker(WorkerArgs {
                connect: "192.168.137.1:9737".to_string(),
                threads: 0,
            })
        );

        let cmd_worker_threads = parse_cli_args([
            "hexudon",
            "worker",
            "--connect=127.0.0.1:9737",
            "--threads=8",
        ])
        .expect("parse worker threads");
        assert_eq!(
            cmd_worker_threads,
            CliCommand::Worker(WorkerArgs {
                connect: "127.0.0.1:9737".to_string(),
                threads: 8,
            })
        );
        assert!(parse_cli_args(["hexudon", "worker"]).is_err());

        let cmd_mock = parse_cli_args([
            "hexudon",
            "bench-mock",
            "--budget",
            "0.5",
            "--threads",
            "8",
            "--maps",
            "Q01",
            "--out",
            ".bench/custom_mock.json",
        ])
        .expect("parse bench-mock");
        assert_eq!(
            cmd_mock,
            CliCommand::BenchMock(BenchSuiteArgs {
                budget_sec: 0.5,
                teams: None,
                threads: 8,
                maps: Some("Q01".to_string()),
                out: PathBuf::from(".bench/custom_mock.json"),
                verbose_days: false,
                coverage_retries: 0,
            })
        );

        let cmd_vn = parse_cli_args([
            "hexudon", "bench-vn", "--maps", "Q2", "--coverage-retries", "50",
        ]).expect("parse bench-vn");
        assert_eq!(
            cmd_vn,
            CliCommand::BenchVn(BenchSuiteArgs {
                budget_sec: 2.0,
                teams: None,
                threads: 0,
                maps: Some("Q2".to_string()),
                out: PathBuf::from(".bench/vn_rust.json"),
                verbose_days: false,
                coverage_retries: 50,
            })
        );

        let cmd_jp = parse_cli_args([
            "hexudon",
            "bench-jp",
            "--teams",
            "6",
            "--budget",
            "1.5",
        ])
        .expect("parse bench-jp");
        assert_eq!(
            cmd_jp,
            CliCommand::BenchJp(BenchSuiteArgs {
                budget_sec: 1.5,
                teams: Some(6),
                threads: 0,
                maps: None,
                out: PathBuf::from(".bench/jp_rust.json"),
                verbose_days: false,
                coverage_retries: 0,
            })
        );

        assert_eq!(
            parse_cli_args(["hexudon", "--help"]).expect("parse --help"),
            CliCommand::Help
        );
        assert!(parse_cli_args(["hexudon", "play", "--server", "jp"]).is_err());
        assert!(parse_cli_args(["hexudon", "unknown-cmd"]).is_err());

        // VN play defaults: server=vn, question resolved later, account file override.
        match parse_cli_args(["hexudon", "play", "-q", "Q2", "--account", "x.txt"]).unwrap() {
            CliCommand::Play(p) => {
                assert_eq!(p.server, ServerKind::Vn);
                assert_eq!(p.question.as_deref(), Some("Q2"));
                assert_eq!(p.auth.account, Some(PathBuf::from("x.txt")));
                assert_eq!(p.mode, None);
            }
            other => panic!("unexpected {:?}", other),
        }
        assert!(matches!(parse_cli_args(["hexudon", "games"]).unwrap(), CliCommand::Games(_)));
        match parse_cli_args(["hexudon", "practice-all", "--maps", "Q3", "--no-reset", "--budget=1"]).unwrap() {
            CliCommand::PracticeAll(a) => {
                assert_eq!(a.maps.as_deref(), Some("Q3"));
                assert!(!a.reset);
                assert_eq!(a.budget_sec, 1.0);
            }
            other => panic!("unexpected {:?}", other),
        }
        match parse_cli_args(["hexudon", "selfplay", "--map", "Q01", "--clients=20", "--day-seconds=6"]).unwrap() {
            CliCommand::SelfPlay(s) => {
                assert_eq!(s.map, "Q01");
                assert_eq!(s.clients, 20);
                assert_eq!(s.budget_sec, 0.5);
                assert_eq!(s.threads, 1);
                assert_eq!(s.day_seconds, 6.0);
                assert_eq!(s.out, PathBuf::from(".bench/selfplay.json"));
            }
            other => panic!("unexpected {:?}", other),
        }
        assert_eq!(
            parse_live_finish_line("x\nVN match finished: days=10 chains=20 daily_sum=198 udons=640 mismatches=0\n"),
            Some((10, 20, 198, 640, 0, false))
        );
        assert_eq!(
            parse_live_finish_line("VN match finished: days=10 chains=20 daily_sum=198 udons=640 mismatches=0 score_verified=true"),
            Some((10, 20, 198, 640, 0, true))
        );
        match parse_cli_args(["hexudon", "diagnose", "--map", "semi_m4", "--teams=8"]).unwrap() {
            CliCommand::Diagnose(d) => {
                assert_eq!(d.map, "semi_m4");
                assert_eq!(d.teams, 8);
                assert_eq!(d.budget_sec, 2.0);
            }
            other => panic!("unexpected {:?}", other),
        }
    }

    #[test]
    fn parse_diagnose_accepts_from_day_and_state_in() {
        let cmd = parse_cli_args([
            "hexudon",
            "diagnose",
            "--map",
            "Q1",
            "--teams",
            "1",
            "--budget",
            "0.05",
            "--from-day",
            "6",
            "--to-day",
            "8",
            "--state-in",
            ".bench/diagnose_Q1.json",
        ])
        .expect("diagnose flags should parse");
        match cmd {
            CliCommand::Diagnose(d) => {
                assert_eq!(d.from_day, 6);
                assert_eq!(d.to_day, Some(8));
                assert_eq!(
                    d.state_in.as_deref(),
                    Some(std::path::Path::new(".bench/diagnose_Q1.json"))
                );
            }
            _ => panic!("expected Diagnose command"),
        }
    }

    #[test]
    fn test_parse_kv_account_file() {
        let kv = parse_kv("# c\nurl=https://x\nusername= u1 \npassword=\n\ngame_id=g=1\n");
        assert_eq!(kv.get("url").map(String::as_str), Some("https://x"));
        assert_eq!(kv.get("username").map(String::as_str), Some("u1"));
        assert!(!kv.contains_key("password"));
        assert_eq!(kv.get("game_id").map(String::as_str), Some("g=1"));
    }

    #[test]
    fn compare_selfplay_pair_resolves_complete_tie_and_rejects_missing_timing() {
        let base_ok = parse_json(
            r#"{"distinct_types":25,"cumulative_daily_types":149,"total_servings":159,"cumulative_response_time":12.9864948}"#,
        )
        .unwrap();
        let cand_ok = parse_json(
            r#"{"distinct_types":25,"cumulative_daily_types":149,"total_servings":159,"cumulative_response_time":12.967943}"#,
        )
        .unwrap();
        let base_null = parse_json(
            r#"{"distinct_types":25,"cumulative_daily_types":149,"total_servings":159,"cumulative_response_time":null}"#,
        )
        .unwrap();
        let cand_null = parse_json(
            r#"{"distinct_types":25,"cumulative_daily_types":149,"total_servings":159,"cumulative_response_time":null}"#,
        )
        .unwrap();

        assert_eq!(
            compare_selfplay_pair(&base_ok, &cand_ok),
            Some(("win", "cumulative_response_time"))
        );
        assert_eq!(
            compare_selfplay_pair(&cand_ok, &base_ok),
            Some(("loss", "cumulative_response_time"))
        );
        assert_eq!(
            compare_selfplay_pair(&cand_ok, &cand_ok),
            Some(("tie", "cumulative_response_time"))
        );
        assert_eq!(compare_selfplay_pair(&base_null, &cand_ok), None);
        assert_eq!(compare_selfplay_pair(&base_ok, &cand_null), None);
        assert_eq!(compare_selfplay_pair(&base_null, &cand_null), None);
    }
}
