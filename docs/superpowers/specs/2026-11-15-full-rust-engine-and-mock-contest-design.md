# Full-Rust HEXUDON Engine, CLI & 31-Map Verification Design

**Date:** 2026-11-15  
**Scope:** Architectural migration of the entire Procon-2026 HEXUDON competitive pipeline (grid physics, simulator, role allocator, warm-start seeder, 16-thread island ALNS/SA + GTSP + closed-loop post-polish solver, JSON/wire codec, two-phase HTTP match client, and 20-team offline arena) into a zero-dependency native Rust crate (`rust_v2/`), verified across **31 maps** (`8` VN Mock Contest + `5` VN Practice + `18` JP Official) while preserving `hexudon_v2.dll` backwards compatibility and strict file isolation from the concurrent Peer CLI.

---

## 1. Goals & Success Criteria

1. **100% Standalone Native Rust Execution (`rust_v2/bin/hexudon.exe`)**:
   - Zero Python dependency at runtime for live tournament play (`hexudon play`) and offline benchmarking (`hexudon bench-mock`, `hexudon bench-vn`, `hexudon bench-jp`, `hexudon bench-all`).
   - Zero external `crates.io` dependencies (`std` + native Windows `curl.exe` / `TcpStream` HTTP adapter), static native compilation (`-C target-cpu=native -C link-arg=-static`) completing in `< 15s`.
   - Dual build target (`cdylib` + `bin`) so `rust_v2/bin/hexudon_v2.dll` continues to pass all `192` existing Python `pytest` regression tests.
2. **Peak Algorithmic Quality Across All 3 Suites (`31` Maps Total)**:
   - **VN Mock Contest (`Match 14`: `Q01..Q06, Q11, Q18` — `8` maps, `19–20` teams, up to `255` steps, `526` fuel, `6` agents, `30–32` spots / `15–20` multi-branch chains)**:
     - `#1` rank across all `8/8` maps in 20-team simulated road contention (`MultiTeamArena`), `invalid_days == 0`, near-100% chain ceiling via GTSP chain-spot swapping + cross-patrol multi-stock Udon harvesting.
   - **VN Practice (`Match 28`: `Q1..Q5` — `5` maps)**:
     - `5/5` projected `#1` vs VN server leaderboard (`>= 1591/1600` daily chains, `>= 2265` Udons, `invalid_days == 0`), **100% faster** wall-time per day (eliminating `~250ms/day` Python pre/post overhead).
   - **JP Official (`18` maps)**:
     - `18/18` `#1` in 10-team `MultiTeamArena`, `>= 85.8%` mean chain ceiling, `invalid_days == 0`.
3. **Strict Isolation & Server Safety**:
   - Touch **zero** Peer CLI files (`fast_core/`, `client.py`, `http_client.py`, `solver/fleet_role_allocator.py`, `solver/pathfinding.py`, `solver/two_phase_orchestrator.py`, `tools/bench_official.py`, etc.).
   - Never `POST` actions, agent-types, or resets to `https://hexudon.hairbui76.id.vn` during offline verification; sanitize all cached `.bench/vn/*.json` files (`0` tokens/credentials).

---

## 2. Module Architecture (`rust_v2/`)

```text
rust_v2/
├── Cargo.toml              # [lib] crate-type = ["cdylib", "rlib"] + [[bin]] name = "hexudon"
├── build.ps1               # Compiles both hexudon.exe and hexudon_v2.dll into rust_v2/bin/
└── src/
    ├── lib.rs              # Crate root, module exports, and C ABI (hx_simulate_day, hx_compute_apsp, hx_solve_day, hx_solve_day_v2)
    ├── main.rs             # CLI entrypoint (`play`, `bench-vn`, `bench-mock`, `bench-jp`, `bench-all`)
    ├── json.rs             # Zero-dependency recursive-descent JSON parser & serializer
    ├── grid.rs             # Odd-r hex coordinates, origin-cell cost rules, BitMask256, 5-mode APSP
    ├── sim.rs              # Exact discrete-step simulator, PreFlightValidator, 2-day sliding TrafficTracker
    ├── wire.rs             # Official JP/VN Config, DayInfo, Wire Actions (`0..5`, `<0` wait) encode/decode
    ├── roles.rs            # Step-weighted 1/2-median + fast multi-day rollout PATROL/REFUEL allocator
    ├── seeder.rs           # Sub-millisecond k-medoids + Hungarian min-cost chain-cluster & flying-rendezvous seeder
    ├── solver.rs           # 16-thread Island ALNS/SA + Op 9 GTSP swap + Closed-Loop Post-Polish & Stage 2 Booster
    ├── arena.rs            # Multi-team match engine (10–20 rival bots + shared TrafficTracker) & benchmark reporters
    └── http_client.rs      # JP (`Procon-Token`) & VN (`Bearer JWT`) two-phase fail-safe HTTP match runner
```

### Unit Boundaries & Responsibilities
- **`json.rs`**: Parses UTF-8 JSON into an owned `JsonVal` enum (`Null`, `Bool`, `Num(f64)`, `Str(String)`, `Arr(Vec<JsonVal>)`, `Obj(Vec<(String, JsonVal)>)`) with typed getters and compact serializer. Zero external dependencies; `< 50 µs` per map config.
- **`grid.rs`**: Owns `GridInfo` (`MAX_CELLS = 1024`, `MAX_SPOTS = 256`, `MAX_CHAINS = 256`, `MAX_AGENTS = 8`), odd-r neighbor lookup, origin-cell movement physics (`PLAIN: 2s/1f`, `MOUNTAIN: 3s/2f`, `ROAD SMOOTH/CONG/JAM: 1/2/4s & 2f`, `POND: impassable`), `BitMask256`, and parallel 5-mode Dijkstra APSP (`Pure Fast`, `Min-Fuel`, `Tanker`, `Balanced Jam-Avoiding`, `Off-Road Semi-Eco`).
- **`sim.rs`**: Owns `simulate_day_exact` (matching Python `core/simulator.py` tick-for-tick: `t=1..day_steps` Reflect co-location refuel + spot harvest before Action commit), `validate_wire_or_flat_plan`, and `TrafficTracker` (`day=1: SMOOTH`, `day=2: stops[1]/M`, `day>=3: (stops[d-1]+stops[d-2])/M`).
- **`wire.rs`**: Converts both `procon-server` (`{"problem": ...}`) and live HTTP (`{"map": ...}`) JSON schemas into `MatchConfig`, applies `DayInfo` (`agents`, `traffics`, `others`), and encodes/decodes wire action arrays (`Vec<Vec<i32>>`, coalescing consecutive negative waits).
- **`roles.rs`**: Selects optimal `[0|1; num_agents]` (`0=PATROL`, `1=REFUEL`) before Day 1 using step-weighted `1-median` / `2-median` candidate generation followed by fast multi-day Rust greedy-SA rollouts using true `players` count (`19–20` on Mock Contest).
- **`seeder.rs`**: Produces two deterministic `< 0.5ms` initial plans (`Blitz` fastest-step chain cover and `Eco` fuel-preserving chain cover) via Hungarian min-cost assignment of unique chain clusters to patrols + flying rendezvous insertion. Used both as **Phase 1 (`< 15ms`)** live backup and as warm seeds for `solver.rs`.
- **`solver.rs`**: Primary anytime optimization engine (`MAX_ACT_PER_AGENT = 1024`, heap-allocated per-thread `DecodeWorkspace`):
  1. **Wave 1 (`16` threads)**: Parallel Island ALNS/SA (`4` temperature rungs + periodic elite migration) with **9 operators** including **Op 9 (GTSP Chain-Representative Spot Swap)** for maps where `num_spots > num_chains` (`Q01..Q18`) and **Cross-Patrol Multi-Stock Udon Insertion** when step/fuel slack allows multiple patrols to harvest the same `stocks = 5` spot.
  2. **Conditional Wave 2 Rescue**: Triggered only if `daily_chains < active_chain_ceiling` and remaining budget `>= 80ms`, seeded from a diversified min-cost cover over uncovered chains.
  3. **Closed-Loop Post-Polish (`< 4ms` in Rust)**:
     - Dynamic In-Flight Tanker Chase + Exact `4!` Parked EOD Sweep;
     - Up to 4 rounds of EOD `A -> B` and `A -> B -> A` Udon/Spot-Park Scavenging with cached tanker sweep verification;
     - Off-Road Decongestor swapping `ROAD` sub-legs onto `PLAIN` using spare `WAIT` slack while preserving all `(t_ref, cell_ref)` refuel checkpoints;
     - **Stage 2 Closed-Loop Free-Fuel Booster**: Locks achieved `(t_ref, cell_ref)` refuel checkpoints and runs a focused pre-refuel Udon burst where pre-refuel fuel has zero cross-day cost.
- **`arena.rs`**: Runs solo practice benchmarks (`Match 28: Q1..Q5`) and full `M`-team shared-traffic matches (`10` teams on JP Official, `19–20` teams on VN Mock Contest `Q01..Q18`) where rival teams execute fast tactical policies (`Blitz`, `Balanced`, `Eco`) in parallel Rust threads, writing structured results to `.bench/rust_full_results.json` and `.collab/scoreboard.jsonl`.
- **`http_client.rs`**: Implements official JP (`GET /setting`, `POST /agent`, `GET /`, `POST /` with `Procon-Token`) and VN (`POST /manager/api/team/signin`, `GET /api/game/config`, `POST /api/game/agent-types`, `GET /api/game/day`, `POST /api/game/{,practice/,competitive/}actions`, `GET /api/game/result` with `Authorization: Bearer <token>`). Uses raw `std::net::TcpStream` for `http://` (`< 0.1ms` local server overhead) and Windows native `curl.exe` (`libcurl + Schannel`) for `https://`, with `250ms` rate-limit throttling, exponential retry on transient 5xx/429/timeout errors, permanent stop on 4xx `PlanRejected`, and cross-day `(pos, fuel)` mismatch detection.

---

## 3. Data Flow & Two-Phase Live Execution

```text
Match Start:
  GET config -> wire::parse_config -> roles::allocate_roles (< 30ms) -> POST agent-types

Each Day (d = 0 .. D-1):
  Poll GET day -> wire::apply_day -> verify predicted (pos, fuel) vs server
  ├── Phase 1 (< 5ms): seeder::solve_fast -> sim::validate_strict
  │     └── If mode == "live": POST Phase 1 wire actions immediately (100% safety net)
  ├── Phase 2 (until soft_deadline = deadline - margin):
  │     └── solver::solve_day_full (16 threads + Closed-Loop Polish + Stage 2 Booster)
  │           -> sim::validate_strict -> compare canonical lexicographic + overnight score
  │           -> Submit improved wire actions (or best valid candidate in practice/competitive)
  └── Fallback: If all candidates fail or network rejects -> submit Emergency WAIT [-day_steps]
  Commit executed plan -> update MatchState::all_collected_chains & prev_road_stays
```

---

## 4. Error Handling & Safety Invariants

1. **Zero Stack Overflow on 16 Threads**: Every buffer sized by `MAX_ACT_PER_AGENT = 1024` or `MAX_CELLS = 1024` inside per-thread `DecodeWorkspace` lives on the heap (`Box<DecodeWorkspace>`), keeping thread stack usage `< 64 KB` well within Windows's `2 MB` default thread stack.
2. **Strict Pre-Submission Guard**: Every candidate plan generated by `seeder` or `solver` passes `sim::simulate_day_exact(..., strict = true)` verifying exact step sum `== day_steps`, legal hex adjacency (`not POND`), non-negative fuel at every step, and wire round-trip equivalence (`decode(encode(plan)) == plan`). Any violation falls back deterministically to `Emergency WAIT`.
3. **Offline Dataset Sanitization**: `.bench/vn/mock_contest_maps.json` and `.bench/vn/practice_maps.json` store only board configs, question IDs, and anonymized/public leaderboard tuples `(chains, daily, udons, response_time)` — never auth tokens or credentials.

---

## 5. Testing & Verification Plan

1. **Unit & Parity Tests (`cargo test` + `pytest`)**:
   - Rust unit tests in `rust_v2` covering: `json` round-trip, odd-r hex directions, origin-cell cost rule, `t=1` standing harvest & co-location refuel, 2-day sliding `TrafficTracker`, wire encode/decode, GTSP `Op 9` chain-spot swap, and `MAX_ACT_PER_AGENT = 1024` long-horizon (`255`-step, `526`-fuel) validity.
   - Python regression suite (`192` tests) via `rust_v2/bin/hexudon_v2.dll` (`0` failures).
2. **Full 31-Map Offline Championship Verification (`hexudon.exe bench-all --budget 2.0`)**:
   - **Suite A — VN Mock Contest (`8` maps: `Q01..Q06, Q11, Q18`, `19–20` teams)**: Verify `8/8` `#1` rank in 20-team arena, `invalid_days == 0`, chain coverage vs theoretical ceiling, and per-day latency.
   - **Suite B — VN Practice (`5` maps: `Q1..Q5`)**: Verify `5/5` `#1` vs VN server leaderboard, `daily >= 1591/1600`, `udons >= 2265`, `invalid_days == 0`, and measure pure-Rust speedup vs Python+DLL hybrid.
   - **Suite C — Official JP (`18` maps, `10` teams)**: Verify `18/18` `#1`, `mean %ceiling >= 85.8%`, `invalid_days == 0`.
3. **Local Mock HTTP Loopback Test**:
   - Spin up a local in-process TCP mock server speaking both JP (`GET /setting`, `POST /agent`, `GET /`, `POST /`) and VN (`/api/game/...`) endpoints, and run `hexudon.exe play` end-to-end across a full match verifying `0` mismatches and `100%` valid submissions.
