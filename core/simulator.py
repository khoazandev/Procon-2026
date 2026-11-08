from dataclasses import dataclass, field
from core.map import GameMap
from core.agent import AgentState, AgentType, AgentAction, AgentActionType
from core.coordinates import cell_id_to_xy, get_neighbors, xy_to_cell_id
from core.terrain import TerrainType


@dataclass
class DayResult:
    valid: bool
    error: str
    cells: dict
    fuels: dict
    collected: dict
    chains: set
    udons: int
    stays: dict
    trace: list


def simulate_day(game_map, agents, plan, day_steps, *, stock=None, strict=True, record_trace=False) -> DayResult:
    """
    The one simulator of a team's day, following the official step semantics (Q&A Q6):
    step 0 = action phase; steps 1..N-1 = reflect then action; step N = reflect.
    Reflect = fuel consumption (on arrival) -> move -> udon (lower id first) -> refuel -> traffic.
    strict=True mirrors the server: the first invalid action invalidates the plan.
    strict=False (search/scoring): invalid moves become 1-step waits, overflow is truncated,
    a short plan idles. Inputs are never mutated.
    """
    order = sorted(agents)
    cell = {a: agents[a].cell_id for a in order}
    fuel = {a: agents[a].fuel for a in order}
    patrol = {a: agents[a].agent_type == AgentType.PATROL for a in order}
    collected = {a: set(agents[a].daily_collected_spots) for a in order}
    left = dict(stock) if stock is not None else {c: s.current_stock for c, s in game_map.spots.items()}
    acts = {a: plan.get(a, []) for a in order}
    idx = {a: 0 for a in order}
    free_at = {a: 0 for a in order}
    pending = {a: None for a in order}  # (target, arrive_step, fuel_cost)
    chains, stays, trace = set(), {}, []
    udons = 0

    def done(valid, error=""):
        return DayResult(valid, error, cell, fuel, collected, chains, udons, stays, trace)

    for t in range(day_steps + 1):
        if t > 0:
            for a in order:
                p = pending[a]
                if p is not None and p[1] == t:
                    pending[a] = None
                    if patrol[a]:
                        if fuel[a] < p[2]:
                            if strict:
                                return done(False, f"agent {a}: fuel {fuel[a]} < {p[2]} at step {t}")
                            continue
                        fuel[a] -= p[2]
                    cell[a] = p[0]
            for a in order:
                spot = game_map.spots.get(cell[a]) if patrol[a] else None
                if spot is not None and spot.spot_id not in collected[a] and left.get(cell[a], 0) > 0:
                    left[cell[a]] -= 1
                    collected[a].add(spot.spot_id)
                    chains.add(spot.chain_id)
                    udons += 1
            tanker_cells = {cell[a] for a in order if not patrol[a]}
            for a in order:
                if patrol[a] and cell[a] in tanker_cells:
                    fuel[a] = agents[a].max_fuel
            for a in order:
                stays[cell[a]] = stays.get(cell[a], 0) + 1
            if record_trace:
                trace.append({a: (cell[a], fuel[a]) for a in order})
        if t == day_steps:
            break
        for a in order:
            if free_at[a] != t:
                continue
            if idx[a] >= len(acts[a]):
                if strict:
                    return done(False, f"agent {a}: plan ends at step {t} < {day_steps}")
                free_at[a] = t + 1
                continue
            act = acts[a][idx[a]]
            idx[a] += 1
            if act.action_type == AgentActionType.WAIT:
                n = act.wait_steps
                if n <= 0 or t + n > day_steps:
                    if strict:
                        return done(False, f"agent {a}: wait {n} at step {t} does not fit day {day_steps}")
                    n = max(1, min(n, day_steps - t))
                free_at[a] = t + n
                continue
            target = act.target_cell_id
            legal = (
                target is not None
                and target in game_map.get_neighbors(cell[a])
                and game_map.terrain_grid[target] != TerrainType.POND
            )
            if not legal:
                if strict:
                    return done(False, f"agent {a}: illegal move {cell[a]}->{target} at step {t}")
                free_at[a] = t + 1
                continue
            cost = game_map.get_movement_cost(cell[a])
            if t + cost.steps > day_steps:
                if strict:
                    return done(False, f"agent {a}: move at step {t} needs {cost.steps} steps")
                free_at[a] = day_steps
                continue
            pending[a] = (target, t + cost.steps, cost.fuel)
            free_at[a] = t + cost.steps
    if strict:
        for a in order:
            if idx[a] < len(acts[a]):
                return done(False, f"agent {a}: {len(acts[a]) - idx[a]} actions after the day ends")
    return done(True)


def pad_plan(game_map, agents, plan, day_steps):
    """Exactly `day_steps` per agent: cut at the first overflowing action, add one trailing WAIT."""
    out = {}
    for a, st in agents.items():
        used, cur, kept = 0, st.cell_id, []
        for act in plan.get(a, []):
            is_wait = act.action_type == AgentActionType.WAIT
            n = act.wait_steps if is_wait else game_map.get_movement_cost(cur).steps
            if n <= 0 or used + n > day_steps:
                break
            kept.append(act)
            used += n
            if not is_wait:
                cur = act.target_cell_id
        if used < day_steps:
            kept.append(AgentAction(AgentActionType.WAIT, wait_steps=day_steps - used))
        out[a] = kept
    return out


@dataclass
class MatchScore:
    unique_chains_total: int
    daily_unique_chains_sum: int
    total_udons: int
    response_time_ms: float

    def __lt__(self, other: "MatchScore") -> bool:
        if self.unique_chains_total != other.unique_chains_total:
            return self.unique_chains_total < other.unique_chains_total
        if self.daily_unique_chains_sum != other.daily_unique_chains_sum:
            return self.daily_unique_chains_sum < other.daily_unique_chains_sum
        if self.total_udons != other.total_udons:
            return self.total_udons < other.total_udons
        return self.response_time_ms > other.response_time_ms  # Lower response time is better

    def __gt__(self, other: "MatchScore") -> bool:
        return other < self

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, MatchScore):
            return False
        return (
            self.unique_chains_total == other.unique_chains_total
            and self.daily_unique_chains_sum == other.daily_unique_chains_sum
            and self.total_udons == other.total_udons
            and self.response_time_ms == other.response_time_ms
        )

class SimulationEngine:
    def __init__(
        self,
        game_map: GameMap,
        agents: dict[int, AgentState],
        match_days: int,
        steps_per_day: list[int],
    ):
        self.game_map = game_map
        self.agents = agents
        self.match_days = match_days
        self.steps_per_day = steps_per_day
        self.current_day = 1
        self.current_step = 0
        self.total_response_time_ms = 0.0
        self.all_collected_chains: set[int] = set()
        self.daily_unique_chains_sum = 0
        self.total_udons_collected = 0

    def check_and_apply_refueling(self):
        refuel_cells = {
            agent.cell_id for agent in self.agents.values() if agent.agent_type == AgentType.REFUEL
        }
        for agent in self.agents.values():
            if agent.agent_type == AgentType.PATROL and agent.cell_id in refuel_cells:
                agent.refuel()

    def execute_agent_action(self, agent_id: int, action: AgentAction) -> tuple[bool, str]:
        if agent_id not in self.agents:
            return False, f"Agent {agent_id} not found."

        agent = self.agents[agent_id]
        max_day_steps = self.steps_per_day[self.current_day - 1]

        if action.action_type == AgentActionType.WAIT:
            if action.wait_steps <= 0:
                return False, "Wait steps must be positive."
            if self.current_step + action.wait_steps > max_day_steps:
                return False, "Not enough steps remaining in the day to wait."
            agent.busy_until_step = self.current_step + action.wait_steps
            return True, "Waiting."

        elif action.action_type == AgentActionType.MOVE:
            if action.target_cell_id is None:
                return False, "Target cell not specified for move action."

            # Verify target is adjacent neighbor
            cx, cy = cell_id_to_xy(agent.cell_id, self.game_map.width)
            tx, ty = cell_id_to_xy(action.target_cell_id, self.game_map.width)
            neighbors = get_neighbors(cx, cy, self.game_map.width, self.game_map.height)
            if (tx, ty) not in neighbors:
                return False, f"Cell {action.target_cell_id} is not adjacent to current cell {agent.cell_id}."

            # Target cannot be Pond
            if self.game_map.terrain_grid[action.target_cell_id] == TerrainType.POND:
                return False, f"Cannot move into Pond at cell {action.target_cell_id}."

            # Movement cost is determined by CURRENT (origin) cell's terrain
            cost = self.game_map.get_movement_cost(agent.cell_id)

            # Check remaining steps in day
            if self.current_step + cost.steps > max_day_steps:
                return False, f"Not enough steps ({cost.steps} needed, {max_day_steps - self.current_step} left)."

            # Check fuel for Patrol car
            if agent.agent_type == AgentType.PATROL:
                if agent.fuel < cost.fuel:
                    return False, f"Not enough fuel ({cost.fuel} needed, {agent.fuel} available)."
                agent.fuel -= cost.fuel

            # Apply movement
            agent.cell_id = action.target_cell_id
            agent.busy_until_step = self.current_step + cost.steps

            # Check Udon collection if Patrol Car
            if agent.agent_type == AgentType.PATROL and agent.cell_id in self.game_map.spots:
                spot = self.game_map.spots[agent.cell_id]
                if spot.spot_id not in agent.daily_collected_spots and spot.current_stock > 0:
                    spot.current_stock -= 1
                    agent.daily_collected_spots.add(spot.spot_id)
                    agent.daily_collected_chains.add(spot.chain_id)
                    agent.collected_chains.add(spot.chain_id)
                    self.all_collected_chains.add(spot.chain_id)
                    self.total_udons_collected += 1

            self.check_and_apply_refueling()
            return True, "Moved successfully."

        return False, "Unknown action type."

    def simulate_day_discrete(
        self,
        plan: dict[int, list[AgentAction]],
        max_day_steps: int | None = None,
    ) -> None:
        if max_day_steps is None:
            idx = max(0, min(self.current_day - 1, len(self.steps_per_day) - 1))
            max_day_steps = self.steps_per_day[idx] if self.steps_per_day else 25

        rt_agents = {
            aid: {
                "act_idx": 0,
                "busy_until_step": 0,
                "pending_target_cell": None,
            }
            for aid in self.agents
        }

        def collect_udon_if_present(agent: AgentState):
            if agent.agent_type == AgentType.PATROL and agent.cell_id in self.game_map.spots:
                spot = self.game_map.spots[agent.cell_id]
                if spot.spot_id not in agent.daily_collected_spots and spot.current_stock > 0:
                    spot.current_stock -= 1
                    agent.daily_collected_spots.add(spot.spot_id)
                    agent.daily_collected_chains.add(spot.chain_id)
                    agent.collected_chains.add(spot.chain_id)
                    self.all_collected_chains.add(spot.chain_id)
                    self.total_udons_collected += 1

        for step in range(max_day_steps + 1):
            # Phase 1: Arrival
            for agent_id, agent in self.agents.items():
                rt = rt_agents[agent_id]
                if rt["pending_target_cell"] is not None and step >= rt["busy_until_step"]:
                    agent.cell_id = rt["pending_target_cell"]
                    rt["pending_target_cell"] = None
                    collect_udon_if_present(agent)

            # Phase 2: Co-location refueling
            self.check_and_apply_refueling()

            if step == max_day_steps:
                break

            # Phase 3: Dispatch
            for agent_id, agent in self.agents.items():
                rt = rt_agents[agent_id]
                acts = plan.get(agent_id, [])
                if step >= rt["busy_until_step"]:
                    if rt["act_idx"] < len(acts):
                        act = acts[rt["act_idx"]]
                        rt["act_idx"] += 1
                        if act.action_type == AgentActionType.WAIT:
                            w = act.wait_steps if act.wait_steps and act.wait_steps > 0 else 1
                            if step + w <= max_day_steps:
                                rt["busy_until_step"] = step + w
                            else:
                                rt["busy_until_step"] = max_day_steps
                        elif act.action_type == AgentActionType.MOVE and act.target_cell_id is not None:
                            cost = self.game_map.get_movement_cost(agent.cell_id)
                            if (
                                step + cost.steps <= max_day_steps
                                and self.game_map.terrain_grid[act.target_cell_id] != TerrainType.POND
                                and (agent.agent_type != AgentType.PATROL or agent.fuel >= cost.fuel)
                            ):
                                if agent.agent_type == AgentType.PATROL:
                                    agent.fuel -= cost.fuel
                                rt["busy_until_step"] = step + cost.steps
                                rt["pending_target_cell"] = act.target_cell_id
                            else:
                                rt["busy_until_step"] = step + 1
                    else:
                        rt["busy_until_step"] = step + 1
                agent.busy_until_step = rt["busy_until_step"]

            self.current_step = step + 1

    def advance_day(self):
        # Accumulate daily unique chains
        day_unique = set()
        for agent in self.agents.values():
            day_unique.update(agent.daily_collected_chains)
        self.daily_unique_chains_sum += len(day_unique)

        # Reset daily stocks and agent daily states
        self.game_map.reset_daily_stocks()
        for agent in self.agents.values():
            agent.reset_daily()

        self.current_day += 1
        self.current_step = 0

    def calculate_scores(self) -> MatchScore:
        current_day_unique = set()
        for agent in self.agents.values():
            current_day_unique.update(agent.daily_collected_chains)
        return MatchScore(
            unique_chains_total=len(self.all_collected_chains),
            daily_unique_chains_sum=self.daily_unique_chains_sum + len(current_day_unique),
            total_udons=self.total_udons_collected,
            response_time_ms=self.total_response_time_ms,
        )
