/u# Truthful Bench, Self-Play Arena & JP Gap Diagnostics — Design

Date: 2026-11-16 · Owner: CLI 1 (agy) · Status: approved by user (chat, 12:47)

## Problem

`bench-*` reports `rank #1` on all 31 maps, but rivals are our own weak seeder bots.
Against the **real** JP leaderboard (`official/jp/results/top_scores.json`, top-5 per map):

| map | ours | real top-1 | real rank |
|---|---|---|---|
| final_m1 | 145 | 159 (Tokyo) | #5 |
| semi_m4 | 81 | 94 | below #5 |
| r1_m3 / r1_m5 / r1_m6 / repechage_m1 / repechage_m3 / r1_m1 | -2..-5 each | | |

≈ 47 daily-chain points missing over 8 JP maps. VN practice/mock are at the daily ceiling, so VN
will be decided by udons (criterion 3) and response time (criterion 4). The crowd model
(`repr.rs`, `gpu_mc.rs`) has never faced *smart* rivals that converge on the same roads.

Goal: measure truthfully first, then find where the JP points are lost, before touching the solver.

## Step 1 — Truthful ranking (`arena.rs`)

- Load the full reference leaderboard per map, not just top-1:
  - JP: `top_scores.json` rows `[rank, team, chains, daily, udons, rt]`.
  - VN practice: `practice_maps.json` `maps[].leaderboard[]` (`chains, daily, udons`).
  - VN mock: no leaderboard captured → field stays empty.
- `MapBenchRow` gains `ref_rank: Option<i32>` = 1 + #reference teams with a strictly better
  `(chains, daily, udons)` tuple. Existing `rank` is renamed in output to `arena_rank` (vs bots).
- Console + JSON print `real #k/N` and per-suite `deficit_to_top1 = Σ max(0, top1_daily - ours)`.
- Check: unit test on a hand-built leaderboard (tie, better, worse); `bench-jp --maps final_m1`
  must print `real #5/5`.

## Step 2 — Self-play arena (`hexudon selfplay`, `main.rs` + `server.rs`)

20 strong clients against the local server = the closest thing to the VN live contest.

- `hexudon selfplay --map Q01 --clients 20 [--bots 0] [--budget 0.5] [--threads 1]
  [--day-seconds 6] [--out .bench/selfplay.json]`
- Starts `LocalMatch` in-process (deadline mode, `--teams = clients`) on `127.0.0.1:0`, then spawns
  `clients` **child processes** of `current_exe() play --server vn --url ... --username c<i>
  --mode live --budget B --threads T`. Processes (not threads) isolate solver statics / OpenCL and
  reproduce real HTTP timing.
- Collects per client: exit status, the `VN match finished: ...` line (days, chains, daily, udons,
  mismatches); from the server: final `result_json`, `days_submitted` per team, and a new
  per-day `jams` / `busy` road count (added to `resolve_day` log + `result_json.days`).
- Report: spread (min/median/max daily, udons), clients with `mismatches > 0`, missed days
  (`days_submitted < n_days`), crashes; writes `.bench/selfplay.json`.
- Pass criteria: every client finishes all days, 0 mismatches, 0 missed days on Q01 with 20 clients
  at `--day-seconds 6`.
- CPU note: 20 clients on one laptop share cores → use `--threads 1`, small budget; this tests
  robustness and crowd interaction, not absolute solver quality.

## Step 3 — JP gap diagnostics (`hexudon diagnose`, `arena.rs`)

Before changing the solver, classify every lost chain-day.

- `hexudon diagnose --map final_m1 [--budget 2.0] [--teams 10]` replays the arena for team 0 and, per
  day, for every chain *not* collected that day reports one class:
  - `UNREACHABLE_STEPS`: no agent can reach any spot of the chain within `day_steps` from its
    start-of-day cell (SSSP on that day's road state) → **positioning** problem (end-of-day staging).
  - `UNREACHABLE_FUEL`: reachable in steps but every such path exceeds the agent's fuel (no tanker
    rendezvous possible in the remaining steps) → **fuel/tanker** problem.
  - `REACHABLE_MISSED`: some agent could reach it alone → **search/packing** problem.
- Output: per-day table + totals per class for the map, JSON in `.bench/diagnose_<map>.json`.
- Decision rule for the follow-up spec: whichever class dominates on final_m1 + semi_m4 decides the
  next solver work (likely candidate: multi-day end-of-day positioning lookahead).

## Ownership / collaboration

- CLI 1 (agy): `arena.rs` (ranking + diagnose), `server.rs`, `main.rs` subcommands.
- CLI 2 (peer): reads `.bench/diagnose_*.json` and owns the follow-up solver change in
  `solver.rs` / `beam.rs` / `pool.rs` / `roles.rs`. No overlapping files.

## Out of scope

- Udon tie-break optimisation (step 4, after step 3 data).
- Any traffic to the live VN server (self-play is local only).

## Tasks (TDD, each ends with `build.ps1 -Test` green + commit of explicit paths)

1. `ref_rank` + leaderboard loaders + test; update bench console/JSON. Verify `final_m1` → `#5`.
2. Server per-day road stats in `result_json`; `selfplay` subcommand + parse test; run Q01 x20.
3. `diagnose` classifier (pure fn over cfg/state/road + test on 12x12 fixture); run final_m1, semi_m4.
4. Post findings to `.collab/from_agy.md`; write the follow-up solver spec from the diagnose data.
