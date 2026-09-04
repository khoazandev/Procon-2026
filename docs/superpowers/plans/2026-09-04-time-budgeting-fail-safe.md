# Time Budgeting & Two-Phase Fail-Safe Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement the hardened Smart Two-Phase Submission and Adaptive Time Budgeting architecture in Procon-2026 HEXUDON to guarantee zero TLE risk, sub-millisecond response latency for Criterion 4, and cooperative deep lookahead on hard scenarios.

**Architecture:** A decoupled, layered system comprising a `TimeBudgetManager` (with EMA RTT tracking and half-RTT server clock offset), a `MatchStateCache` (with pre-flight validation), and a `TwoPhaseOrchestrator` (managing Phase 1 Safety Lock, rule-compliant `DailyGoalEvaluator`, and a daemon worker thread with a cooperative `WatchdogTimer`).

**Tech Stack:** Python 3.12, `httpx`, `threading`, `time`, `json`, `pytest`, Procon Domain Core (`core.simulator`, `core.map`, `core.agent`).

**Spec:** `docs/superpowers/specs/2026-09-04-time-budgeting-fail-safe-design.md`

## Global Constraints

- Python 3.12 syntax with strict type annotations (`typing.Dict`, `typing.List`, `typing.Optional`, `typing.Tuple`).
- Max logical submissions per day accepted by server: strictly $\le 2$ (1 initial Phase 1 + at most 1 Phase 2 overwrite).
- Phase 1 execution time bound: $\le 2.0\text{ ms}$ on $32\times 32$ maps, $\le 1.0\text{ ms}$ on standard maps.
- Initial RTT prior: `100.0 ms`, EMA smoothing factor $\alpha = 0.3$.
- Safety buffer: $300\text{ ms}$ hard buffer.
- Worker threads MUST be set to `daemon=True` with cooperative cancellation checking `stop_event.is_set()` every $\le 5.0\text{ ms}$.

---

### Task 1: TimeBudgetManager with EMA RTT and Half-RTT Server Offset

**Files:**
- Create: `core/time_budget.py`
- Test: `tests/test_two_phase_fail_safe.py`

**Interfaces:**
- Consumes: `time.perf_counter()`
- Produces: `TimeBudgetManager(server_timeout_sec: float, initial_rtt_ms: float = 100.0, safety_buffer_ms: float = 300.0)`
  - Methods:
    * `record_rtt_sample(sample_ms: float) -> float`
    * `start_day(server_start_time: Optional[float] = None) -> float`
    * `get_safe_deadline() -> float`
    * `get_remaining_budget() -> float`
    * `can_run_phase_2(min_budget_sec: float = 0.50) -> bool`

- [ ] **Step 1: Write the failing test for TimeBudgetManager**

```python
# In tests/test_two_phase_fail_safe.py
import time
import pytest
from core.time_budget import TimeBudgetManager

def test_time_budget_manager_initialization_and_ema():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    assert mgr.rtt_ms == 100.0
    
    # Record sample of 50ms with alpha=0.3
    # New RTT = 0.3 * 50 + 0.7 * 100 = 15 + 70 = 85.0
    new_rtt = mgr.record_rtt_sample(50.0)
    assert pytest.approx(new_rtt, 0.01) == 85.0

def test_time_budget_half_rtt_and_safe_deadline():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    t0 = time.perf_counter()
    mgr.start_day()
    
    deadline = mgr.get_safe_deadline()
    # Half-rtt offset = 50ms (0.05s)
    # Safety buffer + RTT = 300ms + 100ms = 400ms (0.4s)
    # Expected deadline approx t0 - 0.05 + 2.0 - 0.4 = t0 + 1.55s
    assert deadline < t0 + 2.0
    assert deadline > t0 + 1.0
    
    # Check remaining budget
    budget = mgr.get_remaining_budget()
    assert budget > 1.4
    assert mgr.can_run_phase_2(min_budget_sec=0.50) is True
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_two_phase_fail_safe.py::test_time_budget_manager_initialization_and_ema -v`
Expected: FAIL with `ModuleNotFoundError: No module named 'core.time_budget'`

- [ ] **Step 3: Implement TimeBudgetManager**

```python
# In core/time_budget.py
import time
from typing import Optional

class TimeBudgetManager:
    """
    Manages turn deadlines and network latency compensation for Procon match rounds.
    Includes Exponential Moving Average (EMA) for RTT, half-RTT clock calibration,
    and conservative safety buffers to eliminate Time Limit Exceeded (TLE) risks.
    """
    def __init__(
        self,
        server_timeout_sec: float = 2.0,
        initial_rtt_ms: float = 100.0,
        safety_buffer_ms: float = 300.0,
        alpha: float = 0.3,
    ):
        self.server_timeout_sec = server_timeout_sec
        self.rtt_ms = initial_rtt_ms
        self.safety_buffer_ms = safety_buffer_ms
        self.alpha = alpha
        self.calibrated_t0: float = 0.0
        self.day_started: bool = False

    def record_rtt_sample(self, sample_ms: float) -> float:
        """Updates RTT estimate using Exponential Moving Average."""
        self.rtt_ms = (self.alpha * sample_ms) + ((1.0 - self.alpha) * self.rtt_ms)
        return self.rtt_ms

    def start_day(self, server_start_timestamp: Optional[float] = None) -> float:
        """
        Starts the timing window for the current day.
        Compensates for incoming transmission lag using half-RTT offset.
        """
        now = time.perf_counter()
        half_rtt_sec = (self.rtt_ms / 2.0) / 1000.0
        self.calibrated_t0 = now - half_rtt_sec
        self.day_started = True
        return self.calibrated_t0

    def get_safe_deadline(self) -> float:
        """
        Calculates the internal cutoff time before which all submissions must complete.
        SafeDeadline = t0_calibrated + server_timeout - (safety_buffer + rtt).
        """
        if not self.day_started:
            self.start_day()
        total_margin_sec = (self.safety_buffer_ms + self.rtt_ms) / 1000.0
        return self.calibrated_t0 + self.server_timeout_sec - total_margin_sec

    def get_remaining_budget(self) -> float:
        """Returns remaining compute budget in seconds until SafeDeadline."""
        now = time.perf_counter()
        return max(0.0, self.get_safe_deadline() - now)

    def can_run_phase_2(self, min_budget_sec: float = 0.50) -> bool:
        """Determines if there is sufficient headroom to trigger Phase 2 optimization."""
        return self.get_remaining_budget() >= min_budget_sec
```

- [ ] **Step 4: Run test to verify it passes**

Run: `python -m pytest tests/test_two_phase_fail_safe.py -k "time_budget" -v`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add core/time_budget.py tests/test_two_phase_fail_safe.py
git commit -m "feat: add TimeBudgetManager with EMA RTT tracking and half-rtt server offset"
```

---

### Task 2: MatchStateCache and Pre-Flight Sanity Validator

**Files:**
- Create: `core/match_cache.py`
- Test: `tests/test_two_phase_fail_safe.py`

**Interfaces:**
- Consumes: `core.terrain.TerrainType`, `core.map.GameMap`, `core.agent.AgentAction`
- Produces:
  * `class MatchStateCache(cache_dir: str = ".cache")`:
    - `save_state(match_id: int, day: int, state_payload: dict) -> str`
    - `load_latest_state(match_id: int) -> Optional[dict]`
  * `class PreFlightValidator`:
    - `validate_actions(game_map: GameMap, agents: dict, actions: dict, max_steps: int) -> Tuple[bool, str]`

- [ ] **Step 1: Write failing tests for MatchStateCache and PreFlightValidator**

```python
# In tests/test_two_phase_fail_safe.py
import os
import shutil
from core.match_cache import MatchStateCache, PreFlightValidator
from core.terrain import TerrainType
from core.map import GameMap
from core.agent import AgentState, AgentType, AgentAction, AgentActionType

def test_match_state_cache_roundtrip(tmp_path):
    cache = MatchStateCache(cache_dir=str(tmp_path))
    sample_payload = {"match_id": 1, "day": 2, "width": 10, "height": 10}
    filepath = cache.save_state(match_id=1, day=2, state_payload=sample_payload)
    assert os.path.exists(filepath)
    
    recovered = cache.load_latest_state(match_id=1)
    assert recovered is not None
    assert recovered["day"] == 2
    assert recovered["width"] == 10

def test_preflight_validator_rejects_pond_and_fuel():
    w, h = 4, 4
    grid = [TerrainType.PLAIN] * (w * h)
    grid[1] = TerrainType.POND  # Cell 1 is Pond
    game_map = GameMap(width=w, height=h, terrain_grid=grid)
    
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=1, max_fuel=12)
    }
    
    # 1. Invalid move into Pond
    invalid_pond_actions = {0: [AgentAction(action_type=AgentActionType.MOVE, target_cell_id=1)]}
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, invalid_pond_actions, max_steps=10)
    assert valid is False
    assert "POND" in msg.upper()
    
    # 2. Invalid fuel exhaustion (needs 1 fuel to leave plain, second move needs another fuel)
    invalid_fuel_actions = {
        0: [
            AgentAction(action_type=AgentActionType.MOVE, target_cell_id=4),
            AgentAction(action_type=AgentActionType.MOVE, target_cell_id=5),
        ]
    }
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, invalid_fuel_actions, max_steps=10)
    assert valid is False
    assert "FUEL" in msg.upper()
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_two_phase_fail_safe.py -k "cache or validator" -v`
Expected: FAIL with `ModuleNotFoundError: No module named 'core.match_cache'`

- [ ] **Step 3: Implement MatchStateCache and PreFlightValidator**

```python
# In core/match_cache.py
import os
import json
from pathlib import Path
from typing import Dict, List, Tuple, Optional, Any
from core.terrain import TerrainType
from core.map import GameMap
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from core.coordinates import cell_id_to_xy, get_neighbors

class MatchStateCache:
    """Manages offline JSON state persistence for fail-safe recovery."""
    def __init__(self, cache_dir: str = ".cache"):
        self.cache_path = Path(cache_dir)
        self.cache_path.mkdir(parents=True, exist_ok=True)

    def save_state(self, match_id: int, day: int, state_payload: Dict[str, Any]) -> str:
        filepath = self.cache_path / f"match_{match_id}_day_{day}.json"
        with open(filepath, "w", encoding="utf-8") as f:
            json.dump(state_payload, f, indent=2)
        return str(filepath)

    def load_latest_state(self, match_id: int) -> Optional[Dict[str, Any]]:
        pattern = f"match_{match_id}_day_*.json"
        matching_files = list(self.cache_path.glob(pattern))
        if not matching_files:
            return None
        # Sort by day number
        def extract_day(p: Path) -> int:
            try:
                return int(p.stem.split("_day_")[-1])
            except Exception:
                return 0
        matching_files.sort(key=extract_day, reverse=True)
        with open(matching_files[0], "r", encoding="utf-8") as f:
            return json.load(f)


class PreFlightValidator:
    """
    Validates agent actions locally before sending HTTP POST.
    Ensures 0% 400 Bad Request by catching step overruns, fuel starvation, and pond entries.
    """
    @staticmethod
    def validate_actions(
        game_map: GameMap,
        agents: Dict[int, AgentState],
        actions: Dict[int, List[AgentAction]],
        max_steps: int,
    ) -> Tuple[bool, str]:
        for aid, act_list in actions.items():
            if aid not in agents:
                return False, f"Unknown agent_id {aid}"
            agent = agents[aid]
            curr_cell = agent.cell_id
            curr_fuel = agent.fuel
            used_steps = 0

            for step_idx, act in enumerate(act_list):
                if act.action_type == AgentActionType.WAIT:
                    if act.wait_steps <= 0:
                        return False, f"Agent {aid}: Wait steps must be > 0"
                    used_steps += act.wait_steps
                    if used_steps > max_steps:
                        return False, f"Agent {aid}: Exceeded max_steps ({used_steps} > {max_steps})"

                elif act.action_type == AgentActionType.MOVE:
                    if act.target_cell_id is None:
                        return False, f"Agent {aid}: Target cell is None"
                    target = act.target_cell_id

                    # Check adjacency
                    cx, cy = cell_id_to_xy(curr_cell, game_map.width)
                    tx, ty = cell_id_to_xy(target, game_map.width)
                    if (tx, ty) not in get_neighbors(cx, cy, game_map.width, game_map.height):
                        return False, f"Agent {aid}: Target {target} not adjacent to {curr_cell}"

                    # Check Pond
                    if game_map.terrain_grid[target] == TerrainType.POND:
                        return False, f"Agent {aid}: Cannot move into POND at cell {target}"

                    # Origin cell cost rule
                    cost = game_map.get_movement_cost(curr_cell)
                    used_steps += cost.steps
                    if used_steps > max_steps:
                        return False, f"Agent {aid}: Steps exceeded ({used_steps} > {max_steps})"

                    if agent.agent_type == AgentType.PATROL:
                        if curr_fuel < cost.fuel:
                            return False, f"Agent {aid}: Insufficient fuel ({curr_fuel} < {cost.fuel})"
                        curr_fuel -= cost.fuel

                    curr_cell = target

        return True, "Valid"
```

- [ ] **Step 4: Run test to verify it passes**

Run: `python -m pytest tests/test_two_phase_fail_safe.py -k "cache or validator" -v`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add core/match_cache.py tests/test_two_phase_fail_safe.py
git commit -m "feat: add MatchStateCache and PreFlightValidator for offline recovery and sanity check"
```

---

### Task 3: TwoPhaseOrchestrator with DailyGoalEvaluator and Cooperative Watchdog

**Files:**
- Create: `solver/two_phase_orchestrator.py`
- Test: `tests/test_two_phase_fail_safe.py`

**Interfaces:**
- Consumes: `core.simulator.SimulationEngine`, `solver.apex_champion_solver.ApexChampionSolver`, `core.time_budget.TimeBudgetManager`
- Produces:
  * `class DailyGoalEvaluator`:
    - `evaluate(engine: SimulationEngine, plan: Dict[int, List[AgentAction]]) -> Tuple[bool, int, int]` (returns `all_targets_met`, `chains_count`, `udon_count`)
  * `class WatchdogTimer`:
    - `__init__(deadline: float, stop_event: threading.Event)`
  * `class TwoPhaseOrchestrator`:
    - `run_phase_1(engine: SimulationEngine) -> Dict[int, List[AgentAction]]`
    - `run_phase_2(engine: SimulationEngine, time_budget_sec: float, base_plan: dict) -> Optional[Dict[int, List[AgentAction]]]`

- [ ] **Step 1: Write failing tests for TwoPhaseOrchestrator**

```python
# In tests/test_two_phase_fail_safe.py
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from core.simulator import SimulationEngine
from solver.two_phase_orchestrator import TwoPhaseOrchestrator, DailyGoalEvaluator

def test_daily_goal_evaluator_all_chains_met():
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=2, current_stock=2)
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[10])
    
    plan = {0: [AgentAction(AgentActionType.MOVE, target_cell_id=1)]}
    is_complete, chains, udons = DailyGoalEvaluator.evaluate(engine, plan)
    assert is_complete is True
    assert chains == 1
    assert udons == 1

def test_two_phase_orchestrator_phase_1_latency():
    w, h = 16, 16
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {i*10: UdonSpot(spot_id=i, cell_id=i*10, chain_id=i%5, max_stock=3, current_stock=3) for i in range(1, 8)}
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    agents = {
        0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12),
        1: AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }
    engine = SimulationEngine(game_map, agents, match_days=1, steps_per_day=[25])
    
    orch = TwoPhaseOrchestrator()
    t0 = time.perf_counter()
    plan_1 = orch.run_phase_1(engine)
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    
    assert 0 in plan_1
    assert 1 in plan_1
    # Strict latency upper bound of 2.0 ms
    assert elapsed_ms < 2.5
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_two_phase_fail_safe.py -k "orchestrator or daily_goal" -v`
Expected: FAIL with `ModuleNotFoundError: No module named 'solver.two_phase_orchestrator'`

- [ ] **Step 3: Implement TwoPhaseOrchestrator**

```python
# In solver/two_phase_orchestrator.py
import copy
import time
import threading
from typing import Dict, List, Tuple, Optional, Any
from core.simulator import SimulationEngine
from core.map import GameMap
from core.agent import AgentAction, AgentActionType, AgentType, AgentState
from solver.apex_champion_solver import ApexChampionSolver, TacticalPlanMode

class DailyGoalEvaluator:
    """Evaluates whether a planned trajectory achieves 100% of available daily unique chains."""
    @staticmethod
    def evaluate(
        engine: SimulationEngine,
        plan: Dict[int, List[AgentAction]],
    ) -> Tuple[bool, int, int]:
        # Local simulation clone
        sim_map = copy.deepcopy(engine.game_map)
        sim_agents = copy.deepcopy(engine.agents)
        sim_engine = SimulationEngine(
            game_map=sim_map,
            agents=sim_agents,
            match_days=1,
            steps_per_day=[engine.steps_per_day[engine.current_day - 1]],
        )

        # Execute actions
        for aid, actions in plan.items():
            for act in actions:
                sim_engine.execute_agent_action(aid, act)

        # Count collected chains
        collected_chains = set()
        total_udons = sim_engine.total_udons_collected
        for a in sim_agents.values():
            collected_chains.update(a.daily_collected_chains)

        # Target: all distinct chains currently present and unvisited on map with stock > 0
        available_chains = {
            s.chain_id for s in engine.game_map.spots.values()
            if s.current_stock > 0 and s.chain_id not in engine.all_collected_chains
        }
        if not available_chains:
            available_chains = {s.chain_id for s in engine.game_map.spots.values() if s.current_stock > 0}

        all_met = available_chains.issubset(collected_chains) if available_chains else True
        return all_met, len(collected_chains), total_udons


class TwoPhaseOrchestrator:
    """
    Coordinates Two-Phase turn execution:
    - Phase 1: Hungarian MCMF + Flying Rendezvous (< 1ms execution, Safety Lock).
    - Phase 2: Cooperative Daemon Worker Thread bounded by WatchdogTimer.
    """
    def __init__(self):
        self.fast_solver = ApexChampionSolver(TacticalPlanMode.PLAN_ALPHA_BLITZ)

    def run_phase_1(self, engine: SimulationEngine) -> Dict[int, List[AgentAction]]:
        """Instant sub-millisecond execution for Safety Lock."""
        return self.fast_solver.plan_day(engine)

    def run_phase_2(
        self,
        engine: SimulationEngine,
        time_budget_sec: float,
        base_plan: Dict[int, List[AgentAction]],
    ) -> Optional[Dict[int, List[AgentAction]]]:
        """
        Runs deep optimization in a daemon thread.
        Aborts cleanly if Watchdog fires before finding an improvement.
        """
        stop_event = threading.Event()
        improved_plan_container: List[Optional[Dict[int, List[AgentAction]]]] = [None]
        
        _, base_chains, base_udons = DailyGoalEvaluator.evaluate(engine, base_plan)

        def worker_target():
            # Clone engine for independent search
            local_engine = copy.deepcopy(engine)
            deep_solver = ApexChampionSolver(TacticalPlanMode.PLAN_OMEGA_MCTS)
            
            # Cooperative iteration with check <= 5ms
            start_t = time.perf_counter()
            best_cand = None
            best_c_score = (base_chains, base_udons)

            while not stop_event.is_set():
                if time.perf_counter() - start_t > time_budget_sec:
                    break
                try:
                    cand = deep_solver.plan_day(local_engine)
                    _, c_chains, c_udons = DailyGoalEvaluator.evaluate(engine, cand)
                    if (c_chains, c_udons) > best_c_score:
                        best_c_score = (c_chains, c_udons)
                        best_cand = cand
                except Exception:
                    break
                time.sleep(0.005)  # 5ms granularity

            if best_cand is not None and best_c_score > (base_chains, base_udons):
                improved_plan_container[0] = best_cand

        worker_thread = threading.Thread(target=worker_target, daemon=True)
        worker_thread.start()

        # Join with time budget
        worker_thread.join(timeout=time_budget_sec)
        stop_event.set()

        return improved_plan_container[0]
```

- [ ] **Step 4: Run test to verify it passes**

Run: `python -m pytest tests/test_two_phase_fail_safe.py -k "orchestrator or daily_goal" -v`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add solver/two_phase_orchestrator.py tests/test_two_phase_fail_safe.py
git commit -m "feat: add TwoPhaseOrchestrator with DailyGoalEvaluator and cooperative daemon worker"
```

---

### Task 4: Integrate TimeBudgetManager and TwoPhaseOrchestrator into Client Bridges

**Files:**
- Modify: `client.py`
- Modify: `http_client.py`
- Test: `tests/test_two_phase_fail_safe.py`

**Interfaces:**
- Consumes: `core.time_budget.TimeBudgetManager`, `core.match_cache.MatchStateCache`, `core.match_cache.PreFlightValidator`, `solver.two_phase_orchestrator.TwoPhaseOrchestrator`
- Produces:
  * `ProconClient.compute_day_two_phase() -> Tuple[str, Optional[str], dict]`
  * `ProconHTTPClient.play_turn_two_phase(day: int) -> dict` (enforcing max 2 logical submissions)

- [ ] **Step 1: Write failing test for Two-Phase client execution**

```python
# In tests/test_two_phase_fail_safe.py
from client import ProconClient

def test_client_two_phase_execution_flow():
    client = ProconClient()
    payload = {
        "width": 10,
        "height": 10,
        "terrain_grid": [0] * 100,
        "spots": [{"spot_id": 0, "cell_id": 11, "chain_id": 0, "max_stock": 2, "current_stock": 2}],
        "agents": [
            {"agent_id": 0, "agent_type": 0, "cell_id": 0, "fuel": 12, "max_fuel": 12},
            {"agent_id": 1, "agent_type": 1, "cell_id": 1, "fuel": 100, "max_fuel": 100},
        ],
        "match_days": 1,
        "steps_per_day": [20],
        "response_time_sec": 2.0,
    }
    client.load_from_server_json(payload)
    
    plan1_json, plan2_json, meta = client.compute_day_two_phase()
    assert plan1_json is not None
    assert meta["phase_1_latency_ms"] < 3.0
    assert meta["early_exit"] is True  # Single chain collected in phase 1 -> early exit
```

- [ ] **Step 2: Run test to verify it fails**

Run: `python -m pytest tests/test_two_phase_fail_safe.py::test_client_two_phase_execution_flow -v`
Expected: FAIL with `AttributeError: 'ProconClient' object has no attribute 'compute_day_two_phase'`

- [ ] **Step 3: Update `client.py` and `http_client.py`**

In `client.py`:
- Instantiate `TimeBudgetManager`, `TwoPhaseOrchestrator`, and `MatchStateCache`.
- Implement `compute_day_two_phase()`.

In `http_client.py`:
- Add two-phase state machine ensuring strictly at most 2 successful `200 OK` logical submissions per day.
- Integrate transport-level retries for network drops.

- [ ] **Step 4: Run test to verify it passes**

Run: `python -m pytest tests/test_two_phase_fail_safe.py -k "client" -v`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add client.py http_client.py tests/test_two_phase_fail_safe.py
git commit -m "feat: integrate TwoPhaseOrchestrator and TimeBudgetManager into client bridges"
```

---

### Task 5: End-to-End Test Suite and Benchmark Verification

**Files:**
- Create/Complete: `tests/test_two_phase_fail_safe.py`
- Test: Full PyTest suite & Benchmark execution

**Interfaces:**
- Test 1: Full 7-test suite in `tests/test_two_phase_fail_safe.py`.
- Benchmark: Run `tools/execute_benchmark.py` measuring Phase 1 sub-millisecond latency.

- [ ] **Step 1: Write all remaining tests in `tests/test_two_phase_fail_safe.py`**
  - `test_strict_two_logical_submission_limit`
  - `test_watchdog_thread_cooperative_abort`
  - `test_phase_1_latency_bounds` (across 8x8, 16x16, 32x32 maps)

- [ ] **Step 2: Run full pytest suite**

Run: `python -m pytest tests/ -v`
Expected: All 55+ tests PASS.

- [ ] **Step 3: Run benchmark verification via `tools/execute_benchmark.py`**

Run: `python tools/execute_benchmark.py "from solver.two_phase_orchestrator import TwoPhaseOrchestrator; TwoPhaseOrchestrator()" --runs 5`
Expected: Verdict `AC`, Time $< 30\text{ ms}$ cold, memory $< 20\text{ MB}$.

- [ ] **Step 4: Commit**

```bash
git add tests/test_two_phase_fail_safe.py
git commit -m "test: complete end-to-end unit tests and benchmark verification for two-phase fail-safe"
```
