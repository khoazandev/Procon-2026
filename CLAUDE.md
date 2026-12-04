# HEXUDON research: working method

The goal is for HEXUDON (`rust_v2/`) to beat the Japanese teams on the Procon 2026 JP maps consistently. The targets, in order:

1. Beat Akashi (Kyopronitac/procon37-public). It was runner-up with 156 on `final_m1`. Our sparring partner is its C013 solver at 16 threads.
2. Beat Tokyo KOSEN, the champion, with 159 on `final_m1`. Its method is simulated annealing over 3 days at once, with day weights 100:70:49.

"Consistently" means HEX wins at least 90% of paired matches on each of the 15 maps, and HEX's worst run beats C013's average. A higher mean alone is not enough. The user is asleep or away most of the time: keep working autonomously and do not stop until that bar is met.

## Hardware and fairness

- The contest allows 2 machines: the user's 16-thread PC plus one Ryzen 5 / i5 class machine with about 16 threads. The Japanese teams used 3 machines with 77 threads.
- Benchmarks give both sides the same 16 threads and 2.0 s per day.
- The live role-selection window is at most 5 s.

## Hard rules

- Never modify `rust_v2/bin/hexudon.exe` (the competition build). Shipping is the user's decision.
- Experimental work happens in the worktree `.bench/20261203-stageA/src` (branch `stageA/20261203`). In the root checkout, never commit the 18 pre-existing uncommitted files; commit only specific doc files.
- No new crates. Do not modify `env.ps1` or `launch-with-flags.ps1`. Do not modify or bypass hooks.
- Every new behaviour goes behind a `HEXUDON_*` flag, default off, until a benchmark proves it.
- Never build or test while a benchmark runs: CPU contention invalidates the numbers. This applies to Codex too.
- Akashi's code has no license. Reimplement ideas only, never copy code. Credit Akashi and Tokyo in commits and docs.
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never commit secrets.
- On Windows, leave no orphan processes behind: kill only processes this research started. Never touch system services or settings.
- PowerShell 5.1: no `&&`/`||`, and no `2>&1` on native commands.

## Tools

- Load `.bench/20261203-stageA/env.ps1` in PowerShell for `Build-HexCandidate '<name>'` (writes `bin/<name>.exe`) and `Test-Hex -LogName <x>`.
- Scratchpad scripts:
  - `ab.ps1 -Configs 'name=FLAG1,FLAG2;name2=' -Cases 'map:VEC,...' -Runs N -Tag T` runs an interleaved A/B with `dayv.exe` against C013 (`HEXUDON_ARENA_AKASHI_MT`). Use `map:auto` to let HEX choose its own roles.
  - `abagg.py <tag>` reports, per config, the HEX and C013 sums, the difference, W/L, and per-map differences.
  - Logs may be UTF-16LE or UTF-8 with a BOM.
- Oracle-best role vectors (15 maps):

  ```
  final_m1:PPTPPPP, r1_m1:PPTP, r1_m2:PPPT, r1_m3:PTPP, r1_m4:PPPT, r1_m5:PTPP, r1_m6:PTPP,
  rehearsal:PTPP, repechage_m1:TPPP, repechage_m2:TPPP, repechage_m3:PPTP, semi_m1:PTPPP,
  semi_m2:PPPTP, semi_m3:TPPPP, semi_m4:PPPTP
  ```

- Codex: `codex exec -s workspace-write -C <worktree> "<prompt>" < /dev/null`. Stdin must be redirected or it hangs. Tell it not to build while a benchmark runs.

## Research loop

1. Form one hypothesis tied to a measured gap. Diagnose with logs (`--verbose-days`, the `[eod]`, `[shadow]`, `[two-day]` and `[joint3]` lines) before changing code.
2. Implement it behind a flag, yourself or with Codex.
3. Build `dayv.exe` and run `Test-Hex`. All tests must pass.
4. Run an interleaved A/B against C013 with the oracle roles: 15 maps × 3 runs. Separately, test role selection with `auto`.
5. Adopt the change only if the total improves and no map regresses beyond noise. Then commit in the worktree and record the result in `docs/superpowers/plans/2026-12-04-solver-role-search.md`.
6. Rejected ideas get one line in the plan doc saying why. Remove their code.
7. Give the user a short Vietnamese status update every turn: what was done, the result, and what comes next.

## State as of 2026-12-05

- **HEX vs C013 with oracle roles:** −0.3 over 15 maps (993.3 vs 993.7), i.e. parity. HEX trails by about 1 chain on small maps, on day 2.
  - The day solver is equally strong (shadow test). The gap is the end-of-day state.
  - Formula terminals do not help on 16×16: AKASHI_TERMINAL, X3, CAPPED_FUEL, UDON_LOW, NEXT_DAY_SELECT_SMALL.
- **Role selection is the biggest loss.** With the default allocator, HEX is −13.0 vs C013. With `HEXUDON_ROLE_REAL_SELECT` it is −9.5, but that takes 8 s and its picks are noisy.
- **Adopted candidate:** `HEXUDON_JOINT_PARTITION` (worktree `3d8f3d3`), +10 vs base, +7.4 vs C013 over 15 maps x 6. Always include it in new A/Bs.
- **In flight:**
  - `HEXUDON_TWO_DAY`: real next-day previews over diverse tied end states. Benchmark tag `td1`.
  - `HEXUDON_JOINT3`: Tokyo-style 3-day objective that may trade today's chains for future ones. Code is in the worktree, not yet built.
- **Next ideas:**
  - Make role selection deterministic and fit it into 5 s, using the second machine.
  - Run multi-day annealing on the second machine.
  - Reduce run-to-run variance.
