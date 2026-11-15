# Core 3-Tensor Map, Crowd & Pareto Representation Design for `rust_v2`

**Date:** 2026-11-15  
**Target Crate:** `rust_v2/` (to be integrated by `CLI 1` / `agy`)  
**Scope:** Replace flat linear-scalar APSP routing, uncalibrated solo congestion penalties, and unexploited opponent telemetry with a `< 2.5 ms/day` 3-tensor macro representation module (`rust_v2/src/repr.rs`: `MacroParetoGraph`, `CrowdFlowField`, `IslandBridgePotential`) plus 4 clean integration hooks into `roles.rs`, `wire.rs`, `solver.rs`, and `http_client.rs`.

---

## 1. Empirical Problem Diagnosis: Champions vs. Solo Practice vs. VN Live Multi-Team

While `rust_v2` reaches `1591–1592/1600` daily chains (`#1` on `5/5` maps) in solo VN Practice (`Match 28`), two concrete datasets expose structural weaknesses under **real tournament conditions**:

| Metric / Feature | VN Practice (`Match 28: Q1..Q5`) | VN Live Multi-Team (`Match 14: Q01..Q06, Q11, Q18`) | JP Championship (`final_m1`, `semi_m4`, `semi_m3`) |
| :--- | :--- | :--- | :--- |
| **Concurrent Teams (`M`)** | `1`–`5` (solo run) | `players = 19..20` in config, **`35` teams** registered, **`59` team slots** in `question_data.teams` (all sharing identical `agentStarts`) | `8`–`12` (`final_m1` = Finals, `semi_m4` = Semis) |
| **Spots vs. Unique Chains** | `32 / 32` (`1:1` bijection) | Multi-branch GTSP: `32 / 20` (`Q01–Q04`), `30 / 15` (`Q05–Q06`), `20 / 16` (`Q11, Q18`) | `final_m1`: `32 / 25`, `semi_m4`: `24 / 18` |
| **Terrain Distribution** | Rich plains / sparse barriers | Mixed urban road grids (`150..348` roads) | **Archipelago & Mountain Passes**: `final_m1` has only **`12.7%` PLAIN (`130`)**, **`31.3%` POND (`321`)**, `25.6%` MOUNTAIN (`262`), `30.4%` ROAD (`311`); `semi_m4` has **`15.1%` PLAIN (`87`)**, **`36.1%` MOUNTAIN (`208`)**, `21.0%` POND (`121`) |
| **Horizon (`daySteps`)** | Smooth (`95..190`) | Extreme swings: `[149, 62, 239, 74, ...]` (`Q05`), `[59, 131, 192, 206, 191, 64, 62]` (`Q18`), up to `255` (`Q01`) | Short & tight: `[64, 72, 80, 80, 72, 64, 96]` (`final_m1`), `[48, 56, 68, 68, 56, 72]` (`semi_m4`) |
| **Fuel & Congestion (`busy/jam`)** | `96..107`, low self-jam (`Q2/Q3/Q5`) | `fuelLimits = 68` (`Q18`) .. `468–526` (`Q01–Q02`); `busy = 1..5, jam = 4..10` | `fuel = 100` (`final_m1`), `80` (`semi_m4`); **`busy = 1, jam = 2`** (razor-thin) |
| **Champion vs. Current `rust_v2`** | `#1` (`1591/1600`, `2269u`) | Unverified against `19–59` shared-spawn rivals + crowd jamming | `final_m1`: Tokyo KOSEN **`159/175 (171u)`**, Akashi `156/175` vs `rust_v2` **`150/175` (`-9`)**; `semi_m4`: Ishikawa **`94/108`** vs `rust_v2` **`84/108` (`-10`)**; `semi_m3`: Ichinoseki & Nagaoka tied all 4 criteria `(18, 84, 97, 113s)` |

### Four Root-Cause Bottlenecks in Current `rust_v2`
1. **Linear-Scalar APSP Misses Concave Pareto Paths & Forces Cell-by-Cell SA Decoding (`grid.rs:205–303`, `solver.rs:598–701`)**:
   - `compute_sssp_mode` minimizes linear scalarizations $\alpha \cdot \text{steps} + \beta \cdot \text{fuel}$ across only 4 patrol modes, and `run_pareto_chain` intersects those 4 modes. Geometrically, weighted linear sums can only recover points on the **lower convex hull** of the `(steps, fuel)` Pareto frontier—missing unsupported (concave) shortcuts across mountain passes and pond bottlenecks (e.g., cutting 1 mountain tile + coastal plain detour while picking up a passing chain spot) that Japanese champions exploit on `final_m1` and `semi_m4`.
   - Meanwhile, `decode_and_score` reconstructs step-by-step movements via `apsp_dir` and `simulate_internal_fast` on every SA iteration, wasting hot-loop cycles while `relay_cells` (`solver.rs:408–446`) is sampled blindly by linear cell-ID arithmetic `((k * n_i + n_i / 32) / 16)` rather than graph centrality.
2. **Multi-Team EOD Guard & Road Penalty Collapse When `players >= 7` (`solver.rs:118–119, 250–269`)**:
   - `eve_of_bottleneck = !is_last && (eff_busy * (eff_players as f64) <= 6.5) && (next_ds <= 75)` is **mathematically `false` in 100% of real multi-team games** (`eff_players >= 7` and `busy >= 1`).
   - `precompute_apsp` computes `proj_flow = (prev_road_stays[c] + sc_c) / eff_players` using **only our own team's stays**, making `road_pen[c]` evaluate to `0` almost everywhere when `eff_players = 10..50`.
3. **100% Ignored Live Opponent Telemetry (`wire.rs:55, 344–348`)**:
   - `DayInfo.others` (`id`, `agents: [{kind, pos, fuel}]`) is parsed into raw `Vec<JsonVal>` and discarded. Without inferring rival traffic waves from `others` + detecting AFK/timeout teams stalled on shared spawn `ROAD` cells, the solver cannot foresee Day `d+1` `JAM (4 steps)` corridors or verify whether the VN server divides stays by `config.players` (`20`) or actual live team count (`35–59`).
4. **Dominated Congested Roads & Suboptimal Tanker Allocations (`roles.rs`)**:
   - A `CONGESTED ROAD` costs **`(2 steps, 2 fuel)`**, strictly dominated in both fuel efficiency and tomorrow's congestion risk by adjacent **`PLAIN` (`2 steps, 1 fuel`)**.
   - In high-fuel VN Mock Contest maps (`Q01: fuel = 468`, `Q02: fuel = 526`), `roles.rs` must evaluate `0` tankers (Full Patrol) rather than forcing a wasted tanker, while simulating realistic multi-team road degradation within a larger portion of the `30s–60s` pre-match window.

---

## 2. Data Structures (`rust_v2/src/repr.rs`)

> **Terrain Encoding Note (`wire.rs:5`, `grid.rs:48–73`):** Internal `rust_v2` terrain codes differ from wire JSON (`WIRE_TO_INTERNAL_TERRAIN = [0, 3, 1, 2]`): internal `0 = PLAIN (2s/1f)`, `1 = MOUNTAIN (3s/2f)`, `2 = POND (impassable)`, `3 = ROAD (1|2|4s, 2f)`. All structs below use `rust_v2` internal cell IDs and terrain codes.

### Compile-Time Bounds
```rust
pub const MAX_MACRO_NODES: usize = 64;   // <= 32 spots + 8 agent starts + 24 relays
pub const MAX_CELL_LABELS: usize = 8;    // Pareto (steps, fuel) labels kept per cell
pub const MAX_ARCS_PER_PAIR: usize = 8;  // Dominant non-dominated arcs between (u, v)
pub const MAX_ISLANDS: usize = 16;       // Tomorrow-metric plain/local clusters
pub const MAX_OPP_AGENTS: usize = 512;   // Supports up to ~64+ rival teams x 8 agents
```

### Persistent Cross-Day State & Structured Observation
```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpponentAgentObs {
    pub team_id: i32,
    pub kind: i8,   // 0 = PATROL, 1 = REFUEL
    pub pos: i32,
    pub fuel: i32,
}

/// Persisted across days inside live match runner / arena state.
#[derive(Clone, Debug)]
pub struct CrowdStateHistory {
    pub m_eff: f32,                           // Auto-calibrated traffic denominator
    pub prev_others: Vec<OpponentAgentObs>,   // Day d-1 rival positions for AFK detection
    pub prev_est_crowd: [u16; MAX_CELLS],     // Day d-1 estimated rival stays per cell
    pub prev_road_status: [u8; MAX_CELLS],    // Day d-1 observed wire road statuses
    pub prev_day_steps: i32,
}
```

### The Three Compressed Representation Tensors
```rust
/// Tensor 2: Rival Flow Forecast & Auto-Calibrated Denominator (< 0.4 ms)
#[derive(Clone)]
pub struct CrowdFlowField {
    pub m_eff: f32,                            // Calibrated team denominator (1..N)
    pub active_rivals: u16,                    // Moving rival teams observed
    pub afk_rivals: u16,                       // Stalled teams pinned on same (pos, fuel)
    pub est_prev_stays: [u16; MAX_CELLS],      // Estimated Day d-1 total stays across all teams
    pub est_crowd_stays: [u16; MAX_CELLS],     // Forecasted Day d rival stays per cell
    pub p_jam_tomorrow: [u8; MAX_CELLS],       // 0..255 probability cell hits JAM on Day d+1
    pub marginal_self_harm: [u8; MAX_CELLS],   // 0..255 marginal harm if OUR team stops/steps on cell
}

/// Tensor 3: Tomorrow-Worst-Case Archipelago & GTSP Brand Safety (< 0.3 ms)
#[derive(Clone)]
pub struct IslandBridgePotential {
    pub num_islands: usize,
    pub spot_island: [u8; MAX_SPOTS],          // Spot id -> island id (0..num_islands-1)
    pub cell_island: [i8; MAX_CELLS],          // Cell -> nearest safe tomorrow island (-1 if pond)
    pub singleton_brand_mask: BitMask256,      // Dense chains with exactly 1 spot on map
    pub island_value: [i32; MAX_ISLANDS],      // Priority value for EOD pre-positioning
    pub island_min_fuel: [u16; MAX_ISLANDS],   // Safe overnight fuel floor to work island on d+1
    pub eod_island_potential: [i32; MAX_CELLS],// Per-cell overnight anchor score (PLAIN + safe island)
    pub bridge_relays: [i32; 24],              // Topologically selected PLAIN gateway relay cells
    pub bridge_relay_cnt: usize,
    pub spot_jam_safety: [u16; MAX_SPOTS],     // 0..1000 corridor safety around branch for Op 9 GTSP
    pub bottleneck_ratio_next: f32,            // rho_next under Tomorrow-Worst-Case metric
    pub dispense_eod_islands: bool,            // Multi-team replacement for broken eve_of_bottleneck
}

/// Single exact non-dominated (steps, fuel) leg between two macro nodes u, v in V*.
#[derive(Clone, Copy, Default, Debug)]
pub struct MacroArc {
    pub steps: u16,              // Exact movement step cost u -> v
    pub fuel: u16,               // Exact fuel cost u -> v
    pub road_risk_q8: u16,       // Accumulated Q8 tomorrow-jam exposure along path
    pub self_harm_q8: u16,       // Accumulated Q8 marginal self-jamming cost along path
    pub path_off: u32,           // Offset into MacroParetoGraph::dir_pool
    pub path_len: u16,           // Number of hex steps (directions 0..5)
    pub pass_spots: BitMask256,  // Free spots stepped onto strictly along u -> v
    pub pass_chains: BitMask256, // Free dense chains harvested strictly along u -> v
}

/// Tensor 1: Exact Key-Node Bicriteria Pareto Graph (< 1.8 ms)
#[derive(Clone)]
pub struct MacroParetoGraph {
    pub num_nodes: usize,
    pub node_cell: [i32; MAX_MACRO_NODES],
    pub cell_to_node: [i16; MAX_CELLS],       // -1 if cell is not in V*
    pub spot_to_node: [u8; MAX_SPOTS],
    pub agent_to_node: [u8; MAX_AGENTS],
    pub relay_to_node: [i16; 24],
    pub relay_cnt: usize,
    pub arc_ofs: Vec<u32>,                    // [MAX_MACRO_NODES * MAX_MACRO_NODES] flat index
    pub arc_cnt: Vec<u8>,                     // [MAX_MACRO_NODES * MAX_MACRO_NODES] count <= 8
    pub arcs: Vec<MacroArc>,
    pub dir_pool: Vec<u8>,                    // Flat compressed directions (each byte in 0..5)
}

/// Immutable per-day compiled bundle attached to SolverProblem.
#[derive(Clone)]
pub struct DayRepresentation {
    pub crowd: CrowdFlowField,
    pub islands: IslandBridgePotential,
    pub macro_graph: MacroParetoGraph,
}
```

---

## 3. Exact Algorithms & Complexity Budgets (`< 2.5 ms` Total/Day)

### Algorithm 1: `CrowdFlowField::build` (`< 0.4 ms`, $O(|V| + |E| + |\text{others}|)$)

Let $M_{\text{cfg}} = \max(1, \text{cfg.players})$ and $M_{\text{obs}} = \text{num\_distinct\_teams}(\text{others}) + 1$.

1. **AFK Detection & Server Denominator Auto-Calibration (`m_eff`)**:
   - For each rival agent $a \in \text{others}$: on `DayInfo::day >= 1` (equivalently `SolverProblem::current_day >= 2`), if its `(pos, fuel)` equals its `prev_others` entry (or sits unmoved with full fuel on `agentStarts[k]` while other teams in `others` advanced), classify its team as stalled/AFK and immediately add `day_steps` projected stays to `est_crowd_stays[a.pos]` when `is_road[a.pos] == 1`.
   - On `DayInfo::day >= 1` (`current_day >= 2`, the first day `traffics` can reflect Day 0), compare actual server road transitions against `history.prev_est_crowd` + our Day `d-1` stays:
     - Compute observed ratio bounds across road cells whose status changed (`SMOOTH -> CONGESTED/JAM`) vs remained `SMOOTH`: set `m_eff` by picking the divisor among $\{M_{\text{cfg}}, M_{\text{obs}}\}$ maximizing classification accuracy of `history.prev_road_status` vs today's `traffics`. If tied or on `DayInfo::day == 0`, initialize `m_eff = M_cfg as f32` (conservatively checking both `M_cfg` and `M_obs` if `M_obs > M_cfg` until observed transitions disambiguate).
   - Seed `est_prev_stays[c]` on `DayInfo::day >= 1` conservatively from today's `traffics[c]` status + `history.prev_est_crowd[c]`: if today's road status is `CONGESTED (1)` when yesterday's `prev_est_crowd[c]` looked low, raise `est_prev_stays[c] = max(est_prev_stays[c], busy_th * m_eff)`.
2. **Multi-Source Reverse Dijkstra + Reverse DAG Flow Accumulation (Independent of $M_{\text{obs}}$)**:
   - Run **one** multi-source Dijkstra backward from all active spots (`spot_cell[s]`) using today's `GridInfo::step_cost` to compute `dist_to_nearest_spot[c]` and a topological ordering `topo_cells` over passable cells (plus each cell's down-gradient successor edges toward nearest spots).
   - Inject unit mass from moving rival `PATROL` agents at their morning `opp_cell = a.pos`, weighted by reachability inside remaining fuel (`a.fuel`) and proximity to unjammed clusters, ignoring individual agent identities after injection (`opp_mass[cell]`).
   - Push mass along `topo_cells` in descending `dist_to_nearest_spot` order: at cell $u$, split mass across lower-distance neighbors $v$ with softmax/inverse-step weights and accumulate `transit_stops = g.step_cost[u] * flow_entering[u]` onto `est_crowd_stays[u]` if `is_road[u] == 1`.
   - For rival `REFUEL` agents (`kind == 1`) already stationed on `ROAD` cells away from `agentStarts`, add `0.35 * day_steps` linger stays to `est_crowd_stays[a.pos]`.
3. **Output Signals**:
   - Predicted 2-day total stays on road $c$: $\hat{S}_c = \text{est\_prev\_stays}[c] + \text{est\_crowd\_stays}[c]$.
   - Threshold levels $B = \text{busy\_th} \cdot m_{\text{eff}}$, $J = \text{jam\_th} \cdot m_{\text{eff}}$:
     $$p_{\text{jam\_tomorrow}}[c] = \text{clamp}_{[0, 255]}\!\left(255 \cdot \sigma\!\left(\frac{\hat{S}_c - 0.85 J}{\max(1.0, 0.20 J)}\right)\right)$$
   - **Marginal Self-Harm** `marginal_self_harm[c]`: Proportional to how much $1$ extra team's stay pushes $\hat{S}_c$ across $B$ or $J$, scaled by $1 / m_{\text{eff}}$. Thus:
     - When $M = 1..5$ (Practice / tight JP groups), self-harm near threshold is high (`180..255`).
     - When $M = 20..60$ and $\hat{S}_c$ is already far above $J$ or far below $B$, `marginal_self_harm[c] -> 0..15`, freeing patrols to use still-`SMOOTH` corridors while reserving `p_jam_tomorrow` for EOD positioning.
4. **Solo Practice Degeneration**: When `others.is_empty()`, skip rival injection, set `m_eff = M_cfg`, and fill `est_prev_stays` directly from our exact `prev_road_stays`, matching existing `TrafficTracker` behavior bit-for-bit.

---

### Algorithm 2: `IslandBridgePotential::build` (`< 0.3 ms`)

1. **Tomorrow Worst-Case Cost Metric ($w_{\text{tom}}$)**:
   - Assign edge leaving cost per cell $c$:
     - `PLAIN (0)`: `2` steps; `MOUNTAIN (1)`: `3` steps; `POND (2)`: impassable;
     - `ROAD (3)`: if `p_jam_tomorrow[c] >= 128` $\to$ `4` steps; else if `p_jam_tomorrow[c] >= 64` or `road_state[c] >= 1` $\to$ `2` steps; else `1` step.
2. **Island Clustering, Potential Field & Corridors**:
   - Run APSP among spots over $w_{\text{tom}}$ (only $|\text{num\_spots}| \le 32$ sources on $N \le 1024$ cells, `< 0.15 ms`).
   - Cluster spots with Union-Find / single-linkage merging pairs $(s_i, s_j)$ whose $w_{\text{tom}}$-distance $\le \max(10, \lfloor 0.55 \cdot \text{next\_day\_steps} \rfloor)$. Cap/merge smallest clusters if $> 16$ so `num_islands <= 16`.
   - Propagate `cell_island[c]` via 1 multi-source BFS from spot clusters under $w_{\text{tom}}$ so non-spot plain cells know which island they anchor into.
   - Identify `singleton_brand_mask`: mark dense chain $b$ if count of spots with `spot_chain[s] == b` equals `1`. Compute `island_value[r]` and `eod_island_potential[c]` weighting:
     - `+10_000` per uncollected match chain uniquely reachable in island $r$,
     - `+2_000` per singleton-brand spot in island $r$,
     - `+400` per remaining chain present in island $r$,
     - `+25 * spot_stock[s]`, plus bonus for `PLAIN` overnight cells (`is_road == 0`) scaled inversely by `p_jam_tomorrow` of outgoing bridges (`island_min_fuel[r]` = minimum round-trip fuel reserve needed on Day `d+1` to work island $r$).
   - Compute `spot_jam_safety[s]`: inverse function of average `p_jam_tomorrow` in the 2-ring hex neighborhood around `spot_cell[s]` plus minimum $w_{\text{tom}}$ escape degree to nearest `PLAIN` tile, scaled `0..1000`.
3. **Topological Bridge Relays (`bridge_relays`, `<= 24` PLAIN Gateways)**:
   - Score non-spot `PLAIN` (or safe `MOUNTAIN` if an island lacks `PLAIN`) gateway cells that bridge distinct islands along high-betweenness corridors or minimize weighted distance to island centroids. Pick up to `24` spatially diverse non-road hub cells—replacing the blind cell-ID formula in `solver.rs:408–446` (`relay_cells` keeps top `16` from `bridge_relays`).
4. **Multi-Team Bottleneck Trigger (`bottleneck_ratio_next`)**:
   - Pick the safest representative spot per chain (not yet trivially adjacent) and compute Prim's MST length `mst_tom` under $w_{\text{tom}}$. Set:
     $$\rho_{\text{next}} = \frac{\text{mst\_tom}}{\max(1, \text{num\_patrols}) \cdot \max(1, \text{next\_day\_steps})}$$
   - Set `dispense_eod_islands = !is_last_day && (rho_next >= 0.65 || next_day_steps <= 80)`.

---

### Algorithm 3: `MacroParetoGraph::build` (`< 1.8 ms`)

1. **Key Vertex Set $V^*$ (`|V*| <= 64`)**:
   - Distinct cells among `{spot_cell[0..num_spots]} U {agent_cell[0..num_agents]} U {islands.bridge_relays[0..bridge_relay_cnt]}`.
2. **Bounded Bicriteria Label-Setting (`u in V*`)**:
   - Maintain a priority queue ordered lexicographically by `(steps, fuel, -pass_new_mask.popcount(), road_risk_q8)`.
   - State per expanded vertex $x$: `(steps: u16, fuel: u16, prev_cell: i16, prev_label: u8, dir_from_prev: i8, road_risk_q8: u16, self_harm_q8: u16, pass_spots: BitMask256, pass_chains: BitMask256)`.
   - **Prune strictly**: Do not push if `steps > day_steps` or `fuel > fuel_limit`. At target cell $x$, maintain at most `MAX_CELL_LABELS = 8` non-dominated labels ordered by increasing `steps`:
     - Label $L_1$ strictly dominates $L_2$ iff `L1.steps <= L2.steps && L1.fuel <= L2.fuel`; if exact tie `(L1.steps == L2.steps && L1.fuel == L2.fuel)`, prefer higher `(!match_chain_mask & pass_chains).popcount()`, then lower `road_risk_q8 + self_harm_q8`.
   - **Automatic Dominated-Road Elimination**: Because labels track exact `(steps, fuel)`, any detour stepping on `CONGESTED ROAD (2s, 2f)` gets naturally pruned whenever an equal-step `PLAIN (2s, 1f)` path exists—zero heuristic hacks needed.
   - **Pass-Through Spot Mask**: When stepping into cell $v$ (`cell_spot[v] >= 0`) along subpath $u \to v_{\text{end}}$ (in `sim.rs`, occupancy after step arrival triggers Reflect stock & chain collection), record `pass_spots.set(s)` and `pass_chains.set(spot_chain[s])`. Inside `decode_and_score`, `pass_spots` gives $O(1)$ approximate chain accumulation during SA scoring, while exact multi-visit `rem_stock[s]` and `agent_daily_coll[aid]` remain enforced cleanly whenever candidate plans expand `dir_pool` and pass `simulate_internal_fast`.
3. **Extracting & Encoding `MacroArc`s**:
   - For each $v \in V^* \setminus \{u\}$, keep up to `MAX_ARCS_PER_PAIR = 8` non-dominated destination labels at `node_cell[v]`.
   - Reconstruct hex direction sequences `0..5` once into `dir_pool` and store `(path_off, path_len)`.

---

## 4. Integration Hooks into `rust_v2`

| File | Required Change | Benefit |
| :--- | :--- | :--- |
| `rust_v2/src/lib.rs` & `main.rs` | Export `pub mod repr;`, maintain `CrowdStateHistory` across days in live match loop & arena. | Preserves cross-day `m_eff` calibration and rival AFK history cleanly. |
| `rust_v2/src/wire.rs` | Upgrade `parse_day_info` helper `parse_others(&self) -> Vec<OpponentAgentObs>` extracting `{team_id, agents: [{kind, pos, fuel}]}` safely (handling both int and string kind if needed). | Feeds `CrowdFlowField` zero-cost without breaking `JsonVal` schema compatibility. |
| `rust_v2/src/roles.rs` | Replace placeholder stub / Python parity rule: evaluate `r in {0, 1, 2}` tankers (never ban `0R` when `fuel_limit >= 180` or `total_steps <= 2.4 * fuel_limit`), run multi-day rollout using **`cfg.players` + synthetic rival crowd stays on central roads** (never divide by `1`!), use budget `min(8_000.0, 250.0 * sel_time_limit)`. Seed tankers using `IslandBridgePotential` central hubs. | Eliminates wasted tanker slots on `Q01 (fuel=468)` / `Q02 (fuel=526)` and fixes tanker deficit under heavy JP/VN congestion. |
| `rust_v2/src/solver.rs` | **1.** Attach `Option<DayRepresentation>` (or always-built `DayRepresentation`) inside `SolverProblem` (`apsp_*` kept only for non-$V^*$ emergency rescues if needed).<br>**2.** In `run_pareto_chain`, iterate `macro_graph.arcs(node_of(prev_cell), node_of(dst_cell))` instead of `for m in 0..4`.<br>**3.** In `decode_and_score` hot SA loop, transition routes using `MacroArc`s in $O(1)$ (`t += arc.steps`, `f -= arc.fuel`, `cov_chains |= arc.pass_chains`, risk/self-harm sums), expanding `dir_pool` into `FlatPlan` **only** when computing EOD sequential `4!` tanker sweep or verifying a new thread/global incumbent!<br>**4.** Bias **Op 9 (GTSP Chain-Representative Swap)** by `spot_jam_safety[s]` when comparing equal-chain branch candidates.<br>**5.** Replace `eve_of_bottleneck` with `islands.dispense_eod_islands`: add EOD objective term rewarding distinct islands covered (`covered_island_mask.count_ones()`) + sum of `eod_island_potential[end_cell]` / `island_value` weighted by `(end_fuel >= island_min_fuel[isl])` and `-p_jam_tomorrow[end_cell]`. | Captures concave Pareto shortcuts (`final_m1`, `semi_m4`), cuts SA decode overhead dramatically (enabling deeper LNS/SA iterations), switches GTSP branches off jammed sectors, and pre-positions patrols on distant islands before short days (`48–74 steps`). |
| `rust_v2/src/http_client.rs` *(plus Python `http_client.py` if still used before full-Rust cutover)* | **Two-Phase Adaptive Early-Stop**: Submit Phase 1 (`seeder`, `< 10 ms`) immediately as crash/timeout insurance in `live` mode. In Phase 2, compute theoretical daily chain ceiling (`reachable_active_chains` across all patrols' `day_steps` reachability); once `elapsed >= 1.2s`, `best.daily_chains >= reachable_active_chains`, and `(udons, eod_island_score)` has not improved for `500 ms` across all 16 threads $\implies$ submit final plan immediately at `~1.5s–2.5s` instead of burning `27s–57s/day`. Wait until `deadline - margin` only when still below ceiling. | Directly wins **Criterion #4 (`cumulative_response_time`)** when top teams tie on Criteria 1–3 (e.g., `320/320` on Practice or `semi_m3` `(18, 84, 97)` ties). |

---

## 5. Safety Invariants, Solo Fallback & Verification Plan

### Strict Safety & Compatibility Invariants
1. **Zero Regression in Solo Practice**: When `DayInfo.others` is empty (`M = 1`), `CrowdFlowField` degrades cleanly to exact local `prev_road_stays` tracking. `MacroParetoGraph` strictly generalizes `compute_sssp_mode` because every non-dominated linear-scalar path is automatically a Pareto point (plus concave points).
2. **Hard Exact-Simulator Gate (`0%` Invalid Plans)**: Even though the SA hot loop evaluates moves via `MacroArc`, **every accepted candidate improving a thread or global incumbent MUST expand `MacroArc::path_off` + tanker actions into `FlatPlan` and pass `simulate_internal_fast(..., strict = true)`** (`sim.rs:51`, plus `simulate_day_trace` in end-to-end verification tests). Whenever multi-patrol spot visits deplete stock (`rem_stock[s] == 0`), exact simulation recomputes authoritative `(daily_chains, new_match_chains, udons)` before commit—preventing any phantom credit from `MacroArc::pass_chains` on depleted spots. Any discrepancy triggers immediate fallback to the last strictly verified `FlatPlan` (or `Emergency WAIT` if none).
3. **Stack Budget Safety**: Allocate `MacroParetoGraph::arcs` and `dir_pool` on the heap (`Vec`), keeping per-thread `DecodeWorkspace` stack impact unchanged (`< 64 KB`).

### Verification Matrix (31 Maps + Stress Arena)
| Suite | Configuration | Target Threshold |
| :--- | :--- | :--- |
| **1. Unit Tests (`cargo test`)** | Exactness of `MacroParetoGraph` vs DP ground truth on synthetic mountain/pond trap (concave Pareto frontier exists); `CrowdFlowField` AFK & `m_eff` auto-calibration check (`M_cfg=20` vs `M_obs=45`); `IslandBridgePotential` cut detection. | `100%` pass, `repr::DayRepresentation::build` `< 2.5 ms` release avg on `32x32` |
| **2. JP Championship Maps (`official/jp`)** | `18` maps (`10`–`12` teams in `MultiTeamArena`), budget `2.0s/day`. Focus on `final_m1` & `semi_m4`. | `18/18 #1`, **`final_m1 >= 158–160/175`** (closing `150 -> 159` Tokyo gap), **`semi_m4 >= 92–95/108`** (closing `84 -> 94` Ishikawa gap), `invalid_days = 0` |
| **3. VN Mock Contest (`Match 14: Q01..Q18`)** | `8` maps in **Chaos Multi-Team Stress Arena**: Test **(a)** `M = 20` mixed greedy/road-heavy rivals, **(b)** `M = 40..50` with skewed denominator (`players = 20` vs `45` teams) + `5` AFK teams stuck on `agentStarts`, **(c)** `budget = 2.0s/day` + Adaptive Early-Stop wall-time tracking. | **`8/8 #1`**, `0` stranded overnight squads before `< 75`-step days, `roles.rs` selects `0R` where optimal (`Q01/Q02`), cumulative `response_time < 25s` per 10-day match, `invalid_days = 0` |
| **4. VN Practice Regression (`Match 28: Q1..Q5`)** | `5` maps solo (`budget = 2.0s/day`). | Preserve **`5/5 #1` (`>= 1591/1600`, `>= 2269u`)**, `invalid_days = 0` |
