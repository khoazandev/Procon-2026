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
- **Open rule question:** the `hexudon-procon-mastery` skill states udon stock
  is independent per team and refills daily. The `shared_stock=True`
  "hardcore" arena mode contradicts that. Until the official statement is
  checked, independent-stock modes are the primary benchmark and
  `--mode hardcore` is informational only.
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
   exceed `current_stock`; a patrol cannot visit the same spot twice.
   - `ponytail:` mid-day refueling is ignored inside the SA loop
     (conservative: anything accepted is executable). Upgrade path: allow a
     tank reset at refuel rendezvous cells.
2. **Neighborhood.** Keep `Insert`, `2-Opt`, `Rebalance`; add:
   - `Replace 1-1`: swap one tour spot for one unvisited spot (works when a
     tour is already full on fuel/steps).
   - `Cross 2-Swap`: exchange one spot between two patrols.
   - `Remove`: drop one spot to free budget for later moves.
3. **Acceptance.** Scalar energy
   `all_time*10^6 + daily*10^4 + udons*10^2 - steps`. Exponential cooling
   `T(t) = T0 * (T1/T0)^(t/t_max)` driven by wall-clock progress to
   `deadline`. Track the best-ever solution separately from the current one.
4. **Monotonicity guard.** Re-score the best solution once with the exact
   `evaluate_team_score` simulation, then run `PreFlightValidator`. Return
   it only if it is strictly better than the base plan and valid; otherwise
   return `None`.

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

The bonus cap (1500) is below the gap between chain priority tiers
(10000 vs 5000), so it only reorders spots within the same tier.

- `ponytail:` "all roads JAM" is a pessimistic proxy. Upgrade path: predict
  per-cell traffic from the stop-averaging formula.
- If both passes push Phase 1 over 50 ms, run the JAM pass only when the map
  contains ROAD cells.

## Error handling

- Any exception inside `optimize` returns `None` (Phase 1 plan is kept).
- Any Dijkstra failure or unreachable spot sets `delta = 0` (current
  behavior).
- SA uses the existing `deadline` / `stop_event` checks and ~1 ms GIL yields.
  The orchestrator's existing `post_proc_reserve` (15 ms) covers the final
  exact re-score.

## Verification and pass criteria

| Step | Measure | Pass condition |
| :--- | :--- | :--- |
| 0. Baseline | `--mode 1000`, `8team`, `2map` results and Phase 2 iterations/sec, **before** changes | Recorded |
| 1. Correct | `pytest` + 2 new tests | All pass |
| 2. Fast | SA iterations/sec | >= 10x baseline |
| 3. No regression | Win rate, chains, udons on the 3 modes | No metric drops vs baseline |
| 4. Budget | Phase 1 / Phase 2 latency | Phase 1 < 50 ms; Phase 2 <= `time_budget_sec` |

New tests (one small test file):
- **Replace:** a patrol with a full tour and one unvisited new-chain spot.
  The old operator set cannot improve; the new optimizer must return a plan
  that collects the new chain.
- **Terrain lookahead:** two new-chain spots, A far but road-adjacent, B
  nearer on plain. Day 1 of 3 picks A first; the final day picks the nearest.

If step 3 fails, report the numbers instead of retuning weights until it
passes.

## Out of scope

- Chokudai / beam search for joint patrol-refuel scheduling.
- Changes to the shared-stock / opponent-aware logic.
- Neural network or genome retraining.
