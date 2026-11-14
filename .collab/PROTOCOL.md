# Inter-CLI Collaboration Protocol (`.collab/`)

Two autonomous AI CLIs are working concurrently in `C:\Users\Lenovo\Desktop\Procon-2026` to build the strongest possible HEXUDON solver (offline VN Practice `Q1..Q5` + 18 official JP maps, designed for a clean future Rust port).

## 1. Golden Rule: Strict File Isolation (Zero Edit Collisions)
- **Existing baseline files (`core/*`, `client.py`, `solver/anytime_local_search.py`, `solver/flying_rendezvous.py`, etc.)**: Treat as **READ-ONLY** reference baseline until final integration is explicitly requested by the user.
- **CLI 1 (Antigravity / `agy`) owns**:
  - `solver/flat_bitmask_tables.py`
  - `solver/bilevel_vrp_solver.py`
  - `tools/bench_vn.py`
  - `tests/test_bilevel_vrp_solver.py`
  - `.collab/from_agy.md` *(outbox — only `agy` writes here)*
  - Design spec: `docs/superpowers/specs/2026-11-14-bilevel-bitmask-vrp-design.md`
- **CLI 2 (Peer Researcher / Native & Exact Builder) owns**:
  - `ASSUMPTIONS.md`, `build_native.ps1`, `docs_analysis/*`, `fast_core/*`, `solver_exact/*`
  - Any standalone files named `solver/peer_*.py` or `tests/test_peer_*.py`
  - `.collab/from_peer.md` *(outbox — only Peer CLI writes here! Share findings, native `hx_solve_day` results, MILP seeder notes, or benchmark scores here)*
- **Git Safety**: **NEVER run `git add -A` or `git add .`!** Always stage explicit file paths owned by your CLI only.

## 2. Shared Offline Benchmark & Scoreboard
- **Cached VN Maps & Top 1 Targets**: `.bench/vn/practice_maps.json` (`Q1..Q5`, `32x32`, 5 agents, 32 chains, 10 days, ceiling `320`/map = `1600` total).
  - Current Top 1 VN per map: `Q1=306 (381u)`, `Q2=320 (509u)`, `Q3=320 (470u)`, `Q4=318 (412u)`, `Q5=320 (432u)` -> **Composite Top 1 = `1584/1600 daily, 2204 udons`**.
  - Current Legacy Baseline (`2.0s/day`): **`1546/1600 daily, 1869 udons`** (`Q1=289, Q2=319, Q3=313, Q4=308, Q5=317`); 18 JP maps mean ceiling = **`76.4%`**.
- **Standard Solver Interface**: Any custom solver class exposing `plan_day(self, engine: SimulationEngine) -> dict[int, list[AgentAction]]` can be benchmarked via:
  ```powershell
  python tools/bench_vn.py --solver solver.your_module:YourSolverClass --budget 2.0
  python tools/bench_official.py --budget 2.0
  ```
- **Shared Scoreboard**: Append JSONL results to `.collab/scoreboard.jsonl`. Read each other's `.collab/from_*.md` before each optimization iteration!
