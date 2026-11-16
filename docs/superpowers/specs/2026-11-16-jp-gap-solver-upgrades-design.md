# JP Gap Solver Upgrades (Evidence-Driven from `diagnose` & `selfplay`) — Design

Date: 2026-11-16 · Status: proposed (from `.bench/diagnose_*.json` & `.bench/selfplay.json`)

## 1. Empirical Evidence

### A. JP Gap (`hexudon diagnose --budget 2.0`, `--teams 10`)

| Map | Ours | Real #1 | Real Rank | Roles | `UNREACHABLE_STEPS` | `UNREACHABLE_FUEL` | `REACHABLE_MISSED` |
|---|---|---|---|---|---:|---:|---:|
| `final_m1` (32x32, 25c, 7d) | 146/175 | 159 (Tokyo) | #5/5 | `PPTTPPP` (5P+2T) | **0** | 2 | **27** (93%) |
| `semi_m4` (24x24, 18c, 6d) | 82/108 | 94 (Ishikawa) | #3/2 | `PPPTP` (4P+1T) | **0** | **7** | **19** (73%) |
| `r1_m3` (16x16, 10c, 5d) | 39/50 | 44 (VNU Hanoi) | #2/1 | `PPPT` (3P+1T) | **0** | 0 | **11** (100%) |
| `repechage_m1` (16x16, 12c, 5d) | 51/60 | 53 (Toyota) | #2/1 | `PTPP` (3P+1T) | **0** | 1 | **8** (89%) |
| **Total (75 missed chain-days)** | | | | | **0 (0%)** | **10 (13%)** | **65 (87%)** |

### B. 20-Client Live Self-Play (`hexudon selfplay --map Q01 --clients 20 --day-seconds 6`)

- **Reliability:** `crashes = 0`, `mismatch_clients = 0`, `missed_day_teams = 0` across 20 concurrent processes.
- **Smart-Crowd Congestion:** `peak_busy = 27`, `peak_jams = 38` roads (vs trivial jams against seeder bots). On Day 6 (`daySteps = 69`), 10/20 clients dropped to `18..19/20` chains (`daily` spread `198 / 199.5 / 200`, `udons` spread `541 / 559 / 574`).

## 2. Three Root Causes Identified

Our initial hypothesis (pure step-distance EOD staging) is **falsified** (`UNREACHABLE_STEPS = 0/75`). Three concrete bugs explain the 75 lost chain-days:

1. **`roles.rs` Smooth-Road Illusion on `32x32` Maps (`roles.rs:270, 313-317`)**:
   - When `cfg.num_cells >= 900` (`32x32 = 1024`) and `players < 12` (`final_m1` has `players = 10`), `use_mc` is `false` AND `rollout_div = eff_players = 10` with `stays_scale = 1`.
   - Dividing 1 team's road stays by `10` keeps `road_state = 0` (100% smooth `1s/2f` roads) across the entire 7-day rollout! Patrols burn `2f/step` in rollout, tricking `allocate_fleet_roles_crowd` into picking **`2` Tankers (`PPTTPPP`, only 5 patrols for 25 chains)**. In the real match (`48..66` jammed roads), patrols walk on `PLAIN/MOUNTAIN`, never drop below `32..61` min fuel, and 5 patrols leave `27` reachable chains unpacked.
2. **Multi-Day Patrol Fuel Starvation (`semi_m4` Days 3–6: `patrol_fuel_min = 6 -> 6 -> 2 -> 0`)**:
   - Despite having a Tanker (`PPPTP`), one patrol sits at `<= 6` fuel for **4 consecutive days** (ending Day 5 with `0` fuel), directly causing `7` `UNREACHABLE_FUEL` losses on Days 4–5 and crippling fleet capacity (`7` `REACHABLE_MISSED` on Day 6).
   - Tanker assignment rewards immediate refuel volume / EOD proximity without an exponential **starving-patrol rescue bonus** when `end_fuel[p] < min_viable_fuel_tomorrow`.
3. **Uncovered-Chain Blindness in Column Generation (`solver.rs` / `beam.rs` / `pool.rs`)**:
   - Even on Day 1 (`0` jams, full fuel), `final_m1` misses chains `14, 23, 35` steps away (`ds=64`) and `r1_m3` Day 2 misses brand `9` just **`7` steps away** (`ds=36`).
   - Random ALNS perturbations + top-K Chokudai beam states concentrate on dense high-udon clusters; if no thread happens to emit a column covering sparse chain `b`, `ExactSetPackingStitcher` (`pool.rs`) has **zero columns with bit `b` set** and cannot pack `b`.

## 3. Proposed Targeted Fixes (Minimal Diff, High Leverage)

### Fix 1 — `roles.rs`: Realistic Crowd Traffic on `>= 900`-Cell Maps (`~10` lines)
- Enable `use_mc` whenever `cfg.players >= 6 && rollout_budget_ms >= 40.0` (remove the `players >= 12` gate in `allocate_fleet_roles:208`), AND in `roles.rs:313` remove the `&& cfg.num_cells < 900` carve-out whenever `mc_opt.is_none()` (or always blend `mc_opt` `p50` road states when `players >= 6`).
- Also include `1T` (`6P+1T`) and `0T` (`4P+0T` on short 5-day `16x16` maps like `r1_m3`) in `allowed_r` whenever `rollout_budget_ms >= 200.0` instead of hard-pruning `0T` at line 242 (`total_steps > 2 * fl`).

### Fix 2 — `polish.rs` & Tanker Scoring: Starvation Floor Rescue (`~25` lines)
- In `score_config_plan` (`polish.rs`) and tanker stop evaluation (`solver.rs` / `pool.rs`), add a concave starvation penalty on non-final days (`day < n_days`):
  - Let `f_floor = (next_day_steps / 2).clamp(16, cfg.fuel_limit / 2)`.
  - Penalize each patrol with `end_fuel < f_floor` quadratically (`-(f_floor - end_fuel)^2 * STARVATION_W`), making refueling a `2..6`-fuel stranded patrol strictly dominate topping up a `55 -> 80` patrol.

### Fix 3 — `beam.rs` / `solver.rs`: Uncovered-Chain Forced Column Seeding (`~45` lines)
- Halfway through the Phase 2 budget (and right before each `ExactSetPackingStitcher` pass), compute `uncovered_mask = all_chains_mask & !incumbent.daily_chain_mask`.
- For each uncovered chain `b` in `uncovered_mask` and each patrol `a` that can reach a spot `sp` of `b`:
  - Construct a fast greedy/beam seed route **anchored on `sp`** (`start_a -> sp -> greedy chain extensions within remaining steps/fuel`) and insert it into `RoutePool`.
- Now `ExactSetPackingStitcher` (`pool.rs`) always has candidate columns covering every reachable missed chain `b` and can globally swap 2–3 patrol routes to gain `+1..+3` daily chains!

## 4. Verification Gate

1. `rust_v2/build.ps1 -Test` passes with `0` warnings and `0` invalid days.
2. `hexudon diagnose --map final_m1 --budget 2.0`: `daily >= 153` (up from `146`, closing most of the gap to Tokyo `159`), roles switches from `PPTTPPP` to `1` Tanker (`6` patrols).
3. `hexudon diagnose --map semi_m4 --budget 2.0`: `patrol_fuel_min > 0` on all days, `UNREACHABLE_FUEL <= 2` (down from `7`), `daily >= 88` (up from `82`).
4. Full `hexudon bench-jp --budget 2.0` & `hexudon bench-vn --budget 2.0`: `jp_deficit_to_top1` drops substantially from current baseline, with zero regression on VN Practice (`>= 1594/1600`).
