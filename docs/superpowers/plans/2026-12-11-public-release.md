# HEXUDON Public Release Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn the `dayv-n18p` contest solver into a clean, documented, MIT-licensed repository that contains only our own code (HEX), ready to publish, without publishing it.

**Architecture:** All work happens on branch `release/public` in worktree `.bench/release/src`, created from `c1d48c9` (the `dayv-n18p` source). Each experiment flag is removed by substituting the value it had during the contest, which keeps contest behaviour unchanged by construction. A benchmark gate against `dayv-n18p` confirms this after each phase. At the end, the release tree replaces `master`'s tree in one commit, which is pushed to the still-private `origin`.

**Tech Stack:** Rust 2021, std only (`rust_v2`, target `x86_64-pc-windows-gnullvm` via LLVM-MinGW); PowerShell 5.1 and Git Bash scripts; Python 3 stdlib.

**Spec:** `docs/superpowers/specs/2026-12-11-public-release-design.md`

## Global Constraints

- Never make the repository public. Never run `gh repo edit --visibility public` or anything equivalent. Stop at Task 16 Step 8 and wait for the user.
- Never build, test or write into ROOT's `rust_v2/bin/`. `rust_v2/bin/hexudon.exe` there is the competition exe. Build only inside REL.
- Do not modify `.bench/20261203-stageA/` (worktree, `env.ps1`, `launch-with-flags.ps1`), hooks, or files under `.bench/vn2026/`. Copy them instead.
- No new crates. Python tools use the stdlib only.
- Never build or test while a gate benchmark runs on the same machine.
- PowerShell 5.1: no `&&` or `||`, and no `2>&1` on native commands.
- Every commit message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- The public tree must contain:
  - no code from Akashi's `procon37-public`;
  - no secrets (`.secrets/*`, token files, passwords);
  - no IP addresses, team ids, account names or machine-specific paths.
- Credit Akashi (`Kyopronitac/procon37-public`) and Tokyo KOSEN wherever their ideas are used.
- Contest flag set of `dayv-n18p` (all prefixed `HEXUDON_`):
  - HEX: `JOINT_PARTITION, TWO_DAY_FULL, ROLE_RACE, ROLE_RACE_MARGIN, TWO_DAY_ROBUST, TIMEUSE_UDON, LOWFUEL_OBJ, ROLE_FUEL_HORIZON, ROBUST_TRADEOFF, ROBUST_EOD_UDON, LOWFUEL_LINES, TIME_SCALE, UDON_REFIT`.
  - Engine: `LIVE_ENGINE, ENGINE_BRAND_GUARD, ENGINE_SKIP_SMALL_FLEET, ENGINE_SKIP_LONG_MATCH, ENGINE_SKIP_SHORT_DAY`.
- Contest numbers: `--margin 3`, `--threads 16`, `HEXUDON_DAY_POLL_MIN_MS=220`, `HEXUDON_ENGINE_SELECT_MS=9000`.
- **Substitution rule:**
  - A read of a contest flag becomes the value the code saw when the variable was `"1"`.
  - A read of any other flag becomes the value the code saw when the variable was unset. For a numeric knob, that is the default used when parsing fails.
  - Then simplify the dead branches.
  - Never change the logic of the branch that stays.
- **Docs language:** `README.md` is bilingual (Vietnamese first, then English). All other docs, `AGENTS.md` and skills are in Vietnamese. Code and code comments are in English.
- **LICENSE:** MIT, `Copyright (c) 2026 HUTECH.01`.
- **Gate thresholds:**
  - A map fails when cand's unique or daily brand count is below base's, confirmed by one rerun of both sides.
  - A run fails when cumulative cand udons fall below 99.5 % of cumulative base udons.

**Paths used below:**
- `ROOT` = `C:\Users\Lenovo\Desktop\Procon-2026` (bash: `/c/Users/Lenovo/Desktop/Procon-2026`)
- `REL` = `ROOT\.bench\release\src`
- `GATES` = `ROOT\.bench\release\gates`
- `N18P` = `ROOT\.bench\20261203-stageA\bin\dayv-n18p.exe`
- `C013` = `ROOT\.bench\20261203-stageA\bin\akashi-c013vn2.exe` (local only, used by the engine gate)

**Flag classes** (125 names found in `c1d48c9` under `rust_v2/src`):

- **K, baked in (13):** the HEX contest flags above.
- **E, engine (5):** the engine contest flags above. They become true; the engine itself is on iff an engine exe is configured.
- **T, kept as env knobs (36):** tooling, diagnostics and credentials:
  ```
  ARENA_AKASHI ARENA_AKASHI_EXE ARENA_AKASHI_MT ARENA_AKASHI_SHADOW ARENA_SHADOW_DUMP ARENA_SHADOW_SEED
  ARENA_STATE_DUMP ARENA_STATE_DUMP_ALL ARENA_STATE_DUMP_LOSSES ARENA_TICK_DUMP ARENA_TIMING BENCH_LIVE_ES
  CONGESTION_PROBE DAY DAY_ORACLE DAY_POLL_MIN_MS ENGINE_SELECT_MS HK_TRACE LAST_DAY_PROBE LIVE_ENGINE_EXE
  MOCK_MAPS NEXT_DAY_PROBE PASS PHASE_TRACE ROLE ROLE_SEARCH ROLE_TRACE ROLES_ ROLES_PPTP SERVE_SELECT_SEC
  SOLVE_STATE_LIVE_ES STEP_PROBE TIME_TRACE TOKEN URL USER
  ```
  `HEXUDON_DAY` and `HEXUDON_ROLE` are log-line tags, not env reads. If a T knob only works through deleted code, delete it with that code and note it in the research log.
- **R, deleted (71):** listed per batch in Tasks 6–11.

## File Structure (release tree)

| Path | Responsibility |
|---|---|
| `rust_v2/` | Solver crate. Contest config is the default; files stay under 2,000 lines. |
| `rust_v2/build.ps1` | Single build and test entry (`-Test` runs `cargo test --release --test-threads=1`). |
| `tools/bench/gate.sh` | A/B gate: two exes with their own flag sets, map by map, early stop. |
| `tools/bench/gatesum.py` | Parses bench logs, prints per-map and cumulative results, sets the exit code. |
| `tools/bench/test_gatesum.py` | Stdlib unittest for `gatesum.py`. |
| `tools/bench/live-smoke.sh` | Local `serve` plus `play --mode live`, optionally with an engine. |
| `tools/bench/maps/vn/multi-f2-*.json` | 6 generated VN-like benchmark maps. |
| `tools/bench/README.md` | How to run the gate and the smoke. |
| `tools/contest/config.ps1` | `Get-ContestConfig`: merges `contest.example.json` with the gitignored `contest.local.json`. |
| `tools/contest/test-config.ps1` | Self-check for `Get-ContestConfig`. |
| `tools/contest/contest.example.json` | Placeholder contest settings. |
| `tools/contest/{auto-contest,start-contest,pc2-sync,run-match}.ps1`, `THI.bat`, `machine-prep/` | Contest-day tools, generalised. |
| `tools/contest/README.md` | Command table. |
| `README.md`, `LICENSE`, `AGENTS.md`, `CLAUDE.md`, `.gitignore` | Repository front matter. |
| `.agents/skills/{hex-bench,hex-live,two-pc}/SKILL.md` | Our own agent skills. |
| `docs/{algorithm,llm-strategy,results,research-log}.md` | Public documentation. |
| `official/` | Organiser documents with sources. Pruned of binaries. |

---

### Task 1: Park master's WIP and create the release worktree

**Files:** branches `archive/master-wip` and `release/public`; worktree `.bench/release/src`. No tracked file changes on `master`.

**Interfaces:**
- Produces: worktree `REL` on branch `release/public` at `c1d48c9`.

- [ ] **Step 1: Check ROOT state.** Run in bash at ROOT: `git status --short`.
  Expected: 17 ` M` lines (16 under `rust_v2/`, plus `docs/superpowers/plans/2026-12-02-stage1-2-foundation-and-speed.md`) and `??` lines for `.agents/ THI.bat abvku/ archive/ lan/ rust_v2/src/udon_hunt.rs rust_v2/src/udon_hunt/ tools/cli-remote-bot/ tools/contest-mode/ tools/run-2pc.ps1`. Stop if anything else is modified.
- [ ] **Step 2: Park the WIP on a local branch.** The user approved this in the spec, section 3.
  ```bash
  cd /c/Users/Lenovo/Desktop/Procon-2026
  git switch -c archive/master-wip
  git add -u -- rust_v2 docs/superpowers/plans/2026-12-02-stage1-2-foundation-and-speed.md
  git add -- rust_v2/src/udon_hunt.rs rust_v2/src/udon_hunt
  git commit -q -m "wip: park master's uncommitted solver changes (local only, never push)

  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  git switch master
  git status --short
  ```
  Expected: no ` M` lines; only the `??` directories remain.
- [ ] **Step 3: Create the worktree.**
  ```bash
  git worktree add -b release/public .bench/release/src c1d48c9
  git -C .bench/release/src log -1 --format=%h
  ```
  Expected: `c1d48c9`.

### Task 2: Single build and test entry; rebuild `c1d48c9`

**Files:**
- Modify: `REL/rust_v2/build.ps1`. Change the test command and add `--locked`.

**Interfaces:**
- Produces: `rust_v2\build.ps1 [-Test]` builds `REL\rust_v2\bin\hexudon.exe`. Frozen copies go to `ROOT\.bench\release\bin\<name>.exe`.

- [ ] **Step 1: Edit the test and build lines of `REL/rust_v2/build.ps1`.** Tests mutate env vars, so they must run single-threaded and in release mode, like the old `Test-Hex`.
  ```powershell
  if ($Test) {
      & cargo +stable-x86_64-pc-windows-gnu test --locked --release --target x86_64-pc-windows-gnullvm --manifest-path $CargoToml -- --test-threads=1
      if ($LASTEXITCODE -ne 0) { throw "cargo test failed with exit code $LASTEXITCODE" }
  }
  ```
  In the build line, add `--locked` after `build $ProfileArg`.
- [ ] **Step 2: Build and test.** Run in PowerShell at REL: `powershell -NoProfile -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test`.
  Expected: every `test result: ok.` line, then `REL\rust_v2\bin\hexudon.exe` exists.
- [ ] **Step 3: Freeze and compare.**
  ```powershell
  New-Item -ItemType Directory -Force ..\bin | Out-Null
  Copy-Item rust_v2\bin\hexudon.exe ..\bin\rel-g0.exe
  Get-FileHash ..\bin\rel-g0.exe, ..\..\20261203-stageA\bin\dayv-n18p.exe | Format-Table Hash, Path
  ```
  Equal hashes mean the rebuild is reproducible. Different hashes are fine: G0 in Task 3 proves equivalence. Record which case occurred in the Task 3 summary.
- [ ] **Step 4: Commit.**
  ```bash
  git -C .bench/release/src commit -q -am "build: single build/test entry (release tests, one thread, locked)

  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

### Task 3: Gate tools and baseline gate G0

**Files:**
- Create: `REL/tools/bench/gatesum.py`, `test_gatesum.py`, `gate.sh`, `live-smoke.sh`, `README.md`.
- Create: `REL/tools/bench/maps/vn/multi-f2-{Veasy1,Vmedium1,Vmedium31,Vhard1,Vhard31,Vvhard1}.json`, copied from `ROOT/.bench/vn2026/single/`. Their `match_name` is "VKU-like generated", so they are our own data.

**Interfaces:**
- Produces:
  - `python -I tools/bench/gatesum.py OUT` prints a table. Exit codes: `0` pass so far, `1` cumulative udons below 99.5 %, `2` brand loss.
  - `gate.sh` env: `BASE_EXE CAND_EXE OUT [BASE_FLAGS CAND_FLAGS BUDGET THREADS VN JP]`.
  - `live-smoke.sh` env: `EXE CONFIG OUT TAG [FLAGS ENGINE PORT BOTS SEL THREADS SELECT_MS POLL_MS]`.

- [ ] **Step 1: Write the failing test** `REL/tools/bench/test_gatesum.py`:
  ```python
  """Self-check for gatesum.py (stdlib only): python -I tools/bench/test_gatesum.py"""
  import os, subprocess, sys, tempfile, time, unittest

  HERE = os.path.dirname(os.path.abspath(__file__))

  def row(mp, unique, daily, udons):
      return f"{mp:<16} | 32x32 | 4 | PPPT | {unique}/25 | {daily}/150 | 100.0% | {udons} | - | #1 | - | 0 | 1.0s\n"

  def write(d, name, text):
      with open(os.path.join(d, name), 'w', encoding='utf-8') as f:
          f.write(text)
      time.sleep(0.02)  # distinct mtimes keep map order

  def run(d):
      return subprocess.run([sys.executable, '-I', os.path.join(HERE, 'gatesum.py'), d],
                            capture_output=True, text=True).returncode

  class GateSum(unittest.TestCase):
      def test_pass_when_equal(self):
          with tempfile.TemporaryDirectory() as d:
              write(d, 'base-m1.log', row('m1', 25, 150, 500)); write(d, 'cand-m1.log', row('m1', 25, 150, 499))
              self.assertEqual(run(d), 0)

      def test_brand_loss_is_2(self):
          with tempfile.TemporaryDirectory() as d:
              write(d, 'base-m1.log', row('m1', 25, 150, 500)); write(d, 'cand-m1.log', row('m1', 25, 149, 520))
              self.assertEqual(run(d), 2)

      def test_rerun_overrides_first_run(self):
          with tempfile.TemporaryDirectory() as d:
              write(d, 'base-m1.log', row('m1', 25, 150, 500)); write(d, 'cand-m1.log', row('m1', 25, 149, 500))
              write(d, 'base-m1-r2.log', row('m1', 25, 150, 500)); write(d, 'cand-m1-r2.log', row('m1', 25, 150, 500))
              self.assertEqual(run(d), 0)

      def test_cumulative_udon_drop_is_1(self):
          with tempfile.TemporaryDirectory() as d:
              write(d, 'base-m1.log', row('m1', 25, 150, 1000)); write(d, 'cand-m1.log', row('m1', 25, 150, 990))
              self.assertEqual(run(d), 1)

      def test_unfinished_map_is_ignored(self):
          with tempfile.TemporaryDirectory() as d:
              write(d, 'base-m1.log', row('m1', 25, 150, 500)); write(d, 'cand-m1.log', 'still running\n')
              self.assertEqual(run(d), 0)

  if __name__ == '__main__':
      unittest.main()
  ```
- [ ] **Step 2: Run it and confirm it fails.** Run in bash at REL: `python -I tools/bench/test_gatesum.py`.
  Expected: errors, because `gatesum.py` does not exist yet.
- [ ] **Step 3: Write `REL/tools/bench/gatesum.py`:**
  ```python
  """Summarize a gate run in OUT: base-<map>.log vs cand-<map>.log (a -r2 rerun wins).

  Exit 0 = pass so far, 1 = cumulative cand udons < 99.5 % of base, 2 = brand loss on a map.
  Usage: python -I tools/bench/gatesum.py OUT
  """
  import glob, os, re, sys

  UDON_FLOOR = 0.995

  def parse(path, mp):
      """(unique, daily, udons) from the bench result row, or None while unfinished."""
      if not os.path.exists(path):
          return None
      text = open(path, encoding='utf-8', errors='replace').read()
      m = re.search(r'^' + re.escape(mp) + r'\s+\|.*$', text, re.M)
      if not m:
          return None
      f = [x.strip() for x in m.group(0).split('|')]
      return int(f[4].split('/')[0]), int(f[5].split('/')[0]), int(f[7])

  def latest(out, side, mp):
      r2 = os.path.join(out, f'{side}-{mp}-r2.log')
      return r2 if os.path.exists(r2) else os.path.join(out, f'{side}-{mp}.log')

  def main(out):
      firsts = [p for p in glob.glob(os.path.join(out, 'cand-*.log')) if not p.endswith('-r2.log')]
      order = [re.match(r'cand-(.+)\.log$', os.path.basename(p)).group(1)
               for p in sorted(firsts, key=os.path.getmtime)]
      tot_b = tot_c = 0
      lost = []
      for mp in order:
          b, c = parse(latest(out, 'base', mp), mp), parse(latest(out, 'cand', mp), mp)
          if b is None or c is None:
              continue
          tot_b += b[2]; tot_c += c[2]
          flag = ''
          if c[0] < b[0] or c[1] < b[1]:
              lost.append(mp); flag = '  BRAND LOSS'
          print(f'{mp:14} base {b[0]:3}/{b[1]:4}/{b[2]:5}  cand {c[0]:3}/{c[1]:4}/{c[2]:5}  d={c[2]-b[2]:+d}{flag}')
      print(f'TOTAL udons base={tot_b} cand={tot_c} diff={tot_c-tot_b:+d}')
      if lost:
          print('lost brands on: ' + ' '.join(lost)); return 2
      if tot_b and tot_c < tot_b * UDON_FLOOR:
          return 1
      return 0

  if __name__ == '__main__':
      sys.exit(main(sys.argv[1]))
  ```
- [ ] **Step 4: Run the test and confirm it passes.** `python -I tools/bench/test_gatesum.py`
  Expected: `OK` with 5 tests.
- [ ] **Step 5: Write `REL/tools/bench/gate.sh`:**
  ```bash
  #!/usr/bin/env bash
  # A/B gate: BASE vs CAND map by map (VN mock maps, then JP maps), early stop on a loss.
  # Usage: BASE_EXE=a.exe CAND_EXE=b.exe OUT=dir [BASE_FLAGS=HEXUDON_X,..] [CAND_FLAGS=..]
  #        [BUDGET=10] [THREADS=16] [VN="Veasy1 .."] [JP="final_m1 .."] bash tools/bench/gate.sh
  set -u
  here="$(cd "$(dirname "$0")" && pwd)"
  : "${BASE_EXE:?}" "${CAND_EXE:?}" "${OUT:?}"
  BUDGET="${BUDGET:-10}"; THREADS="${THREADS:-16}"
  VN="${VN-Veasy1 Vmedium1 Vmedium31 Vhard1 Vhard31 Vvhard1}"
  JP="${JP-final_m1 r1_m1 r1_m2 r1_m3 r1_m4 r1_m5 r1_m6 rehearsal repechage_m1 repechage_m2 repechage_m3 semi_m1 semi_m2 semi_m3 semi_m4}"
  mkdir -p "$OUT"
  winpath() { cygpath -w "$1" 2>/dev/null || echo "$1"; }
  run() { # side exe flags kind map tag
    local side=$1 exe=$2 flags=$3 kind=$4 map=$5 tag=$6 envs=() f
    IFS=',' read -ra fl <<< "$flags"
    for f in "${fl[@]}"; do [ -n "$f" ] && envs+=("$f=1"); done
    local log="$OUT/$side-$map$tag.log" json="$OUT/$side-$map$tag.json"
    if [ "$kind" = vn ]; then
      env "${envs[@]}" HEXUDON_MOCK_MAPS="$(winpath "$here/maps/vn/multi-f2-$map.json")" \
        "$exe" bench-mock --maps "$map" --threads "$THREADS" --budget "$BUDGET" --verbose-days --out "$json" > "$log" 2>&1
    else
      env "${envs[@]}" "$exe" bench-jp --maps "$map" --teams 10 --threads "$THREADS" --budget "$BUDGET" --verbose-days --out "$json" > "$log" 2>&1
    fi
  }
  for kind in vn jp; do
    maps=$VN; [ "$kind" = jp ] && maps=$JP
    for m in $maps; do
      run base "$BASE_EXE" "${BASE_FLAGS:-}" $kind "$m" ""
      run cand "$CAND_EXE" "${CAND_FLAGS:-}" $kind "$m" ""
      python -I "$here/gatesum.py" "$OUT"; rc=$?
      if [ $rc -eq 2 ] && [ ! -e "$OUT/cand-$m-r2.log" ]; then
        echo "brand loss on $m: rerunning both sides once"
        run base "$BASE_EXE" "${BASE_FLAGS:-}" $kind "$m" "-r2"
        run cand "$CAND_EXE" "${CAND_FLAGS:-}" $kind "$m" "-r2"
        python -I "$here/gatesum.py" "$OUT"; rc=$?
      fi
      [ $rc -ne 0 ] && { echo "GATE FAIL after $m (exit $rc)"; exit 1; }
    done
  done
  echo "GATE PASS"
  ```
- [ ] **Step 6: Write `REL/tools/bench/live-smoke.sh`.** It is the same flow as `.bench/vn2026/livec.sh`, generalised:
  ```bash
  #!/usr/bin/env bash
  # Live-mode smoke: local `serve` + `play --mode live`, optionally with an external engine exe.
  # Usage: EXE=x.exe CONFIG=live-map.json OUT=dir TAG=name [FLAGS=HEXUDON_X,..] [ENGINE=engine.exe]
  #        [PORT=8097] [BOTS=3] [SEL=45] [THREADS=16] [SELECT_MS=9000] [POLL_MS=220] bash tools/bench/live-smoke.sh
  set -u
  : "${EXE:?}" "${CONFIG:?}" "${OUT:?}" "${TAG:?}"
  mkdir -p "$OUT"
  envs=("HEXUDON_ENGINE_SELECT_MS=${SELECT_MS:-9000}" "HEXUDON_DAY_POLL_MIN_MS=${POLL_MS:-220}")
  IFS=',' read -ra fl <<< "${FLAGS:-}"
  for f in "${fl[@]}"; do [ -n "$f" ] && envs+=("$f=1"); done
  [ -n "${ENGINE:-}" ] && envs+=("HEXUDON_LIVE_ENGINE_EXE=${ENGINE}")
  port="${PORT:-8097}"; q="$(basename "$CONFIG" .json)"
  HEXUDON_SERVE_SELECT_SEC="${SEL:-45}" "$EXE" serve --config "$CONFIG" --addr "127.0.0.1:$port" \
    --teams 1 --bots "${BOTS:-3}" > "$OUT/$TAG-serve.log" 2>&1 &
  sp=$!
  sleep 2
  env "${envs[@]}" "$EXE" play --url "http://127.0.0.1:$port" --username me --password x -q "$q" \
    --mode live --threads "${THREADS:-16}" --verbose > "$OUT/$TAG.log" 2>&1
  echo "play exit=$?" >> "$OUT/$TAG.log"
  kill "$sp" 2>/dev/null
  wp=$(ps -p "$sp" -o winpid= 2>/dev/null | tr -d ' '); [ -n "$wp" ] && taskkill //F //PID "$wp" > /dev/null 2>&1
  grep -a "match finished\|play exit" "$OUT/$TAG.log"
  ```
- [ ] **Step 7: Copy the maps and smoke-test the parser on real output.**
  ```bash
  cd /c/Users/Lenovo/Desktop/Procon-2026/.bench/release/src
  mkdir -p tools/bench/maps/vn
  for m in Veasy1 Vmedium1 Vmedium31 Vhard1 Vhard31 Vvhard1; do cp ../../vn2026/single/multi-f2-$m.json tools/bench/maps/vn/; done
  BASE_EXE=../bin/rel-g0.exe CAND_EXE=../bin/rel-g0.exe OUT=../gates/smoke BUDGET=1 VN=Veasy1 JP=r1_m1 bash tools/bench/gate.sh
  ```
  Expected: two table rows (`Veasy1`, `r1_m1`) and `GATE PASS`. If a row is missing, open `../gates/smoke/cand-r1_m1.log` and fix the row regex or column indexes in `gatesum.py`, add a test for that shape, and rerun Step 4.
- [ ] **Step 8: Run gate G0.** Run it in the background; it takes about 1 hour. Do not build until it ends. The base and cand code are identical, so this measures noise.
  ```bash
  K=HEXUDON_JOINT_PARTITION,HEXUDON_TWO_DAY_FULL,HEXUDON_ROLE_RACE,HEXUDON_ROLE_RACE_MARGIN,HEXUDON_TWO_DAY_ROBUST,HEXUDON_TIMEUSE_UDON,HEXUDON_LOWFUEL_OBJ,HEXUDON_ROLE_FUEL_HORIZON,HEXUDON_ROBUST_TRADEOFF,HEXUDON_ROBUST_EOD_UDON,HEXUDON_LOWFUEL_LINES,HEXUDON_TIME_SCALE,HEXUDON_UDON_REFIT
  BASE_EXE=../../20261203-stageA/bin/dayv-n18p.exe BASE_FLAGS=$K CAND_EXE=../bin/rel-g0.exe CAND_FLAGS=$K OUT=../gates/g0 bash tools/bench/gate.sh > ../gates/g0.txt 2>&1
  ```
  Expected: `GATE PASS`. If G0 fails, the harness or the build is wrong. Stop and report to the user; do not continue to Task 4.
- [ ] **Step 9: Run the engine smoke G0** on 2 configs (one at a time):
  ```bash
  E=HEXUDON_LIVE_ENGINE,HEXUDON_ENGINE_BRAND_GUARD,HEXUDON_ENGINE_SKIP_SMALL_FLEET,HEXUDON_ENGINE_SKIP_LONG_MATCH,HEXUDON_ENGINE_SKIP_SHORT_DAY
  C=$(cygpath -w ../../20261203-stageA/bin/akashi-c013vn2.exe)
  for m in Vhard33s VKUe4; do
    EXE=../../20261203-stageA/bin/dayv-n18p.exe FLAGS=$K,$E ENGINE="$C" CONFIG=../../vn2026/live-$m.json OUT=../gates/g0-live TAG=base-$m bash tools/bench/live-smoke.sh
    EXE=../bin/rel-g0.exe FLAGS=$K,$E ENGINE="$C" CONFIG=../../vn2026/live-$m.json OUT=../gates/g0-live TAG=cand-$m bash tools/bench/live-smoke.sh
  done
  ```
  - **Pass:** each run prints `VN match finished ... mismatches=0 score_verified=true`; cand `daily_sum` ≥ base `daily_sum`; cand `udons` ≥ 97 % of base.
  - **Fail:** rerun both sides once. Fail only if it fails again.
- [ ] **Step 10: Write `REL/tools/bench/README.md`** in Vietnamese: purpose, the three commands above with placeholders for the exe paths, how to read the table, exit codes, and the rule "không build khi gate đang chạy". Save the G0 per-map table in `GATES/g0-summary.txt` for `docs/results.md`.
- [ ] **Step 11: Commit.**
  ```bash
  git add tools/bench && git commit -q -m "tools(bench): two-exe A/B gate with early stop and live smoke

  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

### Task 4: Phase A, bake the 13 HEX contest flags

**Files** (line numbers are at `c1d48c9`):
- `rust_v2/src/solver/joint_partition.rs:24` (`budget`)
- `rust_v2/src/solver.rs`:
  - `:10550` `two_day_full_enabled`, `:10560` `two_day_robust_enabled`, `:10565` `robust_tradeoff_enabled`, `:10640` `robust_eod_udon_enabled`, `:11117` `udon_refit_enabled`;
  - tests at `:20163`, `:20283`, `:25365`.
- `rust_v2/src/roles/role_race.rs`: `:27` `enabled`, `:36` `fuel_horizon_enabled`, `:46` `margin_enabled`; test `:790`.
- `rust_v2/src/roles.rs:2173` (test that `env_remove`s `HEXUDON_ROLE_RACE`).
- `rust_v2/src/polish.rs`:
  - `:22` `lowfuel_obj_enabled`, `:30` `lowfuel_lines_enabled`, `:6011` `timeuse_udon_enabled`, `:6019` `time_scale_enabled`;
  - tests `:11558`, `:11897`, `:12055`, `:12429`.

**Interfaces:**
- Produces: none of the 13 names is read anywhere; each `*_enabled()` above is deleted and its call sites take the `true` branch.

- [ ] **Step 1: Substitute and inline one flag at a time.** Example for `two_day_full_enabled`:
  1. Delete the function.
  2. Replace each call `two_day_full_enabled()` with `true`.
  3. Simplify: `if true { A } else { B }` becomes `A`, `x && true` becomes `x`, and `!true` branches are deleted.
  4. For `role_race::enabled` and the others with a `OnceLock`, delete the `static`.
- [ ] **Step 2: Fix the tests.**
  - Tests named `*_defaults_off_*` assert the old off behaviour. Delete their off assertions and keep the on assertions.
  - Delete early returns like `if std::env::var_os("HEXUDON_TWO_DAY_ROBUST").is_none() { return; }`, so the test always runs.
  - In `roles.rs:2173`, drop the `.env_remove("HEXUDON_ROLE_RACE")` line.
- [ ] **Step 3: Verify that no reads remain.**
  ```bash
  git grep -nE 'HEXUDON_(JOINT_PARTITION|TWO_DAY_FULL|ROLE_RACE|ROLE_RACE_MARGIN|TWO_DAY_ROBUST|TIMEUSE_UDON|LOWFUEL_OBJ|ROLE_FUEL_HORIZON|ROBUST_TRADEOFF|ROBUST_EOD_UDON|LOWFUEL_LINES|TIME_SCALE|UDON_REFIT)\b' -- rust_v2/src
  ```
  Expected: no output. `HEXUDON_ROLE_RACE_UDON_TIE` is class R and does not match this regex.
- [ ] **Step 4: Build and test.** `powershell -NoProfile -ExecutionPolicy Bypass -File rust_v2\build.ps1 -Test`
  Expected: all `test result: ok.`; no new `unused`/`dead_code` warnings. Delete any item that a warning names.
- [ ] **Step 5: Commit.**
  ```bash
  git commit -qam "refactor: contest HEX configuration is the default (13 flags baked in)

  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

### Task 5: Phase A, engine on iff configured; CLI knobs; gate G1

**Files:**
- `rust_v2/src/http_client.rs`:
  - `:1186` `live_engine_enabled`;
  - `:1444` `flag("HEXUDON_ENGINE_BRAND_GUARD")`;
  - `:1302` poll floor default;
  - `:1406` engine-select default.
- `rust_v2/src/arena.rs`:
  - `:547` `skip_engine` (three `on("HEXUDON_ENGINE_SKIP_*")`);
  - `:750` `engine_flag("HEXUDON_ENGINE_BRAND_GUARD")`.
- `rust_v2/src/main.rs`:
  - `PlayArgs` (`:35`), `parse_play_args` (`:307`), usage text (`:696`), play dispatch;
  - tests near `:1830` and `:1863`.

**Interfaces:**
- Produces:
  - `hexudon play ... [--engine <EXE>] [--engine-select-ms <MS>] [--poll-min-ms <MS>]`.
  - `PlayArgs` gains `engine: Option<PathBuf>`, `engine_select_ms: Option<f64>`, `poll_min_ms: Option<u64>`.
  - `live_engine_enabled()` is true iff `HEXUDON_LIVE_ENGINE_EXE` is set and non-empty.

- [ ] **Step 1: Write the failing test** in the `#[cfg(test)]` module of `http_client.rs`:
  ```rust
  #[test]
  fn live_engine_follows_engine_exe() {
      std::env::remove_var("HEXUDON_LIVE_ENGINE");
      std::env::remove_var("HEXUDON_LIVE_ENGINE_EXE");
      assert!(!live_engine_enabled());
      std::env::set_var("HEXUDON_LIVE_ENGINE_EXE", "engine.exe");
      assert!(live_engine_enabled());
      std::env::set_var("HEXUDON_LIVE_ENGINE_EXE", "");
      assert!(!live_engine_enabled());
      std::env::remove_var("HEXUDON_LIVE_ENGINE_EXE");
  }
  ```
  Add a parse test next to the existing `parse_cli_args` tests in `main.rs`:
  ```rust
  #[test]
  fn play_accepts_engine_knobs() {
      match parse_cli_args(["hexudon", "play", "--engine", "c.exe", "--engine-select-ms", "9000", "--poll-min-ms", "220"]).unwrap() {
          CliCommand::Play(a) => {
              assert_eq!(a.engine.as_deref(), Some(std::path::Path::new("c.exe")));
              assert_eq!(a.engine_select_ms, Some(9000.0));
              assert_eq!(a.poll_min_ms, Some(220));
          }
          other => panic!("unexpected {other:?}"),
      }
  }
  ```
  Use the variant name `parse_cli_args` really returns for `play`. Check the existing `play` tests near `:1830` and copy their pattern.
- [ ] **Step 2: Run the tests and confirm they fail** (`build.ps1 -Test`). Expected: compile errors for the missing fields, or an assertion failure.
- [ ] **Step 3: Implement.**
  - `live_engine_enabled()`:
    ```rust
    fn live_engine_enabled() -> bool {
        std::env::var_os("HEXUDON_LIVE_ENGINE_EXE").is_some_and(|v| !v.is_empty())
    }
    ```
  - `flag("HEXUDON_ENGINE_BRAND_GUARD")` becomes `true`. The three `on("HEXUDON_ENGINE_SKIP_*")` become `true`. `engine_flag("HEXUDON_ENGINE_BRAND_GUARD")` becomes `true`.
  - Defaults:
    - In `day_poll_floor`, if the variable is unset, use 220 ms. Keep the env override:
      ```rust
      let floor = std::env::var("HEXUDON_DAY_POLL_MIN_MS").ok().and_then(|v| v.trim().parse::<u64>().ok()).or(Some(220));
      ```
    - The engine-select read gets `.or(Some(9000.0))` before `.filter(..)`.
  - In `main.rs`, parse the three options the way `--cluster-bind` and `--margin` are parsed. In the play dispatch, before any thread starts, set the env vars (edition 2021, so `set_var` is safe):
    ```rust
    if let Some(p) = &args.engine { std::env::set_var("HEXUDON_LIVE_ENGINE_EXE", p); }
    if let Some(ms) = args.engine_select_ms { std::env::set_var("HEXUDON_ENGINE_SELECT_MS", ms.to_string()); }
    if let Some(ms) = args.poll_min_ms { std::env::set_var("HEXUDON_DAY_POLL_MIN_MS", ms.to_string()); }
    ```
  - Update the usage line at `:696` to list the three options. Fix the existing `PlayArgs { .. }` literals in tests by adding `engine: None, engine_select_ms: None, poll_min_ms: None`.
- [ ] **Step 4: Run the tests and confirm they pass** (`build.ps1 -Test`).
- [ ] **Step 5: Verify that no engine flag reads remain.**
  `git grep -nE '"HEXUDON_(LIVE_ENGINE|ENGINE_BRAND_GUARD|ENGINE_SKIP_[A-Z_]+)"' -- rust_v2/src` should print nothing. `HEXUDON_LIVE_ENGINE_EXE` still appears and is allowed.
- [ ] **Step 6: Commit.**
  ```bash
  git commit -qam "feat(play): engine runs iff an engine exe is given; --engine, --engine-select-ms, --poll-min-ms

  Contest defaults (poll floor 220 ms, engine select 9000 ms) are now built in.

  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```
- [ ] **Step 7: Run gate G1.** Copy `rust_v2\bin\hexudon.exe` to `..\bin\rel-g1.exe`. Then run Task 3 Step 8 with `CAND_EXE=../bin/rel-g1.exe`, `CAND_FLAGS=` (empty) and `OUT=../gates/g1`. Then run Task 3 Step 9 with cand `EXE=../bin/rel-g1.exe`, `FLAGS=` (empty), `ENGINE="$C"` and `OUT=../gates/g1-live`.
  Expected: `GATE PASS` and both live smokes pass. On a fail, find the substitution that changed behaviour by diffing `--verbose-days` logs per day, fix it and rerun the gate. Never relax a threshold.

### Tasks 6–11: Phase B, delete code of class-R flags (one batch per task)

**Common procedure for each batch** (all six tasks use it; written out here once and referenced by name):

1. For each flag in the batch, run `git grep -n 'HEXUDON_<NAME>' -- rust_v2/src` to find every read. Substitute the unset value (Global Constraints) and simplify. Delete functions, structs, statics, fields, tests and whole modules that only served the deleted branches.
2. Remove the flag names from `PAIRED_BASELINE_STRIP_ENVS` in `main.rs` and from its test `selfplay_accepts_paired_clients_and_protocol`. Delete the test's loop when the list becomes empty.
3. Run `git grep -nE 'HEXUDON_(<batch regex>)\b' -- rust_v2/src`. Expected: no output.
4. Run `build.ps1 -Test`. Expected: all ok and no `dead_code`/`unused` warnings. Delete what the warnings name and rebuild.
5. Append one line per flag to `REL/docs/research-log.md` (create the file in Task 6 with the header `# Nhật ký nghiên cứu` and a section `## Cờ thử nghiệm đã loại`), in Vietnamese:
   `` - `HEXUDON_<NAME>`: <thử gì>. <kết quả đo>. <vì sao loại>. ``
   - Sources: `git -C ROOT grep -n <NAME> master -- docs CLAUDE.md`, `git -C ROOT log stageA/20261203 --format='%h %s' --grep <NAME>`, and `ROOT/docs/superpowers/plans/2026-12-04-solver-role-search.md`.
   - If no measurement was recorded, write `không có số đo được ghi lại; tắt lúc thi`.
6. Commit: `refactor: drop rejected experiments (<batch name>)` with the Co-Authored-By line.

### Task 6: Batch B1, paired-selfplay candidate flags (15)

`MIDDAY_BEAM JOINT_EOD ARCHIVE_TAIL SHADOW_REJECT FIX_COL_SPLIT FIX_Q4_TIGHT76 FIX_CORNER_SPAN FIX_SOLO_ALL CAND_OUTLIER_PARK CAND_HK_JAM_GUARD CAND_SINGLE_OV_SPLIT VN_COMBO DISABLE_CROWD_ROLLOUT DISABLE_VN_COMBO ONLINE_FAST_ROLES`

These are spread across `main.rs`, `solver.rs`, `polish.rs`, `hk_vrp.rs` and `http_client.rs`. The two `DISABLE_*` names are opt-outs: unset means the behaviour stays on, so keep that code and delete only the opt-out branch.

- [ ] Run the common procedure steps 1–6 with batch regex `MIDDAY_BEAM|JOINT_EOD|ARCHIVE_TAIL|SHADOW_REJECT|FIX_COL_SPLIT|FIX_Q4_TIGHT76|FIX_CORNER_SPAN|FIX_SOLO_ALL|CAND_OUTLIER_PARK|CAND_HK_JAM_GUARD|CAND_SINGLE_OV_SPLIT|VN_COMBO|DISABLE_CROWD_ROLLOUT|DISABLE_VN_COMBO|ONLINE_FAST_ROLES`.

### Task 7: Batch B2, polish knobs (14)

`AKASHI_PORTFOLIO AKASHI_TERMINAL AKASHI_TERMINAL_OFF AKASHI_TERMINAL_X3 FUEL_PEN_X10 FUEL_PEN_X4 LNS_MID_LEG_REFUEL PATROL_UDON_BEAM SOLO_UDON_LOOKAHEAD TRAFFIC_PEN_DAY_ONLY TRAFFIC_PEN_X16 TRAFFIC_PEN_X2 TRAFFIC_PEN_X4 UDON_LOW`

- `AkashiTerminalFlags` (`polish.rs:2111`) is built from four of these names. With all four unset it equals `AkashiTerminalFlags::default()`. Replace the reader with that default, then inline whatever the default selects in `AkashiTerminal::for_day_with_flags`.
- Keep `AkashiTerminal` itself if it is still used. It is our implementation of an idea credited to Akashi, so keep its credit comment.
- [ ] Run the common procedure steps 1–6 with batch regex `AKASHI_PORTFOLIO|AKASHI_TERMINAL|AKASHI_TERMINAL_OFF|AKASHI_TERMINAL_X3|FUEL_PEN_X10|FUEL_PEN_X4|LNS_MID_LEG_REFUEL|PATROL_UDON_BEAM|SOLO_UDON_LOOKAHEAD|TRAFFIC_PEN_DAY_ONLY|TRAFFIC_PEN_X16|TRAFFIC_PEN_X2|TRAFFIC_PEN_X4|UDON_LOW`.

### Task 8: Batch B3, day-plan experiments in `solver.rs` (18)

`DETOUR_REFUEL DETOUR_REFUEL_LOG EOD_PARK EOD_UDON_NEXT FINAL_DAY_EARLY_STOP JOINT_NEXT_DAY_REPAIR MULTISTART NEXT_DAY_SELECT NEXT_DAY_SELECT_SMALL PORTFOLIO_ROLLOUT RESCUE_FIRST_REBUILD ROBUST_CREDIBLE ROLLOUT_BUDGET ROLLOUT_RELAX_CHAINS SA_REHEAT SA_SHARE TWO_DAY TWO_DAY_DIVERSE`

- `TWO_DAY` may guard code that `TWO_DAY_FULL` (now always on) also reaches. Apply the substitution rule exactly: replace the read of `HEXUDON_TWO_DAY` by its unset value, and keep every path the now-constant `TWO_DAY_FULL` takes.
- `ROLLOUT_BUDGET` is numeric. Use the parse-failure default.
- [ ] Run the common procedure steps 1–6 with batch regex `DETOUR_REFUEL|DETOUR_REFUEL_LOG|EOD_PARK|EOD_UDON_NEXT|FINAL_DAY_EARLY_STOP|JOINT_NEXT_DAY_REPAIR|MULTISTART|NEXT_DAY_SELECT|NEXT_DAY_SELECT_SMALL|PORTFOLIO_ROLLOUT|RESCUE_FIRST_REBUILD|ROBUST_CREDIBLE|ROLLOUT_BUDGET|ROLLOUT_RELAX_CHAINS|SA_REHEAT|SA_SHARE|TWO_DAY|TWO_DAY_DIVERSE`.

### Task 9: Batch B4, solver submodules (8)

`FORECAST_V2 HUB_ENGINE JOINT_RETAIN_PATROL JOINT3 ROBUST_FUEL_SLACK ROBUST_STEP_SLACK TANKER_WINDOWS TANKER_WINDOWS_BUDGET`

- Modules gated wholly by one of these flags are deleted with their `mod` lines and directories. Candidates: `solver/hub_engine.rs` and `solver/hub_engine/`, `solver/joint3.rs`, `solver/tanker_windows.rs`, and `solver/portfolio_rollout.rs` if Task 8 left it unused.
- Keep `road_forecast.rs`, `robust_eod.rs` and `joint_partition.rs`. Only remove their flagged branches.
- [ ] Run the common procedure steps 1–6 with batch regex `FORECAST_V2|HUB_ENGINE|JOINT_RETAIN_PATROL|JOINT3|ROBUST_FUEL_SLACK|ROBUST_STEP_SLACK|TANKER_WINDOWS|TANKER_WINDOWS_BUDGET`.

### Task 10: Batch B5, role experiments (7)

`ROLE_ALL_SINGLE ROLE_NO_BLEND ROLE_NO_MC ROLE_RACE_UDON_TIE ROLE_REAL_SELECT ROLE_STRICT_DEADLINE TEST_ROLE_REAL_FLAG_OFF`

- [ ] Run the common procedure steps 1–6 with batch regex `ROLE_ALL_SINGLE|ROLE_NO_BLEND|ROLE_NO_MC|ROLE_RACE_UDON_TIE|ROLE_REAL_SELECT|ROLE_STRICT_DEADLINE|TEST_ROLE_REAL_FLAG_OFF`.

### Task 11: Batch B6, bench-engine and live-engine experiments (9); dead modules; gate G2

`AKASHI_ENGINE AKASHI_ENGINE_HYBRID AKASHI_ENGINE_ROLES AKASHI_ENGINE_SMALL ARENA_ADOPT_AKASHI_DAY1 ENGINE_TOMORROW LIVE_ENGINE_REQUIRE_HISTORY LIVE_ENGINE_RESERVE_FALLBACK LIVE_ENGINE_STRICT_ACK`

- [ ] **Step 1: Run the common procedure steps 1–6.** Batch regex: `AKASHI_ENGINE|AKASHI_ENGINE_HYBRID|AKASHI_ENGINE_ROLES|AKASHI_ENGINE_SMALL|ARENA_ADOPT_AKASHI_DAY1|ENGINE_TOMORROW|LIVE_ENGINE_REQUIRE_HISTORY|LIVE_ENGINE_RESERVE_FALLBACK|LIVE_ENGINE_STRICT_ACK`. After this batch the arena can no longer plan with the engine; the engine runs only in `play`. `arena/akashi.rs` stays: it is our adapter, and it can still run an external exe as an opponent via `HEXUDON_ARENA_AKASHI*`.
- [ ] **Step 2: Find modules nothing calls any more.** For each top-level module in `lib.rs` (check `gpu_mc`, `beam`, `seeder` and `hk_vrp` first), run `git grep -nE '(crate|super|hexudon_v2)::<module>::|use .*<module>' -- rust_v2/src`. Delete a module only if the grep finds no use outside the module and the build stays green. Add one line to `docs/research-log.md` under `## Module đã xoá`.
- [ ] **Step 3: Check the T list.** `git grep -ohE 'HEXUDON_[A-Z0-9_]+' -- rust_v2/src | sort -u` must print only the 36 T names (some may have been dropped with their code). Investigate any other name: it was missed and belongs to an earlier batch.
- [ ] **Step 4: Build, test and commit** (common procedure steps 4 and 6).
- [ ] **Step 5: Run gate G2.** Same as Task 5 Step 7 with `rel-g2.exe`, `OUT=../gates/g2` and `../gates/g2-live`. Expected: `GATE PASS` and both live smokes pass.

### Task 12: Phase C, split files over 2,000 lines; gate G3

**Files:** every `rust_v2/src/**/*.rs` over 2,000 lines after Phase B. At `c1d48c9` these were:
`solver.rs 26583, polish.rs 12962, hk_vrp.rs 6241, arena.rs 4728, http_client.rs 4348, pool.rs 4179, cluster.rs 2962, roles.rs 2579, beam.rs 2366, seeder.rs 2215, main.rs 2094`.

**Interfaces:**
- Produces: the same public API (`lib.rs` re-exports and paths used by `main.rs` and `bin/hexudon-check.rs`). No function changes its body.

- [ ] **Step 1: List the files to split.**
  `find rust_v2/src -name '*.rs' -exec wc -l {} + | sort -rn | awk '$1>2000'`
- [ ] **Step 2: Move inline test modules out first.**
  - For `<stem>.rs` containing `#[cfg(test)] mod tests { ... }`, move the body to `<stem>/tests.rs` and leave `#[cfg(test)] mod tests;`.
  - For `main.rs`, use `#[cfg(test)] #[path = "main_tests.rs"] mod tests;`.
  - If a tests file would exceed 2,000 lines, split it by topic into `<stem>/tests/<topic>.rs` with `mod <topic>;` lines in `<stem>/tests.rs`.
  - Build and test, then commit `refactor: move inline tests into their own files`.
- [ ] **Step 3: Write the module map** to `ROOT\.bench\release\module-map.md`. It is outside the tree and kept for review.
  1. For each file still over 2,000 lines, list its top-level items with `rg -n '^(pub(\([a-z]+\))? )?(fn|struct|enum|impl|trait|const|static|type|mod) ' <file>`.
  2. Group them by algorithm concept, e.g. for `solver.rs`: `day_plan`, `two_day`, `robust`, `rollout`, `sa`, `eval`, `udon_refit`, `live`.
  3. Write the map as `item -> solver/<group>.rs`, keeping every target under 2,000 lines and using one directory level only.
- [ ] **Step 4: Move code by the map, one group per commit.** For `solver/<group>.rs`:
  1. Start the file with `use super::*;`.
  2. Move the items verbatim.
  3. Change moved items, and the fields of moved structs, from private to `pub(super)`. Leave existing `pub(crate)`/`pub` as they are.
  4. In the parent, add `mod <group>;` and `use <group>::*;`.
  5. After each group, run `build.ps1 -Test` (all ok) and commit `refactor(<file>): move <group> into its own module`.
- [ ] **Step 5: Check sizes.** `find rust_v2/src -name '*.rs' -exec wc -l {} + | awk '$1>2000 && $2!="total"'` must print nothing.
- [ ] **Step 6: Run gate G3.** Same as Task 5 Step 7 with `rel-g3.exe`, `OUT=../gates/g3` and `../gates/g3-live`. Expected: `GATE PASS` and both live smokes pass.

### Task 13: Contest tools under `tools/contest`

**Files:**
- Create: `REL/tools/contest/config.ps1`, `test-config.ps1`, `contest.example.json`, `README.md`.
- Copy and edit:
  - from `ROOT/.bench/vn2026/`: `auto-contest.ps1`, `start-contest.ps1`, `pc2-sync.ps1`, `run-match.ps1`;
  - from ROOT: `THI.bat` and `tools/contest-mode/*` (into `machine-prep/`).

**Interfaces:**
- Produces: `Get-ContestConfig [-Dir <path>]` returns an object with `url team_id exe engine_exe peer cluster_bind pc2_hint pc2_ssh_host pc2_repo token_file select_ms margin poll_min_ms root`.

- [ ] **Step 1: Write `contest.example.json`:**
  ```json
  {
    "url": "https://contest.example",
    "team_id": 0,
    "exe": "rust_v2/bin/hexudon.exe",
    "engine_exe": "",
    "peer": "",
    "cluster_bind": "0.0.0.0:9737",
    "pc2_hint": "",
    "pc2_ssh_host": "peer",
    "pc2_repo": "",
    "token_file": ".secrets/cluster-token.txt",
    "select_ms": 9000,
    "margin": 3,
    "poll_min_ms": 220
  }
  ```
- [ ] **Step 2: Write the failing self-check `test-config.ps1`:**
  ```powershell
  # Self-check for Get-ContestConfig: powershell -NoProfile -File tools\contest\test-config.ps1
  . (Join-Path $PSScriptRoot 'config.ps1')
  $d = Join-Path $env:TEMP ("cfgtest-" + [guid]::NewGuid())
  New-Item -ItemType Directory $d | Out-Null
  Copy-Item (Join-Path $PSScriptRoot 'contest.example.json') $d
  $c = Get-ContestConfig -Dir $d
  if ($c.team_id -ne 0 -or $c.margin -ne 3) { throw "defaults not read" }
  '{"team_id": 7, "peer": "10.0.0.2:39370/16/15"}' | Out-File (Join-Path $d 'contest.local.json') -Encoding ascii
  $c = Get-ContestConfig -Dir $d
  if ($c.team_id -ne 7 -or $c.peer -ne '10.0.0.2:39370/16/15' -or $c.margin -ne 3) { throw "local override failed" }
  Remove-Item -Recurse -Force $d
  'config ok'
  ```
  Run `powershell -NoProfile -ExecutionPolicy Bypass -File tools\contest\test-config.ps1`. Expected: it fails because `config.ps1` is missing.
- [ ] **Step 3: Write `config.ps1`:**
  ```powershell
  # Contest settings: contest.example.json (committed) overridden by contest.local.json (gitignored).
  function Get-ContestConfig {
      param([string]$Dir = $PSScriptRoot)
      $cfg = Get-Content -Raw (Join-Path $Dir 'contest.example.json') | ConvertFrom-Json
      $local = Join-Path $Dir 'contest.local.json'
      if (Test-Path $local) {
          $over = Get-Content -Raw $local | ConvertFrom-Json
          foreach ($p in $over.PSObject.Properties) {
              $cfg | Add-Member -NotePropertyName $p.Name -NotePropertyValue $p.Value -Force
          }
      }
      $root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
      $cfg | Add-Member -NotePropertyName root -NotePropertyValue $root -Force
      $cfg
  }
  ```
  Rerun the self-check. Expected: `config ok`.
- [ ] **Step 4: Generalise the scripts.** In each copied script:
  1. Dot-source `config.ps1` and set `$cfg = Get-ContestConfig`.
  2. Make every machine-specific default empty and fall back to `$cfg`. These are `-Peer`, `-TeamId`, `-Url`, `-SelectMs`, `-Exe`, `-ClusterBind` and `-Pc2Hint`, plus the hard-coded `D:\...\pc2-workers.cmd` path in `pc2-sync.ps1`, which becomes `Join-Path $cfg.pc2_repo 'tools\contest\pc2-workers.cmd'`.
  3. Resolve exe paths with `Join-Path $cfg.root $cfg.exe`.
  4. `run-match.ps1` drops the `$flags` list and `launch-with-flags.ps1`. It runs:
     `& $exe play --server vn --game-id $GameId --mode live --margin $cfg.margin --threads 16 --poll-min-ms $cfg.poll_min_ms --engine-select-ms $SelectMs $engineArgs $cb --verbose`,
     where `$engineArgs` is `--engine <path>` only when `$cfg.engine_exe` is set and `-NoEngine` is not given. The cluster token file comes from `$cfg.token_file`.
  5. `THI.bat` calls `"%~dp0start-contest.ps1"`.
  6. Logs go to `ROOT/logs/contest/` (gitignored).
  7. Add a `pc2-workers.cmd` template that reads its connect address from its first argument instead of a hard-coded IP. Make `pc2-sync.ps1` pass `-Pc1`.
- [ ] **Step 5: Check for leftovers.**
  `git grep -nE '172\.26\.|192\.168\.|hutech|D:\\\\|C:\\\\Users|\.bench' -- tools/contest`
  Expected: no output.
- [ ] **Step 6: Dry-run parse.** Run `powershell -NoProfile -Command "foreach ($f in Get-ChildItem tools\contest -Recurse -Filter *.ps1) { $null = [System.Management.Automation.Language.Parser]::ParseFile($f.FullName, [ref]$null, [ref]$e); if ($e) { $f.Name; $e } }"`. Expected: no output.
- [ ] **Step 7: Write `tools/contest/README.md`** in Vietnamese: setup (copy `contest.example.json` to `contest.local.json`), a table of commands (`THI.bat`, `auto-contest.ps1`, `run-match.ps1`, `start-contest.ps1`, `machine-prep`), and the 2-machine flow.
- [ ] **Step 8: Commit.** `tools(contest): contest-day scripts driven by a gitignored config`

### Task 14: Front matter, `official/`, agent files and skills

**Files:**
- Create: `REL/README.md` (replace), `LICENSE`, `AGENTS.md`, `CLAUDE.md` (replace), `.gitignore` (replace), `.agents/skills/{hex-bench,hex-live,two-pc}/SKILL.md`.
- Delete from the tree:
  - root files: `AKASHI-SURVEY.md`, `jam-gap.md`, `solver_sota_blueprint.md`;
  - dirs and docs: `.collab/`, `docs/superpowers/`, `docs/RESEARCH-BASELINE.md`;
  - tool files: `tools/run-hexudon-probe.ps1`, and any other file under `tools/` except `tools/bench`, `tools/contest`;
  - `official/jp/server/` binaries, if any.

- [ ] **Step 1: Write `LICENSE`** (MIT):
  ```
  MIT License

  Copyright (c) 2026 HUTECH.01

  Permission is hereby granted, free of charge, to any person obtaining a copy
  of this software and associated documentation files (the "Software"), to deal
  in the Software without restriction, including without limitation the rights
  to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
  copies of the Software, and to permit persons to whom the Software is
  furnished to do so, subject to the following conditions:

  The above copyright notice and this permission notice shall be included in all
  copies or substantial portions of the Software.

  THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
  IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
  FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
  AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
  LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
  OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
  SOFTWARE.
  ```
- [ ] **Step 2: Write `.gitignore`:**
  ```
  /rust_v2/target/
  /rust_v2/bin/
  /target/
  /.bench/
  /.secrets/
  /logs/
  /tools/contest/contest.local.json
  /.claude/settings.local.json
  /CLAUDE.local.md
  /.agents/skills/procon37-*/
  /.agents/skills/yomiyasu/
  /.agents/hooks.json
  /.agents/rules/
  /.superpowers/
  /.collab/
  /abvku/
  /archive/
  /lan/
  /THI.bat
  /tools/cli-remote-bot/
  /tools/contest-mode/
  /tools/run-2pc.ps1
  /rust_v2/src/udon_hunt.rs
  /rust_v2/src/udon_hunt/
  __pycache__/
  ```
  The last block matches ROOT's local untracked items so they never get added by accident.
- [ ] **Step 3: Write `CLAUDE.md`** with exactly one line: `@AGENTS.md`.
- [ ] **Step 4: Write `AGENTS.md`** in Vietnamese with these sections, in order:
  - `@README.md` on the first line (same pattern as `procon37-public`).
  - `## Mục tiêu nghiên cứu`: beat the strongest known solver; "consistently" means ≥90 % paired wins per map.
  - `## Vòng nghiên cứu`, the seven numbered steps from the spec section 6: hypothesis tied to a measured gap, diagnose with `--verbose-days`, implement behind a default-off `HEXUDON_*` flag, `rust_v2/build.ps1 -Test`, `tools/bench/gate.sh` map by map with early stop, adopt or reject, one line in `docs/research-log.md`.
  - `## Luật cứng`:
    - no build or test while a benchmark runs;
    - no new crates;
    - never commit `.secrets/` or `contest.local.json`;
    - no orphan processes;
    - PowerShell 5.1 rules;
    - commit messages credit external ideas.
  - `## Code của bên thứ ba`: Akashi's `procon37-public` has no licence. Never copy its code into this repo. Use an external engine only through `--engine` / `HEXUDON_ARENA_AKASHI_EXE`.
  - `## Dùng Codex`: `codex exec -s workspace-write -C <worktree> "<prompt>" < /dev/null` (stdin must be redirected).
- [ ] **Step 5: Write `README.md`.** Vietnamese section first, then `## English`, with the same content in each:
  1. One-paragraph introduction to HEXUDON (Procon VN 2026 / NAPROCK 18).
  2. Results summary with a link to `docs/results.md`.
  3. Build: requires LLVM-MinGW UCRT and rustup `stable-x86_64-pc-windows-gnu`; run `rust_v2\build.ps1 -Test`.
  4. Run:
     - local arena: `hexudon bench-jp --maps final_m1`;
     - local live server: `tools/bench/live-smoke.sh`;
     - contest day: `tools/contest/README.md`;
     - two machines: `hexudon worker --connect <IP:PORT>`.
  5. Directory tree, as in the File Structure table.
  6. Docs index.
  7. `## Ghi công / Credits`:
     - Akashi `https://github.com/Kyopronitac/procon37-public` for C013 and the ideas named in `docs/algorithm.md`;
     - Tokyo KOSEN for the 3-day annealing idea and the 100:70:49 day weights;
     - why C013 is not included (no licence), and how to use it as an external engine with `--engine`.
  8. License line: MIT.
- [ ] **Step 6: Write the three skills** as `.agents/skills/<name>/SKILL.md`, in Vietnamese, each with frontmatter `name` and `description`:
  - `hex-bench`: when to run the gate; the exact `gate.sh` and `live-smoke.sh` commands; reading `gatesum.py` output; the early-stop rule; never build during a gate.
  - `hex-live`:
    - the contest-day sequence (`THI.bat`, or `auto-contest.ps1` with a game id or match id);
    - what the `[live] day N/M done`, `HEXUDON_DAY` and `VN match finished` lines mean;
    - recovery: relaunch, late join, `board_withheld` wait, peer probe;
    - known server behaviour from 2026-12-10.
  - `two-pc`: machine 2 runs the HEX worker (`hexudon worker --connect <PC1>:9737`) and optionally an external engine worker; firewall ports 9737/39370; `pc2-sync.ps1`; token file in `.secrets/`.
- [ ] **Step 7: Prune `official/`.** Run `find official -type f \( -name '*.exe' -o -name '*.zip' -o -name '*.dll' \)`; expected none, otherwise delete them. Keep `official/README.md` and update its source table if files were removed.
- [ ] **Step 8: Delete the files listed above.** Run `git rm -r -q AKASHI-SURVEY.md jam-gap.md solver_sota_blueprint.md .collab docs/superpowers docs/RESEARCH-BASELINE.md tools/run-hexudon-probe.ps1`, then `git ls-files tools | grep -vE '^tools/(bench|contest)/'` and `git rm` anything it lists.
- [ ] **Step 9: Commit.** `docs: README, MIT licence, AGENTS.md, skills; drop internal notes`

### Task 15: Algorithm, results and LLM-strategy docs

**Files:** create `REL/docs/algorithm.md`, `REL/docs/results.md`, `REL/docs/llm-strategy.md`. Complete `REL/docs/research-log.md`.

- [ ] **Step 1: Write `docs/algorithm.md`** in Vietnamese. One section per stage of a day, each naming the module that implements it (paths from Task 12's module map):
  1. Bài toán và chấm điểm (brands → daily brands → udons → time).
  2. Chọn vai (role race).
  3. Lập kế hoạch ngày và 2 ngày (`TWO_DAY_FULL` behaviour, robust trade-off).
  4. Polish (low-fuel objective and lines, time-use udon, time scale).
  5. Udon refit.
  6. Guard và engine ngoài (brand guard, skip rules).
  7. Song song và cụm 2 máy (`cluster`, `worker`).
  8. Live client (deadlines, margin, poll floor, retries).

  Credit Akashi or Tokyo where an idea came from them. Source material: `git -C ROOT show stageA/20261203:` module docs, `ROOT/docs/superpowers/specs/*.md` and the plan docs.
- [ ] **Step 2: Write `docs/results.md`** in Vietnamese:
  1. Gate G0–G3 tables from `GATES/g*-summary.txt` (proof that the cleanup kept strength).
  2. Research benchmarks against C013 from `ROOT/CLAUDE.md` "State as of 2026-12-05" and the VN round results in the memory note `vn2026-state.md`, labelled as numbers only, with C013 credited to Akashi.
  3. The 7 contest games of 2026-12-10, our scores only: days, brands, udons per game; two maps lost one brand each; no crash or relaunch.
  4. Contain no rival team ids or names.
- [ ] **Step 3: Write `docs/llm-strategy.md`** in Vietnamese:
  - Tools: Claude Code as the lead agent, Codex for parallel implementation.
  - The autonomous loop:
    - hypothesis;
    - default-off flag;
    - test;
    - early-stop A/B;
    - adopt, or reject and delete;
    - research log.
  - Guardrails: frozen competition exe, worktrees per experiment, no build during benchmarks, hooks that force stating facts before edits, persistent memory notes.
  - What worked and what did not, with numbers from `docs/results.md`.
  - Contest-day automation with LAN only.
  - No personal names, emails or local paths.
- [ ] **Step 4: Finish `docs/research-log.md`.** Add a top section `## Ý tưởng đã nhận` listing the 13 baked flags, each with one line on what it does and the measured gain, from the same sources as the common procedure step 5.
- [ ] **Step 5: Commit.** `docs: algorithm, results, LLM research strategy, research log`

### Task 16: Final scan, clean clone, squash into master, private push

**Files:** none new.

- [ ] **Step 1: Scan for secrets and private data** (bash at REL):
  ```bash
  git grep -nIE 'password *[=:] *[^ <"]{4,}|Bearer [A-Za-z0-9._-]{16,}|172\.26\.|192\.168\.|@gmail\.com|hutech-01|C:\\\\Users\\\\|C:/Users/|D:\\\\|D:/Procon' -- . ':!official'
  ```
  Expected: no output. The literal `password x` in `live-smoke.sh` is allowed because its value is shorter than 4 characters.
- [ ] **Step 2: Check for Akashi files.**
  ```bash
  cd /c/Users/Lenovo/Desktop/Procon-2026
  (cd .bench/release/src && git ls-files -z | xargs -0 sha256sum) | awk '{print $1}' | sort -u > "$TEMP/rel.sha"
  find .bench/akashi-src .bench/akashi-c013-src .bench/akashi-c013vn .bench/akashi-c013plus -type f -not -path '*/target*' -not -path '*/.git/*' -exec sha256sum {} + | awk '{print $1}' | sort -u > "$TEMP/ak.sha"
  comm -12 "$TEMP/rel.sha" "$TEMP/ak.sha"
  git -C .bench/release/src grep -nE 'c012-isolated-cooperation|source-manifest|distributed-candidates' -- rust_v2 tools
  ```
  Expected: both print nothing.
- [ ] **Step 3: Build and test a clean clone.**
  ```powershell
  $c = Join-Path $env:TEMP 'hexudon-clonecheck'
  if (Test-Path $c) { Remove-Item -Recurse -Force $c }
  git clone -q --branch release/public C:\Users\Lenovo\Desktop\Procon-2026\.bench\release\src $c
  powershell -NoProfile -ExecutionPolicy Bypass -File "$c\rust_v2\build.ps1" -Test
  & "$c\rust_v2\bin\hexudon.exe" bench-jp --maps r1_m1 --teams 4 --threads 16 --budget 1
  ```
  Run the last line from `$c` so `official/jp/maps` resolves. Expected: tests ok, and an `r1_m1 |` result row.
- [ ] **Step 4: Keep the private research rules for this machine.** Copy ROOT's current `CLAUDE.md` to `ROOT\CLAUDE.local.md` (gitignored, loaded by Claude Code), so future sessions keep the hard rules after `CLAUDE.md` becomes `@AGENTS.md`.
- [ ] **Step 5: Squash into master** (bash at ROOT, which must be on `master` with no modified tracked files):
  ```bash
  git status --short | grep -v '^??'      # expect no output
  git read-tree -u --reset release/public
  git status --short | head -20
  git commit -q -m "release: public HEXUDON solver

  Squash of the release/public cleanup of the dayv-n18p contest build: contest
  configuration is the default, rejected experiments are removed, large files
  are split, contest tools are generalised, and docs, an MIT licence, AGENTS.md
  and skills are added. Akashi's unlicensed C013 port is not included; credit to
  Akashi (Kyopronitac/procon37-public) and Tokyo KOSEN for ideas used.

  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  git ls-files | wc -l
  ```
  - If `read-tree` reports an untracked file in the way, stop and report it; do not delete user files.
  - Confirm afterwards that `rust_v2/bin/hexudon.exe` in ROOT still has the hash it had before Step 5.
- [ ] **Step 6: Scan master's full history** (spec section 7.2). The user accepted that old history goes public. This step only stops on real credentials.
  ```bash
  git log master -p --format='@@ %h' | grep -nE '^\+.*(password *[=:] *[^ <"]{6,}|Bearer [A-Za-z0-9._-]{24,}|token *[=:] *[A-Za-z0-9._-]{24,})' | grep -viE 'mock|example|test|placeholder|<redacted>' | head
  ```
  - **Expected:** no output.
  - **If a line appears:** stop, show the user the commit hash and the redacted line, and do not push.
- [ ] **Step 7: Push to the private origin for preview.**
  ```bash
  gh api repos/khoazandev/Procon-2026 --jq .private    # must print true
  git push origin master
  ```
- [ ] **Step 8: Stop.** Report to the user in Vietnamese:
  - gate results G0–G3;
  - the commit hash;
  - the private GitHub link to review.

  Do not change visibility. Wait for an explicit approval.
