use hexudon_v2::grid::{BitMask256, GridInfo};
use hexudon_v2::json::{parse_json, to_json_string, JsonVal};
use hexudon_v2::sim::{simulate_day_trace, TrafficTracker};
use hexudon_v2::wire::{decode_wire_plan, parse_match_config, MatchConfig};
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions, TryLockError};
use std::path::Path;
use std::process::{self, Command};
use std::time::Instant;

const USAGE: &str = "Usage:
  hexudon-check replay <solo-config.json> <replay.json> [--actions-key <field>]
  hexudon-check timed [--wait] <lock-file> -- <program> [arguments...]";

fn read_json(path: &Path) -> Result<JsonVal, String> {
    let input = fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    parse_json(input.trim_start_matches('\u{feff}'))
        .map_err(|err| format!("{}: {err}", path.display()))
}

fn integer(value: &JsonVal) -> Option<i32> {
    let n = value.as_f64()?;
    if n.fract() == 0.0 && (i32::MIN as f64..=i32::MAX as f64).contains(&n) {
        Some(n as i32)
    } else {
        None
    }
}

fn int_array(value: &JsonVal) -> Option<Vec<i32>> {
    value.as_arr()?.iter().map(integer).collect()
}

fn verify_number(record: &JsonVal, key: &str, actual: i32) -> Result<(), String> {
    if let Some(expected) = record.get(key) {
        if integer(expected) != Some(actual) {
            return Err(format!("{key} disagrees with strict replay ({actual})"));
        }
    }
    Ok(())
}

fn verify_array(record: &JsonVal, key: &str, actual: &[i32]) -> Result<(), String> {
    if let Some(expected) = record.get(key) {
        if int_array(expected).as_deref() != Some(actual) {
            return Err(format!("{key} disagrees with strict replay ({actual:?})"));
        }
    }
    Ok(())
}

fn verify_valid(record: &JsonVal, key: &str) -> Result<(), String> {
    if record.get(key).is_some_and(|v| v.as_bool() != Some(true)) {
        return Err(format!("{key} disagrees with strict replay"));
    }
    Ok(())
}

fn number(value: i32) -> JsonVal {
    JsonVal::Num(f64::from(value))
}

fn numbers(values: &[i32]) -> JsonVal {
    JsonVal::Arr(values.iter().copied().map(number).collect())
}

fn replay(
    config: &MatchConfig,
    witness: &JsonVal,
    actions_key: Option<&str>,
) -> Result<JsonVal, String> {
    if config.players != 1 {
        return Err("replay requires a solo config (players=1) to reconstruct traffic".into());
    }
    let roles = witness
        .get("roles")
        .and_then(int_array)
        .ok_or_else(|| "replay requires an integer roles array".to_string())?;
    if roles.len() != config.num_agents || roles.iter().any(|&k| k != 0 && k != 1) {
        return Err("replay roles must contain one patrol/tanker value (0/1) per vehicle".into());
    }
    let days = witness
        .get(actions_key.unwrap_or("days"))
        .and_then(JsonVal::as_arr)
        .filter(|days| !days.is_empty() && days.len() <= config.day_steps.len())
        .ok_or_else(|| {
            "replay must contain a nonempty consecutive prefix of the match".to_string()
        })?;

    let mut traffic = TrafficTracker::new(config.busy, config.jammed);
    let mut cells = config.agent_starts.clone();
    let mut fuels = vec![config.fuel_limit; config.num_agents];
    let mut match_types = BitMask256::default();
    let mut daily_types = Vec::with_capacity(days.len());
    let mut daily_servings = Vec::with_capacity(days.len());
    let mut day_results = Vec::with_capacity(days.len());

    for (index, record) in days.iter().enumerate() {
        let day = index + 1;
        let steps = config.day_steps[index];
        let result = (|| {
            if actions_key.is_none() && record.get("day").and_then(integer) != Some(day as i32) {
                return Err("record has the wrong day number".into());
            }
            verify_number(record, "day_steps", steps)?;
            verify_array(record, "start_cells", &cells)?;
            verify_array(record, "start_fuels", &fuels)?;
            let actions = if actions_key.is_some() {
                Some(record)
            } else {
                record.get("accepted_actions")
            };
            let wire = actions
                .and_then(JsonVal::as_arr)
                .and_then(|agents| agents.iter().map(int_array).collect::<Option<Vec<_>>>())
                .ok_or_else(|| "missing or malformed accepted_actions".to_string())?;
            if wire
                .iter()
                .any(|actions| actions.iter().any(|&action| action < -steps))
            {
                return Err("wait action exceeds the day length".into());
            }
            let roads = traffic.compute_road_state(day, config.num_cells, &config.is_road, 1);
            let grid = GridInfo::new(config.width, config.height, &config.terrain, &roads);
            let plan = decode_wire_plan(&grid, &cells, &wire)?;
            let trace = simulate_day_trace(
                &grid,
                steps,
                config.fuel_limit,
                config.num_spots,
                config.num_agents,
                &config.cell_spot,
                &config.spot_chain,
                &config.spot_stock,
                &roles,
                &cells,
                &fuels,
                None,
                &plan,
                true,
            );
            if !trace.valid {
                return Err(format!(
                    "strict simulator rejected the plan (code {})",
                    trace.error_code
                ));
            }
            let end_cells = &trace.end_cells[..config.num_agents];
            let end_fuels = &trace.end_fuels[..config.num_agents];
            let busy = roads.iter().filter(|&&state| state == 1).count() as i32;
            let jammed = roads.iter().filter(|&&state| state == 2).count() as i32;
            for (key, actual) in [
                ("error_code", 0),
                ("chains", trace.daily_chains),
                ("udons", trace.udons),
                ("busy_roads", busy),
                ("jammed_roads", jammed),
            ] {
                verify_number(record, key, actual)?;
            }
            verify_valid(record, "valid")?;
            verify_array(record, "end_cells", end_cells)?;
            verify_array(record, "end_fuels", end_fuels)?;
            cells.copy_from_slice(end_cells);
            fuels.copy_from_slice(end_fuels);
            traffic.record_stays(day, &trace.stays, &config.is_road);
            match_types.bitor_assign(&trace.daily_chain_mask);
            daily_types.push(trace.daily_chains);
            daily_servings.push(trace.udons);
            Ok(JsonVal::Obj(vec![
                ("day".into(), number(day as i32)),
                ("chains".into(), number(trace.daily_chains)),
                ("udons".into(), number(trace.udons)),
                ("busy_roads".into(), number(busy)),
                ("jammed_roads".into(), number(jammed)),
                ("end_cells".into(), numbers(end_cells)),
                ("end_fuels".into(), numbers(end_fuels)),
            ]))
        })();
        day_results.push(result.map_err(|err: String| format!("day {day}: {err}"))?);
    }

    let type_sum = daily_types.iter().sum();
    let servings = daily_servings.iter().sum();
    for (key, actual) in [
        ("valid_days", days.len() as i32),
        ("error_days", 0),
        ("sum_daily_chains", type_sum),
        ("final_day_unique_chains", *daily_types.last().unwrap()),
        ("total_udons", servings),
    ] {
        verify_number(witness, key, actual)?;
    }
    verify_valid(witness, "strict_valid")?;
    verify_array(witness, "per_day_chains", &daily_types)?;
    verify_array(witness, "per_day_udons", &daily_servings)?;
    Ok(JsonVal::Obj(vec![
        ("strict_valid".into(), JsonVal::Bool(true)),
        (
            "complete_match".into(),
            JsonVal::Bool(days.len() == config.day_steps.len()),
        ),
        (
            "distinct_match_types".into(),
            number(match_types.popcount()),
        ),
        ("sum_daily_chains".into(), number(type_sum)),
        ("total_udons".into(), number(servings)),
        ("days".into(), JsonVal::Arr(day_results)),
    ]))
}

fn run(args: &[OsString]) -> Result<i32, String> {
    match args {
        [command] if command == "--help" || command == "-h" => {
            println!("{USAGE}");
            Ok(0)
        }
        [command, config_path, replay_path, options @ ..] if command == "replay" => {
            let actions_key = match options {
                [] => None,
                [flag, key] if flag == "--actions-key" => {
                    Some(key.to_str().ok_or("invalid --actions-key value")?)
                }
                _ => return Err(USAGE.into()),
            };
            let config = parse_match_config(&read_json(Path::new(config_path))?)?;
            let witness = read_json(Path::new(replay_path))?;
            println!(
                "{}",
                to_json_string(&replay(&config, &witness, actions_key)?)
            );
            Ok(0)
        }
        [command, args @ ..] if command == "timed" => {
            let (wait, args) = match args {
                [flag, rest @ ..] if flag == "--wait" => (true, rest),
                _ => (false, args),
            };
            let [lock_path, separator, program, rest @ ..] = args else {
                return Err(USAGE.into());
            };
            if separator != "--" {
                return Err(USAGE.into());
            }
            let path = Path::new(lock_path);
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .map_err(|err| format!("{}: {err}", path.display()))?;
            let started = Instant::now();
            if wait {
                eprintln!("Waiting for benchmark lock {}", path.display());
                lock.lock()
                    .map_err(|err| format!("{}: {err}", path.display()))?;
            } else {
                match lock.try_lock() {
                    Ok(()) => {}
                    Err(TryLockError::WouldBlock) => {
                        eprintln!("Benchmark pending: {} is in use", path.display());
                        return Ok(75);
                    }
                    Err(TryLockError::Error(err)) => {
                        return Err(format!("{}: {err}", path.display()));
                    }
                }
            }
            eprintln!(
                "Acquired benchmark lock after {:.2}s",
                started.elapsed().as_secs_f64()
            );
            let mut child = Command::new(program);
            child.args(rest);
            for (name, _) in env::vars_os() {
                if name
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .starts_with("HEXUDON_")
                {
                    child.env_remove(name);
                }
            }
            let status = child.status();
            drop(lock);
            status
                .map(|status| status.code().unwrap_or(1))
                .map_err(|err| format!("could not run {}: {err}", program.to_string_lossy()))
        }
        _ => Err(USAGE.into()),
    }
}

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match run(&args) {
        Ok(code) => process::exit(code),
        Err(err) => {
            eprintln!("{err}");
            process::exit(1);
        }
    }
}
