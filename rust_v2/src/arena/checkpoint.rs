use super::*;

pub(super) const CHECKPOINT_SCHEMA_VERSION: i32 = 1;
pub(super) const SOLO_SEED_POLICY: &str = "vn_solo_v0";

pub(super) fn compute_map_hash(cfg: &MatchConfig) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(cfg.width as u64);
    mix(cfg.height as u64);
    mix(cfg.players as u64);
    mix(cfg.fuel_limit as u64);
    mix(cfg.busy.to_bits());
    mix(cfg.jammed.to_bits());
    for &t in &cfg.terrain {
        mix(t as u64);
    }
    for &a in &cfg.agent_starts {
        mix(a as u64);
    }
    for &ds in &cfg.day_steps {
        mix(ds as u64);
    }
    for sp in &cfg.spots {
        mix(sp.pos as u64);
        mix(sp.brand as u64);
        mix(sp.stocks as u64);
    }
    format!("0x{:016x}", h)
}

pub(super) fn encode_mask_hex(m: &BitMask256) -> JsonVal {
    JsonVal::Arr(
        m.w.iter()
            .map(|&w| JsonVal::Str(format!("0x{:016x}", w)))
            .collect(),
    )
}

pub(super) fn decode_mask_hex(v: &JsonVal) -> Result<BitMask256, String> {
    let arr = v
        .as_arr()
        .ok_or_else(|| "match_mask must be a 4-element hex array".to_string())?;
    if arr.len() != 4 {
        return Err(format!("match_mask length {} != 4", arr.len()));
    }
    let mut out = BitMask256::default();
    for (i, item) in arr.iter().enumerate() {
        let s = item
            .as_str()
            .ok_or_else(|| format!("match_mask[{}] must be a hex string", i))?;
        let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
        out.w[i] = u64::from_str_radix(hex, 16)
            .map_err(|e| format!("invalid hex in match_mask[{}] '{}': {}", i, s, e))?;
    }
    Ok(out)
}

pub(super) fn arena_day_seed(day: usize, variant: u64) -> u64 {
    2026u64.wrapping_add((day as u64 - 1).wrapping_mul(97))
        ^ variant.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dump_arena_state(
    dir: &Path,
    map: &str,
    cfg: &MatchConfig,
    day: usize,
    team: &TeamRuntimeState,
    roles: &[i32],
    roads: &[i32],
    prev_stays: Option<&[i32]>,
    hex_chains: i32,
    shadow_chains: i32,
) -> std::io::Result<std::path::PathBuf> {
    let numbers = |v: &[i32]| JsonVal::Arr(v.iter().map(|&x| JsonVal::Num(x as f64)).collect());
    let state = JsonVal::Obj(vec![
        ("version".into(), JsonVal::Num(1.0)),
        ("map".into(), JsonVal::Str(map.into())),
        ("config".into(), akashi::map_config_json(cfg)),
        ("day".into(), JsonVal::Num(day as f64)),
        ("cells".into(), numbers(&team.agent_cells)),
        ("fuels".into(), numbers(&team.agent_fuels)),
        ("roles".into(), numbers(roles)),
        ("road_state".into(), numbers(roads)),
        ("prev_stays".into(), prev_stays.map_or(JsonVal::Null, numbers)),
        ("match_mask".into(), encode_mask_hex(&team.match_chains)),
        ("spot_stocks".into(), numbers(&cfg.spot_stock)),
        ("hex_chains".into(), JsonVal::Num(hex_chains as f64)),
        ("shadow_chains".into(), JsonVal::Num(shadow_chains as f64)),
    ]);
    fs::create_dir_all(dir)?;
    let stem: String = map.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let path = dir.join(format!("{stem}-d{day}-{stamp}-{}.json", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&path)?;
    writeln!(file, "{}", to_json_string(&state))?;
    Ok(path)
}

pub fn solve_saved_state(path: &Path, budget_sec: f64, threads: usize, seeds: usize) -> Result<(), String> {
    let raw = fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let doc = parse_json(&raw)?;
    let field = |name: &str| doc.get(name).ok_or_else(|| format!("missing state field '{name}'"));
    if field("version")?.as_f64() != Some(1.0) {
        return Err("unsupported arena state version".into());
    }
    let cfg = parse_match_config(field("config")?)?;
    let day = field("day")?.as_f64()
        .filter(|&d| d.fract() == 0.0 && (1.0..=cfg.day_steps.len() as f64).contains(&d))
        .ok_or_else(|| "day outside configured schedule".to_string())? as i32;
    let read = |name, len, max| -> Result<Vec<i32>, String> {
        let values = field(name)?.as_arr().ok_or_else(|| format!("{name} must be an array"))?;
        if values.len() != len {
            return Err(format!("{name} length {} != {len}", values.len()));
        }
        values.iter().enumerate().map(|(i, v)| {
            v.as_f64().filter(|&x| x.fract() == 0.0 && (0.0..=f64::from(max)).contains(&x))
                .map(|x| x as i32).ok_or_else(|| format!("invalid {name}[{i}]"))
        }).collect()
    };
    let cells = read("cells", cfg.num_agents, cfg.num_cells as i32 - 1)?;
    if cells.iter().any(|&cell| cfg.terrain[cell as usize] == 2) {
        return Err("agent start on a pond".into());
    }
    let fuels = read("fuels", cfg.num_agents, cfg.fuel_limit)?;
    let roles = read("roles", cfg.num_agents, 1)?;
    let roads = read("road_state", cfg.num_cells, 2)?;
    let stocks = read("spot_stocks", cfg.num_spots, i32::MAX)?;
    let prev_stays = if field("prev_stays")?.is_null() {
        None
    } else {
        Some(read("prev_stays", cfg.num_cells, i32::MAX)?)
    };
    let collected = decode_mask_hex(field("match_mask")?)?;
    let shadow = field("shadow_chains")?.as_i32().ok_or("invalid shadow_chains")?;
    let map = field("map")?.as_str().ok_or("invalid map")?;
    let threads = resolve_threads(threads);
    // Bench-only: HEXUDON_BENCH_LIVE_ES=1 or HEXUDON_SOLVE_STATE_LIVE_ES=1 uses the Live/Competitive early stop.
    let live_es = bench_live_es_enabled()
        || std::env::var_os("HEXUDON_SOLVE_STATE_LIVE_ES").as_deref()
            == Some(std::ffi::OsStr::new("1"));
    for variant in 0..seeds {
        let seed = arena_day_seed(day as usize, variant as u64);
        let t0 = std::time::Instant::now();
        let result = solve_day_matheuristic(
            &cfg, &roads, prev_stays.as_deref(), &stocks, &collected, &roles, &cells, &fuels,
            day, budget_sec * 1_000.0, seed, threads,
            MatheuristicOptions { enable_early_stop: live_es, ..MatheuristicOptions::default() },
        );
        println!(
            "[solve-state] map={map} day={day} seed={seed} daily_chains={} udons={} ms={:.0} canonical_score={} shadow_chains={shadow}",
            result.daily_chains, result.udons, t0.elapsed().as_secs_f64() * 1000.0, result.canonical_score,
        );
    }
    Ok(())
}

pub(super) fn extract_solo_spot_tours(
    eff_cfg: &MatchConfig,
    t0_trace: &SimTraceResult,
) -> Option<Vec<Vec<i32>>> {
    let target = eff_cfg.num_chains as i32;
    if eff_cfg.players == 1 && t0_trace.valid && t0_trace.daily_chains >= target - 2 {
        let na = eff_cfg.num_agents;
        let mut tours = vec![Vec::new(); na];
        let mut seen = [BitMask256::default(); crate::grid::MAX_AGENTS];
        for cells in t0_trace.trace_cells.iter().skip(1) {
            for a in 0..na {
                let spot = eff_cfg.cell_spot[cells[a] as usize];
                if spot >= 0 && t0_trace.agent_collected_spots[a].get(spot) && !seen[a].get(spot) {
                    seen[a].set(spot);
                    tours[a].push(spot);
                }
            }
        }
        Some(tours)
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SoloDayCheckpoint {
    pub(super) version: i32,
    pub(super) map_hash: String,
    pub(super) day: usize,
    pub(super) seed_policy: String,
    pub(super) roles: Vec<i32>,
    pub(super) positions: Vec<i32>,
    pub(super) fuels: Vec<i32>,
    pub(super) match_mask: BitMask256,
    pub(super) accum_daily_chains: i32,
    pub(super) accum_udons: i32,
    pub(super) invalid_days: i32,
    pub(super) prev_spot_tours: Option<Vec<Vec<i32>>>,
    pub(super) preceding_stays: Vec<(usize, Vec<i32>)>,
    pub(super) recorded_road_state: Vec<i32>,
}

impl SoloDayCheckpoint {
    pub(super) fn capture(
        eff_cfg: &MatchConfig,
        map_hash: &str,
        day: usize,
        roles: &[i32],
        tracker: &TrafficTracker,
        team: &TeamRuntimeState,
        invalid_days: i32,
        spot_tours: Option<&[Vec<i32>]>,
        road_state: &[i32],
    ) -> Self {
        let mut preceding_stays = Vec::new();
        for k in [day.saturating_sub(2), day.saturating_sub(1)] {
            if k >= 1 && preceding_stays.iter().all(|&(ek, _)| ek != k) {
                let row = tracker
                    .daily_stops
                    .get(k)
                    .cloned()
                    .unwrap_or_else(|| vec![0i32; eff_cfg.num_cells]);
                preceding_stays.push((k, row));
            }
        }
        Self {
            version: CHECKPOINT_SCHEMA_VERSION,
            map_hash: map_hash.to_string(),
            day,
            seed_policy: SOLO_SEED_POLICY.to_string(),
            roles: roles.to_vec(),
            positions: team.agent_cells.clone(),
            fuels: team.agent_fuels.clone(),
            match_mask: team.match_chains,
            accum_daily_chains: team.daily_sum,
            accum_udons: team.udons,
            invalid_days,
            prev_spot_tours: spot_tours.map(|s| s.to_vec()),
            preceding_stays,
            recorded_road_state: road_state.to_vec(),
        }
    }

    pub(super) fn to_json(&self) -> JsonVal {
        let tours_val = match &self.prev_spot_tours {
            Some(tours) => JsonVal::Arr(
                tours
                    .iter()
                    .map(|t| JsonVal::Arr(t.iter().map(|&s| JsonVal::Num(s as f64)).collect()))
                    .collect(),
            ),
            None => JsonVal::Null,
        };
        let stays_val = JsonVal::Arr(
            self.preceding_stays
                .iter()
                .map(|(d, row)| {
                    JsonVal::Obj(vec![
                        ("day".to_string(), JsonVal::Num(*d as f64)),
                        (
                            "stays".to_string(),
                            JsonVal::Arr(row.iter().map(|&x| JsonVal::Num(x as f64)).collect()),
                        ),
                    ])
                })
                .collect(),
        );
        JsonVal::Obj(vec![
            ("version".to_string(), JsonVal::Num(self.version as f64)),
            ("map_hash".to_string(), JsonVal::Str(self.map_hash.clone())),
            ("day".to_string(), JsonVal::Num(self.day as f64)),
            ("seed_policy".to_string(), JsonVal::Str(self.seed_policy.clone())),
            (
                "roles".to_string(),
                JsonVal::Arr(self.roles.iter().map(|&r| JsonVal::Num(r as f64)).collect()),
            ),
            (
                "positions".to_string(),
                JsonVal::Arr(self.positions.iter().map(|&c| JsonVal::Num(c as f64)).collect()),
            ),
            (
                "fuels".to_string(),
                JsonVal::Arr(self.fuels.iter().map(|&f| JsonVal::Num(f as f64)).collect()),
            ),
            ("match_mask".to_string(), encode_mask_hex(&self.match_mask)),
            ("accum_daily_chains".to_string(), JsonVal::Num(self.accum_daily_chains as f64)),
            ("accum_udons".to_string(), JsonVal::Num(self.accum_udons as f64)),
            ("invalid_days".to_string(), JsonVal::Num(self.invalid_days as f64)),
            ("prev_spot_tours".to_string(), tours_val),
            ("preceding_stays".to_string(), stays_val),
            (
                "recorded_road_state".to_string(),
                JsonVal::Arr(
                    self.recorded_road_state
                        .iter()
                        .map(|&s| JsonVal::Num(s as f64))
                        .collect(),
                ),
            ),
        ])
    }

    pub(super) fn parse_i32_vec(v: Option<&JsonVal>, name: &str) -> Result<Vec<i32>, String> {
        let arr = v
            .and_then(|x| x.as_arr())
            .ok_or_else(|| format!("missing or invalid array '{}'", name))?;
        arr.iter()
            .enumerate()
            .map(|(i, x)| {
                x.as_i32()
                    .ok_or_else(|| format!("invalid integer at {}[{}]", name, i))
            })
            .collect()
    }

    pub(super) fn from_json(v: &JsonVal) -> Result<Self, String> {
        let version = v
            .get("version")
            .and_then(|x| x.as_i32())
            .ok_or_else(|| "missing checkpoint version".to_string())?;
        let map_hash = v
            .get("map_hash")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "missing checkpoint map_hash".to_string())?
            .to_string();
        let day = v
            .get("day")
            .and_then(|x| x.as_i32())
            .filter(|&d| d >= 1)
            .ok_or_else(|| "missing or invalid checkpoint day".to_string())?
            as usize;
        let seed_policy = v
            .get("seed_policy")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "missing checkpoint seed_policy".to_string())?
            .to_string();
        let roles = Self::parse_i32_vec(v.get("roles"), "roles")?;
        let positions = Self::parse_i32_vec(v.get("positions"), "positions")?;
        let fuels = Self::parse_i32_vec(v.get("fuels"), "fuels")?;
        let match_mask = decode_mask_hex(
            v.get("match_mask")
                .ok_or_else(|| "missing checkpoint match_mask".to_string())?,
        )?;
        let accum_daily_chains = v
            .get("accum_daily_chains")
            .and_then(|x| x.as_i32())
            .ok_or_else(|| "missing accum_daily_chains".to_string())?;
        let accum_udons = v
            .get("accum_udons")
            .and_then(|x| x.as_i32())
            .ok_or_else(|| "missing accum_udons".to_string())?;
        let invalid_days = v
            .get("invalid_days")
            .and_then(|x| x.as_i32())
            .ok_or_else(|| "missing invalid_days".to_string())?;
        let prev_spot_tours = match v.get("prev_spot_tours") {
            None | Some(JsonVal::Null) => None,
            Some(tv) => {
                let outer = tv
                    .as_arr()
                    .ok_or_else(|| "prev_spot_tours must be null or array".to_string())?;
                let mut tours = Vec::with_capacity(outer.len());
                for (ai, inner) in outer.iter().enumerate() {
                    tours.push(Self::parse_i32_vec(
                        Some(inner),
                        &format!("prev_spot_tours[{}]", ai),
                    )?);
                }
                Some(tours)
            }
        };
        let ps_arr = v
            .get("preceding_stays")
            .and_then(|x| x.as_arr())
            .ok_or_else(|| "missing preceding_stays".to_string())?;
        let mut preceding_stays = Vec::with_capacity(ps_arr.len());
        for (idx, item) in ps_arr.iter().enumerate() {
            let sd = item
                .get("day")
                .and_then(|x| x.as_i32())
                .filter(|&d| d >= 1)
                .ok_or_else(|| format!("invalid preceding_stays[{}].day", idx))?
                as usize;
            let row = Self::parse_i32_vec(
                item.get("stays"),
                &format!("preceding_stays[{}].stays", idx),
            )?;
            preceding_stays.push((sd, row));
        }
        let recorded_road_state =
            Self::parse_i32_vec(v.get("recorded_road_state"), "recorded_road_state")?;
        Ok(Self {
            version,
            map_hash,
            day,
            seed_policy,
            roles,
            positions,
            fuels,
            match_mask,
            accum_daily_chains,
            accum_udons,
            invalid_days,
            prev_spot_tours,
            preceding_stays,
            recorded_road_state,
        })
    }

    pub(super) fn restore(
        &self,
        eff_cfg: &MatchConfig,
        expected_hash: &str,
    ) -> Result<(Vec<i32>, TrafficTracker, TeamRuntimeState, i32, Option<Vec<Vec<i32>>>), String>
    {
        if self.version != CHECKPOINT_SCHEMA_VERSION {
            return Err(format!(
                "unsupported checkpoint version {} (expected {})",
                self.version, CHECKPOINT_SCHEMA_VERSION
            ));
        }
        if self.map_hash != expected_hash {
            return Err(format!(
                "checkpoint map_hash {} != current map_hash {}",
                self.map_hash, expected_hash
            ));
        }
        if self.seed_policy != SOLO_SEED_POLICY {
            return Err(format!(
                "checkpoint seed_policy '{}' != '{}'",
                self.seed_policy, SOLO_SEED_POLICY
            ));
        }
        if self.roles.len() != eff_cfg.num_agents
            || self.positions.len() != eff_cfg.num_agents
            || self.fuels.len() != eff_cfg.num_agents
        {
            return Err("checkpoint agent array length mismatch".to_string());
        }
        let mut tracker = TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed);
        for (sd, stays) in &self.preceding_stays {
            if stays.len() != eff_cfg.num_cells {
                return Err(format!(
                    "preceding_stays day {} length {} != num_cells {}",
                    sd,
                    stays.len(),
                    eff_cfg.num_cells
                ));
            }
            tracker.record_stays(*sd, stays, &eff_cfg.is_road);
        }
        let recomputed_rs =
            tracker.compute_road_state(self.day, eff_cfg.num_cells, &eff_cfg.is_road, 1);
        if recomputed_rs != self.recorded_road_state {
            return Err(format!(
                "recomputed road_state at day {} does not match recorded_road_state",
                self.day
            ));
        }
        let team = TeamRuntimeState {
            agent_cells: self.positions.clone(),
            agent_fuels: self.fuels.clone(),
            match_chains: self.match_mask,
            daily_sum: self.accum_daily_chains,
            udons: self.accum_udons,
        };
        Ok((
            self.roles.clone(),
            tracker,
            team,
            self.invalid_days,
            self.prev_spot_tours.clone(),
        ))
    }
}

pub(super) fn find_checkpoint_in_doc(doc: &JsonVal, day: usize) -> Result<SoloDayCheckpoint, String> {
    let cps = doc
        .get("checkpoints")
        .and_then(|x| x.as_arr())
        .ok_or_else(|| "state-in JSON missing 'checkpoints' array".to_string())?;
    for item in cps {
        if item.get("day").and_then(|x| x.as_i32()) == Some(day as i32) {
            return SoloDayCheckpoint::from_json(item);
        }
    }
    Err(format!("checkpoint for day {} not found in state-in JSON", day))
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SoloReplayStepOut {
    pub(super) day: usize,
    pub(super) road_state: Vec<i32>,
    pub(super) end_cells: Vec<i32>,
    pub(super) end_fuels: Vec<i32>,
    pub(super) daily_mask: BitMask256,
    pub(super) end_match_mask: BitMask256,
    pub(super) accum_daily_chains: i32,
    pub(super) accum_udons: i32,
    pub(super) next_spot_tours: Option<Vec<Vec<i32>>>,
}

#[cfg(test)]
pub(super) fn record_solo_actions_to_checkpoint_json(
    cfg: &MatchConfig,
    roles: &[i32],
    daily_wire_actions: &[Vec<Vec<i32>>],
) -> Result<(String, Vec<SoloReplayStepOut>), String> {
    use crate::wire::decode_wire_plan;
    let mut eff_cfg = cfg.clone();
    eff_cfg.players = 1;
    let n_days = eff_cfg.day_steps.len();
    if daily_wire_actions.len() != n_days {
        return Err("daily_wire_actions length != n_days".to_string());
    }
    let map_hash = compute_map_hash(&eff_cfg);
    let na = eff_cfg.num_agents;
    let mut tracker = TrafficTracker::new(eff_cfg.busy, eff_cfg.jammed);
    let mut team = TeamRuntimeState::new(&eff_cfg);
    let mut invalid_days = 0i32;
    let mut spot_tours: Option<Vec<Vec<i32>>> = None;
    let mut cp_jsons = Vec::with_capacity(n_days + 1);
    let mut day_jsons = Vec::with_capacity(n_days);
    let mut steps_out = Vec::with_capacity(n_days);

    for d in 1..=n_days {
        let road_state = tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, 1);
        let cp = SoloDayCheckpoint::capture(
            &eff_cfg,
            &map_hash,
            d,
            roles,
            &tracker,
            &team,
            invalid_days,
            spot_tours.as_deref(),
            &road_state,
        );
        cp_jsons.push(cp.to_json());

        let grid = GridInfo::new(eff_cfg.width, eff_cfg.height, &eff_cfg.terrain, &road_state);
        let plan = decode_wire_plan(&grid, &team.agent_cells, &daily_wire_actions[d - 1])?;
        let tr = simulate_day_trace(
            &grid,
            eff_cfg.day_steps[d - 1],
            eff_cfg.fuel_limit,
            eff_cfg.num_spots,
            na,
            &eff_cfg.cell_spot,
            &eff_cfg.spot_chain,
            &eff_cfg.spot_stock,
            roles,
            &team.agent_cells,
            &team.agent_fuels,
            None,
            &plan,
            true,
        );
        if !tr.valid {
            return Err(format!("day {} recorded actions invalid: err={}", d, tr.error_code));
        }
        spot_tours = extract_solo_spot_tours(&eff_cfg, &tr);
        tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
        team.apply_trace(na, &tr);
        let wire_enc = encode_wire_plan(na, &plan);
        let act_json = JsonVal::Arr(
            wire_enc
                .iter()
                .map(|seq| JsonVal::Arr(seq.iter().map(|&v| JsonVal::Num(v as f64)).collect()))
                .collect(),
        );
        day_jsons.push(JsonVal::Obj(vec![
            ("day".to_string(), JsonVal::Num(d as f64)),
            ("accepted_actions".to_string(), act_json),
        ]));
        steps_out.push(SoloReplayStepOut {
            day: d,
            road_state,
            end_cells: team.agent_cells.clone(),
            end_fuels: team.agent_fuels.clone(),
            daily_mask: tr.daily_chain_mask,
            end_match_mask: team.match_chains,
            accum_daily_chains: team.daily_sum,
            accum_udons: team.udons,
            next_spot_tours: spot_tours.clone(),
        });
        let _ = &mut invalid_days;
    }

    let doc = JsonVal::Obj(vec![
        ("version".to_string(), JsonVal::Num(CHECKPOINT_SCHEMA_VERSION as f64)),
        ("map_hash".to_string(), JsonVal::Str(map_hash)),
        ("checkpoints".to_string(), JsonVal::Arr(cp_jsons)),
        ("days".to_string(), JsonVal::Arr(day_jsons)),
    ]);
    Ok((to_json_string(&doc), steps_out))
}

#[cfg(test)]
pub(super) fn replay_recorded_window_from_checkpoint(
    cfg: &MatchConfig,
    doc: &JsonVal,
    from_day: usize,
    to_day: usize,
) -> Result<Vec<SoloReplayStepOut>, String> {
    use crate::wire::decode_wire_plan;
    let mut eff_cfg = cfg.clone();
    eff_cfg.players = 1;
    let n_days = eff_cfg.day_steps.len();
    if from_day == 0 || to_day == 0 || from_day > to_day || to_day > n_days {
        return Err(format!("invalid replay window {}..={} for {} days", from_day, to_day, n_days));
    }
    let map_hash = compute_map_hash(&eff_cfg);
    let cp = find_checkpoint_in_doc(doc, from_day)?;
    let (roles, mut tracker, mut team, _inv, _) = cp.restore(&eff_cfg, &map_hash)?;
    let mut spot_tours;
    let days_arr = doc
        .get("days")
        .and_then(|x| x.as_arr())
        .ok_or_else(|| "missing days array in checkpoint doc".to_string())?;
    let na = eff_cfg.num_agents;
    let mut out = Vec::with_capacity(to_day - from_day + 1);

    for d in from_day..=to_day {
        let day_entry = days_arr
            .iter()
            .find(|item| item.get("day").and_then(|x| x.as_i32()) == Some(d as i32))
            .ok_or_else(|| format!("recorded actions for day {} not found", d))?;
        let raw_acts = day_entry
            .get("accepted_actions")
            .and_then(|x| x.as_arr())
            .ok_or_else(|| format!("missing accepted_actions on day {}", d))?;
        let mut wire: Vec<Vec<i32>> = Vec::with_capacity(raw_acts.len());
        for (ai, av) in raw_acts.iter().enumerate() {
            wire.push(SoloDayCheckpoint::parse_i32_vec(
                Some(av),
                &format!("accepted_actions[{}]", ai),
            )?);
        }
        let road_state = tracker.compute_road_state(d, eff_cfg.num_cells, &eff_cfg.is_road, 1);
        let grid = GridInfo::new(eff_cfg.width, eff_cfg.height, &eff_cfg.terrain, &road_state);
        let plan = decode_wire_plan(&grid, &team.agent_cells, &wire)?;
        let tr = simulate_day_trace(
            &grid,
            eff_cfg.day_steps[d - 1],
            eff_cfg.fuel_limit,
            eff_cfg.num_spots,
            na,
            &eff_cfg.cell_spot,
            &eff_cfg.spot_chain,
            &eff_cfg.spot_stock,
            &roles,
            &team.agent_cells,
            &team.agent_fuels,
            None,
            &plan,
            true,
        );
        if !tr.valid {
            return Err(format!("replayed day {} invalid: err={}", d, tr.error_code));
        }
        spot_tours = extract_solo_spot_tours(&eff_cfg, &tr);
        tracker.record_stays(d, &tr.stays, &eff_cfg.is_road);
        team.apply_trace(na, &tr);
        out.push(SoloReplayStepOut {
            day: d,
            road_state,
            end_cells: team.agent_cells.clone(),
            end_fuels: team.agent_fuels.clone(),
            daily_mask: tr.daily_chain_mask,
            end_match_mask: team.match_chains,
            accum_daily_chains: team.daily_sum,
            accum_udons: team.udons,
            next_spot_tours: spot_tours.clone(),
        });
    }
    Ok(out)
}
