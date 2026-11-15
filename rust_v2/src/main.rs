use std::path::{Path, PathBuf};

use hexudon_v2::arena::{
    bench_jp_official, bench_vn_mock_contest, bench_vn_practice, resolve_threads,
    write_bench_results_with_budget, MapBenchRow,
};
use hexudon_v2::http_client::{
    run_live_match_with_cluster, JpServerClient, MatchMode, VnServerClient,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerKind {
    Jp,
    Vn,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayArgs {
    pub server: ServerKind,
    pub url: String,
    pub token: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub game_id: Option<String>,
    pub mode: MatchMode,
    pub margin_sec: f64,
    pub budget_sec: f64,
    pub threads: usize,
    pub cluster_bind: Option<String>,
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

fn parse_play_args(tokens: &[String]) -> Result<CliCommand, String> {
    let mut server: Option<ServerKind> = None;
    let mut url: Option<String> = None;
    let mut token: Option<String> = None;
    let mut username: Option<String> = None;
    let mut password: Option<String> = None;
    let mut game_id: Option<String> = None;
    let mut mode = MatchMode::Live;
    let mut margin_sec = 3.0f64;
    let mut budget_sec = 2.0f64;
    let mut threads = 0usize;
    let mut cluster_bind: Option<String> = None;
    let mut verbose = false;

    let mut i = 0usize;
    while i < tokens.len() {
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
            "--url" => {
                url = Some(next_val(tokens, &mut i, "--url")?.to_string());
            }
            "--token" => {
                token = Some(next_val(tokens, &mut i, "--token")?.to_string());
            }
            "--username" => {
                username = Some(next_val(tokens, &mut i, "--username")?.to_string());
            }
            "--password" => {
                password = Some(next_val(tokens, &mut i, "--password")?.to_string());
            }
            "--game-id" => {
                game_id = Some(next_val(tokens, &mut i, "--game-id")?.to_string());
            }
            "--mode" => {
                let mv = next_val(tokens, &mut i, "--mode")?;
                if mv.eq_ignore_ascii_case("live") {
                    mode = MatchMode::Live;
                } else if mv.eq_ignore_ascii_case("practice") {
                    mode = MatchMode::Practice;
                } else if mv.eq_ignore_ascii_case("competitive") {
                    mode = MatchMode::Competitive;
                } else {
                    return Err(format!(
                        "invalid --mode '{}' (expected 'live', 'practice', or 'competitive')",
                        mv
                    ));
                }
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

    let srv = server.ok_or_else(|| "missing required flag '--server jp|vn'".to_string())?;
    let u = url.ok_or_else(|| "missing required flag '--url <URL>'".to_string())?;
    if srv == ServerKind::Vn && game_id.as_deref().unwrap_or("").is_empty() {
        return Err("missing required flag '--game-id <ID>' for '--server vn'".to_string());
    }

    Ok(CliCommand::Play(PlayArgs {
        server: srv,
        url: u,
        token,
        username,
        password,
        game_id,
        mode,
        margin_sec,
        budget_sec,
        threads,
        cluster_bind,
        verbose,
    }))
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
  worker       Run PC 2 Core i5 LAN Cluster Worker & Day d+1 Oracle (zero HTTP calls)
  bench-mock   Run 20-team parallel shared-traffic arena on VN Mock Contest maps (8 maps)
  bench-vn     Run solo VN Practice benchmark against captured VN leaderboard (5 maps: Q1..Q5)
  bench-jp     Run multi-team arena on Official JP Tournament maps (18 maps)
  bench-all    Run all three offline suites (VN Mock + VN Practice + JP Official = 31 maps)

PLAY OPTIONS:
  hexudon play --server jp|vn --url <URL> [--token <TOK>] [--username <U> --password <P>]
               [--game-id <ID>] [--mode live|practice|competitive] [--margin 3.0]
               [--budget 2.0] [--threads 0] [--cluster-bind <IP:PORT>] [--verbose]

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

fn run_play(args: PlayArgs) -> Result<(), String> {
    let threads = resolve_threads(args.threads);
    let commander = if let Some(ref bind_addr) = args.cluster_bind {
        Some(hexudon_v2::cluster::ClusterCommander::bind(bind_addr)?)
    } else {
        None
    };
    match args.server {
        ServerKind::Jp => {
            let token = args
                .token
                .or_else(|| std::env::var("HEXUDON_TOKEN").ok().filter(|s| !s.is_empty()))
                .ok_or_else(|| {
                    "missing token for JP server (pass --token <TOK> or set HEXUDON_TOKEN)"
                        .to_string()
                })?;
            let mut client = JpServerClient::new(&args.url, &token, 100);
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
            println!(
                "JP match finished: days={} chains={} daily_sum={} udons={} mismatches={}",
                rep.days_completed,
                rep.unique_chains,
                rep.daily_chains_sum,
                rep.total_udons,
                rep.mismatches.len()
            );
            Ok(())
        }
        ServerKind::Vn => {
            let game_id = args
                .game_id
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing --game-id for VN server".to_string())?;
            let token = if let Some(tok) = args.token.filter(|s| !s.is_empty()) {
                tok
            } else if let (Some(u), Some(p)) = (
                args.username
                    .or_else(|| std::env::var("HEXUDON_USER").ok().filter(|s| !s.is_empty())),
                args.password
                    .or_else(|| std::env::var("HEXUDON_PASS").ok().filter(|s| !s.is_empty())),
            ) {
                VnServerClient::login_vn(&args.url, &u, &p)
                    .map_err(|e| format!("VN signin failed: {}", e))?
            } else if let Ok(env_tok) = std::env::var("HEXUDON_TOKEN") {
                if env_tok.trim().is_empty() {
                    return Err("HEXUDON_TOKEN is empty".to_string());
                }
                env_tok
            } else {
                return Err(
                    "missing VN credentials (pass --token <TOK> or --username <U> --password <P>)"
                        .to_string(),
                );
            };

            let mut client = VnServerClient::new(&args.url, &token, &game_id, args.mode, 120);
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
            println!(
                "VN match finished: days={} chains={} daily_sum={} udons={} mismatches={}",
                rep.days_completed,
                rep.unique_chains,
                rep.daily_chains_sum,
                rep.total_udons,
                rep.mismatches.len()
            );
            Ok(())
        }
    }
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
                url: "https://hexudon.hairbui76.id.vn".to_string(),
                token: Some("t".to_string()),
                username: None,
                password: None,
                game_id: Some("g1".to_string()),
                mode: MatchMode::Competitive,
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
                url: "http://127.0.0.1:8080".to_string(),
                token: Some("tok123".to_string()),
                username: None,
                password: None,
                game_id: None,
                mode: MatchMode::Live,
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
        assert!(parse_cli_args(["hexudon", "play", "--server", "vn", "--url", "http://x"]).is_err());
        assert!(parse_cli_args(["hexudon", "unknown-cmd"]).is_err());
    }
}
