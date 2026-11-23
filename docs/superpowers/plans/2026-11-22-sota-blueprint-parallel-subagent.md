# HEXUDON Solver Improvement Plan for VN Practice and JP

> **For agentic workers** — Use superpowers:subagent-driven-development or superpowers:executing-plans. Run benchmark comparisons sequentially. Parallel implementation requires separate checkouts and build directories.

**Goal** — Achieve **`1,600/1,600`** across VN Practice Q1–Q5 in one pass at `2.0s/day`, with no retry and zero invalid days. For JP, improve scores against the recorded results without map-level regressions and verify competitiveness against stronger opponents separately.

**Architecture** — Freeze the current solver as A0 after repairing test compilation. Build a replay for Q1 days 6–8 and verify state restoration using recorded actions. Compare tanker resynchronization, corridor rendezvous, and route operators independently. Test horizon rollout once the remaining time and forecasting costs have been measured.

**Execution order** — Freeze A0 and validate replay. Use the 23 November results below to avoid repeating candidates already screened. For VN, diagnose the first failing day in full Q1 runs and replay its preceding checkpoint before trying another change. For JP, verify the remaining map-level regressions with rollout on and off. Apply Task 5 to every candidate and to the integrated release.

**Tech Stack:** Native Rust 2021 (`pure std` + Win32 `OpenCL.dll`, zero external crates), LLVM-MinGW UCRT (`--target x86_64-pc-windows-gnullvm`), PowerShell (`.\rust_v2\build.ps1`).

**Spec:** [docs/superpowers/specs/2026-11-22-sota-blueprint-parallel-subagent-design.md](../specs/2026-11-22-sota-blueprint-parallel-subagent-design.md)

## Global Constraints

- **Native Rust.** The solver, replay and test fixtures use Rust. PowerShell runs the build and comparisons.
- **Toolchain.** In each test shell, resolve LLVM-MinGW with `Get-Command clang++` and add its directory and `$env:USERPROFILE\.cargo\bin` to PATH. Use the Cargo target `x86_64-pc-windows-gnullvm`. Use `--locked` on direct Cargo commands, `build.ps1 -Fast` for development, and release with fat LTO for scored comparisons.
- **Role allocation.** Scope search changes to the matheuristic. Record the roles selected for official score comparisons. For diagnosis, hold the recorded roles fixed in replay so a change in role assignment does not confound the comparison.
- **HK Cache Layout Invariance (`hk_vrp.rs`):** Keep `SA_HK_MAX_K = 10`, `VND_HK_MAX_K = 11`, `HK_MAX_K = 13`, and `std::mem::size_of::<EvalCacheSlot>() == 64` (`#[repr(align(64))]`).
- **Benchmark isolation.** Run one scored benchmark at a time without concurrent builds or tests. Use the same explicit thread count, budget, build profile, map version, and experiment flags in A and B. Use separate checkouts, each with its own default build directory. If using a custom CARGO_TARGET_DIR, invoke Cargo directly and copy the binary from that directory. If those are unavailable, apply changes serially. For timing comparisons use clean release binaries and disable tracing.
- **No Unrequested Git Commits or Live Server Posts:** Do not run `git commit`, `play`, or `practice-all` unless explicitly requested by the user.

---

## 23 November evidence and current release decision

All logged benchmarks below use 2.0 seconds per day and four threads.

| Check | A0 | Candidate | Decision |
|---|---|---|---|
| VN, three alternating full-suite pairs | 1594, 1595, 1596 | First integration 1592, 1593, 1589 | Regression in all three pairs. Q1 accounts for the daily-chain losses. |
| VN, Final V2 follow-up | Median 1595 across the A0 set above | 1595, 1592, 1593 | Median 1593. Q4 fell to 319 in one run. VN promotion blocked. |
| Independent VN repeat, Q1 and Q4 | Q1 313 and Q4 320 | Q1 315 and Q4 318 | Both total 633/640. The aggregate hides a ceiling regression on Q4. |
| Q1, fixed replay checkpoint, first integration | 90, 91, 91 out of 96 | 90, 90, 91 out of 96 | The replay did not show an improvement. Full-match logs also show larger losses at day 8. |
| JP, one full-suite comparison | 1245/1407 | 1249/1407 | Mixed per-map results. `r1_m5` improved from 38 to 40 and won two local slot-swapped matches. `semi_m2` regressed from 95 to 92. Repeat comparisons before JP promotion. |

Use `.bench/ratchet_a0/hexudon_a0_replay.exe` as the verified VN comparison binary. Keep the replay tooling. Final V2 remains a JP candidate. The rollout branch requires `prob.players > 1`, so these VN scores establish a regression at the binary level while the responsible solo change remains unisolated. Start the next VN investigation with the first different or failing day, including days 2 and 5 when the logs show an early miss. Treat the day 6–8 replay as diagnostic because later routes depend on the earlier match trajectory.

[First integrated A/B](../../../.bench/ratchet_a0/final_eval/final_phase1.log) · [Final V2 VN r2](../../../.bench/ratchet_a0/final_v2/FINAL_V2_vn_r2.json) · [Independent A0 repeat](../../../.bench/ratchet_a0/audit-regression/a0-vn.json) · [Independent candidate repeat](../../../.bench/ratchet_a0/audit-regression/final-vn.json) · [JP A0](../../../.bench/ratchet_a0/a0_jp18.json) · [JP candidate](../../../.bench/ratchet_a0/final_jp.json)

---

### File Responsibility Map

- `rust_v2/src/arena.rs` and `rust_v2/src/main.rs` (Task 0) persist start-of-day checkpoints and run `diagnose --from-day <D> --to-day <E> --state-in <FILE>` for solo VN Practice.
- `rust_v2/src/solver.rs`:
  - Optional A/B candidate after Task 0 — test the `clean_ceil`, `q_th` and `disp_bkt` adjustments independently of replay implementation.
  - Task 1: `canonicalize_state_for_sa` (`lines 1011–1025`), `mutate_candidate` `Op 4` (`SWAP*`) & `Op 6` (`Inter-Route 2-Opt*`) (`lines 5769–6101`), `solve_day_core_ext` 256-iter ALNS epoch & time-based stagnation (`lines 7177–7380`).
  - Task 2: `corridor_hubs: [i32; 32]` + `corridor_cnt: usize` in `SolverProblem` (`lines 59–62, 610–675`) + mid-route corridor rendezvous & multi-request Tanker assignment in `decode_and_score` Stages 1–2 (`lines 1081–1086, 2690–3150`).
  - Task 3: Optional missing-chain/rare-chain bonus in `init_regret2_candidate`.
  - Task 4: Reversible end positions, solo `d+1 -> d+2` rollout, and a separate measured crowd rollout candidate.
- `rust_v2/src/hk_vrp.rs`:
  - Task 2: Corridor-hub mid-leg rendezvous check inside `eval_patrol_hk` (`lines 1185–1260`) without changing `PatrolEval` size (`<= 56` bytes so `EvalCacheSlot == 64` bytes).
  - Task 3: Pass 4 simultaneous double-overload relocation `(p_ov1 -> p_s1, p_ov2 -> p_s2)` / 3-hop chain `p1 -> p2 -> p3 -> p4` inside `polish_spots_vnd` (`lines 3540–3560`).
- `rust_v2/src/pool.rs`:
  - Task 3: Trigger `decode_and_score` Tanker resynchronization in `ExactSetPackingStitcher::stitch_best` (`eval_one`, `lines 2324–2410`) whenever `t.daily_chains < combo.daily_chains` in addition to `!t.valid`.

---

### Task 0 — Freeze A0 and verify start-of-day replay

**Files** — Update the existing fixture in `rust_v2/src/polish.rs` first. Then add replay to `rust_v2/src/arena.rs` and `rust_v2/src/main.rs`.

- [ ] **Step 1 — Repair test compilation and capture unchanged solver A0.**

Pass `offroad_only = false` as the last argument in both existing calls to `emit_tanker_eod_sweep` in the greedy-versus-joint fixture. Run that fixture and the full suite on an idle CPU with `--test-threads=1`. Resolve Clang with `Get-Command clang++`. Snapshot the full current source, including untracked `rust_v2/src/hk_vrp.rs`, plus the Cargo manifests and relevant maps. Check that an independent checkout of the snapshot builds. Save the release binary, source and binary hashes, toolchain, threads, effective flags and raw benchmark logs under `.bench/ratchet_a0/`. Keep the published binary in `rust_v2/bin/` separate from these artifact builds.

Run A0 three times on full VN Practice and JP canaries `final_m1,semi_m4,r1_m5` with `--budget 2.0 --threads 4`, adding `--coverage-retries 0` on VN and `--teams 10` on JP. Save each run to a distinct `--out` path. Record per-map median and minimum scores and the assigned roles. Use the observed baseline even if Q1 scores below 317. Keep the earlier Q1 best of 317 and VN best of 1,596 with offline retries as context.

```powershell
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm -- --test-threads=1
```

- [ ] **Step 2 — Add parser and replay regression tests.**

Extend the parser test in `rust_v2/src/main.rs` with an explicit upper bound.

```rust
#[test]
fn parse_diagnose_accepts_from_day_and_state_in() {
    let cmd = parse_cli_args([
        "hexudon",
        "diagnose",
        "--map",
        "Q1",
        "--teams",
        "1",
        "--budget",
        "0.05",
        "--from-day",
        "6",
        "--to-day",
        "8",
        "--state-in",
        ".bench/diagnose_Q1.json",
    ])
    .expect("diagnose flags should parse");
    match cmd {
        CliCommand::Diagnose(d) => {
            assert_eq!(d.from_day, 6);
            assert_eq!(d.to_day, Some(8));
            assert_eq!(
                d.state_in.as_deref(),
                Some(std::path::Path::new(".bench/diagnose_Q1.json"))
            );
        }
        _ => panic!("expected Diagnose command"),
    }
}
```

Add a replay fixture in `arena.rs`. Use a road where neither recorded day crosses the congestion threshold alone but the two-day sum does. Record strict daily actions, resume from a middle checkpoint, and replay those same actions. Assert exact equality for road states, end cells and fuel, daily and match masks, accumulated udon, and the next warm tours. Include a chain mask with bit 63 set to test lossless JSON. Also test rejection of a mismatched map, missing checkpoint, and out-of-range day bounds. Run the parser and replay filters and verify they fail for the missing behavior.

```powershell
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm parse_diagnose_accepts_from_day_and_state_in -- --test-threads=1
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm test_replay_checkpoint_matches_recorded_actions -- --test-threads=1
```

- [ ] **Step 3 — Implement windowed replay using the normal VN day transition.**

1. Add `from_day: usize` (default 1), `to_day: Option<usize>` (default last day), and `state_in: Option<PathBuf>` to `DiagnoseArgs`. Bounds are inclusive. Require a checkpoint for a later start. The first replay implementation supports solo VN only. Keep normal JP diagnosis working.
2. Reuse the solo VN checkpoint and day transition from `run_vn_practice_map_with_retries` with `search_variant = 0`. Export state before the selected day is solved. The versioned checkpoint includes map hash, day index, seed policy, roles, positions, fuels, match mask, accumulated daily chains and udon, invalid-day count, previous spot tours, and the two preceding raw road-stay arrays with their day indices. Encode the four mask words as hex strings to preserve all bits through `JsonVal::Num(f64)`. Recompute road state from the counters and compare against the recorded road state. Reset stock from `cfg.spot_stock` each day.
3. Save the accepted actions alongside checkpoint results for exact test replay. Candidate replay restores the checkpoint and solves anew within the supplied budget, then computes later states from its own actions. Report the score of the replay window separately from the prefix score. Wall-clock replay fixes the initial state and seed policy while allowing the number of search iterations to vary.

- [ ] **Step 4 — Verify replay, then freeze the comparison harness.**

Pass the parser, round-trip and full serial suites. Capture Q1 states with the replay-enabled A0 binary. Run `diagnose --map Q1 --teams 1 --budget 2.0 --threads 4 --from-day 6 --to-day 8 --state-in <A0 snapshot> --out <run.json>` and verify that exactly three days were solved. Measure elapsed time. Measure the release baseline again with the harness present and retain both artifacts.

- [ ] **Optional candidate — Test the proposed lookahead coefficients separately.**

Compare the frozen baseline with `flank_pen == 0`, the sparse-cluster threshold of 28 with 22 otherwise, and `raw_db.min(80) + ((raw_db - 80).max(0) / 3).min(48)`, where `raw_db = (disp_pen / 85_000) as i32`. Apply Task 5 before adopting the candidate. Keep the replay implementation independent of the result.

---

### Task 1: Adaptive ALNS, Soft Constraint Tunneling & Geometric `SWAP*` / `2-Opt*` (Subagent 1 — Blueprint C1.3, C1.5, C2.2)

**Files:**
- Modify: `rust_v2/src/solver.rs:1011-1025`, `rust_v2/src/solver.rs:5769-5851`, `rust_v2/src/solver.rs:6052-6101`, `rust_v2/src/solver.rs:7177-7385`
- Test: `rust_v2/src/solver.rs` (`mod tests`)

**Interfaces:**
- Consumes: `SolverProblem`, `CandidateState`, `DecodedMetrics`, `educate_patrol_route`, `shorten_solo_route` in `solver.rs`
- Produces:
  - `pub(crate) fn canonicalize_state_for_sa(st: &mut CandidateState, m: &DecodedMetrics, prob: &SolverProblem, allow_tunnel: bool)`
  - `fn apply_swap_star(prob: &SolverProblem, dst: &mut CandidateState, rng: &mut SplitMix64) -> bool`
  - `fn apply_inter_route_2opt_star(prob: &SolverProblem, dst: &mut CandidateState, assigned_cnt: &mut [i32; MAX_SPOTS], rng: &mut SplitMix64) -> bool`
  - `pub(crate) fn update_alns_epoch_weights(weights: &mut [f64; 10], allowed: &[bool; 10], calls: &mut [u32; 10], scores: &mut [f64; 10])`

- [ ] **Step 1: Write the failing unit tests in `rust_v2/src/solver.rs` (`mod tests`)**

```rust
#[test]
fn test_inter_route_2opt_star_uncrosses_two_patrols() {
    // 8x8 plain grid: P0 at (0,0) -> (7,0) -> (0,7), P1 at (0,6) -> (7,6) -> (7,1) (crossed!)
    let w = 8i32;
    let h = 8i32;
    let n = (w * h) as usize;
    let terrain = vec![0i32; n];
    let road_state = vec![0i32; n];
    let spot_cells = [7i32, 56, 55, 15]; // s0=(7,0), s1=(0,7), s2=(7,6), s3=(7,1)
    let mut cell_spot = vec![-1i32; n];
    for (si, &c) in spot_cells.iter().enumerate() {
        cell_spot[c as usize] = si as i32;
    }
    let spot_chain = [0, 1, 2, 3];
    let spot_stock = [2, 2, 2, 2];
    let agent_type = [0, 0];
    let agent_cell = [0, 48]; // P0=(0,0), P1=(0,6)
    let agent_fuel = [100, 100];
    let coll = [BitMask256::default(); 2];
    let mut prob = SolverProblem::from_slices(
        w, h, 80, 100, 4, 4, 2, 2, 5,
        &terrain, &road_state, &cell_spot, &spot_cells, &spot_chain, &spot_stock,
        BitMask256::default(), &agent_type, &agent_cell, &agent_fuel, &coll,
        &[80], None, 4.0, 8.0, 1, 1,
    );
    prob.matheuristic_mode = true;
    prob.precompute_apsp(1);

    let mut st = CandidateState::default();
    st.len[0] = 2;
    st.route[0][0] = 2; // (7,6)
    st.route[0][1] = 1; // (0,7)
    st.len[1] = 2;
    st.route[1][0] = 0; // (7,0)
    st.route[1][1] = 3; // (7,1)

    let before_steps = approx_route_steps(&prob, &st, 0) + approx_route_steps(&prob, &st, 1);
    let mut assigned = [0i32; MAX_SPOTS];
    assigned[0] = 1;
    assigned[1] = 1;
    assigned[2] = 1;
    assigned[3] = 1;
    let mut rng = SplitMix64::new(42);
    assert!(apply_inter_route_2opt_star(&prob, &mut st, &mut assigned, &mut rng));
    let after_steps = approx_route_steps(&prob, &st, 0) + approx_route_steps(&prob, &st, 1);
    assert!(after_steps < before_steps, "expected uncrossed steps {} < {}", after_steps, before_steps);
}

#[test]
fn test_alns_epoch_weights_demote_dead_op_and_promote_winner() {
    let mut weights = [2.0f64; 10];
    let allowed = [true; 10];
    let mut calls = [20u32; 10];
    let mut scores = [0.0f64; 10];
    scores[5] = 200.0; // avg = 10.0 on Op 5, 0.0 on Op 1
    update_alns_epoch_weights(&mut weights, &allowed, &mut calls, &mut scores);
    assert!(weights[5] > 3.0);
    assert!(weights[1] < 1.7);
    assert_eq!(calls[5], 0);
}
```

- [ ] **Step 2 — Verify each new operator and ALNS behavior independently.**

Run:
```powershell
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm test_inter_route_2opt_star -- --test-threads=1
```
Expected before implementation — the new symbols are missing. Once they compile, verify two strict outcomes in addition to step count: the exchanged tails retain all intended chain visits, and refuel anchors remain valid when a visit changes patrol. Run the ALNS weight fixture separately and check that unavailable operators receive no credit. Compare SWAP*, 2-Opt*, SA tunneling and ALNS weighting as independent candidates under Task 5.

- [ ] **Step 3: Implement C1.3, C1.5, and C2.2 strictly under `prob.matheuristic_mode` / `solve_day_core_ext`**

1. **C1.3 (`canonicalize_state_for_sa`)**:
   ```rust
   #[inline(always)]
   pub(crate) fn canonicalize_state_for_sa(
       st: &mut CandidateState,
       m: &DecodedMetrics,
       prob: &SolverProblem,
       allow_tunnel: bool,
   ) {
       for &aid in &prob.patrol_ids[..prob.num_patrols] {
           let cap = if allow_tunnel {
               m.reached_len[aid].saturating_add(1)
           } else {
               m.reached_len[aid]
           };
           st.len[aid] = st.len[aid].min(cap);
           if !allow_tunnel || m.actual_refuel[aid][0] >= 0 || prob.agent_fuel[aid] >= prob.today_refuel_line {
               st.mid_refuel[aid][0] = m.actual_refuel[aid][0];
               st.mid_refuel[aid][1] = m.actual_refuel[aid][1];
           }
           normalize_refuels(st, aid);
       }
   }
   ```
   In `solve_day_core_ext` ONLY (never `solve_day_core_fixed_iters`!), use `allow_tunnel = prob_ref.matheuristic_mode && cand_m.objective <= island_best_obj` when updating `cand_st` on accepted non-record SA moves, and `allow_tunnel = false` when recording new island/global records.
2. **C2.2 (`apply_swap_star` & `apply_inter_route_2opt_star`)**:
   - In `mutate_candidate`, when `prob.matheuristic_mode` is true:
     - On `op_type == 4` (with `70%` probability, falling back to random swap `30%` for ergodic diversity): bias `aid_a` toward the patrol with largest `approx_route_steps`, scan all `(pa, pb)` spot pairs between `aid_a` and a spatial neighbor `aid_b`, compute best re-insertion step delta `(delta_a + delta_b)` on both routes, and execute the minimum-delta swap among the top-3 pairs.
     - On `op_type == 6` (with `80%` probability): evaluate all cut pairs `(pa, pb)` (`0 <= pa <= la`, `0 <= pb <= lb`), compute `delta_cross = d(prev_a, next_b) + d(prev_b, next_a) - d(prev_a, next_a) - d(prev_b, next_b)` (using `0` when a suffix is empty), sample uniformly/softmax from the top-4 lowest `delta_cross` non-trivial cuts, splice deduplicated suffixes preserving `remap_anchors`, and call `educate_patrol_route` on both `aid_a` and `aid_b`.
   - When `!prob.matheuristic_mode`, execute the original `Op 4` and `Op 6` unchanged so `roles.rs` RNG is 100% untouched.
3. **C1.5 (`update_alns_epoch_weights` & Time-Based Stagnation in `solve_day_core_ext`)**:
   - Track `allowed_op: [bool; 10]`, `op_calls = [0u32; 10]`, `op_scores = [0.0f64; 10]`, and `last_island_imp_us: u64 = 0`.
   - Increment `op_calls[op] += 1` right before `mutate_candidate`; credit `+14.0` on new island record, `+6.0` on strict improvement over `cur_m.objective`, `+1.2` on Metropolis-accepted worse move, `0.0` on invalid/rejected.
   - Every `(local_iters & 255) == 0`, call `update_alns_epoch_weights` (`RHO = 0.18`, `clamp(0.15, 12.0)`).
   - Trigger archive migration / odd-thread re-init when `stag_iters >= 36_000 || (stag_iters >= 1_200 && t_core.elapsed().as_micros() as u64 >= last_island_imp_us + (eff_ms * 180.0) as u64)` (updating `last_island_imp_us` whenever `cand_m.objective > island_best_obj` or right after stagnation reset).

- [ ] **Step 4: Run tests & build candidate binary in workspace**

Run:
```powershell
.\rust_v2\build.ps1 -Fast
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm solver::tests -- --test-threads=2
```
Expected: All `solver::tests` PASS (`0 warnings`).

---

### Task 2: Shared-Detour Tanker Rendezvous Corridor & Midday Matching (Subagent 2 — Blueprint C2.3)

**Files:**
- Modify: `rust_v2/src/solver.rs:58-63`, `rust_v2/src/solver.rs:190-200`, `rust_v2/src/solver.rs:665-675`, `rust_v2/src/solver.rs:1080-1086`, `rust_v2/src/solver.rs:2850-3120`
- Modify: `rust_v2/src/hk_vrp.rs:1185-1260`
- Test: `rust_v2/src/solver.rs` (`mod tests`)

**Interfaces:**
- Consumes: `SolverProblem::p_steps`, `SolverProblem::p_fuel`, `SolverProblem::t_steps`
- Produces:
  - `pub corridor_hubs: [i32; 32]` and `pub corridor_cnt: usize` on `SolverProblem`
  - Shared-detour mid-route rendezvous (`0 < r < len`, `u -> mc -> v` with patrol detour `<= 4` steps) in both `decode_and_score` and `hk_vrp::eval_patrol_hk`
  - An independently switchable midday request-to-tanker beam and an independently switchable corridor detour

- [ ] **Step 1: Write the failing unit test in `rust_v2/src/solver.rs` (`mod tests`)**

```rust
#[test]
fn test_shared_detour_corridor_saves_tanker_steps_strict_valid() {
    // Narrow plain paths separated by ponds. Patrol reaches spot 0 in
    // 8 steps and has 2 fuel left. The direct leg needs 4 fuel.
    // Meeting at cell 32 takes 12 elapsed steps, then 8 to spot 1.
    let w = 9i32;
    let h = 7i32;
    let n = (w * h) as usize;
    let terrain: Vec<i32> = [
        "022222200", "220000020", "202220022", "020000202",
        "002000200", "002002200", "202000000",
    ]
    .into_iter()
    .flat_map(str::bytes)
    .map(|tile| i32::from(tile - b'0'))
    .collect();
    let road_state = vec![0i32; n];
    let spot_cells = [30, 12];
    let mut cell_spot = vec![-1i32; n];
    cell_spot[spot_cells[0] as usize] = 0;
    cell_spot[spot_cells[1] as usize] = 1;
    let spot_chain = [0, 1];
    let spot_stock = [3, 3];
    let agent_type = [1, 0];
    let agent_cell = [44, 14];
    let agent_fuel = [20, 6];
    let coll = [BitMask256::default(); 2];
    let mut prob = SolverProblem::from_slices(
        w, h, 20, 20, 2, 2, 2, 1, 1,
        &terrain, &road_state, &cell_spot, &spot_cells, &spot_chain, &spot_stock,
        BitMask256::default(), &agent_type, &agent_cell, &agent_fuel, &coll,
        &[], None, 4.0, 8.0, 1, 1,
    );
    prob.matheuristic_mode = true;
    prob.precompute_apsp(1);
    prob.relay_cnt = 0;
    prob.corridor_cnt = 0;

    let mut st = CandidateState::default();
    st.len[1] = 2;
    st.route[1][0] = 0;
    st.route[1][1] = 1;
    st.mid_refuel[1][0] = 1; // Refuel after Spot 0 before Spot 1

    let mut ws = DecodeWorkspace::new();
    ws.coordinate_midday = false;
    let mut plan = FlatPlan::default();
    let mut m = DecodedMetrics::default();
    decode_and_score(&prob, &st, &mut ws, &mut plan, &mut m);
    let baseline = crate::polish::simulate_prob_trace(&prob, &plan);
    assert!(baseline.valid && baseline.daily_chains < 2);

    prob.corridor_hubs[0] = 32;
    prob.corridor_cnt = 1;
    decode_and_score(&prob, &st, &mut ws, &mut plan, &mut m);
    let tr = crate::polish::simulate_prob_trace(&prob, &plan);
    assert!(tr.valid && tr.daily_chains == 2);
    assert!(tr.trace_cells.iter().zip(&tr.trace_fuels).skip(1)
        .any(|(cells, fuel)| cells[0] == 32 && cells[1] == 32 && fuel[1] == 20));
}
```

- [ ] **Step 2: Run targeted test to verify it fails**

Run:
```powershell
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm test_shared_detour_corridor_saves_tanker_steps -- --test-threads=1
```
Expected before implementation — missing corridor fields. Once the fields compile, run with the old decoder branch to confirm the corridor-enabled assertion fails while the baseline assertion passes. Test collision-free assignment separately with two fuel requests that compete for the same tanker.

The current decoder was checked on this fixture with relay cells and midday matching disabled. It returns a strict-valid `1/2` plan. Independently, the witness wire actions `[5,0,0,5,4,-10]` for the tanker and `[3,4,5,5,2,2,1,0,5,5]` for the patrol return strict-valid `2/2` with a refill on cell 32 at step 12. The new decoder must find an equally valid rendezvous without receiving the witness actions.

- [ ] **Step 3: Implement `corridor_hubs` (Farthest-Point Sampling) + Shared-Detour Mid-Route Rendezvous in `solver.rs` & `hk_vrp.rs`**

1. In `SolverProblem` (`solver.rs`):
   - Add `pub corridor_hubs: [i32; 32]` and `pub corridor_cnt: usize`.
   - At the end of `populate_relay_cells` (called during APSP setup), populate up to `32` non-pond, non-road (`is_pond[c] == 0 && is_road[c] == 0`) cells via deterministic Farthest-Point Sampling seeded from `tanker_hub_cell` (or map center), ensuring `corridor_hubs` are included in `need_src` of `precompute_sources_apsp_until` when `matheuristic_mode` is true!
2. In `DecodeWorkspace` / `solve_day_core_ext` / `solve_day_matheuristic`:
   - Keep `HEXUDON_MIDDAY_BEAM=1` as the opt-in for scheduling and add a separate opt-in for populating corridor hubs in the production problem. The search reads the supplied hub list, so the fixture can inject one hub directly. Benchmark A, corridor-only, scheduling-only, and their combination. Record the effective flags with each binary.
3. In `decode_and_score` Stages 1–2 (`solver.rs`, when `rq.seg_len > 0` and `prob.matheuristic_mode`):
   - Let `u = rq.meet_cell` (where Patrol finishes `rq.target_idx - 1` at `rq.patrol_arr_t` with `rq.rem_fuel`) and `v = if rq.target_idx < st.len[aid] as usize { prob.spot_cell[st.route[aid][rq.target_idx] as usize] } else { -1 }`.
   - Scan `mc` across `prob.relay_cells[..prob.relay_cnt]` and `prob.corridor_hubs[..prob.corridor_cnt]`:
      - Pick a concrete path mode for `u -> mc` and a mode for `mc -> v`. Use each chosen mode for both steps and fuel. Require the approach to fit remaining fuel, the departure to fit the refilled tank, and the actual detour to fit the step budget.
     - Compute `arr_p = rq.patrol_arr_t + dp_u_mc`, `arr_tk = tk_t[ti] + prob.t_steps(tk_cell[ti], mc)`, `t_meet = 1.max(arr_p.max(arr_tk))`, and evaluate `cand_score = t_meet * 4 + next_v_steps` — if strictly better than `best_score`, emit the extra `u -> mc` leg before meeting Tanker at `(mc, t_meet)`!
4. In `hk_vrp.rs` (`eval_patrol_hk`, lines `1195–1235`):
   - Evaluate the same feasible path modes and arrival-time calculation used in the decoder. A better estimate may enter the archive but must still pass strict trace to become output. Assert the existing cache layout with `const _: () = assert!(std::mem::size_of::<EvalCacheSlot>() == 64);`.

- [ ] **Step 4: Run tests & build candidate binary**

Run:
```powershell
.\rust_v2\build.ps1 -Fast
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm test_shared_detour_corridor -- --test-threads=1
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm hk_vrp::tests -- --test-threads=2
```
Expected: PASS (`0 warnings`, `EvalCacheSlot == 64B` verified at compile time).

---

### Task 3 — Tanker resync, rare-chain regret bonus and double-overload VND

**Files:**
- Modify: `rust_v2/src/pool.rs:2304-2415`
- Modify: `rust_v2/src/solver.rs:61-65`, `rust_v2/src/solver.rs:5093-5225`, `rust_v2/src/solver.rs:8230-8365`
- Modify: `rust_v2/src/hk_vrp.rs:3540-3560`
- Test: `rust_v2/src/pool.rs` (`mod tests`), `rust_v2/src/hk_vrp.rs` (`mod tests`)

**Interfaces:**
- Consumes: `SolverProblem`, `CandidateState`, `decode_and_score` in `solver.rs`; `polish_spots_vnd` in `hk_vrp.rs`
- Produces:
  - `pub chain_regret_bonus: [i64; MAX_CHAINS]` on `SolverProblem` (zeroed by default, populated before Wave 2 in `solve_day_matheuristic`, consumed in `init_regret2_candidate`)
  - Full-chain recovery Tanker resync in `pool.rs` (`eval_one`) whenever `t.daily_chains < combo.daily_chains`
  - Pass 4 simultaneous double-overload relocation `(p_ov1 -> p_s1, p_ov2 -> p_s2)` in `hk_vrp.rs::polish_spots_vnd`

- [ ] **Step 1: Write the failing unit tests in `rust_v2/src/pool.rs` and `rust_v2/src/hk_vrp.rs`**

1. In `rust_v2/src/hk_vrp.rs` (`mod tests`):
```rust
#[test]
fn test_hk_double_overload_vnd_clears_two_overloaded_patrols() {
    // 4 patrols on a 16x16 plain grid, day_steps = 14:
    // P0 at (0,0) has 1 spot at (0,2) [4 steps, slack = 8]
    // P1 at (5,0) has 3 spots [(5,2),(5,5),(0,4)] [overflow > 12 unless (0,4) moves to P0]
    // P2 at (10,0) has 3 spots [(10,2),(10,5),(15,4)] [overflow > 12 unless (15,4) moves to P3]
    // P3 at (15,0) has 1 spot at (15,2) [4 steps, slack = 8]
    let w = 16i32;
    let h = 16i32;
    let n = (w * h) as usize;
    let terrain = vec![0i32; n];
    let road_state = vec![0i32; n];
    let spot_cells = [
        2 * w,
        2 * w + 5,
        5 * w + 5,
        4 * w,
        2 * w + 10,
        5 * w + 10,
        4 * w + 15,
        2 * w + 15,
    ];
    let mut cell_spot = vec![-1i32; n];
    for (i, &c) in spot_cells.iter().enumerate() {
        cell_spot[c as usize] = i as i32;
    }
    let spot_chain = [0, 1, 2, 3, 4, 5, 6, 7];
    let spot_stock = [2; 8];
    let agent_type = [0, 0, 0, 0];
    let agent_cell = [0, 5, 10, 15];
    let agent_fuel = [100; 4];
    let coll = [BitMask256::default(); 4];
    let mut prob = SolverProblem::from_slices(
        w, h, 14, 100, 8, 8, 4, 1, 5,
        &terrain, &road_state, &cell_spot, &spot_cells, &spot_chain, &spot_stock,
        BitMask256::default(), &agent_type, &agent_cell, &agent_fuel, &coll,
        &[14], None, 4.0, 8.0, 1, 1,
    );
    prob.matheuristic_mode = true;
    prob.precompute_apsp(1);
    let mut init = CandidateState::default();
    init.len[0] = 1; init.route[0][0] = 0;
    init.len[1] = 3; init.route[1][..3].copy_from_slice(&[1, 2, 3]);
    init.len[2] = 3; init.route[2][..3].copy_from_slice(&[4, 5, 6]);
    init.len[3] = 1; init.route[3][0] = 7;

    let plans = run_held_karp_vrp_pack_ex(&prob, Some(&init), None, 60.0, None, 7, 2, None);
    let best_c = plans
        .iter()
        .map(|p| crate::polish::simulate_prob_trace(&prob, p).daily_chains)
        .max()
        .unwrap_or(0);
    assert_eq!(best_c, 8);
}
```

2. In `rust_v2/src/pool.rs`, add `test_stitcher_resyncs_tanker_when_valid_trace_drops_chain`. Construct two columns declaring two distinct chains and a strict-valid stitched plan where a truncated patrol legally waits and the trace collects one chain. Assert `valid == true` and `daily_chains == 1` on that pre-resync trace, then require resync to produce a strict-valid `2/2` trace. Keep the fixture for the invalid-plan trigger separate.
3. Run the double-overload fixture before modifying VND. If the existing packer already reaches `8/8` through another neighborhood, test the new pass directly on the fixed partition and assert the resulting strict-valid plan.

- [ ] **Step 2: Run targeted tests to verify failure**

Run:
```powershell
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm test_stitcher_resyncs_tanker -- --test-threads=1
```
Expected: FAIL before adding the `t.daily_chains < combo.daily_chains` trigger & test.

- [ ] **Step 3 — Implement and measure the three Task 3 candidates separately.**

1. **In `solver.rs`**:
   - Extract the existing missing/rare-chain bonus calculation used by beam. Compute the same heuristic before Wave 2 where it applies and pass it as `chain_regret_bonus`. Use the zero-initialized default otherwise. The values are assigned by coverage and scarcity rules. A primal–dual extension needs a master LP and its dual solution and is a separate experiment.
   - In `init_regret2_candidate`, add `prob.chain_regret_bonus[ch] / 20_000` to `regret` only in matheuristic mode.
2. **In `pool.rs` (`eval_one` at line `2304`)**:
   - Pass `expected_chains: i32` (`combo.daily_chains`) into `eval_one(sel, eod_topup, combo.daily_chains)`.
   - Change line `2325` from:
     `if tr_opt.as_ref().is_none_or(|t| !t.valid) && prob.num_tankers > 0 {`
     to:
     `if tr_opt.as_ref().is_none_or(|t| !t.valid || t.daily_chains < expected_chains) && prob.num_tankers > 0 {`
      Attempt resync only when enough time remains under the common deadline. Accept a replacement only if its strict-valid trace improves `(new_match_chains, daily_chains, canonical_plan_score)` over the previous valid trace, or restores a valid plan. Compare this patch by itself before combining it with the bonus or VND.
3. **In `hk_vrp.rs` (`polish_spots_vnd` after Pass 3 at line `3554`)**:
   - Add **Pass 4 — Simultaneous Double-Overload / 3-Hop Relief**: when `ov_cnt >= 2` (e.g. `p1` and `p2` both have `eff_steps > prob.day_steps` while `p3` / `p0` have slack, like `[64, 68, 68, 62]`!), test pairs of simultaneous relocations `(p_ov1[i] -> p_sl1, p_ov2[j] -> p_sl2)` (covering both `p_sl1 != p_sl2` AND `p_ov1 -> p_mid -> p_sl` combined with `p_ov2 -> p_sl2`, bounded to the top-3 closest spots per overloaded patrol and respecting `deadline` + `VND_HK_MAX_K`). If `vnd_key` strictly improves, commit and `continue` the VND loop!

- [ ] **Step 4: Run tests & build candidate binary**

Run:
```powershell
.\rust_v2\build.ps1 -Fast
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm pool::tests -- --test-threads=2
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm hk_vrp::tests -- --test-threads=2
```
Expected: All `pool::tests` and `hk_vrp::tests` PASS (`0 warnings`).

---

### Task 4: 2-Day Reversible Pendulum Rollout (`d+1 -> d+2`) & Multi-Scenario Crowd Fast Rollout (Subagent 4 — Blueprint C3.2)

**Files:**
- Modify: `rust_v2/src/solver.rs:8850-9850`
- Test: `rust_v2/src/solver.rs` (`mod tests`)

**Interfaces:**
- Consumes: `seeder::seed_day_fast`, `sim::simulate_day_trace`, `hk_vrp::eval_next_day_hk_feasibility`, `repr::DayRepresentation`
- Produces:
  - `fn eval_d2_pendulum_yield(cfg: &MatchConfig, d2_day: i32, d1_trace: &SimTraceResult, d_stays: &[i32], match_mask_after_d1: &BitMask256, agent_types: &[i32], deadline: Instant) -> Option<(i32, i32)>` returns `(d2_seed_chains, -max_corridor_bt)` for a verified forecast
  - `fn select_crowd_fast_rollout(cfg: &MatchConfig, prob: &SolverProblem, repr: Option<&DayRepresentation>, spot_stocks: &[i32], agent_types: &[i32], current_day_1idx: i32, cands: &[(i64, FlatPlan, SimTraceResult)], deadline: Instant, threads: usize) -> Option<usize>` returns a candidate only after completing and validating its forecast

- [ ] **Step 1: Write the failing unit tests in `rust_v2/src/solver.rs` (`mod tests`)**

```rust
#[test]
fn test_d2_pendulum_yield_penalizes_mid_corridor_endpoint() {
    // 32x32 map with a 1D eastern vertical corridor: (30,3), (30,18), (30,29)
    // Starting Day d+2 (64 steps) at extreme (30,3) or (30,29) covers all 3 spots in 52 steps (0 backtrack),
    // The shortest route starting in the middle is 18->29->3, 74 steps.
    let cells = vec!["0"; 32 * 32].join(",");
    let raw = format!(r#"{{"problem":{{"width":32,"height":32,"players":1,
        "cells":[{cells}],"agentStarts":[564,126],"daySteps":[96,65,64],
        "fuelLimits":100,"busyThreshold":1,"jammedThreshold":2,
        "spots":[{{"x":30,"y":3,"brand":0,"stocks":5}},
                 {{"x":30,"y":18,"brand":1,"stocks":5}},
                 {{"x":30,"y":29,"brand":2,"stocks":5}}]}}}}"#);
    let cfg = crate::wire::parse_match_config(&crate::json::parse_json(&raw).unwrap()).unwrap();
    let roles = [1, 0];
    let mut tr_end_extreme = crate::sim::SimTraceResult::default();
    tr_end_extreme.valid = true;
    tr_end_extreme.end_cells[0] = 17 * 32 + 20;
    tr_end_extreme.end_cells[1] = 3 * 32 + 30; // Extreme top (30,3)
    tr_end_extreme.end_fuels[0] = 100;
    tr_end_extreme.end_fuels[1] = 80;
    tr_end_extreme.stays = vec![0; cfg.num_cells];

    let mut tr_end_mid = tr_end_extreme.clone();
    tr_end_mid.end_cells[1] = 18 * 32 + 30; // Mid-corridor trap (30,18)

    let stays = vec![0i32; 32 * 32];
    let deadline = Instant::now() + Duration::from_secs(1);
    let mask = BitMask256::default();
    let k_ext = eval_d2_pendulum_yield(&cfg, 3, &tr_end_extreme, &stays, &mask, &roles, deadline)
        .expect("finished extreme preview");
    let k_mid = eval_d2_pendulum_yield(&cfg, 3, &tr_end_mid, &stays, &mask, &roles, deadline)
        .expect("finished interior preview");
    assert_eq!(k_ext.0, 3);
    assert!(k_mid.0 < k_ext.0);
}
```
Add three focused cases for the crowd selector. A forecast with lower verified new-chain count must never replace the current best. With two teams and thresholds 1.0 and 2.0, combined raw counters 1 + 1 must classify as congested and 2 + 2 as jammed. An already expired deadline returns `None` before starting any seed.

- [ ] **Step 2: Run targeted test to verify failure**

Run:
```powershell
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm test_d2_pendulum_yield -- --test-threads=1
```
Expected: FAIL (`cannot find function eval_d2_pendulum_yield`).

- [ ] **Step 3: Implement 2-Day Reversible Pendulum Rollout (`d+1 -> d+2`) & Crowd Fast Rollout (`C3.2`)**

1. **Filter mid-corridor non-extreme fallback in `ep_opts` (`solver.rs:8878-8886`)**:
   - When filling `ep_opts` on `prob.next_day_steps <= 72`, sort any remaining interior spots by **descending distance from cluster centroid** (rather than blind `(0..len).rev()`) so extreme corridor tips (`(30,3)`, `(31,27)`, `(24,31)`) are always preferred over mid-corridor traps (`(30,20)`).
2. **Coupled `d+1 -> d+2` rollout for consecutive tight days.** Try it when both forecast days have at most 72 steps, as in Q1 days 7 and 8 with 65 and 64 steps.
   - Retain a strict-valid `d+1` trace. Use its end positions, fuel, match mask and road stays together with `d` road stays as inputs for `d+2`. Refill stocks from `cfg.spot_stock`. The HK feasibility tuple is a ranking estimate. Feed `d+2` only the state of a simulated `d+1` action plan.
   - Rank `d+2` coverage, then corridor backtracking, among candidates tied on today's verified new and daily chain counts. Keep the existing verified choice if a forecast cannot finish within its time allowance.
   - On Day 7 use the existing Day 8 forecast. Any increase to the HK probe allowance must fit the actual remaining time after APSP, with time reserved for final validation.
3. **Blueprint C3.2 crowd rollout for `players > 1`**:
   - Start with two end-state-diverse candidates and one measured seed per candidate. Limit candidates to the best strict-verified `(new_match_chains, daily_chains)` for today. Retain today's score as the final tie-breaker.
   - For next-day traffic compute the total per road cell over the two most recent days across all teams, divide by the number of teams, then apply busy/jammed thresholds. When opponent observations are incomplete, use the scenario estimate for their share for each affected day. Feed only raw counters or consistently scaled estimates into that calculation.
   - Pass a common absolute deadline through forecast and seed work, or admit bounded work only when the measured remaining-time reserve covers it. Keep the current verified route if the stage cannot finish. Log calls, completed candidates, p95/p99 duration and return-time overrun. Expand to multiple scenarios only when both score and timing support it. Eight candidates and two seed styles already take sixteen calls per scenario. Treat 2–4 ms as a hypothesis to measure.

- [ ] **Step 4: Run tests & build candidate binary**

Run:
```powershell
.\rust_v2\build.ps1 -Fast
$env:PATH = "$(Split-Path (Get-Command clang++).Source);$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm test_d2_pendulum_yield -- --test-threads=1
```
Expected: PASS (`0 warnings`).

---

### Task 5 — Compare candidates and verify VN and JP separately

**Files:**
- Integrate verified diffs from Tasks 1–4 into `rust_v2/src/{solver.rs, hk_vrp.rs, pool.rs, polish.rs, arena.rs, main.rs}`

**Interfaces** — Consume frozen A0, Q1 checkpoints, and independently built candidates. Save the integrated release binary, test output, and separate VN and JP reports. Record which targets it actually meets.

- [ ] **Step 1 — Benchmark one change at a time against the current accepted baseline.**

Use identical release flags, thread counts, map data and effective configuration except the experiment being measured. Repeat three paired runs, alternating A/B order across pairs. Keep builds and tests idle during timing. The commands below show one candidate pass with distinct paths.
```powershell
# Apply the chosen candidate flags after this reset.
$solverFlags = @(
    'HEXUDON_HK_TRACE', 'HEXUDON_PHASE_TRACE', 'HEXUDON_MIDDAY_BEAM',
    'HEXUDON_JOINT_EOD', 'HEXUDON_ARCHIVE_TAIL', 'HEXUDON_SHADOW_REJECT'
)
foreach ($flag in $solverFlags) {
    Remove-Item -LiteralPath ("Env:" + $flag) -ErrorAction SilentlyContinue
}
# 1. Fixed start-of-day checkpoint, solve only days 6–8.
& $CandExe diagnose --map Q1 --teams 1 --budget 2.0 --threads 4 --from-day 6 --to-day 8 --state-in .bench/ratchet_a0/q1_diag.json --out ".bench/ratchet_a0/cand_${k}_d6-d8.json"
# 2. Full VN Practice, one pass.
& $CandExe bench-vn --budget 2.0 --threads 4 --coverage-retries 0 --verbose-days --out ".bench/ratchet_a0/cand_${k}_vn.json"
# 3. JP canaries.
& $CandExe bench-jp --maps final_m1,semi_m4,r1_m5 --teams 10 --budget 2.0 --threads 4 --verbose-days --out ".bench/ratchet_a0/cand_${k}_jp.json"
```

- [ ] **Step 2 — Integrate candidates with repeatable gains and re-test each integration.**

- Collect all three paired reports and score each map by the official lexicographic order of match unique chains, daily chain sum, udon portions, and then acknowledged response time where measured. Report the median and worst score and the criterion that decided each pair. VN requires zero invalid days, a non-regressing median on every map **including Q1**, and a preserved `320/320` ceiling in every candidate run on any of Q2–Q5 where A reached the ceiling in all runs. JP requires zero invalid days and non-regressing per-map medians for its canaries.
- Write a separate pass/fail result with per-map reasons before promoting any binary. Apply both gates to a shared release. A change that passes only one gate can stay a candidate for that competition while the other keeps its approved baseline. Keep every run's JSON and reference its binary hash. Do not copy the first run to a canonical final result or use the suite total to override a failed map.
- Repeat the gate after integration. Investigate Q1 from the earliest observed failure. For the overnight-state experiment, compare routes with the same verified score on the current day and check the effect on the following days. Record the remaining gap if the experiments do not close it.

- [ ] **Step 3 — Verify the integrated release and report the two acceptance results.**

Run sequentially on idle CPU. Use the flag reset in Step 1 for the final release run. If a winning candidate still needs an opt-in flag, record it and verify the release build with that behavior enabled by default before publishing it.
```powershell
cargo +stable-x86_64-pc-windows-gnu test --locked --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm -- --test-threads=1
& $FinalExe bench-vn --budget 2.0 --threads 4 --coverage-retries 0 --verbose-days --out .bench/ratchet_a0/final_vn.json
& $FinalExe bench-jp --teams 10 --budget 2.0 --threads 4 --verbose-days --out .bench/ratchet_a0/final_jp.json
```
Build `$FinalExe` in release in the integration checkout. Run the full test suite and compare the final binary with A0 on the same maps and settings, including all 18 JP maps. Record raw JSON and phase timings. For a deployment check, use local protocol scrims with measured server acknowledgements.

- **VN Practice target.** Confirm all five maps reach `320/320` in the same one-pass run, with zero invalid days. Repeat and report the number of runs that reproduce `1,600/1,600` and any incomplete runs. Record portions for maps that tie on chains.
- **JP target.** Report zero invalid days, changes versus A0 per map, wins/ties/losses against the recorded reference where available, and each deciding criterion. Log p95/p99 solver time, any budget overruns, and in scrim the response time and server-acknowledged safety margin.
- **Competition readiness.** Run local deadline/protocol verification and controlled matches against stronger bots on held-out maps for each competition. Record zero rejected, late or missing submissions and zero simulator/server mismatches. Keep the held-out scrim result pending until it has actually been measured.
