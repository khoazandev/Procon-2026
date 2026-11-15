# Asymmetric 2-PC Cluster, Route-Pool Exact Matheuristic & RTX 4060 Crowd Monte-Carlo Design

**Date:** 2026-11-15  
**Companion Spec:** `docs/superpowers/specs/2026-11-15-core-map-representation-design.md` (`repr.rs`)  
**Target Hardware:**
- **PC 1 (`Commander` — Primary Laptop):** `AMD Ryzen 7 7435HS` (`8C/16T`, `AVX2 + BMI2`) + `NVIDIA GeForce RTX 4060 Laptop GPU` (`nvcuda.dll` / `OpenCL.dll` verified in `System32`) + exclusive HTTP/1.1 link to official tournament server.
- **PC 2 (`Worker / Future Oracle` — Teammate Laptop):** `Intel Core i5` (`8–12T`, `AVX2`), zero-install single binary `hexudon.exe worker --connect 192.168.137.1:9737` over Windows Mobile Hotspot or direct Cat6 Ethernet patch cable (`< 0.5 ms` RTT).

---

## 1. Motivation & Three Algorithmic Breakthroughs Beyond Island SA

Running 24–28 homogeneous SA threads on the same single-day heuristic objective hits severe diminishing returns (`~0.1%` gain for `2x` cores). Asymmetric hardware specialization unlocks three orthogonal capabilities that single-PC SA cannot reach:

1. **Global Fleet Recombination (`RoutePool` + `AVX2 ExactSetPackingStitcher`)**:
   - In standard multi-thread SA, each island mutates an entangled whole-fleet state `(route[0], ..., route[P-1])`. If Thread 2 finds an optimal Northern trajectory for Patrol `0` while Thread 11 (or PC 2) finds an optimal Southern trajectory for Patrol `3`, those single-agent trajectories are never combined.
   - Extracting valid single-patrol trajectories (`PatrolColumn`) into a deduplicated `RoutePool` (`<= 16,384` columns, `< 3 MB` in L3 cache) and solving an exact **AVX2 Bitmask Branch-and-Bound Set-Packing + Tanker Time-Window Feasibility** master problem every `250 ms` (`< 20 ms` runtime) searches millions of cross-thread, cross-machine fleet combinations and injects the stitched global winner back into the SA islands.
2. **True Multi-Day Lookahead (`PC 2 Core i5 Rolling-Horizon Oracle` + `Chokudai Beam Search`)**:
   - Losses on `final_m1` (`150/175` vs Tokyo KOSEN `159/175`), `semi_m4` (`84/108` vs Ishikawa `94/108`), `Q1` (Days 6–8), and VN `Match 14` (`Q05/Q18` before `62`-step days) stem from single-day EOD heuristics misjudging tomorrow's actual reachability once roads jam.
   - Offloading **actual Day `d+1` rollouts** of PC 1's Top-16 diverse Day-`d` candidate plans onto `70%` of PC 2's threads replaces heuristic guessing with empirical 2-day scores $S_d + \mathbb{E}[S_{d+1}]$, while the remaining `30%` of PC 2's threads run **Zobrist-deduplicated Chokudai Beam Search** to harvest tight-fuel mountain/pond columns that random SA mutations miss.
3. **Zero-Dependency `RTX 4060` Batched Crowd Monte-Carlo (`gpu_mc.rs`)**:
   - Routing trees diverge heavily on GPUs, whereas simulating `2,048` independent stochastic realizations of `20–60` rival teams (`DayInfo.others`) across `1024` hex cells is `100%` data-parallel matrix/grid arithmetic.
   - Dynamically loading `OpenCL.dll` (shipped in `C:\Windows\System32` by NVIDIA drivers, **zero compile-time crates or SDKs**) executes `2,048` crowd scenarios in `< 3 ms` on PC 1's `RTX 4060` (with automatic `< 2 ms` `AVX2` `256`-scenario fallback if no GPU is present) to emit three quantile road maps for Day `d+1`: **Median (`P50`)**, **Heavy (`P75`)**, and **Tail-Shock (`CVaR-P90`)**.

> **Official Server Rate-Limit Compliance (`official/jp/docs/qa2.txt` Q41–Q42):** Official servers accept `HTTP/1.1` only at `<= 5 req/s` per team. **PC 2 never contacts the tournament server.** Only PC 1 (`Commander`) polls and submits plans.

---

## 2. Module Boundaries & Architecture

All new functionality decomposes into four isolated modules inside `rust_v2/src/` (or standalone peer benchmark prototypes in `fast_core/` / `solver_exact/` prior to merge):

```text
rust_v2/src/
├── repr.rs       # (Companion Spec) MacroParetoGraph, CrowdFlowField, IslandBridgePotential
├── pool.rs       # PatrolColumn, sharded RoutePool, AVX2 ExactSetPackingStitcher
├── beam.rs       # ChokudaiBeamEngine with 64-bit Zobrist state deduplication
├── gpu_mc.rs     # Dynamic OpenCL.dll RTX 4060 2048-scenario Crowd Monte-Carlo + AVX2 fallback
└── cluster.rs    # Non-blocking TCP Commander (PC 1) & Worker/Oracle (PC 2) on port 9737
```

```text
                        [Official JP / VN HTTP/1.1 Server (<= 5 req/s)]
                                              ▲
                                              │ (Exclusive HTTP link)
┌─────────────────────────────────────────────┴─────────────────────────────────────────────┐
│ PC 1: COMMANDER (AMD Ryzen 7 7435HS 16T AVX2 + RTX 4060)                                  │
│  • gpu_mc.rs (<3ms): DayInfo.others ──► 2,048 MC runs ──► [RoadScenario P50, P75, P90]    │
│  • solver.rs (14T): Island ALNS/SA over MacroParetoGraph ──► emits PatrolColumns          │
│  • beam.rs   (1T) : Local Chokudai Beam diversifier       ──► emits PatrolColumns         │
│  • pool.rs   (1T) : RoutePool (<=16,384 cols) + AVX2 ExactSetPackingStitcher (every 250ms)│
└──────────────────────┬─────────────────────────────────────────────▲──────────────────────┘
                       │ TCP LAN / Hotspot :9737 (<0.5ms, non-block) │
        MSG_MATCH_INIT │ MSG_DAY_SYNC + MSG_CANDIDATES_EVAL (Top-16) │ MSG_COLUMNS_PUSH
                       ▼                                             │ MSG_ORACLE_SCORES
┌────────────────────────────────────────────────────────────────────┴──────────────────────┐
│ PC 2: WORKER / ORACLE (Intel Core i5 8–12T, single zero-install `hexudon.exe worker`)     │
│  • Oracle Pool (70% threads): Solves true Day d+1 across [P50, P75, P90] for Top-16 plans │
│  • Beam Pool   (30% threads): Chokudai Zobrist Beam Search streaming columns to PC 1      │
│  • Pre-Match & Idle Co-Proc : Splits {0R, 1R, 2R} role rollouts & pre-warms Day d+1 pool  │
└───────────────────────────────────────────────────────────────────────────────────────────┘
```

---

## 3. Exact Data Layouts, Wire Protocol & Algorithms

### 3.1 `pool.rs`: `PatrolColumn`, `RoutePool` & `ExactSetPackingStitcher`

```rust
pub const POOL_BUCKETS_PER_PATROL: usize = 2048; // Total <= 8 * 2048 = 16,384 columns

#[derive(Clone, Copy, Default, Debug)]
pub struct PatrolColumn {
    pub patrol_slot: u8,           // Dense index 0..num_patrols-1
    pub refuel_cnt: u8,            // 0, 1, or 2 required tanker co-locations
    pub req_cell: [u16; 2],        // Rendezvous cell IDs (if refuel_cnt > 0)
    pub req_earliest_t: [u16; 2],  // Patrol arrival step at rendezvous cell
    pub req_latest_t: [u16; 2],    // Latest step patrol may depart rendezvous without failing leg+1
    pub end_cell: u16,             // Final cell at step == day_steps
    pub end_fuel: u16,             // Remaining fuel at step == day_steps
    pub raw_udons: u16,            // Single-agent udon count before cross-agent stock cap
    pub road_risk_q8: u16,         // Tomorrow jam risk + marginal self-harm along trajectory
    pub act_off: u32,              // Offset into column action storage [(kind, val); act_len]
    pub act_len: u16,              // Exact action count for zero-loss FlatPlan reconstruction
    pub chain_mask: BitMask256,    // Unique dense chains collected by this patrol
    pub spot_mask: BitMask256,     // Unique spots visited by this patrol
    pub hash64: u64,               // SplitMix64(patrol_slot, spot_mask, end_cell, req_cell)
}
```

#### Exact Set-Packing & Tanker Synchronization (`< 20 ms` per sweep)
1. **Candidate Filtering (`K <= 96` columns per patrol)**:
   - For each `p in 0..num_patrols`, rank its `RoutePool` entries lexicographically by `(new_match_chains, daily_chains, eod_island_potential[end_cell], raw_udons, -road_risk_q8)` plus up to `24` columns maximizing rarest uncovered chains, yielding `cols[p][0..K_p]`.
   - Order patrols by ascending `K_p` (most constrained first) and precompute `suffix_union[p]: BitMask256` = bitwise OR of `chain_mask` across all `q >= p` and all `c in cols[q]`.
2. **AVX2 Bit-Parallel Branch-and-Bound**:
   - At depth `p` with accumulated `cur_chains: BitMask256`:
     - Compute `optimistic = cur_chains | suffix_union[p]` (four `u64` bitwise ORs = single `256-bit` AVX2 `vpor`).
     - Compute `opt_new = optimistic.popcount_andnot(&match_chain_mask)` and `opt_daily = optimistic.popcount()`.
     - **Prune immediately** (`~2 ns`) if `(opt_new, opt_daily) < (incumbent.new_match_chains, incumbent.daily_chains)`.
3. **Exact Tanker Time-Window & `4!` EOD Sweep Verification**:
   - Whenever depth `p == num_patrols` reaches `(new_chains, daily_chains) >= incumbent`, gather all mid-day refuel requests `(req_cell[w], [req_earliest_t[w], req_latest_t[w]])` across the chosen $P$ columns (`total_reqs <= 2 * P <= 12`).
   - With `num_tankers == 0`: valid immediately if `total_reqs == 0`.
   - With `num_tankers in {1, 2}`: check feasibility by assigning requests ordered by `req_earliest_t` via exact small DFS (`<= 12` requests): tanker `ti` at `(tk_cell, tk_t)` reaches `req_cell` at `arr = tk_t + tk_steps(tk_cell, req_cell)`, meeting at `t_meet = arr.max(req_earliest_t).max(1)`. Feasible iff `t_meet <= req_latest_t` (note: if `t_meet > req_earliest_t`, inject `t_meet - req_earliest_t` wait steps into the patrol's action list at the rendezvous point, which is guaranteed valid because `req_latest_t - req_earliest_t` equals the patrol's unused EOD wait slack!). After mid-day requests, run existing exact `4!` parked EOD tanker sweep to top up overnight patrol tanks.
4. **Authoritative Stock-Cap & Validity Gate**:
   - Assemble `FlatPlan` from `act_off..+act_len` (plus any rendezvous wait adjustment and tanker actions) and execute `simulate_internal_fast(..., strict = true)`. This resolves shared `spot_stock` depletion across patrols and confirms `valid == 1`. If strictly better than global incumbent, update global incumbent and overwrite the worst `2` SA islands with the stitched state.

---

### 3.2 `beam.rs`: Orthogonal `ChokudaiBeamEngine`

1. **State Representation (`BeamNode`, `64 bytes`)**:
   - `(node_u: u8, t: u16, fuel: u16, refuels_used: u8, score: i64, chain_mask: BitMask256, parent_idx: u32, arc_idx: u8)`.
2. **Chokudai Layer Iteration**:
   - Separate priority queues `layers[0..=MAX_STOPS]` per patrol slot (seeded both with `refuels_used = 0` and feasible single-tanker intercept anchor `(hub, t_hub)`).
   - Each Chokudai sweep pops the single best unexpanded node from `layers[d]` (`d = 0..MAX_STOPS - 1`), expands outgoing `MacroArc`s from `repr.macro_graph`, and inserts children into `layers[d + 1]`.
   - **64-bit Zobrist Deduplication**: Hash `(node_u, chain_mask, fuel >> 2, t >> 2)` into a fixed `65,536`-entry open-addressed table per patrol; discard dominated duplicates so the `B = 96` width per layer holds structurally distinct paths across mountain passes and pond bridges.
   - Every valid terminal path at `layers[d]` converts directly into a `PatrolColumn` pushed to `RoutePool` (locally on PC 1, or batched via `MSG_COLUMNS_PUSH` from PC 2).

---

### 3.3 `cluster.rs`: Non-Blocking 2-PC TCP Binary Protocol (`Port 9737`)

#### Fixed 24-Byte Frame Header (Little-Endian)
```rust
#[repr(C)]
pub struct ClusterHeader {
    pub magic: u32,        // 0x4858_434C ("HXCL")
    pub msg_type: u8,      // 0x01 .. 0x06
    pub version: u8,       // 1
    pub flags: u16,        // Reserved = 0
    pub match_hash: u64,   // SplitMix64 hash of MatchConfig (width, height, spots, starts)
    pub day_idx: i32,      // -1 for pre-match role phase; 0..D-1 for DayInfo.day
    pub payload_len: u32,  // Strictly <= 262_144 bytes (256 KB guard)
}
const _: () = assert!(std::mem::size_of::<ClusterHeader>() == 24);
```

#### Six Asynchronous Message Types
| Code | Name | Direction | Payload & Action |
| :--- | :--- | :--- | :--- |
| `0x01` | `MSG_MATCH_INIT` | `PC 1 -> PC 2` | Raw `MatchConfig` JSON + subset of `{0R, 1R, 2R}` tanker-hub candidates assigned to PC 2 (`day_idx = -1`). |
| `0x02` | `MSG_ROLE_SCORES` | `PC 2 -> PC 1` | Array of `(role_mask: u8, match_chains: i32, daily_sum: i32, udons: i32)` from PC 2's full-match rollouts. PC 1 merges with its own rollouts before `POST agent-types`. |
| `0x03` | `MSG_DAY_SYNC` | `PC 1 -> PC 2` | `DayInfo` + `agent_kinds` + `match_chain_mask` + `CrowdStateHistory` + `[RoadScenario; 3]` (`P50, P75, P90` road states). Resets PC 2 workers to `day_idx`. |
| `0x04` | `MSG_COLUMNS_PUSH` | `PC 2 -> PC 1` | Up to `64` newly discovered `PatrolColumn`s + compact `(kind, val)` slices from PC 2's `ChokudaiBeamEngine`, inserted into PC 1's `RoutePool` after `day_idx` check. |
| `0x05` | `MSG_CANDIDATES_EVAL` | `PC 1 -> PC 2` | Every `250 ms`: up to `16` distinct elite Day-`d` candidate summaries `(cand_id: u32, end_cells: [u16; 8], end_fuels: [u16; 8], daily_chain_mask: BitMask256, our_road_stays: [(u16, u16)])` selected for maximum diversity of `covered_island_mask`. |
| `0x06` | `MSG_ORACLE_SCORES` | `PC 2 -> PC 1` | Array of `(cand_id: u32, oracle_new_chains_x100: i32, oracle_daily_x100: i32, oracle_udons_x100: i32, cvar_floor_chains: i16)` computed by solving Day `d+1` (`60 ms` budget/run across `70%` of `i5` threads) under `P50 (0.50)`, `P75 (0.30)`, and `P90 (0.20)` road states. |

#### Composite Ranking on PC 1 & Inter-Turn Pre-Warming
- When PC 1 has received `MSG_ORACLE_SCORES` for `cand_id`, its final selection score upgrades from heuristic EOD potential to **2-Day Verified Score**:
  1. Primary: `day_d.new_match_chains + oracle_new_chains` (protecting match-wide chain completeness),
  2. Secondary: `100 * day_d.daily_chains + 85 * oracle_daily_weighted + 15 * cvar_floor_chains` (slight discount `0.85` for tomorrow uncertainty while heavily penalizing catastrophic `P90` collapse),
  3. Tertiary: `day_d.udons + 0.5 * oracle_udons`.
- **Opponent-Time Pre-Warming**: As soon as PC 1 commits its final submission for Day `d` (e.g., at `t = 2.2s` via Adaptive Early-Stop) and polls for Day `d+1`, both PC 1 and PC 2 speculate from the submitted `(end_cells, end_fuels)` under `P50` tomorrow traffic to pre-populate a warm `PreWarmPool` for `day_idx + 1`. Upon `GET day` arrival for `d+1`, any pre-warmed trajectory remaining valid under actual `traffics` seeds `RoutePool` at `t = 0 ms`.

---

### 3.4 `gpu_mc.rs`: Zero-Dependency `RTX 4060` Crowd Monte-Carlo (`< 3 ms`)

1. **Dynamic Runtime Binding (`Windows OpenCL.dll`)**:
   - Load `C:\Windows\System32\OpenCL.dll` via Win32 `LoadLibraryA` + `GetProcAddress` (`clGetPlatformIDs`, `clGetDeviceIDs`, `clCreateContext`, `clCreateProgramWithSource`, `clEnqueueNDRangeKernel`). Zero Cargo crates, zero SDK install, compiles anywhere.
   - Compile a 55-line OpenCL C kernel once during `MSG_MATCH_INIT` (`~25 ms` one-time driver JIT, cached by NVIDIA driver in `%LOCALAPPDATA%\NVIDIA\ComputeCache`).
2. **Embarrassingly Parallel Kernel (`global_work_size = 2048` scenarios)**:
   - Each work-item `gid in 0..2048` maintains local `u16 stays[1024]` initialized with deterministic AFK rival stays (`day_steps` on stalled `ROAD` cells).
   - For each moving rival agent $a \in \text{others}$, `gid` samples one behavioral policy using `SplitMix32(seed ^ gid ^ a_idx)`:
     - `40%` **Shortest-Step Blitz** (follows pre-uploaded `next_hop_fast` table toward 2–3 random unvisited chains),
     - `35%` **Fuel-Eco** (follows `next_hop_eco` table preferring `PLAIN`),
     - `15%` **Road-Averse** (follows `next_hop_clean`),
     - `10%` **Noisy / Road-Parker** (parks remaining EOD steps at final cell even if `ROAD`).
   - Reduction kernel computes per-cell sorted quantiles across the `2,048` scenarios (`idx 1024 = P50`, `idx 1536 = P75`, `idx 1843 = P90`) and compares `(est_prev_stays[c] + stays_q[c])` against `(busy_th * m_eff, jam_th * m_eff)` to emit `[RoadScenario; 3]`.
3. **Guaranteed `AVX2` CPU Fallback**:
   - If `OpenCL.dll` fails to load, no GPU device exists, or kernel execution exceeds a `10 ms` wall-clock guard, immediately run the identical transition logic across `256` scenarios vectorized `8`-wide in `AVX2` on PC 1 (`< 2.0 ms`), producing the exact same `[RoadScenario; 3]` struct.

---

## 4. End-to-End Turn Timeline (`daySeconds = 30s..60s`)

```text
t = 0.000s : PC 1 polls DayInfo -> builds DayRepresentation (<2.5ms) + RTX 4060 [P50,P75,P90] (<3ms)
t = 0.006s : PC 1 sends non-blocking MSG_DAY_SYNC to PC 2; runs Phase 1 Seeder (<4ms) -> POSTs backup!
t = 0.015s : PC 1 runs 14T SA + 1T Chokudai Beam; PC 2 runs 30% Chokudai Beam -> streams MSG_COLUMNS_PUSH
t = 0.250s : PC 1 runs Sweep #1 of AVX2 ExactSetPackingStitcher (<18ms) + sends Top-16 to PC 2 Oracle
t = 0.430s : PC 2 returns MSG_ORACLE_SCORES #1 (48 Day d+1 solves across P50/P75/P90 completed on i5!)
t = 0.500s .. 1.800s : Iterative SA <-> Stitcher <-> PC 2 Oracle closed loop every 250ms
t = 1.800s : Adaptive Early-Stop checks: (daily_chains == ceiling) && (oracle + udons plateaued 500ms)?
             ├── YES -> PC 1 POSTs verified global winner (~1.8s response time!) -> enters Pre-Warm d+1
             └── NO  -> Continues searching until improvement saturates or (endsAt - margin_sec)
```

---

## 5. Fault-Isolation Invariants & Verification Matrix

### Hard Fault-Isolation Invariants
1. **Zero-Block LAN Rule**: Every `TcpStream` socket on PC 1 runs in `set_nonblocking(true)` mode inside a dedicated lightweight I/O thread communicating via lock-free ring/mutex queues. Unplugging the LAN cable, killing `hexudon.exe worker` on PC 2, or saturating Wi-Fi adds **`0.0 ms`** to PC 1's main loop and triggers **`0`** panics or errors.
2. **Stale-Packet Immunity**: Any frame whose `(magic, version, match_hash, day_idx)` disagrees with PC 1's active day is discarded before deserialization.
3. **Strict Local Re-Simulation Gate**: Columns received over LAN (`MSG_COLUMNS_PUSH`) and stitched plans (`ExactSetPackingStitcher`) are treated as **untrusted hints** until expanded on PC 1 and verified by `simulate_internal_fast(..., strict = true)` (`valid == 1`, exact `day_steps` sum, non-negative fuel at every tick, legal hex steps).

### Verification Matrix
| Test / Benchmark | Setup | Pass Criteria |
| :--- | :--- | :--- |
| **1. Stitcher Exactness & Speed (`cargo test`)** | Synthetic `4`-patrol split-island map where 4 suboptimal islands each hold 1 optimal patrol leg (`8/32` chains alone, `32/32` combined) + 1 tanker. | `ExactSetPackingStitcher` recovers exact `32/32` valid fleet plan in `< 20 ms`, `valid == 1`. |
| **2. Loopback 2-Process Cluster + Chaos Disconnect** | Spawn `Commander` + `Worker` on `127.0.0.1:9737` across full 7-day `final_m1`; forcibly `kill` `Worker` midway through Day 3 and restart it on Day 5. | `0` invalid days, `0` hangs, seamless re-sync on Day 5 via `MSG_DAY_SYNC`, strictly higher score than solo without stitcher/oracle. |
| **3. `gpu_mc` Parity & Watchdog Fallback** | Compare `[RoadScenario; 3]` quantiles between `OpenCL.dll` (`RTX 4060`) and `AVX2` fallback on `Match 14: Q01` (`35` teams, `5` AFK). | Wall-time `< 5 ms` on RTX 4060, `< 3 ms` on AVX2 fallback; statistical `L1` quantile deviation `< 3%`. |
| **4. Championship Ablation (`final_m1`, `semi_m4`, `Q1`, `Mock Contest Q01..Q18`)** | Compare Baseline `rust_v2` vs `+ repr.rs` vs `+ RoutePool/Beam` vs `+ 2-PC Oracle + GPU MC`. | `final_m1 >= 159/175` (matching/beating Tokyo KOSEN), `semi_m4 >= 94/108` (matching/beating Ishikawa), `Q1 >= 316..320/320`, `8/8 #1` in 20–50 team Mock Contest Chaos Arena, `invalid_days == 0`. |
