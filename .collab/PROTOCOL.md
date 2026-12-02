# HEXUDON research collaboration

`rust_v2/` is the active Rust solver and client. Read `official/README.md` for rules and protocol references, and use the active code and tests to locate behavior. Research, builds and deterministic checks can run in parallel in isolated checkouts. Compare timed matches under comparable host load, one measured room at a time per host.

## Start with a reproducible gap

1. Write down the expected improvement, the affected Rust symbol and the condition that would reject the idea. Search prior reports before starting another variant.
2. Pin the source commit and baseline binary hash. Capture a fixture or checkpoint with map, day, roles, position, fuel, coverage and road state. Save the baseline trace and the command to reproduce the gap.
3. Change one mechanism per patch. Use a separate Git worktree or frozen checkout, its own build directory and its own artifact directory. Stage explicit paths if committing. Preserve the baseline binary and shared evidence.
4. Check the entire team plan with strict replay. When a route changes the next day's state, carry forward position, fuel and road stays, and run the next-day comparison from that new state. State how opponent traffic is modeled.

## Hand off a decision to another CLI

Treat Codex, AGY, Gemini, and Claude terminals as separate working contexts. Write a standalone brief, even when the receiving CLI is resuming a conversation. Check its active task before handing off work. Follow the owner's instructions about closed sessions and ongoing runs.

Choose the smallest job that can change the decision.

| Evidence available | Job to hand off |
|---|---|
| Score loss is visible but the failing stage is unclear | Run a diagnosis on one frozen checkpoint. Use the same input to distinguish missing route generation, selection from a fixed pool, an invalid schedule, and loss at deadline or submission. Check an oracle or a counterfactual before changing code. |
| A verified baseline gap remains and an isolated change could address it | Reproduce the gap, then implement one change and capture a regression and a control. Check the changed day's next state when routes, fuel or stays change. |
| A tested patch or binary already exists | Verify the candidate as supplied. Run the smallest pending paired test capable of rejecting it. Start with a held-out case and keep other factors fixed. |
| A candidate passed screening and could replace the installed solver | Compare clean baseline vs patch to isolate the effect and installed vs candidate to assess the upgrade. Include installed vs clean baseline if revisions differ. Use the target room and budget, with a separate control for validity and deadlines. |

### Brief format

Include the following in one message or Markdown file.

- **Decision and scope.** Name one question, the target regime or failure, and the action each result would justify. Set the permitted checkout, output directory, run budget and authorization. Assign one owner per output and one owner for timed benchmarks.
- **Frozen inputs.** Give the commit, profile and binary/fixture hashes as applicable, plus the commands or the previously verified manifest. Identify one anchor and the holdout upfront. A verified manifest can carry the details.
- **Prior evidence.** Give the prior case, observed result, scope, and artifact path. List closed or duplicate approaches and the evidence that would justify reopening them. A timeout is unresolved. Claims of infeasibility cover only the states and assumptions exhausted or certified by the proof.
- **Experiment and stop rule.** Provide a single first test, its control, the acceptance/rejection conditions, and when to stop. A missing selected input or an occupied benchmark can produce a pending handoff. Reuse existing artifacts and avoid opening a different algorithm search while waiting.
- **Handoff result.** Save a short disposition and raw evidence at the assigned paths. Include the executed command and input hashes, outcomes for the primary score, invalid/missed days, elapsed/ACK slack when relevant, and the smallest unresolved question. Use `PASS` for a passed named gate, `FAIL` for a tested failure, `INCONCLUSIVE` for ambiguous evidence, and `PENDING` for an unexecuted test with a stated blocker and rerun command.

Use one independent review when it can check a specific disputed claim, fixture, or correctness invariant. Parallelize independent diagnosis or review. Serialize preparation that depends on earlier outputs and timing-sensitive runs. Track progress by evidence that changes a decision, such as a reproducible failure, a scoped proof, a failed holdout, or a passed acceptance test.

## Benchmark and decide

- The normal AGY experiment is one hypothesis and at most four jobs. The jobs locate the gap, build one patch, review it and run the benchmark. See [the research baseline](../docs/RESEARCH-BASELINE.md) for the current starting point and archived handoffs.
- Use `hexudon.exe diagnose` for an offline trace and `selfplay` with paired executables for match evidence. `bench-vn`, `bench-mock` and `bench-jp` measure different regimes. Interpret each on its own and pin the build profile, binary hashes, fixture hashes or seeds, opponent mix, thread count and time budget.
- Use `.bench/agy-research/benchmark.lock` for measured rooms, deadline or latency checks, and comparisons whose score depends on wall-clock search. Acquire it around the measured run. Release it before preparing the next input or analyzing output. If independent work competes for CPU during a run, record that in the result before comparing timing or deadline-limited scores.
- Build in separate checkouts or target directories. Use Cargo directly for deterministic Rust tests and the Rust `hexudon-check replay` command for a saved solo replay. Fixture generation and fixed-work oracles can also run in parallel. For a measured room or deadline test, use `hexudon-check timed .bench/agy-research/benchmark.lock -- <command>`. It shares the Windows lock with legacy runners. Split tests with wall-clock assertions from deterministic work when they can be selected separately.
- Existing Python runners can finish unchanged. For follow-up work, prefer `cargo test`, `hexudon selfplay` and `hexudon-check` for the core test path. Keep independent replay oracles and legacy data conversion scripts where their outputs are needed.
- Timed commands return exit code 75 immediately if the lock is held. A dedicated benchmark operator can pass `hexudon-check timed --wait` when they want to wait. AGY research exports the benchmark command after review and starts timed matches only with `-RunBenchmarks`. Keep pending results, the rerun command and all completed evidence.
- Measure A/A first to observe baseline variation. Use the same configuration for A/B and B/A, with fixed opponents in the other slots. Keep some maps or seeds out of candidate development. Run the final acceptance benchmark on comparable release builds.
- Record distinct brands across the match, sum of daily distinct brands, servings, accepted response time and deadline/ACK slack. Keep failures and inconclusive cases visible. Label a result as rejected, eligible for further validation, or pending. Change the match binary after the owner decides.

Keep the manifest, patch, test logs, raw room JSON and rerun command under the run directory. Append to `.collab/scoreboard.jsonl` only with the regime and provenance available. Report manual Q1 replay witnesses, automatic solver scores and live results with their respective conditions.
