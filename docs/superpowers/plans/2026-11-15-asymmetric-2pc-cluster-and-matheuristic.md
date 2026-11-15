# Asymmetric 2-PC Cluster, Route-Pool Matheuristic & RTX 4060 Crowd MC Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Upgrade `rust_v2` from single-machine scalarized simulated annealing to an **Asymmetric 2-PC Distributed Matheuristic Engine** combining Japanese KOSEN champion 3-tensor state abstraction (`MacroParetoGraph` + `CrowdFlowField` + `IslandBridgePotential`), dynamic `OpenCL.dll` `RTX 4060` 2,048-scenario Crowd Monte-Carlo (with `< 2.5 ms` `AVX2` fallback), `ChokudaiBeam` + sharded `RoutePool` + `AVX2` `ExactSetPackingStitcher`, and a non-blocking TCP LAN `Commander`/`Worker` cluster (`PC 1: Ryzen 7 7435HS + RTX 4060`, `PC 2: Intel Core i5`).

**Architecture:** Add five modular, zero-dependency Rust 2021 modules inside `rust_v2/src/` (`repr.rs`, `pool.rs`, `beam.rs`, `gpu_mc.rs`, `cluster.rs`) while preserving `solve_day_full` and all 5 C ABI exports (`hx_*`) for 100% backwards compatibility. `PC 1` (`Commander`) maintains exclusive HTTP/1.1 communication with the tournament server (`<= 5 req/s`), builds the `< 4 ms` 3-tensor `DayRepresentation` + `< 10 ms` `RTX 4060` Crowd MC, runs local `ALNS/SA` + `ChokudaiBeam`, drains asynchronous `PatrolColumn`s and Rolling-Horizon Day `d+1` Oracle scores streamed over `< 0.5 ms` LAN from `PC 2` (`hexudon.exe worker --connect`), and stitches the exact optimal fleet plan via `ExactSetPackingStitcher` with Criterion #4 Adaptive Early-Stop.

**Tech Stack:** Rust 2021 (`cargo +stable-x86_64-pc-windows-gnu`, target `x86_64-pc-windows-gnullvm`, zero external Cargo crates), LLVM-MinGW UCRT (`clang++`, `-C target-cpu=native -C link-arg=-static`), dynamic Win32 `kernel32` (`LoadLibraryA("OpenCL.dll")` / `GetProcAddress`), `core::arch::x86_64` (`AVX2` + `POPCNT`), `std::net::{TcpListener, TcpStream}` (`TCP_NODELAY`, non-blocking sockets), PowerShell 5.1.

**Spec:**
- `docs/superpowers/specs/2026-11-15-core-map-representation-design.md` (3-Tensor Map & Crowd Representation)
- `docs/superpowers/specs/2026-11-15-asymmetric-2pc-cluster-and-matheuristic-design.md` (Asymmetric 2-PC Cluster, Set-Packing Matheuristic & RTX 4060 Crowd MC)

## Global Constraints

- **Zero External Cargo Crates:** `rust_v2/Cargo.toml` MUST keep zero `[dependencies]` (`~/.cargo/registry/cache` is empty/offline). Use only Rust `std`, `core::arch::x86_64`, and dynamic Win32 `kernel32` FFI (`LoadLibraryA` / `GetProcAddress` for `OpenCL.dll`).
- **Strict Multi-Agent & Git Isolation (`.collab/PROTOCOL.md`):**
  - Check `git status --short` and `git log -n 3 --oneline` before editing shared files (`rust_v2/src/{lib.rs, wire.rs, roles.rs, solver.rs, main.rs}`) so any concurrent `CLI 1` commits (`http_client.rs`, `arena.rs`, `main.rs`) are cleanly preserved.
  - NEVER run `git add .`, `git add -A`, `git commit -a`, `git checkout -- .`, or `git clean`. Always stage explicit file paths (`git add -- <exact-paths>`) and verify `git diff --cached --name-status` before committing.
- **Tournament HTTP Rule Compliance (`official/jp/docs/qa2.txt` Q41–Q42):** `PC 2` (`hexudon.exe worker`) MUST NEVER open any HTTP/HTTPS connection to the tournament server. Only `PC 1` (`Commander`) communicates with the official server over persistent HTTP/1.1.
- **Zero-Wait LAN & GPU Fault Isolation:**
  - If `PC 2` is disconnected, lags, or sends a corrupted frame, `PC 1` MUST drop the frame/socket in `< 0.1 ms` and complete its local solve with `0` panics and `0 ms` deadline overrun.
  - If `OpenCL.dll` is missing, has no GPU device, or exceeds the `10 ms` kernel watchdog, `gpu_mc.rs` MUST fall back transparently to the `< 2.5 ms` `AVX2` 256-scenario CPU engine.
- **Heap-Backed Structs for Windows Thread Stacks:** Keep thread-local and per-day structures (`Box<DayRepresentation>`, `RoutePool`, `DecodeWorkspace`) heap-backed so `1–2 MB` Windows worker stacks never overflow in debug (`cargo test`) or release builds.
- **Terrain & Day Index Conventions:**
  - Wire terrain (`0=PLAIN, 1=ROAD, 2=MOUNTAIN, 3=POND`) maps via `WIRE_TO_INTERNAL_TERRAIN = [0, 3, 1, 2]` to internal `GridInfo` (`0=PLAIN [2s/1f]`, `1=MOUNTAIN [3s/2f]`, `2=POND [impassable]`, `3=ROAD [1|2|4s, 2f]`).
  - `DayInfo::day` is `0`-based (`0 .. total_days - 1`), whereas `SolverProblem::current_day` and `solve_day_full`'s `current_day_1idx` are `1`-based (`1 ..= total_days`).
- **PowerShell 5.1 Chaining:** Never use `&&`; chain commands with `; if ($LASTEXITCODE -eq 0) { ... }`. Run unit tests + dual `.dll`/`.exe` builds via `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`.

---

### Task 1: 3-Tensor Map & Crowd Representation (`wire.rs` `parse_others` + `repr.rs`)

**Files:**
- Modify: `rust_v2/src/wire.rs`
- Create: `rust_v2/src/repr.rs`
- Modify: `rust_v2/src/lib.rs`

**Interfaces:**
- Consumes: `crate::grid::{BitMask256, GridInfo, INF_DIST, MAX_AGENTS, MAX_CELLS, MAX_SPOTS, direction_between_cells}`, `crate::json::JsonVal`, `crate::wire::{DayInfo, MatchConfig}`.
- Produces:
  - In `rust_v2/src/wire.rs`:
    - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct OpponentAgentObs { pub pos: i32, pub fuel: i32, pub kind: Option<i32> }`
    - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct OpponentTeamObs { pub team_id: i32, pub agents: Vec<OpponentAgentObs> }`
    - `pub fn parse_others(others: &[JsonVal], num_cells: usize) -> Vec<OpponentTeamObs>`
  - In `rust_v2/src/repr.rs`:
    - `pub const MAX_PARETO_K: usize = 6;`
    - `pub const MAX_PARETO_NODES: usize = 280;` (`MAX_SPOTS + MAX_AGENTS + 16`)
    - `pub struct CrowdStateHistory` (`pub fn new() -> Self`, `pub fn update(&mut self, cfg: &MatchConfig, day_0idx: i32, road_state: &[i32], parsed_others: &[OpponentTeamObs], our_prev_road_stays: Option<&[i32]>)`)
    - `#[derive(Clone, Copy)] pub struct RoadScenario { pub step_cost_x4: [u8; MAX_CELLS], pub p_jam_pct: [u8; MAX_CELLS] }`
    - `pub struct CrowdFlowField` (`pub m_total: i32`, `pub m_active: f32`, `pub m_eff: f32`, `pub expected_rival_stays: [f32; MAX_CELLS]`, `pub p_busy_next: [f32; MAX_CELLS]`, `pub p_jam_next: [f32; MAX_CELLS]`, `pub scenarios: [RoadScenario; 3]`, `pub marginal_road_risk: [u64; MAX_CELLS]`, `pub eve_of_bottleneck_true: bool`, `pub fragile_roads_true: bool`)
    - `pub struct IslandBridgePotential` (`pub w_tom: f64`, `pub num_islands: usize`, `pub cell_island: [i16; MAX_CELLS]`, `pub island_chain_mask: [BitMask256; 32]`, `pub singleton_brand_mask: BitMask256`, `pub spot_jam_safety: [u16; MAX_SPOTS]`, `pub spot_bridge_potential: [i64; MAX_SPOTS]`, `pub bridge_relays: [i32; 16]`, `pub bridge_relay_cnt: usize`, `pub fn dispense_eod_islands(&self, num_patrols: usize, remaining_chains: &BitMask256) -> [usize; MAX_AGENTS]`)
    - `#[repr(C)] #[derive(Clone, Copy, Default, Debug, PartialEq, Eq)] pub struct MacroArc { pub steps: u16, pub fuel: u16, pub jam_exposure: u16, pub road_stays: u16, pub dir_offset: u32, pub dir_len: u16, pub flags: u16 }`
    - `pub struct MacroParetoGraph` (`pub num_nodes: usize`, `pub node_cells: [i32; MAX_PARETO_NODES]`, `pub spot_to_node: [u16; MAX_SPOTS]`, `pub agent_to_node: [u16; MAX_AGENTS]`, `pub relay_to_node: [u16; 16]`, `pub arcs: Vec<[MacroArc; MAX_PARETO_K]>`, `pub arc_cnt: Vec<u8>`, `pub dir_pool: Vec<u8>`, `pub fn arcs_between(&self, u: usize, v: usize) -> &[MacroArc]`, `pub fn best_arc_within_fuel(&self, u: usize, v: usize, max_fuel: u16, max_steps: u16) -> Option<&MacroArc>`, `pub fn arc_dirs(&self, arc: &MacroArc) -> &[u8]`)
    - `pub struct DayRepresentation { pub crowd: CrowdFlowField, pub potential: IslandBridgePotential, pub pareto: MacroParetoGraph }` with `pub fn build(cfg: &MatchConfig, road_state: &[i32], prev_road_stays: Option<&[i32]>, spot_stocks: &[i32], match_collected_chains: &BitMask256, agent_types: &[i32], agent_cells: &[i32], current_day_1idx: i32, crowd_hist: Option<&CrowdStateHistory>) -> Box<Self>`

- [ ] **Step 1: Write failing tests for `parse_others`, `CrowdFlowField` (`players = 20`), concave `MacroParetoGraph`, and `IslandBridgePotential`**

Append to `rust_v2/src/wire.rs` (`pub struct OpponentAgentObs`, `pub struct OpponentTeamObs`, `pub fn parse_others` stub returning `Vec::new()`) and create `rust_v2/src/repr.rs` with `#[cfg(test)] mod tests`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{BitMask256, GridInfo};
    use crate::json::parse_json;
    use crate::wire::{parse_day_info, parse_match_config, parse_others, MatchConfig, SpotDef};

    fn make_synthetic_corridor_cfg() -> MatchConfig {
        // 6x5 grid (wire terrain: 0=PLAIN[2s,1f], 1=ROAD[1s,2f], 2=MOUNTAIN[3s,2f], 3=POND).
        // Start cell (0,0)=0, Spot 0 at (5,0)=5:
        // - Upper road arc: (0,0)->(1,0)->(2,0)->(3,0)->(4,0)->(5,0) = (6s, 9f)
        // - Pure plain arc: (0,0)->(1,1)->(2,1)->(3,1)->(4,1)->(5,1)->(5,0) = (12s, 6f)
        // - Unsupported concave Pareto arcs:
        //   (0,0)->(1,0)->(2,0)->(3,1)->(4,1)->(5,1)->(5,0) = (10s, 8f) [strictly concave: 10 + 2*8 = 26 > 24!]
        //   (0,0)->(1,0)->(2,1)->(3,1)->(4,1)->(5,1)->(5,0) = (11s, 7f) [strictly concave: 11 + 2*7 = 25 > 24!]
        // If rem_steps=10 and rem_fuel=8, ONLY the unsupported (10s, 8f) Pareto arc is feasible!
        let src = r#"{
          "map": {
            "width": 6,
            "height": 5,
            "cells": [
              [0, 1, 1, 1, 1, 0],
              [0, 0, 0, 0, 0, 0],
              [0, 1, 1, 0, 0, 0],
              [0, 0, 0, 1, 1, 1],
              [0, 0, 0, 0, 0, 0]
            ]
          },
          "spots": [
            {"id": 0, "x": 5, "y": 0, "brand": 0, "stocks": 1},
            {"id": 1, "x": 5, "y": 4, "brand": 1, "stocks": 1}
          ],
          "agents": [0, 24],
          "daySteps": [90, 60, 180],
          "fuelLimits": 80,
          "busyThreshold": 2.0,
          "jammedThreshold": 5.0,
          "players": 20
        }"#;
        parse_match_config(&parse_json(src).unwrap()).unwrap()
    }

    #[test]
    fn test_parse_others_afk_and_20_player_crowd_risk_nonzero() {
        let cfg = make_synthetic_corridor_cfg();
        let day0_json = parse_json(r#"{
          "day": 0,
          "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}],
          "traffics": [],
          "others": [
            {"id": 2, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]},
            {"id": 3, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]},
            {"id": 4, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]}
          ]
        }"#).unwrap();
        let day1_json = parse_json(r#"{
          "day": 1,
          "agents": [{"pos": 5, "fuel": 71}, {"pos": 24, "fuel": 80}],
          "traffics": [{"pos": 1, "status": 1}, {"pos": 2, "status": 2}],
          "others": [
            {"id": 2, "agents": [{"pos": 5, "fuel": 71}, {"pos": 19, "fuel": 80}]},
            {"id": 3, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]},
            {"id": 4, "agents": [{"pos": 0, "fuel": 80}, {"pos": 24, "fuel": 80}]}
          ]
        }"#).unwrap();

        let d0 = parse_day_info(&day0_json).unwrap();
        let d1 = parse_day_info(&day1_json).unwrap();
        let oth0 = parse_others(&d0.others, cfg.num_cells);
        let oth1 = parse_others(&d1.others, cfg.num_cells);
        assert_eq!(oth1.len(), 3);
        assert_eq!(oth1[0].team_id, 2);

        let mut hist = CrowdStateHistory::new();
        hist.update(&cfg, d0.day, &d0.build_road_state(cfg.num_cells), &oth0, None);
        hist.update(&cfg, d1.day, &d1.build_road_state(cfg.num_cells), &oth1, None);

        // Team 2 moved (agent 0 used fuel -> patrol; agent 1 moved from 24->19 keeping fuel 80 -> tanker!).
        // Teams 3 & 4 stayed motionless with full fuel -> AFK!
        assert!(hist.is_inferred_tanker(2, 1), "agent 1 of team 2 moved without fuel loss -> tanker");
        assert!(hist.active_teams_estimate() < 10.0, "AFK teams must reduce active_teams_estimate from 20");

        let rs1 = d1.build_road_state(cfg.num_cells);
        let repr = DayRepresentation::build(
            &cfg,
            &rs1,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &[0, 1],
            &[5, 24],
            2, // Day 2 (1-indexed), next day has 180 steps vs 60 today
            Some(&hist),
        );
        let max_risk = repr.crowd.marginal_road_risk[..cfg.num_cells].iter().copied().max().unwrap_or(0);
        assert!(max_risk > 0, "20-player marginal_road_risk must NOT be zeroed out");
        assert!(repr.potential.w_tom > 1.0, "w_tom={} should boost positioning before 180-step Day 3", repr.potential.w_tom);
    }

    #[test]
    fn test_macro_pareto_graph_retains_multiple_nondominated_arcs_and_valid_dirs() {
        let cfg = make_synthetic_corridor_cfg();
        let rs = vec![0i32; cfg.num_cells];
        let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);
        let repr = DayRepresentation::build(
            &cfg,
            &rs,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &[0, 0],
            &cfg.agent_starts,
            1,
            None,
        );
        let u = repr.pareto.agent_to_node[0] as usize;
        let v = repr.pareto.spot_to_node[0] as usize;
        let arcs = repr.pareto.arcs_between(u, v);
        assert!(arcs.len() >= 3, "expected >=3 non-dominated Pareto arcs including unsupported (10s, 8f), got {:?}", arcs);
        let unsupported = repr
            .pareto
            .best_arc_within_fuel(u, v, 8, 10)
            .expect("must find unsupported concave (10s, 8f) arc missed by linear scalarization");
        assert_eq!((unsupported.steps, unsupported.fuel), (10, 8));

        // Verify strictly decreasing fuel as steps increase along Pareto frontier, and verify exact walk!
        for w in arcs.windows(2) {
            assert!(w[0].steps <= w[1].steps);
            assert!(w[0].fuel > w[1].fuel || (w[0].fuel == w[1].fuel && w[0].jam_exposure > w[1].jam_exposure));
        }
        for arc in arcs {
            let mut cur = cfg.agent_starts[0] as usize;
            let mut st = 0u16;
            let mut fl = 0u16;
            for &d in repr.pareto.arc_dirs(arc) {
                assert!(d < 6);
                st += g.step_cost[cur] as u16;
                fl += g.fuel_cost[cur] as u16;
                let nxt = g.neigh[cur][d as usize];
                assert!(nxt >= 0, "arc stepped into pond/oob");
                cur = nxt as usize;
            }
            assert_eq!(cur as i32, cfg.spot_cell[0]);
            assert_eq!(st, arc.steps);
            assert_eq!(fl, arc.fuel);
        }
    }

    #[test]
    fn test_day_representation_on_final_m1_and_mock_q01() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let fm1_s = std::fs::read_to_string(root.join("official/jp/maps/final_m1.json")).unwrap();
        let cfg_fm1 = parse_match_config(&parse_json(&fm1_s).unwrap()).unwrap();
        let rs = vec![0i32; cfg_fm1.num_cells];
        let roles = vec![0i32; cfg_fm1.num_agents];
        let t0 = std::time::Instant::now();
        let repr = DayRepresentation::build(
            &cfg_fm1,
            &rs,
            None,
            &cfg_fm1.spot_stock,
            &BitMask256::default(),
            &roles,
            &cfg_fm1.agent_starts,
            1,
            None,
        );
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(ms < 40.0, "debug build DayRepresentation took {:.2}ms", ms);
        assert!(repr.potential.num_islands >= 1);
        assert!(repr.pareto.num_nodes >= cfg_fm1.num_spots);
    }
}
```

- [ ] **Step 2: Run `rust_v2/build.ps1 -Test` to verify RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: FAIL (`repr` items unimplemented / test assertions fail).

- [ ] **Step 3: Implement `parse_others` in `wire.rs` and the 3-tensor engine in `repr.rs`**

Implementation requirements:
1. **`wire.rs::parse_others`**:
   - Accepts both `"id"` and `"team_id"` integer keys on each entry in `others`, plus `"agents"` array containing `{"pos", "fuel", optional "kind"}` bounded to `0 <= pos < num_cells`. Never panics on extra/missing fields.
2. **`repr.rs::CrowdStateHistory` & `CrowdFlowField`**:
   - Stores up to `64` teams (`team_id % 64` or dense lookup table): `prev_pos`, `prev_fuel`, `inferred_tanker_mask: u8`, `active_flag: bool`, `active_teams_ema: f32`, `jam_drift_bias: f32`.
   - On `update(...)`: a rival agent `k` with `pos_d != pos_{d-1}` and `fuel_d >= fuel_{d-1}` (without sharing cell with another agent at `d-1`) sets bit `k` in `inferred_tanker_mask`. A team with all agents unmoved and full fuel is marked AFK (`0.05` trickle weight); moving teams get `1.0`. Updates `m_eff` so empirical observed road congestion (`count(status >= 1)` vs predicted) nudges `jam_drift_bias` via EMA `0.35`.
   - Reverse-Dijkstra DAG flow: computes shortest smooth-step potential `phi[c]` to nearest active spot (`spot_stock[s] > 0`), propagates rival mass from rival/default spawn cells through softmax transitions `exp(-0.8 * delta_cost)` for `min(day_steps / 3, 24)` hops, scales by `m_eff`, adds `our_prev_road_stays` when available, and computes Poisson normal-approximation `p_busy_next[c]` and `p_jam_next[c]` against `busy * players` and `jammed * players`.
   - Emits `scenarios`: `[0] = P50`, `[1] = P75`, `[2] = CVaR-P90`, plus `marginal_road_risk[c]` (`u64`, scaled `0 .. 250_000`) active for **all** `players` counts (`1 ..= 64`), and sets `eve_of_bottleneck_true` whenever `next_ds <= 75 || (p_jam_mean > 0.18)`.
3. **`repr.rs::IslandBridgePotential`**:
   - Computes `w_tom = ((next_ds as f64) / (cur_ds.max(1) as f64)).powf(1.35).clamp(0.35, 3.20)` (`0.0` on last day).
   - Flood-fills connected components (`PLAIN + ROAD` cells with `step_cost <= 2` and `p_jam_next < 0.50`) to label `cell_island` (`0 .. 32`), aggregating `island_chain_mask`, `singleton_brand_mask` (brands appearing on `== 1` active spot), `spot_jam_safety` (count of non-pond, non-jammed hex neighbors), `spot_bridge_potential`, and top-`16` `bridge_relays` maximizing sum of inverse steps between distinct islands.
   - `dispense_eod_islands` greedily assigns each patrol `p` to the island maximizing uncovered `remaining_chains` bits, breaking ties by total `island_chain_mask` popcount.
4. **`repr.rs::MacroParetoGraph`**:
   - Registers unique nodes for all spots (`0..num_spots`), agent cells (`0..num_agents`), and `bridge_relays` (`0..bridge_relay_cnt`).
   - From each node `u`, runs a bounded **Bicriteria Label-Setting** search (`MAX_PARETO_K = 6` non-dominated `(steps, fuel)` labels per cell, breaking ties by `jam_exposure`) using a flat step-bucket ring (`steps <= 1024`, `O(1)` pop, zero heap allocation per push) and parent-label backpointers (`(prev_cell, prev_slot, dir)`) to reconstruct exact `dir_pool` byte slices for every target node `v`.
5. Export `pub mod repr;` in `rust_v2/src/lib.rs`.

- [ ] **Step 4: Run `rust_v2/build.ps1 -Test` to verify GREEN**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: All existing tests + all 3 new `repr.rs` tests PASS; `hexudon_v2.dll` and `hexudon.exe` build cleanly.

- [ ] **Step 5: Commit Task 1 (explicit paths only)**

```powershell
git add -- rust_v2/src/lib.rs rust_v2/src/wire.rs rust_v2/src/repr.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): add 3-tensor map & crowd representation (MacroParetoGraph, CrowdFlow, IslandBridge)"
```

---

### Task 2: Sharded `RoutePool`, `AVX2` `ExactSetPackingStitcher` & `ChokudaiBeamEngine` (`pool.rs`, `beam.rs`)

**Files:**
- Create: `rust_v2/src/pool.rs`
- Create: `rust_v2/src/beam.rs`
- Modify: `rust_v2/src/lib.rs`

**Interfaces:**
- Consumes: `crate::grid::{BitMask256, GridInfo, SplitMix64, ACT_SAFE_CAP, INF_DIST, MAX_ACT_PER_AGENT, MAX_AGENTS, MAX_CELLS, MAX_SPOTS}`, `crate::polish::canonical_plan_score`, `crate::repr::{DayRepresentation, MacroParetoGraph}`, `crate::sim::{simulate_day_trace, simulate_internal_fast, FlatPlan, SimEvalOut}`, `crate::solver::SolverProblem`.
- Produces:
  - In `rust_v2/src/pool.rs`:
    - `pub const MAX_POOL_PER_PATROL: usize = 160;`
    - `pub const SOURCE_SEEDER: u8 = 0; pub const SOURCE_ALNS: u8 = 1; pub const SOURCE_BEAM_LOCAL: u8 = 2; pub const SOURCE_BEAM_REMOTE_PC2: u8 = 3;`
    - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct PatrolColumn` (`patrol_slot: u8`, `spot_mask: BitMask256`, `chain_mask: BitMask256`, `udon_count: u16`, `steps_used: u16`, `end_cell: u16`, `end_fuel: i16`, `need_refuel_count: u8`, `req_cell: i16`, `req_earliest_t: u16`, `req_latest_t: u16`, `road_risk_cost: i64`, `continuation_val: i64`, `acts_kind: Vec<u8>`, `acts_val: Vec<i16>`, `route_hash: u64`, `source_tag: u8`)
    - `pub struct RoutePool` (`pub fn new(num_patrols: usize) -> Self`, `pub fn num_patrols(&self) -> usize`, `pub fn total_columns(&self) -> usize`, `pub fn columns_for(&self, patrol_slot: usize) -> &[PatrolColumn]`, `pub fn insert(&mut self, col: PatrolColumn) -> bool`, `pub fn insert_from_flat_plan(&mut self, prob: &SolverProblem, repr: Option<&DayRepresentation>, plan: &FlatPlan, source_tag: u8) -> usize`, `pub fn prune_dominated(&mut self, cap_per_patrol: usize)`)
    - `pub struct StitchResult { pub plan: FlatPlan, pub canonical_score: i64, pub daily_chains: i32, pub udons: i32, pub combos_evaluated: u64 }`
    - `pub struct ExactSetPackingStitcher` (`pub fn stitch_best(prob: &SolverProblem, repr: Option<&DayRepresentation>, pool: &RoutePool, oracle_bonus: Option<&[(u16, i64)]>, budget_ms: f64) -> Option<StitchResult>`)
  - In `rust_v2/src/beam.rs`:
    - `#[derive(Clone, Copy, Debug)] pub struct BeamConfig { pub max_width: usize, pub max_depth: usize, pub time_budget_ms: f64, pub seed: u64, pub source_tag: u8 }`
    - `pub struct ChokudaiBeamEngine` (`pub fn search_patrol_columns(prob: &SolverProblem, repr: &DayRepresentation, cfg: &BeamConfig) -> Vec<PatrolColumn>`)

- [ ] **Step 1: Write failing tests for cross-plan `ExactSetPackingStitcher` recombination and `ChokudaiBeamEngine`**

Create `rust_v2/src/pool.rs` and `rust_v2/src/beam.rs` with test modules:

```rust
// In rust_v2/src/pool.rs #[cfg(test)] mod tests:
#[test]
fn test_exact_set_packing_stitcher_recombines_two_suboptimal_plans_into_4_chains() {
    use crate::grid::BitMask256;
    use crate::json::parse_json;
    use crate::sim::simulate_day_trace;
    use crate::solver::SolverProblem;
    use crate::wire::{decode_wire_plan, parse_match_config};

    // 6x3 plain grid, 2 patrols at (0,1)=6 and (5,1)=11, 4 chains:
    // West spots: (0,0)=0 [brand 0], (1,0)=1 [brand 1]
    // East spots: (5,0)=5 [brand 2], (4,0)=4 [brand 3]
    let cfg_json = parse_json(r#"{
      "map": {
        "width": 6,
        "height": 3,
        "cells": [
          [0, 0, 0, 0, 0, 0],
          [0, 0, 0, 0, 0, 0],
          [0, 0, 0, 0, 0, 0]
        ]
      },
      "spots": [
        {"id": 0, "x": 0, "y": 0, "brand": 0, "stocks": 1},
        {"id": 1, "x": 1, "y": 0, "brand": 1, "stocks": 1},
        {"id": 2, "x": 5, "y": 0, "brand": 2, "stocks": 1},
        {"id": 3, "x": 4, "y": 0, "brand": 3, "stocks": 1}
      ],
      "agents": [6, 11],
      "daySteps": [8],
      "fuelLimits": 20,
      "busyThreshold": 4.0,
      "jammedThreshold": 8.0,
      "players": 2
    }"#).unwrap();
    let cfg = parse_match_config(&cfg_json).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &[0, 0], &cfg.agent_starts, &[20, 20], 1, 1,
    );

    // Plan A: Patrol 0 from (0,1) odd row -> dir 1 to (0,0), dir 2 to (1,0), wait 4s; Patrol 1 waits [-8] -> 2 chains
    let plan_a = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![1, 2, -4], vec![-8]]).unwrap();
    // Plan B: Patrol 0 waits [-8]; Patrol 1 from (5,1) odd row -> dir 1 to (5,0), dir 5 to (4,0), wait 4s -> 2 chains
    let plan_b = decode_wire_plan(&prob.grid, &cfg.agent_starts, &[vec![-8], vec![1, 5, -4]]).unwrap();

    let mut pool = RoutePool::new(prob.num_patrols);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_a, SOURCE_ALNS) >= 1);
    assert!(pool.insert_from_flat_plan(&prob, None, &plan_b, SOURCE_BEAM_LOCAL) >= 1);

    let stitched = ExactSetPackingStitcher::stitch_best(&prob, None, &pool, None, 15.0)
        .expect("stitcher must find combined solution");
    assert_eq!(stitched.daily_chains, 4, "stitched plan must combine Patrol 0 (Plan A) + Patrol 1 (Plan B) = 4 chains");

    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &[0, 0], &cfg.agent_starts, &[20, 20], None, &stitched.plan, true,
    );
    assert!(tr.valid && tr.daily_chains == 4);
}
```

And in `rust_v2/src/beam.rs` `#[cfg(test)] mod tests`:
```rust
#[test]
fn test_chokudai_beam_generates_strict_valid_columns_on_final_m1() {
    use crate::grid::BitMask256;
    use crate::json::parse_json;
    use crate::pool::{ExactSetPackingStitcher, RoutePool, SOURCE_BEAM_LOCAL};
    use crate::repr::DayRepresentation;
    use crate::sim::simulate_day_trace;
    use crate::solver::SolverProblem;
    use crate::wire::parse_match_config;

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let fm1_s = std::fs::read_to_string(root.join("official/jp/maps/final_m1.json")).unwrap();
    let cfg = parse_match_config(&parse_json(&fm1_s).unwrap()).unwrap();
    let rs = vec![0i32; cfg.num_cells];
    let mut roles = vec![0i32; cfg.num_agents];
    roles[cfg.num_agents - 1] = 1; // 1 tanker
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];

    let repr = DayRepresentation::build(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, 1, None,
    );
    let prob = SolverProblem::from_config(
        &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
        &roles, &cfg.agent_starts, &fuels, 1, 2,
    );

    let cols = ChokudaiBeamEngine::search_patrol_columns(
        &prob,
        &repr,
        &BeamConfig {
            max_width: 32,
            max_depth: 10,
            time_budget_ms: 35.0,
            seed: 2026,
            source_tag: SOURCE_BEAM_LOCAL,
        },
    );
    assert!(!cols.is_empty(), "ChokudaiBeamEngine must produce feasible PatrolColumns");
    let mut pool = RoutePool::new(prob.num_patrols);
    for c in cols {
        pool.insert(c);
    }
    let stitched = ExactSetPackingStitcher::stitch_best(&prob, Some(&repr), &pool, None, 20.0).unwrap();
    let tr = simulate_day_trace(
        &prob.grid, prob.day_steps, prob.fuel_limit, prob.num_spots, prob.num_agents,
        &prob.cell_spot[..prob.grid.n], &prob.spot_chain[..prob.num_spots], &prob.spot_stock[..prob.num_spots],
        &roles, &cfg.agent_starts, &fuels, None, &stitched.plan, true,
    );
    assert!(tr.valid, "stitched beam plan invalid err={}", tr.error_code);
    assert!(tr.daily_chains >= 8, "expected >=8 chains from 35ms beam on final_m1, got {}", tr.daily_chains);
}
```

- [ ] **Step 2: Run `rust_v2/build.ps1 -Test` to verify RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: FAIL (`pool.rs` and `beam.rs` unimplemented).

- [ ] **Step 3: Implement `pool.rs` (`RoutePool` + `ExactSetPackingStitcher`) and `beam.rs` (`ChokudaiBeamEngine`)**

Implementation details:
1. **`PatrolColumn` extraction (`RoutePool::insert_from_flat_plan`)**:
   - Simulates each patrol slot `p_slot` (`agent_idx = prob.patrol_ids[p_slot]`) independently against the plan's tanker trajectories:
     - If patrol `a` never needed a tanker refuel during the day (`raw_min_fuel_without_refuel >= 0`), sets `need_refuel_count = 0, req_cell = -1` (completely independent column — can be combined with ANY tanker schedule!).
     - If patrol `a` received `1` refuel at cell `rc` at step `t_ref`, sets `need_refuel_count = 1, req_cell = rc as i16`, with `[req_earliest_t, req_latest_t]` computed from when `a` arrived at `rc` to when `a` needed that fuel before starving!
   - Always pads or trims trailing wait so total step duration of `(acts_kind, acts_val)` equals `prob.day_steps` (`strict == true` ready), computes FNV-1a `route_hash` over `(patrol_slot, acts_kind, acts_val)`, and deduplicates in `RoutePool`.
   - Also inserts a guaranteed `EmergencyWait` column per patrol slot inside `RoutePool::new` so `stitch_best` ALWAYS has a 100% feasible baseline for every patrol!
2. **`ExactSetPackingStitcher::stitch_best`**:
   - Sorts each shard `cols[p]` (up to `64` top non-dominated columns) by `(new_match_chains DESC, chain_mask.popcount() DESC, udon_count DESC, continuation_val - road_risk_cost DESC)`.
   - Precomputes `suffix_chain_union[p]` and `suffix_max_udons[p]`.
   - Uses an `#[cfg(target_arch = "x86_64")] #[target_feature(enable = "avx2,popcnt")]` helper `bitor_and_popcount_256(a: &BitMask256, b: &BitMask256) -> (BitMask256, i32)` (falling back to portable `u64::count_ones` when non-AVX2) to run branch-and-bound DFS over `p = 0 .. num_patrols` within `budget_ms`:
     - Prunes immediately if `(curr_chains | suffix_chain_union[p]).popcount() < best_floor_chains`.
     - If `1+` selected columns have `need_refuel_count > 0`, validates tanker feasibility via exact permutation DFS over `prob.num_tankers` (`<= 3`) using `prob.tk_steps` (`tk_cell -> req_cell` arriving by `<= req_latest_t`, waiting until `max(arrival, req_earliest_t)`) and synthesizes exact tanker `(kinds, vals)` trajectories! If `0` columns need refuel and `prob.num_tankers > 0`, moves tankers toward `prob.tanker_hub_cell` or waits safely.
   - Collects the top-`8` stitched `FlatPlan` combinations and evaluates each with `simulate_day_trace(..., strict = true)` + `canonical_plan_score` (adding `oracle_bonus` on `(end_cell)` when provided), returning the strictly highest-scoring valid `StitchResult`.
3. **`ChokudaiBeamEngine::search_patrol_columns`**:
   - For each patrol slot `p_slot`, allocates depth buckets `buckets[0 ..= max_depth]` (`BinaryHeap<BeamNode>`).
   - Loops round-robin over `d = 0 .. max_depth` until `time_budget_ms` expires: pops up to `K = 2` states per depth, expands outgoing `MacroParetoGraph` arcs to unvisited spots (prioritizing uncovered brands & `singleton_brand_mask`) plus optional `1`-stop refuel at `tanker_hub_cell` / `bridge_relays` when `prob.num_tankers > 0 && rem_fuel < prob.danger_fuel_line`.
   - Deduplicates per depth via a 64-bit Zobrist table (`(spot_node, fuel / 4, chain_hash)`).
   - Materializes top states across all depths into exact `day_steps`-padded `PatrolColumn`s (appending `IslandBridgePotential` EOD positioning step toward assigned island if spare steps & fuel remain above `safe_fuel_line`).
4. Export `pub mod pool; pub mod beam;` in `rust_v2/src/lib.rs`.

- [ ] **Step 4: Run `rust_v2/build.ps1 -Test` to verify GREEN**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: All unit tests in `pool.rs` and `beam.rs` PASS (`4/4` chains recombined, strict trace valid on `final_m1`).

- [ ] **Step 5: Commit Task 2 (explicit paths only)**

```powershell
git add -- rust_v2/src/lib.rs rust_v2/src/pool.rs rust_v2/src/beam.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): add RoutePool, AVX2 ExactSetPackingStitcher & ChokudaiBeamEngine"
```

---

### Task 3: Dynamic OpenCL (`RTX 4060`) + `AVX2` Fallback Crowd Monte-Carlo (`gpu_mc.rs`)

**Files:**
- Create: `rust_v2/src/gpu_mc.rs`
- Modify: `rust_v2/src/repr.rs`
- Modify: `rust_v2/src/lib.rs`

**Interfaces:**
- Consumes: `crate::grid::{GridInfo, MAX_CELLS}`, `crate::repr::{CrowdFlowField, RoadScenario}`, `crate::wire::{MatchConfig, OpponentTeamObs}`, Win32 `kernel32` (`LoadLibraryA`, `GetProcAddress`, `FreeLibrary`).
- Produces:
  - In `rust_v2/src/gpu_mc.rs`:
    - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum McBackendUsed { OpenClGpu, Avx2Cpu }`
    - `pub struct CrowdMcSummary { pub backend: McBackendUsed, pub num_scenarios: usize, pub elapsed_ms: f64, pub p50_stays: [f32; MAX_CELLS], pub p75_stays: [f32; MAX_CELLS], pub p90_stays: [f32; MAX_CELLS], pub p_busy: [f32; MAX_CELLS], pub p_jam: [f32; MAX_CELLS], pub scenarios: [RoadScenario; 3] }`
    - `pub fn opencl_gpu_available() -> bool`
    - `pub fn run_crowd_monte_carlo(cfg: &MatchConfig, grid: &GridInfo, parsed_others: &[OpponentTeamObs], m_eff: f32, day_steps: i32, seed: u64, force_cpu: bool, timeout_ms: f64) -> Box<CrowdMcSummary>`
  - In `rust_v2/src/repr.rs`:
    - `impl CrowdFlowField { pub fn apply_mc_summary(&mut self, cfg: &MatchConfig, mc: &CrowdMcSummary) }`

- [ ] **Step 1: Write failing tests for `AVX2` CPU Monte-Carlo, `OpenCL.dll` `RTX 4060` dispatch, and `P50 <= P75 <= P90` quantile invariants**

Create `rust_v2/src/gpu_mc.rs` with `#[cfg(test)] mod tests`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::GridInfo;
    use crate::json::parse_json;
    use crate::wire::parse_match_config;

    #[test]
    fn test_crowd_mc_cpu_and_gpu_quantiles_monotonic_on_mock_q11() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mock_s = std::fs::read_to_string(root.join(".bench/vn/mock_contest_maps.json")).unwrap();
        let mock_j = parse_json(&mock_s).unwrap();
        let q11 = mock_j
            .get("maps")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .find(|m| m.get("name").and_then(|v| v.as_str()) == Some("Q11"))
            .unwrap();
        let cfg = parse_match_config(q11.get("config").unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);

        // 1. Forced AVX2 CPU 256-scenario path
        let cpu_mc = run_crowd_monte_carlo(&cfg, &g, &[], 16.0, cfg.day_steps[0], 2026, true, 25.0);
        assert_eq!(cpu_mc.backend, McBackendUsed::Avx2Cpu);
        assert_eq!(cpu_mc.num_scenarios, 256);

        let mut road_cnt = 0usize;
        for c in 0..cfg.num_cells {
            if cfg.is_road[c] != 0 {
                road_cnt += 1;
                assert!(cpu_mc.p50_stays[c] <= cpu_mc.p75_stays[c] + 1e-4);
                assert!(cpu_mc.p75_stays[c] <= cpu_mc.p90_stays[c] + 1e-4);
                assert!(cpu_mc.scenarios[0].step_cost_x4[c] <= cpu_mc.scenarios[2].step_cost_x4[c]);
            }
        }
        assert!(road_cnt > 0);

        // 2. Auto path (uses OpenCL RTX 4060 if available on PC 1, else clean Avx2Cpu fallback)
        // Warm once for one-time OpenCL kernel compilation, then time steady-state dispatch:
        let _warm = run_crowd_monte_carlo(&cfg, &g, &[], 16.0, cfg.day_steps[0], 2026, false, 50.0);
        let auto_mc = run_crowd_monte_carlo(&cfg, &g, &[], 16.0, cfg.day_steps[0], 2027, false, 20.0);
        if opencl_gpu_available() {
            assert_eq!(auto_mc.backend, McBackendUsed::OpenClGpu);
            assert_eq!(auto_mc.num_scenarios, 2048);
        }
        for c in 0..cfg.num_cells {
            if cfg.is_road[c] != 0 {
                assert!(auto_mc.p50_stays[c] <= auto_mc.p75_stays[c] + 1e-4);
                assert!(auto_mc.p75_stays[c] <= auto_mc.p90_stays[c] + 1e-4);
            }
        }
    }
}
```

- [ ] **Step 2: Run `rust_v2/build.ps1 -Test` to verify RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: FAIL (`gpu_mc.rs` unimplemented).

- [ ] **Step 3: Implement dynamic Win32 `OpenCL.dll` GPU engine + `AVX2` 256-scenario fallback (`gpu_mc.rs`)**

Implementation details:
1. **Dynamic `OpenCL.dll` loader (`OnceLock<Option<OpenClCtx>>`)**:
   - Declares `#[link(name = "kernel32")] extern "system" { fn LoadLibraryA(name: *const u8) -> *mut c_void; fn GetProcAddress(h: *mut c_void, sym: *const u8) -> *mut c_void; }`.
   - Loads `"OpenCL.dll\0"`. Queries `CL_DEVICE_TYPE_GPU = 4` first via `clGetPlatformIDs` / `clGetDeviceIDs`; if no GPU device exists on the machine (e.g., `PC 2` integrated graphics without GPU OpenCL or headless CI), returns `None` cleanly (`0` panics, `0` error popups).
   - Compiles an inline OpenCL C 1.2 kernel `hexudon_crowd_mc`:
     - Inputs: `neigh[1024 * 6]` (`int`), `step_cost[1024]` (`uchar`), `cell_attract[1024]` (`float` computed from inverse distance to active spots), `spawn_cells[128]` (`int`), `num_spawns`, `sim_horiz_steps` (`min(day_steps, 96)`), `num_cells`, `seed_lo`.
     - Global work size: `2048` threads (`1` scenario per work-item). Each thread advances `num_spawns` rival agents using Xorshift32 + roulette selection weighted by `cell_attract[nb] / step_cost[cur]`, accumulating `ushort local_stays[1024]` in private/local memory and writing road-cell counts to `out_stays[gid * num_roads + r_idx]` (`ushort`, `2048 * num_roads * 2` bytes `<= 1.2 MB` readback!).
   - Host reduces each road `r_idx` across the `2048` scenarios via a `64`-bin counting histogram (`stays` clamped `0..63`, `O(2048 + 64)` exact quantile extraction with zero sorting!), scaling by `(m_eff / simulated_teams) * (day_steps / sim_horiz_steps)` to emit exact `P50`, `P75`, `CVaR-P90` (`mean of top 10%`), `p_busy`, `p_jam`, and `[RoadScenario; 3]`.
2. **CPU `AVX2` 256-scenario fallback (`run_crowd_mc_cpu_256`)**:
   - Processes `32` batches of `8` parallel Xorshift32 lanes (`[u32; 8]` vectorized with AVX2 `_mm256_xor_si256` / `_mm256_slli_epi32` / `_mm256_srli_epi32`) over `min(day_steps, 64)` horizon steps and reduces via the identical `64`-bin histogram in `< 2.5 ms`.
3. **`CrowdFlowField::apply_mc_summary`**:
   - Updates `scenarios`, `p_busy_next`, `p_jam_next`, `marginal_road_risk`, and `eve_of_bottleneck_true` in place from `CrowdMcSummary`.
4. Export `pub mod gpu_mc;` in `rust_v2/src/lib.rs`.

- [ ] **Step 4: Run `rust_v2/build.ps1 -Test` to verify GREEN**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: `test_crowd_mc_cpu_and_gpu_quantiles_monotonic_on_mock_q11` PASSES cleanly on both CPU and `RTX 4060` OpenCL GPU.

- [ ] **Step 5: Commit Task 3 (explicit paths only)**

```powershell
git add -- rust_v2/src/lib.rs rust_v2/src/repr.rs rust_v2/src/gpu_mc.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): add dynamic OpenCL RTX 4060 2048-scenario Crowd MC & AVX2 fallback"
```

---

### Task 4: Asymmetric 2-PC LAN Cluster Protocol, `Commander` & `Core i5` `Worker` (`cluster.rs` + CLI `worker`)

**Files:**
- Create: `rust_v2/src/cluster.rs`
- Modify: `rust_v2/src/lib.rs`
- Modify: `rust_v2/src/main.rs`

**Interfaces:**
- Consumes: `crate::beam::{BeamConfig, ChokudaiBeamEngine}`, `crate::grid::{BitMask256, MAX_AGENTS, MAX_CELLS}`, `crate::json::{parse_json, to_json_string}`, `crate::pool::{PatrolColumn, RoutePool, SOURCE_BEAM_REMOTE_PC2}`, `crate::repr::{DayRepresentation, RoadScenario}`, `crate::seeder::{seed_day_fast, TacticalStyle}`, `crate::sim::simulate_day_trace`, `crate::polish::score_config_plan`, `crate::solver::SolverProblem`, `crate::wire::{parse_match_config, MatchConfig}`.
- Produces:
  - In `rust_v2/src/cluster.rs`:
    - `pub const CLUSTER_MAGIC: u32 = 0x4858_434C;`
    - `pub const CLUSTER_VERSION: u16 = 1;`
    - `pub const DEFAULT_CLUSTER_PORT: u16 = 9737;`
    - `pub const MSG_MATCH_INIT: u16 = 1; pub const MSG_DAY_BROADCAST: u16 = 2; pub const MSG_PREWARM_NEXT_DAY: u16 = 3; pub const MSG_HEARTBEAT: u16 = 4; pub const MSG_ROUTE_COLUMNS: u16 = 5; pub const MSG_ORACLE_SCORES: u16 = 6;`
    - `#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct ClusterHeader { pub magic: u32, pub version: u16, pub msg_type: u16, pub match_epoch: u32, pub day_idx: u16, pub flags: u16, pub payload_len: u32, pub checksum_fnv1a: u32 }`
    - `const _: [(); 24] = [(); std::mem::size_of::<ClusterHeader>()];`
    - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct EndgameArchetype { pub archetype_id: u16, pub end_cell: u16, pub end_fuel: i16 }`
    - `pub fn fnv1a_32(bytes: &[u8]) -> u32`
    - `pub fn encode_frame(msg_type: u16, match_epoch: u32, day_idx: u16, flags: u16, payload: &[u8]) -> Vec<u8>`
    - `pub fn decode_header(hdr_bytes: &[u8; 24]) -> Result<ClusterHeader, String>`
    - `pub struct ClusterCommander` (`pub fn bind(addr: &str) -> Result<Self, String>`, `pub fn local_addr(&self) -> String`, `pub fn connected_workers(&self) -> usize`, `pub fn broadcast_match_init(&self, match_epoch: u32, raw_cfg_json: &str, roles: &[i32])`, `pub fn broadcast_day(&self, match_epoch: u32, day_1idx: i32, budget_ms: u32, road_state: &[i32], spot_stocks: &[i32], match_chains: &BitMask256, agent_cells: &[i32], agent_fuels: &[i32], scenarios: &[RoadScenario; 3], archetypes: &[EndgameArchetype])`, `pub fn broadcast_prewarm(&self, match_epoch: u32, next_day_1idx: i32, road_state: &[i32], match_chains: &BitMask256, agent_cells: &[i32], agent_fuels: &[i32])`, `pub fn drain_day_results(&self, match_epoch: u32, day_1idx: i32, out_pool: &mut RoutePool, out_oracle: &mut Vec<(u16, i64)>) -> usize`, `pub fn shutdown(&self)`)
    - `pub struct ClusterWorkerHandle` (`pub fn stop(self)`) + `pub fn spawn_worker_background(connect_addr: String, worker_threads: usize) -> ClusterWorkerHandle` + `pub fn run_worker_blocking(connect_addr: &str, worker_threads: usize) -> Result<(), String>`
  - In `rust_v2/src/main.rs`:
    - Supports `hexudon worker --connect <IP:PORT> [--threads 0]` (blocking CLI mode for `PC 2`). Check existing `main.rs` before editing so all existing/concurrent subcommands (`play`, `bench-*`) remain untouched and add `--cluster-bind <IP:PORT>` where applicable.

- [ ] **Step 1: Write failing tests for 24-byte `ClusterHeader` FNV-1a codec, TCP loopback `Commander` <-> `Worker` streaming, and mid-day disconnect fault isolation**

Create `rust_v2/src/cluster.rs` with `#[cfg(test)] mod tests`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::BitMask256;
    use crate::json::parse_json;
    use crate::pool::RoutePool;
    use crate::repr::DayRepresentation;
    use crate::wire::parse_match_config;
    use std::time::{Duration, Instant};

    #[test]
    fn test_cluster_header_exact_24_bytes_and_checksum_rejection() {
        assert_eq!(std::mem::size_of::<ClusterHeader>(), 24);
        let payload = b"hexudon-2pc-test-payload";
        let mut frame = encode_frame(MSG_HEARTBEAT, 7, 3, 0, payload);
        assert_eq!(frame.len(), 24 + payload.len());

        let mut hdr_arr = [0u8; 24];
        hdr_arr.copy_from_slice(&frame[..24]);
        let hdr = decode_header(&hdr_arr).unwrap();
        assert_eq!(hdr.magic, CLUSTER_MAGIC);
        assert_eq!(hdr.msg_type, MSG_HEARTBEAT);
        assert_eq!(hdr.match_epoch, 7);
        assert_eq!(hdr.day_idx, 3);
        assert_eq!(hdr.checksum_fnv1a, fnv1a_32(payload));

        // Corrupt 1 payload byte -> checksum check must fail
        frame[25] ^= 0xFF;
        assert_ne!(hdr.checksum_fnv1a, fnv1a_32(&frame[24..]));
    }

    #[test]
    fn test_loopback_commander_worker_streams_columns_oracle_and_survives_kill() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let fm1_raw = std::fs::read_to_string(root.join("official/jp/maps/r1_m1.json")).unwrap();
        let cfg = parse_match_config(&parse_json(&fm1_raw).unwrap()).unwrap();
        let roles = vec![0i32; cfg.num_agents];

        let cmd = ClusterCommander::bind("127.0.0.1:0").unwrap();
        let addr = cmd.local_addr();
        let worker1 = spawn_worker_background(addr.clone(), 2);

        // Wait up to 300ms for TCP handshake
        let t0 = Instant::now();
        while cmd.connected_workers() == 0 && t0.elapsed() < Duration::from_millis(300) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cmd.connected_workers(), 1, "worker must connect over loopback");

        cmd.broadcast_match_init(1, &fm1_raw, &roles);
        let rs = vec![0i32; cfg.num_cells];
        let fuels = vec![cfg.fuel_limit; cfg.num_agents];
        let repr = DayRepresentation::build(
            &cfg, &rs, None, &cfg.spot_stock, &BitMask256::default(),
            &roles, &cfg.agent_starts, 1, None,
        );
        let archetypes = vec![
            EndgameArchetype { archetype_id: 0, end_cell: cfg.spot_cell[0] as u16, end_fuel: (cfg.fuel_limit / 2) as i16 },
            EndgameArchetype { archetype_id: 1, end_cell: cfg.spot_cell[1] as u16, end_fuel: (cfg.fuel_limit / 2) as i16 },
        ];
        cmd.broadcast_day(
            1, 1, 180, &rs, &cfg.spot_stock, &BitMask256::default(),
            &cfg.agent_starts, &fuels, &repr.crowd.scenarios, &archetypes,
        );

        let mut pool = RoutePool::new(cfg.num_agents);
        let mut oracle = Vec::new();
        let wait_dl = Instant::now() + Duration::from_millis(260);
        while Instant::now() < wait_dl && (pool.total_columns() <= cfg.num_agents || oracle.is_empty()) {
            cmd.drain_day_results(1, 1, &mut pool, &mut oracle);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(pool.total_columns() > cfg.num_agents, "PC 2 worker must stream PatrolColumns to PC 1 RoutePool");
        assert_eq!(oracle.len(), 2, "PC 2 worker must return Day d+1 Oracle scores for both archetypes");

        // Chaos test: kill worker abruptly, verify broadcast + drain returns in < 2ms with zero stall!
        worker1.stop();
        let t_kill = Instant::now();
        cmd.broadcast_day(
            1, 2, 120, &rs, &cfg.spot_stock, &BitMask256::default(),
            &cfg.agent_starts, &fuels, &repr.crowd.scenarios, &archetypes,
        );
        let mut oracle2 = Vec::new();
        let _ = cmd.drain_day_results(1, 2, &mut pool, &mut oracle2);
        assert!(t_kill.elapsed().as_secs_f64() * 1000.0 < 10.0, "Commander must never block when PC 2 disconnects");
        cmd.shutdown();
    }
}
```

- [ ] **Step 2: Run `rust_v2/build.ps1 -Test` to verify RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: FAIL (`cluster.rs` unimplemented).

- [ ] **Step 3: Implement `cluster.rs` and CLI `worker` subcommand in `main.rs`**

Implementation details:
1. **Binary Framing & Compact Serialization (`cluster.rs`)**:
   - Little-endian byte writer/reader (`BufWriterVec` / `ByteCursor`) with strict bounds checks on every `read_u8`/`read_u16`/`read_i32`/`read_slice` (`payload_len <= 4_194_304`) so malformed/truncated LAN packets return `Err` without ever panicking or OOM-allocating.
   - Serializes `PatrolColumn` compactly (`~60–180` bytes per column after run-length or direct `acts_kind`/`acts_val` packing).
2. **`ClusterCommander` (PC 1)**:
   - Binds `TcpListener` (`set_nonblocking(true)`), spawns 1 lightweight I/O coordinator thread owning connected `TcpStream`s (`set_nodelay(true)`, `set_read_timeout(Some(Duration::from_millis(2)))`, `set_write_timeout(Some(Duration::from_millis(5)))`).
   - Stores latest `MatchInit` frame so if `PC 2` connects or reconnects mid-match (`Day 3`), the I/O thread immediately replays `MSG_MATCH_INIT` before forwarding the next `MSG_DAY_BROADCAST`!
   - Inbound `MSG_ROUTE_COLUMNS` and `MSG_ORACLE_SCORES` push into a lock-light `Mutex<VecDeque<InboundMsg>>` drained in `< 0.05 ms` by `drain_day_results` (discarding stale `(match_epoch, day_idx)` automatically).
3. **`ClusterWorker` (`PC 2` `Core i5`)**:
   - Connects via `TcpStream::connect_timeout(..., Duration::from_millis(250))` with `100 ms` auto-reconnect loop until `stop_flag` is set. **Zero** HTTP client imports.
   - On `MSG_DAY_BROADCAST`:
     - Flushes any matching cached `PreWarmPool` columns for `day_idx` immediately (`< 1 ms`).
     - Splits `worker_threads` via `std::thread::scope`:
       - **Oracle worker(s)**: evaluates each `EndgameArchetype` on `day_1idx + 1` (if `day_1idx < total_days`) using ultra-fast `seed_day_fast` (`Blitz` + `Balanced`) across `P50` and `CVaR-P90` scenarios (`0.65 * score_p50 + 0.35 * score_p90`) and sends `MSG_ORACLE_SCORES`.
       - **Chokudai Beam worker(s)**: runs `ChokudaiBeamEngine::search_patrol_columns` with diversified worker seed `0xC0FE_BABE_2026 ^ (day_idx as u64 * 1315423911)` and sends `MSG_ROUTE_COLUMNS` (`SOURCE_BEAM_REMOTE_PC2`).
   - On `MSG_PREWARM_NEXT_DAY`: runs `120 ms` `ChokudaiBeamEngine` on `next_day_1idx` and caches resulting columns for instant flush when the server advances the turn.
4. **CLI `worker` subcommand (`rust_v2/src/main.rs`)**:
   - Inspect current `rust_v2/src/main.rs` first! Add support for `hexudon worker --connect <HOST:PORT> [--threads <N>]` invoking `hexudon_v2::cluster::run_worker_blocking(addr, threads)` without disturbing any other subcommand in `main.rs`.
5. Export `pub mod cluster;` in `rust_v2/src/lib.rs`.

- [ ] **Step 4: Run `rust_v2/build.ps1 -Test` to verify GREEN**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: Both `test_cluster_header_exact_24_bytes_and_checksum_rejection` and `test_loopback_commander_worker_streams_columns_oracle_and_survives_kill` PASS in `< 1s`.

- [ ] **Step 5: Commit Task 4 (explicit paths only)**

```powershell
git add -- rust_v2/src/lib.rs rust_v2/src/cluster.rs rust_v2/src/main.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): add non-blocking 2-PC HXCL TCP cluster Commander & Core i5 Worker"
```

---

### Task 5: Matheuristic Solver Wiring, Crowd-Aware Role Rollout, Adaptive Early-Stop & Full Benchmark Verification

**Files:**
- Modify: `rust_v2/src/roles.rs`
- Modify: `rust_v2/src/solver.rs`
- Update (local gitignored peer note): `.collab/from_peer.md`

**Interfaces:**
- Consumes: `repr.rs`, `pool.rs`, `beam.rs`, `gpu_mc.rs`, `cluster.rs`, `roles.rs`, `seeder.rs`, `polish.rs`, `solver.rs`.
- Produces:
  - In `rust_v2/src/roles.rs`:
    - `pub fn allocate_fleet_roles_crowd(cfg: &MatchConfig, rollout_budget_ms: f64, enable_mc_crowd: bool) -> Vec<i32>` (wired into `allocate_fleet_roles` when `cfg.players >= 6 && rollout_budget_ms >= 40.0` so `{0R, 1R, 2R}` candidates are evaluated under realistic multi-team road congestion `P50`/`P90` rather than only `smooth_rs = 0`!).
  - In `rust_v2/src/solver.rs`:
    - `pub struct MatheuristicOptions<'a> { pub crowd_hist: Option<&'a CrowdStateHistory>, pub parsed_others: &'a [OpponentTeamObs], pub commander: Option<&'a ClusterCommander>, pub match_epoch: u32, pub enable_gpu_mc: bool, pub enable_early_stop: bool }`
    - `pub fn solve_day_matheuristic(cfg: &MatchConfig, road_state: &[i32], prev_road_stays: Option<&[i32]>, spot_stocks: &[i32], match_collected_chains: &BitMask256, agent_types: &[i32], agent_cells: &[i32], agent_fuels: &[i32], current_day_1idx: i32, time_budget_ms: f64, seed: u64, num_threads: usize, opts: MatheuristicOptions<'_>) -> DaySolveSummary`
    - Existing `pub fn solve_day_full(...) -> DaySolveSummary` delegates directly to `solve_day_matheuristic(..., MatheuristicOptions::default())`, preserving 100% signature compatibility across `solver.rs`, `http_client.rs`, `arena.rs`, and `lib.rs`!

- [ ] **Step 1: Write failing tests for `solve_day_matheuristic` (1-PC vs 2-PC cluster + Adaptive Early-Stop ceiling trigger)**

Add to `rust_v2/src/solver.rs` `#[cfg(test)] mod tests`:

```rust
#[test]
fn test_solve_day_matheuristic_early_stop_and_2pc_cluster_integration() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let prac_s = std::fs::read_to_string(root.join(".bench/vn/practice_maps.json")).unwrap();
    let prac_j = crate::json::parse_json(&prac_s).unwrap();
    let q2 = &prac_j.get("maps").unwrap().as_arr().unwrap()[1]; // Q2: 32 chains, fast ceiling hit
    let cfg = crate::wire::parse_match_config(q2.get("config").unwrap()).unwrap();
    let roles = crate::roles::allocate_fleet_roles(&cfg, 80.0);
    let rs = vec![0i32; cfg.num_cells];
    let fuels = vec![cfg.fuel_limit; cfg.num_agents];

    // 1. Verify Adaptive Early-Stop stops well before a 1500ms budget once 32/32 ceiling plateaus
    let t0 = Instant::now();
    let res_es = solve_day_matheuristic(
        &cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        1500.0,
        2026,
        4,
        MatheuristicOptions {
            enable_early_stop: true,
            ..MatheuristicOptions::default()
        },
    );
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(res_es.daily_chains, cfg.num_chains as i32);
    assert!(
        elapsed_ms < 1100.0,
        "Adaptive Early-Stop must save response time on ceiling hit (took {:.1}ms / 1500ms)",
        elapsed_ms
    );

    // 2. Verify 2-PC loopback Commander + Worker integration inside solve_day_matheuristic
    let cmd = crate::cluster::ClusterCommander::bind("127.0.0.1:0").unwrap();
    let worker = crate::cluster::spawn_worker_background(cmd.local_addr(), 2);
    let tw = Instant::now();
    while cmd.connected_workers() == 0 && tw.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let q2_raw = crate::json::to_json_string(q2.get("config").unwrap());
    cmd.broadcast_match_init(99, &q2_raw, &roles);

    let res_2pc = solve_day_matheuristic(
        &cfg,
        &rs,
        None,
        &cfg.spot_stock,
        &BitMask256::default(),
        &roles,
        &cfg.agent_starts,
        &fuels,
        1,
        260.0,
        2026,
        4,
        MatheuristicOptions {
            commander: Some(&cmd),
            match_epoch: 99,
            enable_gpu_mc: true,
            enable_early_stop: false,
            ..MatheuristicOptions::default()
        },
    );
    worker.stop();
    cmd.shutdown();

    let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);
    let tr = crate::sim::simulate_day_trace(
        &g, cfg.day_steps[0], cfg.fuel_limit, cfg.num_spots, cfg.num_agents,
        &cfg.cell_spot, &cfg.spot_chain, &cfg.spot_stock, &roles,
        &cfg.agent_starts, &fuels, None, &res_2pc.plan, true,
    );
    assert!(tr.valid, "2-PC matheuristic strict trace failed err={}", tr.error_code);
    assert_eq!(tr.daily_chains, cfg.num_chains as i32);
}
```

- [ ] **Step 2: Run `rust_v2/build.ps1 -Test` to verify RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test`
Expected: FAIL (`solve_day_matheuristic` / `MatheuristicOptions` not yet defined).

- [ ] **Step 3: Implement `solve_day_matheuristic` in `solver.rs` and crowd-aware rollout in `roles.rs`**

Implementation pipeline inside `solve_day_matheuristic`:
1. **3-Tensor + Crowd MC Pre-Pass (`< 12 ms` budget cap when `time_budget_ms >= 80.0`)**:
   - Builds `let mut repr = DayRepresentation::build(...)`.
   - If `opts.enable_gpu_mc && cfg.players >= 4 && time_budget_ms >= 80.0`: runs `gpu_mc::run_crowd_monte_carlo(..., timeout_ms = 10.0)` and applies `repr.crowd.apply_mc_summary(&cfg, &mc)`.
   - Injects `repr.crowd.marginal_road_risk` and `repr.potential.spot_bridge_potential` into `prob.road_pen`, `prob.spot_bonus`, `prob.eve_of_bottleneck |= repr.crowd.eve_of_bottleneck_true`, and `prob.fragile_roads |= repr.crowd.fragile_roads_true` (fixing the `players >= 7` blind spot across all SA moves and APSP modes!).
2. **Non-Blocking `PC 2` Broadcast (`< 0.3 ms`)**:
   - If `let Some(cmd) = opts.commander`: builds top-`16` `EndgameArchetype`s from spot/relay hubs and calls `cmd.broadcast_day(...)`.
3. **Hybrid Generation into `RoutePool`**:
   - Inserts `seed_blitz` + `seed_bal` (`SOURCE_SEEDER`) into `RoutePool`.
   - Runs Wave 1 `solve_day_core` (with ceiling-aware early exit check when `opts.enable_early_stop` hits `active_chain_ceiling` and plateaus for `(time_budget_ms * 0.18).clamp(80.0, 500.0)` after `(time_budget_ms * 0.35).clamp(180.0, 1200.0)`), inserting resulting plans into `RoutePool` (`SOURCE_ALNS`).
   - Allocates `12%` of remaining pre-polish budget (`15..140 ms`) to `ChokudaiBeamEngine::search_patrol_columns` (`SOURCE_BEAM_LOCAL`), inserting into `RoutePool`.
   - Runs conditional Wave 2 Chain Rescue if `daily_chains < active_chain_ceiling`, inserting `seed_eco` + `w2_plan` into `RoutePool`.
4. **Remote Drain + `ExactSetPackingStitcher` + Closed-Loop Polish**:
   - Drains `PC 2` `SOURCE_BEAM_REMOTE_PC2` columns and `oracle_scores` via `cmd.drain_day_results(...)`.
   - Runs `ExactSetPackingStitcher::stitch_best(&prob, Some(&repr), &pool, Some(&oracle_scores), stitch_ms)` (`10..40 ms`) and pushes `stitched.plan` into `raw_plans` right before `polish::polish_and_boost_day`!
   - Strict `simulate_day_trace(..., true)` tournament gate selects the highest `canonical_plan_score` among `stitched + polished + raw_plans + emergency_wait` (`0` invalid plans ever returned!).
   - If `let Some(cmd) = opts.commander` and `!prob.is_last_day`: calls `cmd.broadcast_prewarm(...)` with `best_trace.end_cells` and `best_trace.end_fuels` so `PC 2` pre-warms Day `d+1` during server turn transition!

- [ ] **Step 4: Run full unit test suite, ablation benchmarks (`final_m1`, `semi_m4`, `Q1..Q5`, `Match 14`), and 192-test Python backwards-compatibility suite**

Run:
```powershell
powershell -ExecutionPolicy Bypass -File rust_v2/build.ps1 -Test; if ($LASTEXITCODE -eq 0) {
    $env:HEXUDON_E2E = "1"
    python -m pytest --ignore=tests/test_native_parity.py --ignore=tests/test_redteam_fuzz.py -q
}
```
And run the offline Rust benchmark on `final_m1`, `semi_m4`, `Q1..Q5`, and `Match 14` (`Q01, Q05, Q11, Q18`) (using `.\rust_v2\bin\hexudon.exe` if `arena.rs` is present, or a focused Rust `#[ignore]` bench test `cargo +stable-x86_64-pc-windows-gnu test --release --target x86_64-pc-windows-gnullvm --manifest-path rust_v2/Cargo.toml bench_ablation_suite -- --ignored --nocapture`):
- Verify `0` invalid actions (`100%` strict validity across all maps & days).
- Verify non-decreasing or strictly higher scores on `final_m1`, `semi_m4`, `Q1..Q5`, and 20-team `Match 14` (`Q01, Q05, Q11, Q18`).
- Verify `192 passed` in Python `pytest`.

- [ ] **Step 5: Commit Task 5 (explicit paths only) and append completion summary to `.collab/from_peer.md`**

```powershell
git status --short
git add -- rust_v2/src/roles.rs rust_v2/src/solver.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): wire 3-tensor repr, RTX 4060 MC, RoutePool set-packing & 2-PC cluster into solver"
```
Append benchmark numbers and CLI usage (`PC 1` `--cluster-bind 0.0.0.0:9737`, `PC 2` `hexudon.exe worker --connect 192.168.137.1:9737`) to `.collab/from_peer.md`.
