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
- Akashi's code (procon37-public, a past contest) may be copied and ported for this internal research (user decision 2026-12-05). Keep it unpublished; credit Akashi and Tokyo in module docs, commits and docs.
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

## State as of 2026-12-05 (evening)

- **Benchmark at 10 s/day, not 2 s.** C013 only previews tomorrow when its limit is ≥3.5 s, so 2 s underrates it. The contest gives 60 s/day.
- **Lead config `eall`:** `HEXUDON_JOINT_PARTITION, TWO_DAY_FULL, ROLE_RACE, ROLE_RACE_MARGIN, AKASHI_ENGINE, AKASHI_ENGINE_ROLES` with `PROCON_AKASHI_ENGINE_EXE=bin/akashi-c013plus.exe`. This is the C013 planner (ported from Akashi) running as HEX's day planner on single-tanker days.
  - 5 big maps × 2 at 10 s: +10 vs C013.
  - 4-agent maps: about parity, because it is a mirror of C013.
- **HEX alone at 10 s:** −5 over 15 maps. It gains less from extra time than C013.
- **In flight:** C013++ in `.bench/akashi-c013plus/solver/planner.rs` (backups `.bench/planner.rs.bak-*`).
  - The 3-day rollout (`PROCON_C013_THREE_DAY=1`, `PROCON_C013_FIRST_PCT=50`, Tokyo weights 100:70:49) was +3 in daily brands over 9 four-agent maps, but only W/L/T 3/3/3 once ties are broken by udons, as the official ranking does (`abagg.py` now does this).
  - New knobs, all off by default:
    - `DAY0_BRAND`: fixes Akashi's day-0 brand-deferral bias.
    - `SELECT_BRAND`: first-time brands count in role selection.
    - `THREE_STRICT`: one value scale across workers.
    - `TF_AUTO`: traffic forecast weights calibrated each day against the observed roads.
    - Tuning knobs `TF_*`, `RESERVE_SCALE`, `TEMP_MUL` and `W_LAST`.
  - The source passes a rustfmt syntax check but has not been compiled. Build it as `bin/akashi-c013p5.exe`, then run the 19-variant tournament `scratchpad/variants.sh` (each map in turn; a variant drops when its cumulative diff turns negative).
- **Lead engine (2026-12-06): `dtfa`** = `bin/akashi-c013p6.exe` with `PROCON_C013_THREE_DAY=1 PROCON_C013_FIRST_PCT=50 PROCON_C013_DAY0_BRAND=1 PROCON_C013_TF_AUTO=1`. Pooled against C013: big maps W/L 12/3 at +22 over 15 runs (10 s and 30 s; 5 of 5 at 30 s); four-agent maps about parity, since both converge to the same 41–44/50. Rejected tweaks: FIRST_PCT 40/60/67, UDON_W 25/30, TEMP_MUL, RESERVE_SCALE, P1_PCT, W1/W2, ROBUST, STRICT, SELECT_THREE, NEUTRAL, FUTURE_QUANT; all within single-run noise. Tournament scripts: `scratchpad/variants{,2,3}.sh` (`PFX` sets the tag).
- **final_m1, 5 teams like the real final:** `dtfa` HEX 155–157 vs C013 153–157 (W/L 4/2). That is above Akashi's real 156 and about 3 below Tokyo's 159. Roles are not the lever: forced PPTPPPP also gives 156.
- **With `HEXUDON_AKASHI_ENGINE_ROLES`, HEX plays the engine's roles**, and `map:VEC` forces only the rivals. To force HEX's roles, drop that flag.
- **Second machine:** `PROCON_AKASHI_ENGINE_PEERS` (worktree `9ba81a7`) runs the engine as Akashi cluster coordinator; the loopback smoke passed. The second machine runs `akashi-c013p6.exe --mode worker --threads 16 --listen IP:PORT --worker-offset 16`, with `PROCON37_DISTRIBUTED_TOKEN_FILE` set on both machines.
- **Rejected:** `HUB_ENGINE` (half the threads), the engine hybrid at 2 s and 10 s, and C013++ rollout at 2 s.
- **Test method (user request):** run map by map at 10 s with `scratchpad/seq.sh` (`BASE`, `P`, `MAPS`, `CFG`, `ENGINE` env). Stop as soon as the cumulative diff vs C013 is negative.
