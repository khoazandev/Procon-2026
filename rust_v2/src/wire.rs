use crate::grid::{GridInfo, MAX_AGENTS, MAX_CELLS, MAX_CHAINS, MAX_SPOTS};
use crate::json::JsonVal;
use crate::sim::FlatPlan;

pub const WIRE_TO_INTERNAL_TERRAIN: [i32; 4] = [0, 3, 1, 2];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotDef {
    pub spot_id: usize,
    pub pos: i32,
    pub brand: i32,
    pub dense_chain: i32,
    pub stocks: i32,
}

#[derive(Clone, Debug)]
pub struct MatchConfig {
    pub width: i32,
    pub height: i32,
    pub num_cells: usize,
    pub terrain: Vec<i32>,
    pub is_road: Vec<u8>,
    pub spots: Vec<SpotDef>,
    pub num_spots: usize,
    pub num_chains: usize,
    pub chain_ids_sorted: Vec<i32>,
    pub cell_spot: Vec<i32>,
    pub spot_cell: Vec<i32>,
    pub spot_chain: Vec<i32>,
    pub spot_stock: Vec<i32>,
    pub num_agents: usize,
    pub agent_starts: Vec<i32>,
    pub day_steps: Vec<i32>,
    pub day_seconds: Vec<f64>,
    pub fuel_limit: i32,
    pub players: i32,
    pub busy: f64,
    pub jammed: f64,
    pub starts_at: f64,
    pub base_chain_dist: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentDayObs {
    pub pos: i32,
    pub fuel: i32,
    pub kind: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpponentAgentObs {
    pub pos: i32,
    pub fuel: i32,
    pub kind: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpponentTeamObs {
    pub team_id: i32,
    pub agents: Vec<OpponentAgentObs>,
}

pub fn parse_others(others: &[JsonVal], num_cells: usize) -> Vec<OpponentTeamObs> {
    let mut out = Vec::with_capacity(others.len());
    for item in others {
        let team_id = item
            .get("id")
            .or_else(|| item.get("team_id"))
            .and_then(|x| x.as_i32())
            .unwrap_or(-1);
        let mut agents = Vec::new();
        if let Some(arr) = item.get("agents").and_then(|x| x.as_arr()) {
            agents.reserve(arr.len());
            for av in arr {
                let pos = av.get("pos").and_then(|p| p.as_i32()).unwrap_or(-1);
                let fuel = av.get("fuel").and_then(|f| f.as_i32()).unwrap_or(0);
                let kind = av.get("kind").and_then(|k| {
                    if let Some(i) = k.as_i32() {
                        Some(i)
                    } else if let Some(s) = k.as_str() {
                        if s.eq_ignore_ascii_case("patrol") {
                            Some(0)
                        } else if s.eq_ignore_ascii_case("refuel")
                            || s.eq_ignore_ascii_case("tanker")
                        {
                            Some(1)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                });
                if pos >= 0 && (pos as usize) < num_cells {
                    agents.push(OpponentAgentObs { pos, fuel, kind });
                }
            }
        }
        out.push(OpponentTeamObs { team_id, agents });
    }
    out
}

#[derive(Clone, Debug)]
pub struct DayInfo {
    pub day: i32,
    pub ends_at: Option<f64>,
    pub agents: Vec<AgentDayObs>,
    pub traffics: Vec<(i32, i32)>,
    pub others: Vec<JsonVal>,
}

impl DayInfo {
    pub fn build_road_state(&self, num_cells: usize) -> Vec<i32> {
        let mut rs = vec![0i32; num_cells];
        for &(pos, st) in &self.traffics {
            if pos >= 0 && (pos as usize) < num_cells {
                rs[pos as usize] = st;
            }
        }
        rs
    }
}

fn req_i32(obj: &JsonVal, key: &str) -> Result<i32, String> {
    obj.get(key)
        .and_then(|x| x.as_i32())
        .ok_or_else(|| format!("missing or invalid integer field '{}'", key))
}

fn req_f64(obj: &JsonVal, key: &str) -> Result<f64, String> {
    obj.get(key)
        .and_then(|x| x.as_f64())
        .ok_or_else(|| format!("missing or invalid numeric field '{}'", key))
}

pub fn parse_match_config(v: &JsonVal) -> Result<MatchConfig, String> {
    let (p, width, height, cells_val, starts_val, players) = if let Some(prob) = v.get("problem") {
        let w = req_i32(prob, "width")?;
        let h = req_i32(prob, "height")?;
        let cells = prob
            .get("cells")
            .ok_or_else(|| "missing problem.cells".to_string())?;
        let starts = prob
            .get("agentStarts")
            .or_else(|| prob.get("agents"))
            .ok_or_else(|| "missing problem.agentStarts".to_string())?;
        let team_cnt = v
            .get("teams")
            .and_then(|t| t.as_arr())
            .map(|a| a.len() as i32)
            .unwrap_or_else(|| prob.get("players").and_then(|x| x.as_i32()).unwrap_or(1))
            .max(1);
        (prob, w, h, cells, starts, team_cnt)
    } else {
        let map_obj = v
            .get("map")
            .ok_or_else(|| "missing 'map' or 'problem' in config".to_string())?;
        let w = req_i32(map_obj, "width")?;
        let h = req_i32(map_obj, "height")?;
        let cells = map_obj
            .get("cells")
            .ok_or_else(|| "missing map.cells".to_string())?;
        let starts = v
            .get("agents")
            .or_else(|| v.get("agentStarts"))
            .or_else(|| {
                v.get("teams")
                    .and_then(|t| t.as_arr())
                    .and_then(|a| a.first())
                    .and_then(|t0| t0.get("agents"))
            })
            .ok_or_else(|| "missing 'agents' in config".to_string())?;
        let pl = v
            .get("players")
            .and_then(|x| x.as_i32())
            .unwrap_or(1)
            .max(1);
        (v, w, h, cells, starts, pl)
    };

    if width <= 0 || height <= 0 {
        return Err(format!("invalid dimensions {}x{}", width, height));
    }
    let num_cells = (width * height) as usize;
    if num_cells > MAX_CELLS {
        return Err(format!("num_cells {} exceeds MAX_CELLS {}", num_cells, MAX_CELLS));
    }

    let rows = cells_val
        .as_arr()
        .ok_or_else(|| "cells must be an array".to_string())?;
    let mut terrain = Vec::with_capacity(num_cells);
    let mut is_road = Vec::with_capacity(num_cells);

    if rows.len() == height as usize && rows.first().and_then(|r| r.as_arr()).is_some() {
        for (ry, row_val) in rows.iter().enumerate() {
            let row = row_val
                .as_arr()
                .ok_or_else(|| format!("row {} is not an array", ry))?;
            if row.len() != width as usize {
                return Err(format!(
                    "row {} length {} != width {}",
                    ry,
                    row.len(),
                    width
                ));
            }
            for c_val in row {
                let code = c_val
                    .as_i32()
                    .ok_or_else(|| "cell terrain code must be integer".to_string())?;
                if !(0..=3).contains(&code) {
                    return Err(format!("invalid wire terrain code {}", code));
                }
                let internal = WIRE_TO_INTERNAL_TERRAIN[code as usize];
                terrain.push(internal);
                is_road.push(if internal == 3 { 1 } else { 0 });
            }
        }
    } else if rows.len() == num_cells {
        for c_val in rows {
            let code = c_val
                .as_i32()
                .ok_or_else(|| "cell terrain code must be integer".to_string())?;
            if !(0..=3).contains(&code) {
                return Err(format!("invalid wire terrain code {}", code));
            }
            let internal = WIRE_TO_INTERNAL_TERRAIN[code as usize];
            terrain.push(internal);
            is_road.push(if internal == 3 { 1 } else { 0 });
        }
    } else {
        return Err(format!(
            "cells array length {} does not match {}x{}",
            rows.len(),
            width,
            height
        ));
    }

    let spots_arr = p
        .get("spots")
        .and_then(|s| s.as_arr())
        .ok_or_else(|| "missing spots array".to_string())?;
    let num_spots = spots_arr.len();
    if num_spots > MAX_SPOTS {
        return Err(format!("num_spots {} exceeds MAX_SPOTS {}", num_spots, MAX_SPOTS));
    }

    let mut raw_spots = Vec::with_capacity(num_spots);
    let mut chain_ids_sorted = Vec::with_capacity(num_spots);
    for (i, sv) in spots_arr.iter().enumerate() {
        let pos = sv
            .get("pos")
            .and_then(|x| x.as_i32())
            .or_else(|| {
                let x = sv.get("x").and_then(|v| v.as_i32())?;
                let y = sv.get("y").and_then(|v| v.as_i32())?;
                Some(y * width + x)
            })
            .ok_or_else(|| "missing or invalid integer field 'pos'".to_string())?;
        if pos < 0 || (pos as usize) >= num_cells {
            return Err(format!("spot {} pos {} out of bounds", i, pos));
        }
        let brand = req_i32(sv, "brand")?;
        let stocks = req_i32(sv, "stocks")?;
        raw_spots.push((pos, brand, stocks));
        chain_ids_sorted.push(brand);
    }
    chain_ids_sorted.sort_unstable();
    chain_ids_sorted.dedup();
    let num_chains = chain_ids_sorted.len();
    if num_chains > MAX_CHAINS {
        return Err(format!(
            "num_chains {} exceeds MAX_CHAINS {}",
            num_chains, MAX_CHAINS
        ));
    }

    let mut cell_spot = vec![-1i32; num_cells];
    let mut spot_cell = Vec::with_capacity(num_spots);
    let mut spot_chain = Vec::with_capacity(num_spots);
    let mut spot_stock = Vec::with_capacity(num_spots);
    let mut spots = Vec::with_capacity(num_spots);

    for (i, &(pos, brand, stocks)) in raw_spots.iter().enumerate() {
        let dense = chain_ids_sorted
            .binary_search(&brand)
            .expect("brand in sorted unique list") as i32;
        cell_spot[pos as usize] = i as i32;
        spot_cell.push(pos);
        spot_chain.push(dense);
        spot_stock.push(stocks);
        spots.push(SpotDef {
            spot_id: i,
            pos,
            brand,
            dense_chain: dense,
            stocks,
        });
    }

    let starts_arr = starts_val
        .as_arr()
        .ok_or_else(|| "agent starts must be an array".to_string())?;
    let num_agents = starts_arr.len();
    if num_agents == 0 || num_agents > MAX_AGENTS {
        return Err(format!("invalid num_agents {}", num_agents));
    }
    let mut agent_starts = Vec::with_capacity(num_agents);
    for sv in starts_arr {
        let c = sv
            .as_i32()
            .ok_or_else(|| "agent start cell must be integer".to_string())?;
        if c < 0 || (c as usize) >= num_cells {
            return Err(format!("agent start cell {} out of bounds", c));
        }
        agent_starts.push(c);
    }

    let ds_arr = p
        .get("daySteps")
        .and_then(|x| x.as_arr())
        .ok_or_else(|| "missing daySteps array".to_string())?;
    let mut day_steps = Vec::with_capacity(ds_arr.len());
    for dv in ds_arr {
        day_steps.push(
            dv.as_i32()
                .ok_or_else(|| "daySteps entry must be integer".to_string())?,
        );
    }

    let day_seconds = if let Some(sec_arr) = p.get("daySeconds").and_then(|x| x.as_arr()) {
        let mut secs = Vec::with_capacity(sec_arr.len());
        for sv in sec_arr {
            secs.push(
                sv.as_f64()
                    .ok_or_else(|| "daySeconds entry must be numeric".to_string())?,
            );
        }
        secs
    } else {
        vec![30.0; day_steps.len()]
    };

    let fuel_limit = req_i32(p, "fuelLimits")?;
    let busy = req_f64(p, "busyThreshold")?;
    let jammed = req_f64(p, "jammedThreshold")?;
    let starts_at = p
        .get("startsAt")
        .and_then(|x| x.as_f64())
        .unwrap_or(0.0);
    let base_chain_dist = crate::grid::build_base_chain_dist(
        width,
        height,
        &terrain,
        num_chains,
        num_spots,
        &spot_cell,
        &spot_chain,
    );

    Ok(MatchConfig {
        width,
        height,
        num_cells,
        terrain,
        is_road,
        spots,
        num_spots,
        num_chains,
        chain_ids_sorted,
        cell_spot,
        spot_cell,
        spot_chain,
        spot_stock,
        num_agents,
        agent_starts,
        day_steps,
        day_seconds,
        fuel_limit,
        players,
        busy,
        jammed,
        starts_at,
        base_chain_dist,
    })
}

pub fn parse_day_info(v: &JsonVal) -> Result<DayInfo, String> {
    let day = req_i32(v, "day")?;
    let ends_at = v.get("endsAt").and_then(|x| x.as_f64());

    let ag_arr = v
        .get("agents")
        .and_then(|x| x.as_arr())
        .ok_or_else(|| "missing agents array in day info".to_string())?;
    let mut agents = Vec::with_capacity(ag_arr.len());
    for av in ag_arr {
        let pos = req_i32(av, "pos")?;
        let fuel = req_i32(av, "fuel")?;
        let kind = match av.get("kind").and_then(JsonVal::as_f64) {
            Some(0.0) => Some(0),
            Some(1.0) => Some(1),
            _ => None,
        };
        agents.push(AgentDayObs { pos, fuel, kind });
    }

    let mut traffics = Vec::new();
    if let Some(tr_arr) = v.get("traffics").and_then(|x| x.as_arr()) {
        traffics.reserve(tr_arr.len());
        for tv in tr_arr {
            let pos = req_i32(tv, "pos")?;
            let status = req_i32(tv, "status")?;
            traffics.push((pos, status));
        }
    }

    let others = v
        .get("others")
        .and_then(|x| x.as_arr())
        .map(|s| s.to_vec())
        .unwrap_or_default();

    Ok(DayInfo {
        day,
        ends_at,
        agents,
        traffics,
        others,
    })
}

pub fn encode_wire_plan(num_agents: usize, plan: &FlatPlan) -> Vec<Vec<i32>> {
    let na = num_agents.min(MAX_AGENTS);
    let mut out = Vec::with_capacity(na);
    let max_len = plan.kinds.len().min(plan.vals.len());

    for a in 0..na {
        let beg = plan.offsets[a].max(0) as usize;
        let end = (plan.offsets[a + 1].max(0) as usize).min(max_len);
        let mut seq: Vec<i32> = Vec::with_capacity(end.saturating_sub(beg));
        for k in beg..end {
            let kind = plan.kinds[k];
            let val = plan.vals[k];
            if kind == 1 {
                if val > 0 {
                    if let Some(last) = seq.last_mut() {
                        if *last < 0 {
                            *last -= val;
                            continue;
                        }
                    }
                    seq.push(-val);
                }
            } else if kind == 0 {
                seq.push(val);
            }
        }
        out.push(seq);
    }
    out
}

pub fn decode_wire_plan(
    grid: &GridInfo,
    agent_cells: &[i32],
    wire: &[Vec<i32>],
) -> Result<FlatPlan, String> {
    if wire.len() != agent_cells.len() {
        return Err(format!(
            "wire agent count {} != agent_cells count {}",
            wire.len(),
            agent_cells.len()
        ));
    }
    let na = wire.len();
    if na > MAX_AGENTS {
        return Err(format!("num_agents {} exceeds MAX_AGENTS {}", na, MAX_AGENTS));
    }

    let mut plan = FlatPlan::default();
    let mut cursor = 0usize;

    for a in 0..na {
        plan.offsets[a] = cursor as i32;
        let mut cur = agent_cells[a];
        if cur < 0 || (cur as usize) >= grid.n || grid.is_pond[cur as usize] != 0 {
            return Err(format!("agent {}: invalid starting cell {}", a, cur));
        }
        for &v in &wire[a] {
            if cursor >= plan.kinds.len() {
                plan.kinds.push(0);
                plan.vals.push(0);
            }
            if v < 0 {
                plan.kinds[cursor] = 1;
                plan.vals[cursor] = -v;
                cursor += 1;
            } else if (0..6).contains(&v) {
                let nb = grid.neigh[cur as usize][v as usize];
                if nb < 0 {
                    return Err(format!(
                        "agent {}: direction {} from cell {} is out of bounds or POND",
                        a, v, cur
                    ));
                }
                plan.kinds[cursor] = 0;
                plan.vals[cursor] = v;
                cursor += 1;
                cur = nb;
            } else {
                return Err(format!("agent {}: invalid wire action {}", a, v));
            }
        }
    }
    plan.offsets[na] = cursor as i32;
    plan.total_len = cursor;
    Ok(plan)
}

pub fn make_emergency_wait_plan(num_agents: usize, day_steps: i32) -> FlatPlan {
    let mut plan = FlatPlan::default();
    let na = num_agents.min(MAX_AGENTS);
    let mut cursor = 0usize;
    for a in 0..na {
        plan.offsets[a] = cursor as i32;
        if day_steps > 0 {
            plan.kinds[cursor] = 1;
            plan.vals[cursor] = day_steps;
            cursor += 1;
        }
    }
    plan.offsets[na] = cursor as i32;
    plan.total_len = cursor;
    plan
}

#[cfg(test)]
fn normalize_git_path(base: &std::path::Path, raw: &str) -> std::path::PathBuf {
    let raw_norm = if cfg!(windows) {
        std::borrow::Cow::Borrowed(raw.trim())
    } else {
        std::borrow::Cow::Owned(raw.trim().replace('\\', "/"))
    };
    let parsed = std::path::PathBuf::from(raw_norm.as_ref());
    let joined = if parsed.is_absolute() {
        parsed
    } else {
        base.join(parsed)
    };
    if !cfg!(windows) {
        if let Ok(canon) = std::fs::canonicalize(&joined) {
            return canon;
        }
    }
    let mut out = std::path::PathBuf::new();
    for comp in joined.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if matches!(out.components().next_back(), Some(std::path::Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
fn find_vn_maps_root_in_git_ancestors(path: &std::path::Path) -> Option<std::path::PathBuf> {
    for g_anc in path.ancestors() {
        if g_anc.file_name().is_some_and(|n| n == ".git") {
            if let Some(parent) = g_anc.parent() {
                if parent.join("official").join("vn").join("maps").is_dir() {
                    return Some(parent.to_path_buf());
                }
            }
        }
        if g_anc.join("official").join("vn").join("maps").is_dir() {
            return Some(g_anc.to_path_buf());
        }
    }
    None
}

#[cfg(test)]
pub(crate) fn resolve_repo_root_from(manifest_dir: &std::path::Path) -> std::path::PathBuf {
    for anc in manifest_dir.ancestors() {
        if anc.join("official").join("vn").join("maps").is_dir() {
            return anc.to_path_buf();
        }
    }
    for anc in manifest_dir.ancestors() {
        let dot_git = anc.join(".git");
        if dot_git.is_file() {
            if let Ok(text) = std::fs::read_to_string(&dot_git) {
                for line in text.lines() {
                    if let Some(raw) = line.trim().strip_prefix("gitdir:") {
                        let gitdir = normalize_git_path(anc, raw);
                        let commondir_file = gitdir.join("commondir");
                        if commondir_file.is_file() {
                            if let Ok(common_raw) = std::fs::read_to_string(&commondir_file) {
                                let common = normalize_git_path(&gitdir, common_raw.trim());
                                if let Some(found) = find_vn_maps_root_in_git_ancestors(&common) {
                                    return found;
                                }
                            }
                        }
                        if let Some(found) = find_vn_maps_root_in_git_ancestors(&gitdir) {
                            return found;
                        }
                    }
                }
            }
        }
    }
    manifest_dir.parent().unwrap_or(manifest_dir).to_path_buf()
}

#[cfg(test)]
pub(crate) fn test_repo_root() -> std::path::PathBuf {
    resolve_repo_root_from(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wire_terrain_mapping_and_mock_contest_configs() {
        // Wire: 0=PLAIN(2s/1f), 1=ROAD(1s/2f), 2=MOUNTAIN(3s/2f), 3=POND(impassable)
        let raw = r#"{
          "daySeconds": [30.0, 30.0],
          "daySteps": [228, 123],
          "fuelLimits": 468,
          "players": 20,
          "busyThreshold": 3,
          "jammedThreshold": 4,
          "agents": [0, 1],
          "spots": [{"pos": 0, "brand": 5, "stocks": 5}, {"pos": 2, "brand": 5, "stocks": 5}, {"pos": 4, "brand": 9, "stocks": 5}],
          "map": {"width": 3, "height": 2, "cells": [[0, 1, 2], [3, 0, 1]]}
        }"#;
        let val = crate::json::parse_json(raw).expect("valid json");
        let cfg = parse_match_config(&val).expect("valid config");
        assert_eq!(cfg.width, 3);
        assert_eq!(cfg.height, 2);
        assert_eq!(cfg.players, 20);
        assert_eq!(cfg.num_spots, 3);
        assert_eq!(cfg.num_chains, 2); // dense brands {5, 9} -> {0, 1}
        let g = crate::grid::GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &vec![0; 6]);
        assert_eq!((g.step_cost[0], g.fuel_cost[0]), (2, 1)); // PLAIN
        assert_eq!((g.step_cost[1], g.fuel_cost[1]), (1, 2)); // SMOOTH ROAD
        assert_eq!((g.step_cost[2], g.fuel_cost[2]), (3, 2)); // MOUNTAIN
        assert_eq!(g.is_pond[3], 1); // POND
    }

    #[test]
    fn test_encode_decode_wire_coalesces_waits_and_roundtrips() {
        let mut plan = crate::sim::FlatPlan::default();
        plan.offsets[0] = 0;
        plan.kinds[0] = 0;
        plan.vals[0] = 2; // East
        plan.kinds[1] = 1;
        plan.vals[1] = 3; // Wait 3
        plan.kinds[2] = 1;
        plan.vals[2] = 4; // Wait 4 -> coalesced to -7
        plan.offsets[1] = 3;
        plan.total_len = 3;
        let wire = encode_wire_plan(1, &plan);
        assert_eq!(wire, vec![vec![2, -7]]);
        let g = crate::grid::GridInfo::new(4, 4, &vec![0; 16], &vec![0; 16]);
        let dec = decode_wire_plan(&g, &[0], &wire).expect("decode ok");
        assert_eq!(encode_wire_plan(1, &dec), wire);
    }

    #[test]
    fn test_load_all_real_mock_vn_and_jp_configs() {
        let root = test_repo_root();
        let mock_s = std::fs::read_to_string(root.join("official/vn/maps/mock_contest_maps.json")).unwrap();
        let mock_j = crate::json::parse_json(&mock_s).unwrap();
        let arr = mock_j.get("maps").unwrap().as_arr().unwrap();
        assert_eq!(arr.len(), 8);
        for m in arr {
            let cfg = parse_match_config(m.get("config").unwrap()).unwrap();
            assert!(cfg.num_spots >= 20 && cfg.num_chains >= 15);
            assert!(cfg.players >= 19);
        }
        let jp_s = std::fs::read_to_string(root.join("official/jp/maps/r1_m1.json")).unwrap();
        let jp_cfg = parse_match_config(&crate::json::parse_json(&jp_s).unwrap()).unwrap();
        assert!(jp_cfg.width > 0 && jp_cfg.day_steps.len() >= 3);
    }

    #[test]
    fn test_parse_day_info_and_decode_rejects_pond_or_oob() {
        let day_raw = r#"{
            "day": 2,
            "endsAt": 1700000123.5,
            "agents": [{"kind": 0, "pos": 4, "fuel": 7}, {"pos": 5, "fuel": 20}],
            "traffics": [{"pos": 1, "status": 2}],
            "others": [{"pos": 9}]
        }"#;
        let dv = crate::json::parse_json(day_raw).unwrap();
        let di = parse_day_info(&dv).unwrap();
        assert_eq!(di.day, 2);
        assert_eq!(di.ends_at, Some(1700000123.5));
        assert_eq!(di.agents.len(), 2);
        assert_eq!(
            di.agents[0],
            AgentDayObs {
                pos: 4,
                fuel: 7,
                kind: Some(0)
            }
        );
        assert_eq!(
            di.agents[1],
            AgentDayObs {
                pos: 5,
                fuel: 20,
                kind: None
            }
        );
        assert_eq!(di.traffics, vec![(1, 2)]);
        assert_eq!(di.others.len(), 1);

        let g = crate::grid::GridInfo::new(2, 1, &[0, 2], &[0, 0]);
        assert!(decode_wire_plan(&g, &[0], &[vec![2]]).is_err());
        assert!(decode_wire_plan(&g, &[0], &[vec![5]]).is_err());
    }

    #[test]
    fn test_repo_root_resolves_worktree_gitdir_file() {
        let real_repo = test_repo_root();
        assert!(
            real_repo.join("official").join("vn").join("maps").is_dir(),
            "test_repo_root() must locate official/vn/maps (got {})",
            real_repo.display()
        );
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let probe_root = std::env::temp_dir().join(format!(
            "hexudon_wt_probe_{}_{}",
            std::process::id(),
            uniq
        ));
        let probe_rust_v2 = probe_root.join("rust_v2");
        std::fs::create_dir_all(&probe_rust_v2).unwrap();
        let gitdir_target = real_repo.join(".git").join("worktrees").join("probe");
        std::fs::write(
            probe_root.join(".git"),
            format!("gitdir: {}\n", gitdir_target.display()),
        )
        .unwrap();

        let resolved = resolve_repo_root_from(&probe_rust_v2);
        let _ = std::fs::remove_dir_all(&probe_root);
        assert_eq!(resolved, real_repo);
        assert!(resolved.join("official").join("vn").join("maps").is_dir());
    }
}
