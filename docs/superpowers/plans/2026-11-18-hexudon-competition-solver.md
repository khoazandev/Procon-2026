# HEXUDON Competition Solver Implementation Plan

> **For agentic workers:** Use `superpowers:executing-plans` for inline execution or `superpowers:subagent-driven-development` when delegation is authorized. Run the regression test before each behavioral change.

**Goal:** Produce a validated solver candidate and a reproducible way to compare it with the frozen solver in VN and JP matches.

**Architecture:** Keep `LocalMatch` as the authority for strict plans, revisions, timing and results. Extend the existing process runner for matched A/B trials. Keep route and tanker decisions in the decoder and pass a single monotonic optimization deadline through the existing phases.

**Tech stack:** Rust 2021 standard library, Cargo, LLVM-MinGW, PowerShell, loopback HTTP.

**Spec:** [HEXUDON competition solver design](../specs/2026-11-18-hexudon-competition-solver-design.md).

**Execution status:** The working tree contains the paired runner, deadline and decoder fixes, operator and shadow accounting, and opt-in tanker and archive experiments. Local public-map results and remaining release gates are recorded in [the verification report](../../../.bench/sota-evaluation.md). The baseline and trial build are separate artifacts. The tests with private maps and independent strong opponents remain release gates.

## Global constraints

- Snapshot the working sources including existing edits. Build A and B with the same release flags and retain both binaries and hashes. Store outputs under `.bench/`.
- Compare complete matches lexicographically by unique chains, daily chains, servings and the last valid response time. Treat missing timing explicitly. Keep VN and JP gates separate.
- Keep official protocols and existing single-executable selfplay usable. Use strict simulation at the server and before publishing a plan.
- Gate each heuristic separately. The optimistic prefilter only observes. Track real match score and deadlines.
- Check each regression on Windows with `cargo +stable-x86_64-pc-windows-gnu test --manifest-path rust_v2/Cargo.toml --target x86_64-pc-windows-gnullvm --locked <test-name>`. Run the unfiltered suite and a release build with the same compiler, target and flags as `rust_v2/build.ps1`. Copy the trial executable into `.bench/` so the installed binary is available for the team.

## Task 0a — Time and score accepted revisions

**Files:** `rust_v2/src/server.rs`, `rust_v2/src/arena.rs`.

- [ ] Add a local match test where two slots submit identical wait plans and slot 1 replaces its valid revision at a later known instant. Assert slot 2 wins the timing tie and an invalid attempt leaves the pending revision unchanged. Include time missing and end-of-window cases.
- [ ] Run the test against the old result data and confirm the tie-break fails.
- [x] Store a receive timestamp from `Instant`, the accepted revision and elapsed `Duration` alongside the plan. Accumulate the final valid response at resolution and sort by `(chains, daily, servings)` descending then elapsed ascending when comparison is available. A missing day is visible in the result and fails a scrim reliability gate. Keep the wall-clock timestamp for the HTTP wire deadline.
- [x] Verify reset, self-paced and deadline behavior. Treat historical score comparisons as partial if actual response times are unavailable.

## Task 0b — Run two executables on one server

**Files:** `rust_v2/src/main.rs`, `rust_v2/src/server.rs`.

- [ ] Test argument parsing for paired executable paths, protocol and slot swap. Each path must appear alone only as a rejected invocation. Test pinned slot identity independent of connection order.
- [x] Add the paired launch path to existing selfplay. Use distinct preregistered tokens for named slots. For VN use the local bearer token and `--game-id`. For JP use `--server jp`, local token and `--mode live`. Preserve background slots and the existing single-executable path.
- [x] Record launch assignments, protocol, budgets, submitted/missed days, pair outcome, decisive criterion and response timing in JSON. Bound child lifetime and clean up the processes on launch error or timeout.
- [x] Run A/A with both slot orders in VN and JP before running A/B. Check that scoring ties reach the timing criterion, that both processes played and that errors are visible in JSON and exit status.

## Task 1a — Fix route/refuel invariants

**Files:** `rust_v2/src/solver.rs`.

- [x] Add a mutation test for midthrough refuels. Check the same visit survives insertion and reversal, and deletion drops the anchor instead of attaching it to another spot. Include `r = 0` and two markers.
- [x] Centralize index remapping for route changes. For an original route position `i`, use the actual new index of that visit and store it as `new_index + 1`. `0` stays `0`. A removed point maps to `-1`. Preserve only anchors on the same patrol. Normalize the two slots once the edit is complete. Fix Op 9 availability to use source patrol identity rather than agent `0`.
- [x] Run focused tests plus solver mutations and cover the two-day stock-reset test. Continue to pass `cfg.spot_stock` into next-day lookahead.

## Task 1b — Generate and emit an intercept on a fuel-limited leg

**Files:** `rust_v2/src/solver.rs`, `rust_v2/src/sim.rs`.

- [x] Run the decoder on a road corridor where the patrol can reach only four of seven moves and the tanker can meet after three. Strict trace must show the refuel and the patrol reaching the destination. Add a longer corridor with more than 128 moves and a tanker-too-late case.
- [x] Enumerate the affordable prefix of the first failed leg even when zero full legs were completed. Compute fuel burned and action capacity on both sides. Represent the meeting as a scheduled position and time, never as a synthetic wire action. Commit route indices and fuel only for actions emitted and a meeting actually reached by both agents.
- [x] Compare decoder state with strict trace at the meeting and at end of day. Re-run 255-step and 2-PC tests.

## Task 1c — Bound optimization by one deadline

**Files:** `rust_v2/src/solver.rs`, `rust_v2/src/http_client.rs` and bounded search entry points.

- [x] Add a zero-budget regression that returns a valid fallback without entering optional work. Test that a short deadline on live loopback still yields a timely accepted revision.
- [x] Compute one absolute deadline from the caller budget. Pass remaining durations at phase boundaries, skip optional work when depleted and keep a valid incumbent. Reserve send time separately in the live runner. Include actual submission slack and whether the first plan was retained in the live result.
- [x] Run short-budget loopback with CPU contention. Verify p95/p99 runtime and accepted revisions before promoting changes.

The first release comparison showed that clients lost part of short day budgets while polling, and that full APSP often left no time for the actual search. The bounded build aligns polling to the announced day boundary. On maps of at least 512 cells with at most two APSP threads and less than 300 ms left, it keeps the fast and minimum-fuel patrol modes, uses those legal paths for the two optional modes, and skips the optional representation. The full path tables remain the policy at larger budgets. Keep the earlier executable so the timing changes can be compared separately.

The debug 2-PC integration now uses 900 ms and explicitly checks that search ran. The original 260 ms setting could expire during setup and test a seed-only result. Short-budget score and deadline checks run using optimized executables and the actual HTTP submission path.

The live build overlaps the optimization with the safe first submission. The transport retains its minimum request interval and rejects a retry if the next allowed request would start past the cutoff. A delayed-ack fixture gives the solver a 110 ms soft window and makes the first acknowledgment take 160 ms. The search must still run and at least one submission must succeed.

The review follow-up admits completed requests in order before moving the match clock, records invalid and wrong-day submissions separately, and uses the remaining submission window for transport timeouts. The local JP client sends an intended-day header on loopback. A lost acknowledgment is marked as unverified. The client avoids overwriting an unconfirmed seed with a wait plan, and practice exits with an explicit error if it cannot confirm progress.

The follow-up for `Q01` precomputes the directed edge weights once per path mode and reuses Dijkstra's scratch storage for every source on each worker. A mixed terrain fixture checks the original steps, fuel and first directions under all five modes. A separate HTTP change waits five milliseconds past the predicted transition before polling the new day, giving the clock boundary margin without changing request pacing.

Once APSP stopped consuming the entire window, the `Q01` trace exposed an overrun between ALNS and stitching. Forced chain seeding now checks its deadline between anchors and candidate extensions. Insertion has a separate reserved window. Compact path tables keep forced seeding focused on uncovered chains and retain the rest of the time for the existing search and validation.

## Task 2 — Attribute ALNS operators and observe the prefilter

**Files:** `rust_v2/src/solver.rs`.

- [x] Force the sampler to select an unavailable operator. Assert it can't execute a different operator while crediting the selected one. Use the same production dispatch in both deterministic and wall-time solver loops.
- [x] Use explicit operator dispatch and per-operator accounting. A failed or unavailable operator returns without cross-operator credit. Keep epoch reweighting separate from dispatch changes.
- [x] Add opt-in counters for hypothetical rejection, actual acceptance and lost records. Observe the same acceptance decision without changing the original random stream. Exercise the auto-refuel counterexample and verify the same output in fixed-iteration replay. Collect the rejection and score counters under a fixed wall budget.
- [x] Only trial C1.3 write-back if a re-decode can preserve route/refuel invariants and the incumbent score. Benchmark separately from dispatch and shadow instrumentation.

## Task 3 — Schedule tanker requests

**Files:** `rust_v2/src/solver.rs`, `rust_v2/src/polish.rs` if shared EOD logic is used.

- [ ] Create a two-tanker/three-patrol fixture and a narrow-window fixture for reversed service order. Compare against exhaustive assignment on these small instances.
- [ ] Bound the shortlist and beam over mid-day requests. Generate EOD schedules per tanker and combine disjoint served-patrol masks. Keep the validated greedy schedule in the candidate set. Record generation, combination and validation times separately.
- [ ] Verify against strict trace and compare mid-day and EOD changes independently on `semi_m4` and fuel-constrained maps. Keep changes only after the spec's matched score and reliability checks.

The strict rescue fixture, request-order fixture, bounded endpoint beam and two-tanker mask matcher are implemented. The two-tanker fixture also compares the mask matcher with an exhaustive pairing, checks disjoint assignments, and tests an unreachable window. The sweep experiment keeps both greedy and joint candidates and records table generation, merge and strict validation separately when tracing. Live ablations remain exploratory. Midday detour candidates and an exhaustive oracle for those candidates remain pending.

## Release trial

- [x] Run the full Rust test suite and produce a release executable with the same configuration as A. Run both protocols, the VN and JP public regression sets and the public holdback maps. Preserve scores, per-criterion outcomes, misses, mismatches and deadline statistics.
- [ ] Run separate VN and JP scrims on private maps with independent strong opponents, contest timing and contest hardware. Use the local results to select the scenarios for each scrim.

From the repository root, run a paired trial with the frozen and candidate executables. Repeat with `--swap-slots` and a different output file.

```powershell
$A = (Resolve-Path .bench/sota-baseline-41aeda0/rust_v2/bin/hexudon.exe).Path
$B = (Resolve-Path .bench/sota-deadline-candidate/hexudon.exe).Path
New-Item -ItemType Directory -Force .bench/sota-replay | Out-Null
& $B selfplay --server vn --map Q01 --clients 2 --bots 18 --threads 1 --day-seconds 1.2 --budget 0.25 --baseline-exe $A --candidate-exe $B --out .bench/sota-replay/vn-ab.json
& $B selfplay --server jp --map semi_m4 --clients 2 --bots 8 --threads 1 --day-seconds 1.2 --budget 0.25 --baseline-exe $A --candidate-exe $B --out .bench/sota-replay/jp-ab.json
```

For an ablation, use B for both executable paths and set exactly one of `HEXUDON_MIDDAY_BEAM=1`, `HEXUDON_JOINT_EOD=1`, or `HEXUDON_ARCHIVE_TAIL=1` in the runner process. Paired selfplay passes those flags only to the candidate slot. `HEXUDON_SHADOW_REJECT=1` logs hypothetical rejections in the candidate stderr. `HEXUDON_PHASE_TRACE=1` traces solver stages. None of these experiments is enabled by default. The joint EOD experiment is limited to two tankers. The midday beam currently coordinates existing endpoint requests and retains the decoder's in-motion intercept for incomplete legs.
