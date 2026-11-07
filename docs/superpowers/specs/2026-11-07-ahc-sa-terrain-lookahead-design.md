# AHC-Style Phase 2 Simulated Annealing + Phase 1 Multi-Day Terrain Lookahead

**Date:** 2026-11-07
**Status:** Approved design, pending implementation plan

## Goal

Raise solver quality using the standard heuristic-contest stack (fast-evaluated
Simulated Annealing with a full VRP neighborhood) and a multi-day terrain
lookahead, without changing any public interface and without ever making a
day's plan worse than Phase 1.

## Context and constraints

- Movement cost depends on the cell being left (`core/terrain.py`):
  PLAIN 2 steps/1 fuel, MOUNTAIN 3/2, ROAD 1/2 (SMOOTH), 2/2 (CONGESTED),
  4/2 (JAM). Roads get more expensive on later days; plains do not.
- Scoring is lexicographic: all-time unique chains, then daily chain sum,
  then total udons, then response time.
- Phase 1 must stay under 50 ms (`tests/test_client.py`).
- **Stock rule (resolved, official statement p.4):** udon stock at each spot
  is independent per team and refills to max at the start of every day.
  Opponents cannot take our udon. SA uses per-team `current_stock`.
  Independent-stock modes are the only valid benchmark; `--mode hardcore`
  (`shared_stock=True`) models a rule that does not exist and is excluded.
- Benchmarks must use 4-10 days and 3-8 agents (official ranges); the
  current `--mode 1000` uses 3 days and must be moved into range.
- Earlier claims about iteration speed (~200-300 iter/s) are estimates; this
  work measures them.

## Part 1 — Phase 2 Simulated Annealing (`solver/anytime_local_search.py`)

`TwoPhaseOrchestrator.run_phase_2` keeps calling
`AnytimeLocalSearchOptimizer.optimize` with the same signature and the same
return contract (`Optional[Dict[int, List[AgentAction]]]`).

1. **Fast evaluator (no `deepcopy`).** Score `tours` directly from
   `dist_matrix` and a precomputed `spot_cell -> chain_id` table, returning
   the same 4-tuple `(all_time_chains, daily_chain_sum, udons, -steps)`.
   Each tour is feasible only if its summed steps <= `max_steps` and summed
   fuel <= the patrol's current fuel. Per-spot visits across tours must not
   exceed `current_stock` (per-team stock, official statement p.4); a patrol
   cannot visit the same spot twice.
   - `ponytail:` mid-day refueling is ignored inside the SA loop
     (conservative: anything accepted is executable without a tanker).
     Upgrade path: allow a tank reset at refuel rendezvous cells.
2. **Seeding (refuel-dependent patrols are frozen).** Before the loop, score
   each patrol's base tour with the fast evaluator. A patrol whose base tour
   is infeasible without mid-day refuel is **frozen**: SA never mutates it,
   its spots are counted as taken, and its base actions are emitted
   verbatim. Only patrols whose base tour the fast evaluator accepts are
   mutable. This keeps the SA start state equal to the base plan, so SA
   cannot drift away from a Phase 1 plan it cannot represent.
   Log the frozen-patrol ratio; if it is high on real maps, the tank-reset
   upgrade above becomes the next task.
3. **Neighborhood.** Keep `Insert`, `2-Opt`, `Rebalance`; add:
   - `Replace 1-1`: swap one tour spot for one unvisited spot (works when a
     tour is already full on fuel/steps).
   - `Cross 2-Swap`: exchange one spot between two patrols.
   - `Remove`: drop one spot to free budget for later moves.
4. **Energy with exact lexicographic bounds.** Per call, compute bounds:
   - `C = num_chains + 1` (daily chain sum <= number of chains)
   - `U = sum(current_stock over spots) + 1` (udons collected today)
   - `S = num_mutable_patrols * max_steps + 1` (total steps)

   `E = ((all_time * C + daily) * U + udons) * S - steps`.
   Each lower tier is strictly smaller than one unit of the tier above, so
   `E` preserves the lexicographic order exactly (Python ints, no overflow).
   **Best-ever** is tracked by tuple comparison; `E` is used only for the
   acceptance probability. Steps are **not** a ranking criterion in the
   official rules: they are only an internal tie-break that frees budget
   inside the search. `optimize` returns a plan only if
   `(all_time, daily, udons)` strictly improves on the base plan; a
   steps-only gain returns `None` (an overwrite would only add response
   time, criterion 4). Already enforced in code since 2026-11-07.
   **One comparison everywhere:** `is_rank_improvement(cand, base)` =
   `cand[:3] > base[:3]` on `(all_time, daily, udons, ...)` tuples, defined
   once in `solver/anytime_local_search.py` and used by both `optimize`
   and the guard (item 6).
5. **Temperature.** SA should explore at the udon/steps tier, never trade
   chains. In `E` units, one udon = `S`, one daily chain = `U*S`.
   - `T0 = S` (losing 1 udon accepted with p = e^-1 ~ 0.37 at start;
     losing a chain p = e^-U, effectively never).
   - `T1 = 1` (end: losing 1 step accepted with p = e^-1, near-greedy).
   - Cooling `T(t) = T0 * (T1/T0)^(t/t_max)` on wall-clock progress to the
     SA deadline.
   - Tuning: on a fixed set of seeded states, try `T0` in
     `{S/16, S/4, S, 4S}` (S/16 for small maps that may need a colder start),
     pick by paired mean final score, report the table. No other knobs.
   - Known limit: chain-tier local optima are only escaped through
     zero-cost chain-neutral moves (`Replace`, `Swap`), not by temperature.
6. **Monotonicity guard (full fleet).** `evaluate_team_score` simulates
   patrols only (no refuel cars, no `check_and_apply_refueling`), so it
   cannot be the final judge. The guard moves to
   `TwoPhaseOrchestrator.run_phase_2`, after refuel re-planning:
   build the full candidate plan (SA patrols + frozen patrols +
   `plan_dynamic_intercepts` refuel plans + `CrossDayPositioner`), score it
   and the base plan with `DailyGoalEvaluator.evaluate` (full
   `simulate_day_discrete` incl. refueling), run `PreFlightValidator`, and
   keep the candidate only if `is_rank_improvement(score(cand), score(base))`
   on `DailyGoalEvaluator.score` = `(all_time, daily, udons)` and the plan is
   valid. Otherwise return `None`.
   - Location: `ProconClient.compute_phase_2` is the only production caller
     of `run_phase_2` and already runs this guard after it, so the guard
     lives there (one guard, one extra simulation).
   - Determinism: `DailyGoalEvaluator` simulates only our own fleet (no
     opponents; road states are fixed for the day) and uses no randomness
     (checked: no `random`/seed/time in `core/simulator.py`,
     `core/match_cache.py`, `solver/two_phase_orchestrator.py`). Base and
     candidate are therefore scored on the same deterministic state; a test
     asserts that scoring the same plan twice gives the same tuple.

## Part 2 — Phase 1 multi-day terrain lookahead (`solver/flying_rendezvous.py`)

Inside `plan_multi_flying_rendezvous`, before patrol hunting:

1. Run two multi-source Dijkstra passes from all patrol cells (reuse the
   Dijkstra in `precompute_distance_matrix` if it can be factored out
   cheaply; otherwise a short local loop):
   - `d_now[spot]`: current road states.
   - `d_jam[spot]`: every ROAD cell costed as JAM.
2. `delta[spot] = d_jam - d_now` (how much more expensive the spot becomes
   if deferred).
3. In `hunt_spots_from`, add to `h_score`:
   `min(1500, 40 * delta * (D - d) / (D - 1))`
   only when the spot's chain is not in `all_collected_chains` and
   `d < D` (no bonus on the final day or in single-day matches).

The bonus applies only to spots of all-time-new chains. For all such spots
`is_all_time`, `is_team` and `is_p_daily` are all 1, so the remaining
`h_score` terms that differ between them are `is_unclaimed` (2000),
`50*rem_s` and `-50*d`. (The shared-stock mode and the opponent terms were
removed from the code in commit `24b275c`; they model a rule that does not exist.)
Cap 1500 < 2000, so the bonus never makes a claimed spot beat an unclaimed
one, and it cannot cross the chain tiers (10000 / 5000). It is intended to
outweigh the distance term; that is the point of the feature.

- `ponytail:` "all roads JAM" is a pessimistic proxy. Upgrade path: predict
  per-cell traffic from the stop-averaging formula.
- `ponytail:` multi-source Dijkstra measures distance to the *nearest*
  patrol, not the patrol that will actually be assigned. Accepted as a
  proxy for "how road-dependent is this spot"; upgrade path is per-patrol
  passes if measurements show misassignment.
- If both passes push Phase 1 over 50 ms, run the JAM pass only when the map
  contains ROAD cells.

## Error handling

- Any exception inside `optimize` returns `None` (Phase 1 plan is kept).
- Any Dijkstra failure or unreachable spot sets `delta = 0` (current
  behavior).
- SA uses the existing `deadline` / `stop_event` checks and ~1 ms GIL yields.
- Final guard cost: `DailyGoalEvaluator.evaluate` deep-copies the map and
  runs a full-fleet simulation, twice (base + candidate; base can be cached
  once per day). Measure it on 32x32 / 8 agents. SA deadline =
  `time_budget_sec - max(15 ms, 1.5 * measured_guard_ms)` instead of the
  fixed 15 ms `post_proc_reserve`.

## Verification and pass criteria

All comparisons are **paired**: same seeds, same states, old vs new code.

| Step | Measure | Pass condition |
| :--- | :--- | :--- |
| 0. Baseline | First move `--mode 1000` to 4 days (official 4-10), then record `--mode 1000`, `8team`, `2map`, `tools/bench_paired.py`; Phase 2 iterations/sec; guard time | Recorded before any solver change, on the new configuration |
| 1. Correct | `pytest` + 2 new tests | All pass |
| 2. Fast | SA iterations/sec | >= 10x baseline (expected; not a quality claim) |
| 3. Quality at equal budget | On a fixed set of 200 seeded day-states, old optimizer vs new, same `time_budget_sec`: (a) guard acceptance rate, (b) mean lexicographic gain over the Phase 1 plan | New >= old on both (a) and (b) |
| 4. No regression | Per-match chains and udons (paired diff), win rate | Mean paired diff not below 0 beyond its 95% CI; win-rate drop not significant (binomial test on discordant matches, p < 0.05) |
| 5. Budget | Phase 1 / Phase 2 latency | Phase 1 < 50 ms; Phase 2 <= `time_budget_sec` |

Note: `--mode 1000` already wins 100% vs the baseline bot, so win rate there
is at ceiling; paired chains/udons are the informative metric.

New tests (one small test file):
- **Replace:** a patrol with a full tour and one unvisited new-chain spot.
  The old operator set cannot improve; the new optimizer must return a plan
  that collects the new chain.
- **Terrain lookahead:** 3-day match, two new-chain spots. A is reached via
  a straight run of 8 ROAD cells (`d_now = 8`, `d_jam = 32`, `delta = 24`,
  bonus on day 1 = `min(1500, 40*24*2/2) = 960`); B is at hex distance 3 on
  PLAIN (`delta = 0`). Distance-term gap = `50*(8-3) = 250`, so the bonus
  wins by ~3.8x margin (not sensitive to small constant changes). Day 1
  picks A first; on day 3 (final, bonus 0) the nearest spot is picked.
  The test map sets every ROAD cell explicitly to `RoadState.SMOOTH`
  (`d_now` relies on 1 step per road cell) and asserts it.

If step 4 fails, report the numbers instead of retuning weights until it
passes.

## Out of scope

- Chokudai / beam search for joint patrol-refuel scheduling.
- Shared-stock / opponent-aware logic: already removed (commit `24b275c`),
  not reintroduced.
- Neural network or genome retraining.
