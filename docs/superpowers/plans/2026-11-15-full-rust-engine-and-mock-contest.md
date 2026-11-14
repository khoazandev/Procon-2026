# Full-Rust HEXUDON Engine, CLI & 31-Map Mock Contest Verification Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Migrate the entire Procon-2026 HEXUDON competitive pipeline into a zero-dependency standalone Rust engine & CLI (`rust_v2/bin/hexudon.exe`) while preserving `rust_v2/bin/hexudon_v2.dll` backwards compatibility, and verify `#1` championship performance across all **31 maps** (`8` VN Mock Contest + `5` VN Practice + `18` JP Official).

**Architecture:** Modularize `rust_v2/` into focused zero-dependency `std` Rust modules (`json`, `grid`, `sim`, `wire`, `solver`, `polish`, `seeder`, `roles`, `http_client`, `arena`, `main`, `lib`) compiled statically (`-C target-cpu=native -C link-arg=-static`) into both `hexudon.exe` and `hexudon_v2.dll`. Support long-horizon (`255`-step, `526`-fuel, `MAX_ACT_PER_AGENT = 1024` heap-backed) and multi-branch GTSP (`32` spots / `15–20` chains via `Op 9`) maps from `Match 14: Mock Contest`, eliminate all `~250ms/day` Python pre/post overhead via native Rust Closed-Loop Post-Polish + Stage 2 Free-Fuel Booster, and verify via an offline 20-team parallel `MultiTeamArena` plus local TCP mock HTTP loopback tests.

**Tech Stack:** Rust 2021 (`cargo +stable-x86_64-pc-windows-gnu`, target `x86_64-pc-windows-gnullvm`, zero `crates.io` dependencies), LLVM-MinGW UCRT (`clang++`), `std::net::TcpStream` + Windows `curl.exe` (`Schannel` HTTPS), PowerShell 5.1, Python 3.12 (`pytest` backwards-compatibility regression only).

**Spec:** `docs/superpowers/specs/2026-11-15-full-rust-engine-and-mock-contest-design.md`

## Global Constraints

- **Zero External Crates:** `rust_v2/Cargo.toml` MUST have zero `[dependencies]` (`~/.cargo/registry/cache` is offline/empty). Use only Rust `std` and Windows system `curl.exe` (for `https://` URLs).
- **Strict Peer CLI Isolation:** NEVER read-modify, overwrite, revert, stage, or clean any file owned or modified by the concurrent 2nd CLI (`README.md`, `client.py`, `http_client.py`, `solver/*`, `tools/*`, `ASSUMPTIONS.md`, `REPORT.md`, `bench/`, `build_native.ps1`, `docs_analysis/`, `fast_core/`, `redteam/`, `solver_exact/`, `strategy/`, `tests/test_native_parity.py`, `tests/test_redteam_fuzz.py`, `.collab/from_peer.md`). NEVER run `git add .`, `git add -A`, `git clean`, or `git checkout -- .`; always `git add` explicit `rust_v2/...` or `docs/...` or `.gitignore` paths only.
- **Offline VN Server Safety:** NEVER `POST` actions, agent-types, or resets to `https://hexudon.hairbui76.id.vn` during tests or benchmarks. Store `0` tokens, passwords, or credentials in `.bench/vn/*.json` or any committed file.
- **Dual Binary Backwards Compatibility:** `rust_v2/build.ps1` MUST build both `rust_v2/bin/hexudon.exe` and `rust_v2/bin/hexudon_v2.dll`, preserving all 5 C ABI exports (`hx_version`, `hx_simulate_day`, `hx_compute_apsp`, `hx_solve_day`, `hx_solve_day_v2`) and passing `192/192` existing Python `pytest` tests.
- **Heap-Backed Thread Workspaces:** `MAX_ACT_PER_AGENT = 1024`, `ACT_SAFE_CAP = 1008`. Large buffers in `DecodeWorkspace` and `SimTraceResult` MUST use `Vec` heap allocation (`vec![...]`) rather than stack arrays so Windows threads (`1–2 MB` default stack) NEVER stack-overflow in either debug (`cargo test`) or release builds.
- **Wire Terrain Mapping Exactness:** Official JSON wire terrain (`0=PLAIN, 1=ROAD, 2=MOUNTAIN, 3=POND`) MUST map via `WIRE_TO_INTERNAL_TERRAIN = [0, 3, 1, 2]` to internal `GridInfo` terrain (`0=PLAIN [2s/1f], 1=MOUNTAIN [3s/2f], 2=POND [impassable], 3=ROAD [1/2/4s, 2f]`).
- **PowerShell 5.1 Compatibility:** Never use `&&` in PowerShell commands; chain commands with `; if ($LASTEXITCODE -eq 0) { ... }`. Cargo binary is at `"$env:USERPROFILE\.cargo\bin\cargo.exe"`.

---

### Task 1: Sanitized Mock Contest Dataset, Dual-Target Build, & Core Foundation (`json.rs`, `grid.rs`, `sim.rs`, `wire.rs`)

**Files:**
- Modify: `.gitignore`
- Create: `.bench/vn/mock_contest_maps.json` (gitignored local benchmark file)
- Modify: `rust_v2/Cargo.toml`
- Modify: `rust_v2/build.ps1`
- Create: `rust_v2/src/json.rs`
- Create: `rust_v2/src/grid.rs`
- Create: `rust_v2/src/sim.rs`
- Create: `rust_v2/src/wire.rs`
- Create: `rust_v2/src/solver.rs`
- Create: `rust_v2/src/main.rs`
- Modify: `rust_v2/src/lib.rs`

**Interfaces:**
- Consumes: Cached VN snapshot at `C:\Users\Lenovo\.gemini\antigravity-cli\brain\483ac2ce-e96a-4526-aac7-436c56d6a2ac\scratch\vn_snapshot.json` (read-only extraction of `Match 14: Mock Contest`), `.bench/vn/practice_maps.json`, `official/jp/maps/r1_m1.json`, existing `rust_v2/src/lib.rs`.
- Produces:
  - `rust_v2/src/json.rs`: `pub enum JsonVal { Null, Bool(bool), Num(f64), Str(String), Arr(Vec<JsonVal>), Obj(Vec<(String, JsonVal)>) }`, `pub fn parse_json(src: &str) -> Result<JsonVal, String>`, `pub fn to_json_string(val: &JsonVal) -> String`, plus helper methods `get(&str)`, `as_i32()`, `as_f64()`, `as_bool()`, `as_str()`, `as_arr()`, `as_obj()`.
  - `rust_v2/src/grid.rs`: `pub const INF_DIST: i32`, `pub const MAX_CELLS: usize = 1024`, `pub const MAX_AGENTS: usize = 8`, `pub const MAX_SPOTS: usize = 256`, `pub const MAX_CHAINS: usize = 256`, `pub const MAX_ACT_PER_AGENT: usize = 1024`, `pub const ACT_SAFE_CAP: usize = 1008`, `pub const MAX_FRONT: usize = 24`, `pub struct GridInfo`, `pub struct BitMask256`, `pub struct SplitMix64`, `pub fn compute_sssp_mode(...)`, `pub fn direction_between_cells(grid: &GridInfo, u: i32, v: i32) -> Option<i32>`.
  - `rust_v2/src/sim.rs`: `pub struct FlatPlan`, `pub struct SimEvalOut`, `pub fn simulate_internal_fast(...)`, `pub struct SimTraceResult`, `pub fn simulate_day_trace(...) -> SimTraceResult`, `pub struct TrafficTracker` (`new(busy: f64, jammed: f64)`, `record_stays(day_1idx: usize, stays: &[i32], is_road: &[u8])`, `compute_road_state(day_1idx: usize, n_cells: usize, is_road: &[u8], num_teams: i32) -> Vec<i32>`).
  - `rust_v2/src/wire.rs`: `pub const WIRE_TO_INTERNAL_TERRAIN: [i32; 4] = [0, 3, 1, 2]`, `pub struct SpotDef`, `pub struct MatchConfig`, `pub struct AgentDayObs`, `pub struct DayInfo`, `pub fn parse_match_config(v: &JsonVal) -> Result<MatchConfig, String>`, `pub fn parse_day_info(v: &JsonVal) -> Result<DayInfo, String>`, `pub fn encode_wire_plan(num_agents: usize, plan: &FlatPlan) -> Vec<Vec<i32>>`, `pub fn decode_wire_plan(grid: &GridInfo, agent_cells: &[i32], wire: &[Vec<i32>]) -> Result<FlatPlan, String>`, `pub fn make_emergency_wait_plan(num_agents: usize, day_steps: i32) -> FlatPlan`.
  - `rust_v2/src/solver.rs`: Houses existing `SolverProblem`, heap-backed `DecodeWorkspace`, `CandidateState`, `DecodedMetrics`, `decode_and_score` (updated to `ACT_SAFE_CAP = 1008` in place of hardcoded `485/490/500`), `mutate_candidate`, and `pub fn solve_day_v2_entry(...)` called by `lib.rs` C ABI.

- [ ] **Step 1: Sanitize `.bench/vn/mock_contest_maps.json` and update `.gitignore` + `Cargo.toml` + `build.ps1`**

Add `rust_v2/bin/*.exe` below `rust_v2/bin/*.dll` in `.gitignore`. Extract the 8 `Match 14: Mock Contest` maps (`Q01..Q06, Q11, Q18`) into `.bench/vn/mock_contest_maps.json` with zero tokens/credentials:

```powershell
python -c "import json, pathlib; snap = json.load(open(r'C:\Users\Lenovo\.gemini\antigravity-cli\brain\483ac2ce-e96a-4526-aac7-436c56d6a2ac\scratch\vn_snapshot.json', encoding='utf-8')); m14 = next(m for m in snap['matches'] if m['id'] == 14); maps = []; [maps.append(dict(name=q['name'], qid=q['qid'], ceiling=len(set(s['brand'] for s in q['config']['spots'])) * len(q['config']['daySteps']), config=q['config'], top1=None, leaderboard=[])) for q in m14['questions']]; out = dict(match_id=14, match_name='Mock Contest', captured_at='2026-11-15T00:00:00+07:00', maps=maps); p = pathlib.Path('.bench/vn/mock_contest_maps.json'); p.parent.mkdir(parents=True, exist_ok=True); p.write_text(json.dumps(out, indent=2), encoding='utf-8'); print('Extracted', len(maps), 'maps:', [m['name'] for m in maps])"
```

Update `rust_v2/Cargo.toml`:
```toml
[package]
name = "hexudon_v2"
version = "0.3.0"
edition = "2021"

[lib]
name = "hexudon_v2"
crate-type = ["cdylib", "rlib"]

[[bin]]
name = "hexudon"
path = "src/main.rs"

[profile.release]
opt-level = 3
lto = "fat"
codegen-units = 1
panic = "abort"
strip = true
```

Update `rust_v2/build.ps1` to accept `param([switch]$Test)` and copy both `hexudon_v2.dll` and `hexudon.exe` into `rust_v2/bin/`:
```powershell
param([switch]$Test)
$ErrorActionPreference = "Stop"

$RustRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $RustRoot "bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

$Clang = (Get-Command clang++ -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1)
if (-not $Clang) {
    $Found = Get-ChildItem -Path "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT*\llvm-mingw*\bin\clang++.exe", "$env:LOCALAPPDATA\Programs\llvm-mingw*\bin\clang++.exe", "C:\llvm-mingw*\bin\clang++.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Found) { $Clang = $Found.FullName }
}
if (-not $Clang) { throw "clang++ (LLVM-MinGW UCRT) not found." }

$ClangDir = Split-Path -Parent $Clang
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$env:PATH = "$ClangDir;$CargoBin;$env:PATH"
$CargoToml = Join-Path $RustRoot "Cargo.toml"

if ($Test) {
    & cargo +stable-x86_64-pc-windows-gnu test --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed with exit code $LASTEXITCODE" }
}

$sw = [System.Diagnostics.Stopwatch]::StartNew()
$prevFlags = $env:RUSTFLAGS
$env:RUSTFLAGS = "-C target-cpu=native -C link-arg=-static"
try {
    & cargo +stable-x86_64-pc-windows-gnu build --release --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml
    if ($LASTEXITCODE -ne 0) { throw "rust_v2 build failed with exit code $LASTEXITCODE" }
} finally {
    $env:RUSTFLAGS = $prevFlags
}

$RelDir = Join-Path $RustRoot "target\x86_64-pc-windows-gnullvm\release"
$DllOut = Join-Path $BinDir "hexudon_v2.dll"
$ExeOut = Join-Path $BinDir "hexudon.exe"
Copy-Item (Join-Path $RelDir "hexudon_v2.dll") $DllOut -Force
Copy-Item (Join-Path $RelDir "hexudon.exe") $ExeOut -Force
$sw.Stop()
Write-Host ("Built {0} ({1:N0} B) & {2} ({3:N0} B) in {4:N2}s" -f $DllOut, (Get-Item $DllOut).Length, $ExeOut, (Get-Item $ExeOut).Length, $sw.Elapsed.TotalSeconds)
```

- [ ] **Step 2: Extract `grid.rs`, `sim.rs`, and `solver.rs` from `lib.rs`, create stub `json.rs`, `wire.rs`, `main.rs`, and write failing TDD tests**

Split existing `rust_v2/src/lib.rs` cleanly into:
- `grid.rs`: `MAX_CELLS = 1024`, `MAX_AGENTS = 8`, `MAX_SPOTS = 256`, `MAX_CHAINS = 256`, `MAX_ACT_PER_AGENT = 1024`, `ACT_SAFE_CAP = 1008`, `MAX_FRONT = 24`, `EVEN_DX/DY`, `ODD_DX/DY`, `GridInfo`, `BitMask256`, `SplitMix64`, `compute_sssp_mode`, `direction_between_cells`.
- `sim.rs`: `FlatPlan`, `SimEvalOut`, `simulate_internal_fast`, plus `SimTraceResult` (`valid: bool`, `error_code: i32`, `end_cells: [i32; MAX_AGENTS]`, `end_fuels: [i32; MAX_AGENTS]`, `udons: i32`, `daily_chains: i32`, `daily_chain_mask: BitMask256`, `agent_collected_spots: [BitMask256; MAX_AGENTS]`, `end_spot_stocks: Vec<i32>`, `stays: Vec<i32>`, `trace_cells: Vec<[i32; MAX_AGENTS]>`, `trace_fuels: Vec<[i32; MAX_AGENTS]>`) and `TrafficTracker`.
- `solver.rs`: Existing `SolverProblem`, `CandidateState`, `DecodedMetrics`, heap-backed `DecodeWorkspace` (`p_kind: Vec<[i32; MAX_ACT_PER_AGENT]>` allocated via `vec![[0; MAX_ACT_PER_AGENT]; MAX_AGENTS]` so stack frame is `< 512 bytes`!), `decode_and_score` (replacing hardcoded `485`, `490`, `500` caps with `ACT_SAFE_CAP - 16`, `ACT_SAFE_CAP - 8`, `ACT_SAFE_CAP`), `mutate_candidate`, and `solve_day_v2_raw`.
- `lib.rs`: `pub mod json; pub mod grid; pub mod sim; pub mod wire; pub mod solver;` + the 5 `#[no_mangle] pub extern "C"` exports (`hx_version`, `hx_simulate_day`, `hx_compute_apsp`, `hx_solve_day_v2`, `hx_solve_day`).

Write TDD unit tests in `json.rs`, `wire.rs`, and `sim.rs` BEFORE implementing `parse_json`, `parse_match_config`, `encode_wire_plan`, and `TrafficTracker::compute_road_state`:
```rust
// In rust_v2/src/wire.rs #[cfg(test)] mod tests:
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
    assert_eq!(g.is_pond[3], 1);                          // POND
}

#[test]
fn test_encode_decode_wire_coalesces_waits_and_roundtrips() {
    let mut plan = crate::sim::FlatPlan::default();
    plan.offsets[0] = 0;
    plan.kinds[0] = 0; plan.vals[0] = 2; // East
    plan.kinds[1] = 1; plan.vals[1] = 3; // Wait 3
    plan.kinds[2] = 1; plan.vals[2] = 4; // Wait 4 -> coalesced to -7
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
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mock_s = std::fs::read_to_string(root.join(".bench/vn/mock_contest_maps.json")).unwrap();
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
```

- [ ] **Step 3: Run `cargo test` to verify RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test`
Expected: FAIL on unimplemented `parse_json` / `parse_match_config` / `encode_wire_plan`.

- [ ] **Step 4: Implement `json.rs`, `sim.rs` (`simulate_day_trace` + `TrafficTracker`), and `wire.rs` completely**

Key implementation requirements:
1. `json.rs`: Complete UTF-8 recursive-descent JSON parser supporting strings with `\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`, `\uXXXX` escapes, negative/decimal/scientific numbers (`str::parse::<f64>()`), booleans, `null`, nested arrays, and nested objects, plus compact `to_json_string` escaping control chars and quotes.
2. `sim.rs`:
   - `simulate_day_trace`: Exact tick-by-tick simulator (`t = 0..=day_steps`) matching `hx_simulate_day` and `core/simulator.py`:
     - At `t = 1..=day_steps` Reflect phase: finish arriving moves (`free_at[a] == t`, deduct `pend_fuel[a]` for `PATROL`), collect stocked spots (`agent_type == 0`, once per spot per agent per day, decrement `stock[sp]`), refuel co-located patrols (`agent_type == 1` on same cell sets patrol `fuel = fuel_limit`), increment `stays[cell[a]] += 1`, and push `(cell, fuel)` frame for `t`.
     - At `t = 0..day_steps` Action phase: when `free_at[a] == t`, pop next action; in `strict = true` mode reject missing/leftover actions, `WAIT <= 0` or `t + val > day_steps`, invalid dir, `POND` target, `t + step_cost > day_steps`, or `fuel < pend_fuel` on arrival.
   - `TrafficTracker`: Stores `daily_stops: Vec<Vec<i32>>` indexed by `day_1idx`. For `day == 1`, all cells `0` (`SMOOTH`). For `day == 2`, `flow = stops[1][c] as f64 / teams`. For `day >= 3`, `flow = (stops[day-1][c] + stops[day-2][c]) as f64 / teams`. Road cells get `0` if `flow < busy`, `1` if `flow < jammed`, else `2`.
3. `wire.rs`:
   - `parse_match_config`: Supports both `"problem"` (`procon-server` files: `width`, `height`, `cells`, `agentStarts`, `players = teams.len().max(1)`) and live/VN schema (`map.width`, `map.height`, `map.cells`, `agents`, `players`). Maps each cell `c` via `WIRE_TO_INTERNAL_TERRAIN[c as usize]`. Maps `spots` (`pos`, `brand`, `stocks`), builds sorted unique `chain_ids_sorted`, assigns `spot_chain[i]` to dense index `0..num_chains`, populates `cell_spot: Vec<i32>` (`-1` default).
   - `parse_day_info`: Parses `day` (0-indexed server day), `endsAt` (`Option<f64>`), `agents` (`pos`, `fuel`, optional `kind`), `traffics` (`pos`, `status`), `others`.
   - `encode_wire_plan` & `decode_wire_plan`: Coalesces adjacent `WAIT` actions into single negative integer `-total_wait`; validates hex neighbor bounds and non-`POND` target on decode.

- [ ] **Step 5: Run `rust_v2\build.ps1 -Test` and Python `pytest` to verify GREEN**

Run:
```powershell
powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test
if ($LASTEXITCODE -eq 0) { python -m pytest tests/test_rust_v2.py -q }
```
Expected: All Rust unit tests PASS, both `hexudon_v2.dll` and `hexudon.exe` built in `< 15s`, and `tests/test_rust_v2.py` PASSES.

- [ ] **Step 6: Commit Task 1 (explicit paths only!)**

```powershell
git add .gitignore rust_v2/Cargo.toml rust_v2/build.ps1 rust_v2/src/lib.rs rust_v2/src/main.rs rust_v2/src/json.rs rust_v2/src/grid.rs rust_v2/src/sim.rs rust_v2/src/wire.rs rust_v2/src/solver.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): modularize core engine, add JSON/wire codecs & dual exe+dll build"
```

---

### Task 2: GTSP `Op 9`, Fast Tactical Seeder (`seeder.rs`), Role Rollout (`roles.rs`), & Closed-Loop Post-Polish (`polish.rs`)

**Files:**
- Modify: `rust_v2/src/solver.rs`
- Create: `rust_v2/src/seeder.rs`
- Create: `rust_v2/src/roles.rs`
- Create: `rust_v2/src/polish.rs`
- Modify: `rust_v2/src/lib.rs`

**Interfaces:**
- Consumes: `GridInfo`, `BitMask256`, `SplitMix64` (`grid.rs`), `FlatPlan`, `SimTraceResult`, `simulate_day_trace`, `TrafficTracker` (`sim.rs`), `MatchConfig` (`wire.rs`).
- Produces:
  - `rust_v2/src/seeder.rs`:
    - `#[derive(Clone, Copy, PartialEq, Eq)] pub enum TacticalStyle { Blitz, Balanced, Eco }`
    - `pub struct SeedDayOut { pub plan: FlatPlan, pub spot_tours: Vec<Vec<i32>> }`
    - `pub fn seed_day_fast(cfg: &MatchConfig, road_state: &[i32], spot_stocks: &[i32], match_collected_chains: &BitMask256, agent_types: &[i32], agent_cells: &[i32], agent_fuels: &[i32], current_day_1idx: i32, style: TacticalStyle) -> SeedDayOut`
  - `rust_v2/src/roles.rs`:
    - `pub fn allocate_fleet_roles(cfg: &MatchConfig, rollout_budget_ms: f64) -> Vec<i32>` (returns `0 = PATROL`, `1 = REFUEL` for each `0..cfg.num_agents`).
  - `rust_v2/src/polish.rs`:
    - `pub fn canonical_plan_score(prob: &SolverProblem, trace: &SimTraceResult) -> i64`
    - `pub fn polish_and_boost_day(prob: &SolverProblem, raw_plans: &[FlatPlan], remaining_budget_ms: f64, seed: u64) -> FlatPlan`
  - `rust_v2/src/solver.rs`:
    - `pub struct DaySolveSummary { pub plan: FlatPlan, pub new_match_chains: i32, pub daily_chains: i32, pub udons: i32, pub iterations: u64, pub canonical_score: i64 }`
    - `pub fn solve_day_full(cfg: &MatchConfig, road_state: &[i32], prev_road_stays: Option<&[i32]>, spot_stocks: &[i32], match_collected_chains: &BitMask256, agent_types: &[i32], agent_cells: &[i32], agent_fuels: &[i32], current_day_1idx: i32, time_budget_ms: f64, seed: u64, num_threads: usize) -> DaySolveSummary`

- [ ] **Step 1: Write failing unit tests for GTSP `Op 9`, long-horizon `255`-step Mock Contest day, `seed_day_fast`, `allocate_fleet_roles`, and `solve_day_full`**

Add unit tests across `solver.rs`, `seeder.rs`, and `roles.rs`:
1. `test_op9_gtsp_swaps_to_closer_branch_of_same_chain`: Build a `16x16` plain board with 1 chain (`chain 0`) having 2 branches: `spot 0` far away (`cell 240`) and `spot 1` right next to agent (`cell 2`). Start `CandidateState` with `route[0] = [0]`, invoke `mutate_candidate(..., op_type = 9, ...)`, assert `dst.route[0][0] == 1` and `decode_and_score` yields strictly higher objective and valid plan.
2. `test_mock_contest_q01_255_steps_526_fuel_no_overflow_and_full_chains`: Load `Q01` (`32x32, 32 spots, 20 chains, 255 steps, 468 fuel`) and `Q18` (`25x30, 20 spots, 16 chains, 206 steps, 68 fuel`) from `.bench/vn/mock_contest_maps.json`, run `allocate_fleet_roles(&cfg, 120.0)`, `seed_day_fast(..., TacticalStyle::Blitz)`, and `solve_day_full(..., 250.0, 2026, 4)`, and assert:
   - `roles` assigns `0` tankers on `Q01` if `fuel >= 2 * sum(steps)` else `1` tanker (`Q01 sum(steps)=1716 > 468`, so `1` tanker; `Q18` `68` fuel -> `1` tanker);
   - Both `seed_day_fast` (`< 15ms`) and `solve_day_full` pass `simulate_day_trace(..., strict = true)` with `valid == true` and `daily_chains >= 15`.

- [ ] **Step 2: Run `rust_v2\build.ps1 -Test` to confirm RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test`
Expected: FAIL on missing modules/functions (`seeder`, `roles`, `polish`, `Op 9`, `solve_day_full`).

- [ ] **Step 3: Upgrade `solver.rs` with GTSP `Op 9`, long-horizon EOD extensions, and `SolverProblem::from_config`**

In `rust_v2/src/solver.rs`:
1. Add `pub has_multi_spot_chains: bool` to `SolverProblem` (`ns > nc && nc > 0`).
2. Expand ALNS operator weights in `solve_day_core` from `9` to `10` operators:
   `weights[9] = if prob_ref.has_multi_spot_chains { 2.1 } else { 0.0 };` (so `1`-spot-per-chain maps have `0.0` weight on `Op 9`, preserving 100% existing search trajectory on `Q1..Q5`!).
3. Implement `op_type == 9` in `mutate_candidate`:
   - Collect all `(aid, pos)` across patrols where `s_old = dst.route[aid][pos] as usize` belongs to a chain `ch = prob.spot_chain[s_old]` that has at least one alternative stocked spot `s_alt != s_old` with `prob.spot_chain[s_alt] == ch`, `assigned_cnt[s_alt] < prob.spot_stock[s_alt]`, `!has_spot(dst, aid, s_alt)`, and `!prob.agent_daily_coll[aid].get(s_alt as i32)`.
   - Pick a random eligible `(aid, pos)`, remove `s_old`, evaluate all valid `s_alt` of chain `ch` across all insertion slots `0..=rem_len` of `aid`, pick the `(s_alt, best_pos)` minimizing step delta `p_steps(0, prev, sc) + p_steps(0, sc, nxt) - p_steps(0, prev, nxt)`, and insert `s_alt` at `best_pos`.
4. In `decode_and_score` Stage 4 (`if prob.is_last_day`): increase outer loop `for _round in 0..3` to `for _round in 0..16` so long-horizon `215..255`-step final days harvest up to `16` extra stocked Udon spots per patrol!

- [ ] **Step 4: Implement `seeder.rs`, `polish.rs`, `roles.rs`, and wire `solve_day_full` in `solver.rs`**

1. **`seeder.rs` (`seed_day_fast`, `< 0.5ms`–`2ms`)**:
   - Builds `GridInfo` + SSSP from only active cells (`agent_cells` + `spot_cells`, at most `8 + 32 = 40` Dijkstra sources instead of `1024` — runs in `< 0.3ms`!):
     - `TacticalStyle::Blitz`: uses `mode 0` (`Pure Fast`), aggressive Udon packing after chain cover.
     - `TacticalStyle::Balanced`: uses `mode 3` (`Balanced Jam-Avoiding`), preserves `danger_fuel_line`.
     - `TacticalStyle::Eco`: uses `mode 1` (`Min-Fuel Off-Road`) when fuel is tight, prioritizing overnight spot parking & fuel preservation.
   - Runs Regret-2 chain-cover assignment across patrols (one representative spot per uncovered chain, prioritizing `!match_collected_chains`), applies 2-opt tour tightening per patrol, inserts flying rendezvous mid-day refuel if `tankers > 0` and patrol needs fuel, greedily extends extra stocked spots if budget/fuel allows, runs exact `dfs_eod_sweep` for tankers + EOD unique-chain spot parking on non-final days, and validates via `simulate_day_trace(..., strict = true)` (falling back to `make_emergency_wait_plan` if invalid). Extracts dense `spot_tours: Vec<Vec<i32>>`.
2. **`polish.rs` (`canonical_plan_score` & `polish_and_boost_day`, `< 4ms` reusing `prob`'s APSP!)**:
   - `canonical_plan_score(prob, trace)`: Exact Rust port of Python `BiLevelVRPSolver._canonical_plan_score` (`new_all * 10_000_000_000 + daily_c * 100_000_000 + parked_new * 220_000 + parked_all * 145_000 + extra_same * 45_000 + udons * udon_w + fuel_score + min_ef * 1_500 - zero_fuel * 180_000 - road_end * 120_000 - traffic_pen`).
   - `upgrade_tanker_sweep_and_chase(prob, base_plan)`: Simulates `base_plan` with `simulate_day_trace`, locks each tanker up to its latest mid-day patrol co-location (`ts < stop_t[p]`), and emits:
     - Variant A: Exact `dfs_eod_sweep` over parked patrols + off-road EOD escape;
     - Variant B: Dynamic in-flight intercept (greedily intercepts unrefueled moving patrols at earliest reachable `(t, trace_cell[t][p])` along `t = t_lock+1 .. day_steps`) followed by `dfs_eod_sweep` for remaining parked patrols!
   - `scavenge_patrol_tails(prob, base_plan)`: Up to `12` rounds (when `prob.day_steps >= 120`, `4` rounds otherwise, unlimited greedy loop on `is_last_day`) of `cur -> s1` and `cur -> s1 -> spk` (`A -> B -> A` out-and-back loop!) using `prob`'s precomputed APSP (`modes 0, 1, 2, 3`), checking that unique overnight chain parking is never lost AND `dfs_eod_sweep` still covers `must_keep_claimed` patrols!
   - `decongest_roads_for_tomorrow(prob, base_plan)`: On non-final days, identifies threatened road cells (`(prev_stays + stays_today) / players >= busy_th`), splits each agent's action sequence at exact refuel co-location timestamps `sync_steps` and spot visits, and swaps road-touching sub-legs `(u -> v)` onto `mode 1` (`Min-Fuel Off-Road`) whenever trailing `WAIT` step slack and segment fuel headroom allow!
   - `stage2_free_fuel_boost(prob, best_plan, rem_ms, seed)`: When `!( !prob.is_last_day && (prob.eve_of_bottleneck || prob.fuel_limit < 85) )` and `rem_ms >= 20.0`, finds every patrol `aid` that achieves a refuel co-location `(t_ref, cell_ref)` in `best_plan` with `t_ref >= 6`. Locks tankers and post-`t_ref` patrol suffixes, and greedily inserts/swaps unvisited `stocks > 0` spots into `aid`'s pre-`t_ref` prefix `[0 .. t_ref]` ending at `cell_ref` by `<= t_ref` with `fuel <= start_fuel[aid]` (since fuel at `t_ref` resets to `fuel_limit`, pre-`t_ref` fuel is 100% free!), then re-runs `scavenge_patrol_tails` + `decongest_roads_for_tomorrow`.
3. **`solver.rs` (`solve_day_full`)**:
   - Runs `seed_day_fast` (`Blitz` + `Balanced`) in `< 2ms` to get `warm1` and `warm2` spot tours + seed plans.
   - Builds `SolverProblem` and precomputes 5-mode parallel APSP once (`~3–6ms`).
   - Reserves `post_reserve_ms = (time_budget_ms * 0.08).clamp(8.0, 35.0)`.
   - Runs **Wave 1** (`solve_day_core`) for `~80%` of remaining budget (or `74%` if `day_steps <= 75` to leave Wave 2 rescue headroom).
   - **Conditional Wave 2 Rescue**: Computes `active_chain_ceiling` (distinct chains with `spot_stock > 0`). If `w1_daily_chains < active_chain_ceiling` and remaining time before `post_reserve` is `>= 45ms`, constructs a diversified uncovered-chain warm seed (`Eco` / uncovered-priority) and runs Wave 2 on `prob` (reusing already-computed APSP — `0ms` extra Dijkstra!) with `seed ^ 0x5DEECE66D`.
   - Runs `polish_and_boost_day` over `[seed_blitz, seed_bal, w1_plan, w2_plan_opt]`, validates all candidates strictly via `simulate_day_trace(..., strict = true)`, and returns the highest `canonical_plan_score` candidate (with `Emergency WAIT` guaranteed as fallback).
4. **`roles.rs` (`allocate_fleet_roles`)**:
   - If `cfg.num_agents <= 1` or `cfg.fuel_limit >= 2 * cfg.day_steps.iter().sum::<i32>()`, returns all `0` (`PATROL`).
   - Computes exact step distances on `SMOOTH` Day-1 grid from each agent start cell to all spots, finding optimal `k-median` tanker sets for `r in 0..=max_r` (`allowed_r` matching `strategy/role_rollout.py`: `[1, 2]` when `num_agents >= 5 && total_steps * 5 > 9 * fuel_limit`, `[1]` when `num_agents >= 3 && total_steps > 2 * fuel_limit`, else `0..=max_r`).
   - If `rollout_budget_ms >= 40.0` and `allowed_r.len() >= 2`, simulates each candidate `r` across all days of `cfg` using `solve_day_core` (`per_day_ms = (rollout_budget_ms / (allowed_r.len() * n_days)).clamp(15.0, 55.0)`, `4` threads) + `TrafficTracker` (`num_teams = 1` self-traffic scaled by `cfg.players`), and picks the `r` maximizing `(unique_chains, daily_chains_sum, total_udons)`! Otherwise uses the exact `k-median` assignment for `default_r = if cfg.num_agents <= 6 { 1 } else { 2 }`.

- [ ] **Step 5: Run `rust_v2\build.ps1 -Test` to verify GREEN**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test`
Expected: All unit tests in `json`, `grid`, `sim`, `wire`, `seeder`, `roles`, `polish`, and `solver` PASS with `0` warnings/errors.

- [ ] **Step 6: Commit Task 2 (explicit paths only!)**

```powershell
git add rust_v2/src/lib.rs rust_v2/src/solver.rs rust_v2/src/seeder.rs rust_v2/src/roles.rs rust_v2/src/polish.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): add GTSP Op 9, native seeder, role rollout & closed-loop post-polish"
```

---

### Task 3: Zero-Dependency Two-Phase HTTP Match Runner (`http_client.rs`) + Loopback Server Tests

**Files:**
- Create: `rust_v2/src/http_client.rs`
- Modify: `rust_v2/src/lib.rs`

**Interfaces:**
- Consumes: `JsonVal`, `parse_json`, `to_json_string` (`json.rs`), `GridInfo`, `BitMask256` (`grid.rs`), `FlatPlan`, `simulate_day_trace` (`sim.rs`), `MatchConfig`, `DayInfo`, `parse_match_config`, `parse_day_info`, `encode_wire_plan`, `make_emergency_wait_plan` (`wire.rs`), `allocate_fleet_roles` (`roles.rs`), `seed_day_fast`, `TacticalStyle` (`seeder.rs`), `solve_day_full` (`solver.rs`), `canonical_plan_score` (`polish.rs`).
- Produces:
  - `rust_v2/src/http_client.rs`:
    - `#[derive(Debug)] pub enum ApiError { PlanRejected(String), NotOpenYet, HttpStatus(u16, String), Transport(String), Parse(String) }`
    - `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum MatchMode { Live, Practice, Competitive }`
    - `pub trait MatchServerApi { fn mode(&self) -> MatchMode; fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError>; fn submit_kinds(&mut self, kinds: &[i32]) -> Result<(), ApiError>; fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError>; fn submit_plan(&mut self, day: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError>; fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError>; }`
    - `pub struct JpServerClient` (`new(base_url: &str, token: &str, min_interval_ms: u64)`)
    - `pub struct VnServerClient` (`new(base_url: &str, token: &str, game_id: &str, mode: MatchMode, min_interval_ms: u64)`, plus `pub fn login_vn(base_url: &str, username: &str, password: &str) -> Result<String, ApiError>`)
    - `pub struct LiveMatchReport { pub days_completed: usize, pub submissions_per_day: Vec<usize>, pub mismatches: Vec<(usize, Vec<(i32, i32)>, Vec<(i32, i32)>)>, pub unique_chains: i32, pub daily_chains_sum: i32, pub total_udons: i32 }`
    - `pub fn run_live_match(api: &mut dyn MatchServerApi, margin_sec: f64, poll_ms: u64, practice_budget_sec: f64, threads: usize, verbose: bool) -> Result<LiveMatchReport, ApiError>`

- [ ] **Step 1: Write failing loopback TCP mock server tests for both JP and VN protocols**

In `rust_v2/src/http_client.rs` `#[cfg(test)] mod tests`, spin up two in-process `std::net::TcpListener::bind("127.0.0.1:0")` mock HTTP servers on background threads:
1. `test_jp_live_two_phase_loopback_match`:
   - Mock JP server serves a 2-day `12x12` map on `GET /setting` (verifying `Procon-Token` header), accepts `POST /agent`, serves `day = 0` and `day = 1` on `GET /` (advancing `day` after receiving Phase 2 submission or 2nd `POST /`, simulating the submitted wire actions using `decode_wire_plan` + `simulate_day_trace` so Day 1 `agents` `(pos, fuel)` reflect the exact executed Day 0 plan!), and returns `{"revision": k}` on `POST /`.
   - Run `run_live_match(&mut jp_client, 0.2, 10, 0.25, 2, false)` with `min_interval_ms = 5` for fast testing.
   - Assert `report.days_completed == 2`, `report.mismatches.is_empty()`, `report.submissions_per_day == vec![2, 2]` (both Phase 1 safety net AND Phase 2 upgrade submitted!), and `report.daily_chains_sum > 0`.
2. `test_vn_signin_and_practice_loopback_match_and_400_no_retry`:
   - Mock VN server handles `POST /manager/api/team/signin` -> `{"token": "mock-jwt-123"}`, verifies `Authorization: Bearer mock-jwt-123` on `GET /api/game/config?game_id=g1`, `POST /api/game/agent-types`, `GET /api/game/day?game_id=g1`, `POST /api/game/practice/actions`, and `GET /api/game/result?game_id=g1`.
   - Also test that a `400 Bad Request` or `{"valid": false}` raises `ApiError::PlanRejected` immediately without retrying (`request_count == 1`).

- [ ] **Step 2: Run `rust_v2\build.ps1 -Test` to verify RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test`
Expected: FAIL on unimplemented `http_client.rs`.

- [ ] **Step 3: Implement `http_client.rs` completely**

Key implementation details:
1. **Transport Layer (`send_http_request`)**:
   - Enforces `min_interval` (`default 250ms` in production `<= 4 req/s`, configurable in tests) between requests.
   - For `http://host:port/path`: parses host/port/path, connects via `TcpStream::connect_timeout` (`5s` timeout, `set_read_timeout`, `set_write_timeout`, `set_nodelay(true)`), sends `HTTP/1.1` request with `Connection: close`, `Content-Type: application/json`, `Content-Length`, and auth header, reads full response (handling both `Content-Length` and `Transfer-Encoding: chunked`!), parses status code & JSON body.
   - For `https://...`: invokes Windows system `curl.exe -sS --max-time 8 -X <METHOD> -H "Content-Type: application/json" -H "<AuthHeader>" -w "\n__HTTP_STATUS__:%{http_code}" --data-binary @- "<full_url>"` piping request body over `Stdio::piped()` stdin (so tokens/JSON never leak onto long command-line args or temp files!), splitting stdout at `\n__HTTP_STATUS__:`.
   - On `GET` returning `403` or `409`: returns `Ok(None)` (`NotOpenYet`, matching `server_api.py:43-44`).
   - On `400..499` excluding `408, 429`: returns `Err(ApiError::PlanRejected(...))` (permanent, never retried).
   - On `408, 429, 500..599` or transport timeout: returns `Err(ApiError::HttpStatus / Transport)` (retried with exponential backoff `200ms -> 400ms -> ... -> 2000ms` until `hard_deadline`).
2. **Two-Phase `run_live_match` Orchestration**:
   - Polls `get_config()`, computes `kinds = allocate_fleet_roles(&cfg, 350.0)`, calls `submit_kinds(&kinds)`.
   - Tracks `match_collected_chains: BitMask256`, `prev_road_stays: [i32; MAX_CELLS]`, `expected_pos_fuel: Option<Vec<(i32, i32)>>`, `done_day = -1`.
   - For each `day` (`0 .. n_days - 1`):
     - Polls `get_day()` until `info.day > done_day`.
     - Compares `info.agents` `(pos, fuel)` against `expected_pos_fuel`; logs & records any mismatch, then adopts server truth (`info.agents`, `info.traffics`).
     - Computes `soft_deadline` and `hard_deadline` (matching `http_client.py:98-115`: self-paced in `Practice`/`Competitive` or missing/distant `endsAt` uses `practice_budget_sec`; `Live` with valid `endsAt` uses `rem = (endsAt - now).min(day_sec)`, `soft = now + rem - margin_sec`, `hard = now + (rem - 1.0).max(1.5)`).
     - **Phase 1 (`< 5ms`)**: Calls `seed_day_fast(..., TacticalStyle::Blitz)` + strict validation. In `MatchMode::Live`, immediately encodes & submits Phase 1 wire actions (`submissions_per_day[d] += 1`), falling back to `Emergency WAIT` if rejected.
     - **Phase 2**: Computes `rem_ms = (soft_deadline - now) * 1000.0`. If `rem_ms >= 40.0`, runs `solve_day_full(..., rem_ms, 2026 + day*97, threads)`. Compares Phase 2 vs Phase 1 using `canonical_plan_score` (in `Live` mode, submits Phase 2 if strictly better than Phase 1 or if Phase 1 wasn't submitted yet; in `Practice`/`Competitive`, tries `[better, phase1, emergency_wait]` in order).
     - Simulates the accepted plan via `simulate_day_trace` to update `match_collected_chains`, `prev_road_stays`, `expected_pos_fuel`, `daily_chains_sum`, and `total_udons`.

- [ ] **Step 4: Run `rust_v2\build.ps1 -Test` to verify GREEN**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test`
Expected: Both JP and VN multi-day loopback HTTP tests + 400 permanent-rejection test PASS cleanly.

- [ ] **Step 5: Commit Task 3 (explicit paths only!)**

```powershell
git add rust_v2/src/lib.rs rust_v2/src/http_client.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): add zero-dep JP/VN two-phase HTTP match client & loopback tests"
```

---

### Task 4: 20-Team Parallel Rust Arena (`arena.rs`) & Standalone CLI (`main.rs`)

**Files:**
- Create: `rust_v2/src/arena.rs`
- Modify: `rust_v2/src/main.rs`
- Modify: `rust_v2/src/lib.rs`

**Interfaces:**
- Consumes: `json.rs`, `grid.rs`, `sim.rs`, `wire.rs`, `roles.rs`, `seeder.rs`, `solver.rs`, `http_client.rs`.
- Produces:
  - `rust_v2/src/arena.rs`:
    - `pub struct MapBenchRow { pub suite: String, pub map_name: String, pub teams: i32, pub unique_chains: i32, pub num_chains: i32, pub daily_sum: i32, pub ceiling: i32, pub pct_ceiling: f64, pub udons: i32, pub rank: i32, pub ref_top1_daily: Option<i32>, pub ref_top1_udons: Option<i32>, pub invalid_days: i32, pub elapsed_sec: f64, pub roles: Vec<i32> }`
    - `pub fn run_multi_team_arena_map(suite: &str, map_name: &str, cfg: &MatchConfig, num_teams: i32, budget_sec: f64, threads: usize, ref_top1: Option<(i32, i32)>, verbose_days: bool) -> MapBenchRow`
    - `pub fn run_vn_practice_map(map_name: &str, cfg: &MatchConfig, budget_sec: f64, threads: usize, ref_top1: Option<(i32, i32)>, verbose_days: bool) -> MapBenchRow`
    - `pub fn bench_vn_mock_contest(repo_root: &Path, budget_sec: f64, threads: usize, filter: Option<&str>, verbose_days: bool) -> Result<Vec<MapBenchRow>, String>`
    - `pub fn bench_vn_practice(repo_root: &Path, budget_sec: f64, threads: usize, filter: Option<&str>, verbose_days: bool) -> Result<Vec<MapBenchRow>, String>`
    - `pub fn bench_jp_official(repo_root: &Path, budget_sec: f64, threads: usize, teams_override: Option<i32>, filter: Option<&str>, verbose_days: bool) -> Result<Vec<MapBenchRow>, String>`
    - `pub fn write_bench_results(repo_root: &Path, out_path: &Path, rows: &[MapBenchRow]) -> Result<(), String>`
  - `rust_v2/src/main.rs`:
    - CLI subcommands:
      - `hexudon play --server jp|vn --url <URL> [--token <TOK>] [--username <U> --password <P>] [--game-id <ID>] [--mode live|practice|competitive] [--margin 3.0] [--budget 2.0] [--threads 0] [--verbose]`
      - `hexudon bench-mock [--budget 2.0] [--threads 0] [--maps <SUBSTR>] [--out .bench/mock_contest.json] [--verbose-days]`
      - `hexudon bench-vn [--budget 2.0] [--threads 0] [--maps <SUBSTR>] [--out .bench/vn_rust.json] [--verbose-days]`
      - `hexudon bench-jp [--budget 2.0] [--teams 10] [--threads 0] [--maps <SUBSTR>] [--out .bench/jp_rust.json] [--verbose-days]`
      - `hexudon bench-all [--budget 2.0] [--threads 0] [--out .bench/rust_full_results.json] [--verbose-days]`

- [ ] **Step 1: Write failing tests for 20-team `MultiTeamArena` shared traffic & CLI argument parser**

In `rust_v2/src/arena.rs` `#[cfg(test)] mod tests` and `rust_v2/src/main.rs` `#[cfg(test)] mod tests`:
1. `test_20_team_arena_shared_traffic_and_ranking`:
   - Load `Q11` (`25x25`, `19` players) from `.bench/vn/mock_contest_maps.json`, override `day_steps` to first 2 days `[126, 110]` for a fast `< 0.5s` unit test, run `run_multi_team_arena_map("mock", "Q11_2d", &cfg, 19, 0.12, 4, None, false)`.
   - Assert `row.invalid_days == 0`, `row.rank == 1`, `row.daily_sum > 0`, and verify road states on Day 2 become congested/jammed if 19 teams traverse shared roads on Day 1.
2. `test_cli_arg_parsing_all_subcommands`:
   - Parse `["hexudon", "bench-all", "--budget", "2.0", "--verbose-days"]` and `["hexudon", "play", "--server", "vn", "--url", "https://hexudon.hairbui76.id.vn", "--token", "t", "--game-id", "g1", "--mode", "competitive"]` and assert exact parsed structs.

- [ ] **Step 2: Run `rust_v2\build.ps1 -Test` to verify RED failure**

Run: `powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test`
Expected: FAIL on unimplemented `arena.rs` / `main.rs`.

- [ ] **Step 3: Implement `arena.rs` and `main.rs`**

Key implementation details:
1. **`run_multi_team_arena_map` (`arena.rs`)**:
   - Team `0` is our full Rust champion (`allocate_fleet_roles(&cfg, 250.0)` + Two-Phase `seed_day_fast` Phase 1 + `solve_day_full` Phase 2 at `budget_sec * 1000.0`).
   - Teams `1 .. num_teams` (`18–19` rival teams on VN Mock Contest using `cfg.players`, `9` rival teams on JP Official using `10` teams) represent a realistic competitive tournament field:
     - Rival roles allocated via fast `k-median` (`allocate_fleet_roles(&cfg, 0.0)`).
     - Rival daily plans computed **in parallel via `std::thread::scope`** using diversified tactical styles (`team % 3 == 1 => TacticalStyle::Blitz`, `team % 3 == 2 => TacticalStyle::Balanced`, `team % 3 == 0 => TacticalStyle::Eco` — matching and exceeding `bench_official.py`'s `PLAN_ALPHA_BLITZ` opponents in `< 3ms` per day for all 19 rivals combined!).
   - Each team has an independent board spot stock reset each day, independent `(agent_cells, agent_fuels, match_collected_chains)`, and **shared** `TrafficTracker(cfg.busy, cfg.jammed)` across all `num_teams` teams (`day = 1..=n_days`, recording road cell `stays` from every team's strict `simulate_day_trace`).
   - Any team producing an invalid plan on day `d` has `invalid_days += 1` (for Team `0`) and executes `Emergency WAIT` on day `d` (matching `MultiTeamSimulationEngine:123-129`).
   - Official leaderboard comparator: `(unique_chains DESC, daily_sum DESC, total_udons DESC, response_time_ms ASC)`.
2. **`run_vn_practice_map` (`arena.rs`)**:
   - Solo practice environment matching VN Server `Match 28: Practice`: `TrafficTracker(cfg.busy, cfg.jammed)` with `num_teams = cfg.players` (`2` on `Q1..Q5`) where only our team moves on the board, comparing `(unique_chains, daily_sum, udons)` against `top1` and full `leaderboard` in `.bench/vn/practice_maps.json` to compute exact projected VN leaderboard `rank` (`#1` when `(chains, daily, udons) > top1`!).
3. **Formatted Tables & JSON Output**:
   - Prints crisp aligned Markdown/ASCII tables per suite (`map | size | teams | roles | chains | daily/ceil | %ceil | udons | ref#1 | rank | inv | time`) plus suite totals and appends a compact JSONL line to `.collab/scoreboard.jsonl`.

- [ ] **Step 4: Run `rust_v2\build.ps1 -Test` and smoke-test `hexudon.exe --help` + 1 fast map**

Run:
```powershell
powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test
if ($LASTEXITCODE -eq 0) { .\rust_v2\bin\hexudon.exe bench-vn --budget 0.25 --maps Q2 }
```
Expected: `cargo test` PASSES, `hexudon.exe bench-vn --budget 0.25 --maps Q2` runs in `< 3s` total (`10` days at `0.25s/day` with near-zero overhead!), `inv = 0`.

- [ ] **Step 5: Commit Task 4 (explicit paths only!)**

```powershell
git add rust_v2/src/lib.rs rust_v2/src/arena.rs rust_v2/src/main.rs
git diff --cached --name-status
git commit -m "feat(rust_v2): add 20-team parallel MultiTeamArena & standalone hexudon CLI"
```

---

### Task 5: Full 31-Map Championship Verification, Calibration & Final Regression Suite

**Files:**
- Modify (only if calibration refinements are needed): `rust_v2/src/solver.rs`, `rust_v2/src/polish.rs`, `rust_v2/src/roles.rs`, `rust_v2/src/seeder.rs`
- Update (local gitignored coordination note): `.collab/from_agy.md`

**Interfaces:**
- Consumes: `rust_v2/bin/hexudon.exe`, `rust_v2/bin/hexudon_v2.dll`, `.bench/vn/mock_contest_maps.json` (`8` maps), `.bench/vn/practice_maps.json` (`5` maps), `official/jp/maps/*.json` (`18` maps), Python `pytest` suite (`192` tests).
- Produces: Verified `.bench/rust_full_results.json`, `.collab/scoreboard.jsonl` entry, updated `.collab/from_agy.md`, and final clean git commit if any calibration tuning was applied.

- [ ] **Step 1: Run full 31-map championship benchmark (`hexudon.exe bench-all --budget 2.0 --verbose-days`)**

Run:
```powershell
.\rust_v2\bin\hexudon.exe bench-all --budget 2.0 --verbose-days --out .bench/rust_full_results.json
```
Inspect all 3 suites against the binding spec targets:
1. **Suite A — VN Mock Contest (`8` maps: `Q01..Q06, Q11, Q18`, `19–20` teams)**:
   - Target: `8/8` `#1` rank in 20-team `MultiTeamArena`, `invalid_days == 0`, high chain ceiling & multi-stock Udon harvest.
2. **Suite B — VN Practice (`5` maps: `Q1..Q5`)**:
   - Target: `5/5` projected `#1` vs VN server leaderboard, `daily >= 1591/1600`, `udons >= 2265`, `invalid_days == 0`, faster total wall-time than Python+DLL (`~20s` for `10` days x `2.0s` budget vs `~22.8s` in Python).
3. **Suite C — Official JP (`18` maps, `10` teams)**:
   - Target: `18/18` `#1` rank, `mean %ceiling >= 85.8%`, `invalid_days == 0`.

- [ ] **Step 2: Diagnose & calibrate any underperforming map (if any metric is below spec target)**

If any map across the 31 maps misses its target (for example, `Q18` `68`-fuel / `206`-step two-wave mid-day tanker timing, `Q06` `6`-agent `1 vs 2` tanker rollout split, or `Q1`/`Q4` tight-day Wave 2 chain rescue):
1. Inspect the `--verbose-days` per-day log for that specific map (`.\rust_v2\bin\hexudon.exe bench-mock --maps Q18 --budget 2.0 --verbose-days`).
2. Apply targeted root-cause calibration in `solver.rs` / `polish.rs` / `roles.rs`.
3. Recompile via `powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test` and re-run `.\rust_v2\bin\hexudon.exe bench-all --budget 2.0` to confirm zero regressions across all 31 maps.

- [ ] **Step 3: Run full Rust `cargo test` + full 192-test Python `pytest` regression suite**

Run:
```powershell
powershell -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test
if ($LASTEXITCODE -eq 0) {
    $env:HEXUDON_E2E = "1"
    python -m pytest --ignore=tests/test_native_parity.py --ignore=tests/test_redteam_fuzz.py -q
}
```
Expected: `100%` `cargo test` PASS + `192 passed` in `pytest` (`0` failures), proving `hexudon_v2.dll` remains 100% compatible with the Python stack while `hexudon.exe` runs 100% standalone.

- [ ] **Step 4: Verify git isolation, update `.collab/from_agy.md`, and commit any calibration changes**

Verify `git status --short` shows ZERO modifications to Peer CLI files, stage ONLY explicit `rust_v2/...` files if modified in Step 2, verify `git diff --cached --name-status`, commit, and update `.collab/from_agy.md` with the 31-map standalone Rust benchmark results.
