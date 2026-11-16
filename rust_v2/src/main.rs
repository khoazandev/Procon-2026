use std::collections::HashMap;
use std::path::{Path, PathBuf};

use hexudon_v2::arena::{
    bench_jp_official, bench_vn_mock_contest, bench_vn_practice, resolve_threads,
    write_bench_results_with_budget, MapBenchRow,
};
use hexudon_v2::http_client::{
    run_live_match_with_cluster, vn_game_status, vn_list_games, vn_pick_game, vn_practice_reset,
    JpServerClient, MatchMode, MatchServerApi, VnServerClient,
};
use hexudon_v2::json::{parse_json, JsonVal};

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
}

#[derive(Clone, Debug, PartialEq)]
pub enum CliCommand {
    Help,
    Version,
    Play(PlayArgs),
    Games(AuthArgs),
    PracticeAll(PracticeAllArgs),
    Serve(ServeArgs),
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
) -> Result<Option<BenchSuiteArgs>, String> {
    let mut budget_sec = 2.0f64;
    let mut teams = default_teams;
    let mut threads = 0usize;
    let mut maps: Option<String> = None;
    let mut out = PathBuf::from(default_out);
    let mut verbose_days = false;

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
        "worker" => parse_worker_args(rest),
        "bench-mock" => match parse_bench_args(rest, ".bench/mock_contest.json", None, false)? {
            Some(b) => Ok(CliCommand::BenchMock(b)),
            None => Ok(CliCommand::Help),
        },
        "bench-vn" => match parse_bench_args(rest, ".bench/vn_rust.json", None, false)? {
            Some(b) => Ok(CliCommand::BenchVn(b)),
            None => Ok(CliCommand::Help),
        },
        "bench-jp" => match parse_bench_args(rest, ".bench/jp_rust.json", Some(10), true)? {
            Some(b) => Ok(CliCommand::BenchJp(b)),
            None => Ok(CliCommand::Help),
        },
        "bench-all" => match parse_bench_args(rest, ".bench/rust_full_results.json", None, true)? {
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

WORKER OPTIONS:
  hexudon worker --connect <IP:PORT> [--threads 0]

BENCHMARK OPTIONS:
  hexudon bench-mock [--budget 2.0] [--threads 0] [--maps <SUBSTR>] [--out .bench/mock_contest.json] [--verbose-days]
  hexudon bench-vn   [--budget 2.0] [--threads 0] [--maps <SUBSTR>] [--out .bench/vn_rust.json] [--verbose-days]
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
    println!(
        "{} match finished: days={} chains={} daily_sum={} udons={} mismatches={}",
        tag,
        rep.days_completed,
        rep.unique_chains,
        rep.daily_chains_sum,
        rep.total_udons,
        rep.mismatches.len()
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
    let (_, d) = detail.first()?;
    let num = |k: &str| d.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    Some((num("distinct_types"), num("cumulative_daily_types"), num("total_servings")))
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
                let ours = (rep.unique_chains as i64, rep.daily_chains_sum as i64, rep.total_udons as i64);
                (g.name.clone(), Some(ours), server_score(&mut client), top1.get(&g.game_id).copied())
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
            let rows = bench_vn_practice(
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
            })
        );

        let cmd_vn = parse_cli_args(["hexudon", "bench-vn", "--maps", "Q2"]).expect("parse bench-vn");
        assert_eq!(
            cmd_vn,
            CliCommand::BenchVn(BenchSuiteArgs {
                budget_sec: 2.0,
                teams: None,
                threads: 0,
                maps: Some("Q2".to_string()),
                out: PathBuf::from(".bench/vn_rust.json"),
                verbose_days: false,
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
    }

    #[test]
    fn test_parse_kv_account_file() {
        let kv = parse_kv("# c\nurl=https://x\nusername= u1 \npassword=\n\ngame_id=g=1\n");
        assert_eq!(kv.get("url").map(String::as_str), Some("https://x"));
        assert_eq!(kv.get("username").map(String::as_str), Some("u1"));
        assert!(!kv.contains_key("password"));
        assert_eq!(kv.get("game_id").map(String::as_str), Some("g=1"));
    }
}
