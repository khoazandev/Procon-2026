import pytest
from core.terrain import TerrainType, RoadState
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentAction, AgentActionType
from core.match_cache import PreFlightValidator
from mock_server.multi_team_engine import MultiTeamSimulationEngine


class StaticPlanBot:
    def __init__(self, plan):
        self.plan = plan

    def plan_day(self, engine):
        return self.plan


def test_movement_latency_delay():
    """
    An agent leaving PLAIN (2 steps) at t=0 remains at origin cell during t=0 and t=1,
    and arrives at destination cell at t=2 (recorded in tick t=2).
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=10, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    teams_agents = {
        "TeamA": {0: AgentState(0, AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)},
    }
    plan = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),  # 2 steps: t=0..2
            AgentAction(AgentActionType.WAIT, wait_steps=2),      # 2 steps: t=2..4
        ]
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=1, steps_per_day=[4])
    results, replay = engine.run_match_with_replay({"TeamA": StaticPlanBot(plan)})

    ticks = replay.days[0]["ticks"]
    # At t=0 and t=1, agent is still in transit leaving cell 0
    assert ticks[0]["teams"]["TeamA"]["agents"][0]["cell_id"] == 0
    assert ticks[1]["teams"]["TeamA"]["agents"][0]["cell_id"] == 0
    # At t=2, agent has arrived at cell 1 and collected the Udon
    assert ticks[2]["teams"]["TeamA"]["agents"][0]["cell_id"] == 1
    assert ticks[2]["teams"]["TeamA"]["total_udons"] == 1
    assert results[0]["total_udons"] == 1


def test_strict_disqualification_exceeded_steps():
    """
    Submitting a plan with cumulative steps = 32 > 30 results in DISQUALIFIED_DAY,
    replaces all actions with stationary WAIT, and yields 0 points.
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=10, max_stock=2, current_stock=2),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    teams_agents = {
        "Cheater": {0: AgentState(0, AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)},
    }
    # Move 0 -> 1 (2 steps) + Wait 30 steps = 32 steps > max_steps=30
    invalid_plan = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.WAIT, wait_steps=30),
        ]
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=1, steps_per_day=[30])
    results, replay = engine.run_match_with_replay({"Cheater": StaticPlanBot(invalid_plan)})

    assert results[0]["total_udons"] == 0
    assert results[0]["unique_chains"] == 0
    assert 1 in engine.disqualified_days["Cheater"]


def test_traffic_stops_accurate_count():
    """
    Verifies that road cells record traffic stops strictly equal to the number of steps
    an agent occupies the road cell (waiting or departing).
    """
    w, h = 8, 8
    grid = [TerrainType.PLAIN] * (w * h)
    grid[0] = TerrainType.ROAD
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots={})
    teams_agents = {
        "TeamA": {0: AgentState(0, AgentType.REFUEL, cell_id=0, fuel=999, max_fuel=999)},
    }
    # At cell 0 (ROAD, SMOOTH = 1 step):
    # Wait 3 steps on cell 0 (t=0,1,2), then MOVE 0->1 at t=3 (takes 1 step at t=3, arrives at 1 at t=4),
    # then Wait 1 step on cell 1 (PLAIN, t=4).
    # Total ticks on road cell 0 = 4 ticks (t=0, 1, 2, 3).
    plan = {
        0: [
            AgentAction(AgentActionType.WAIT, wait_steps=3),
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.WAIT, wait_steps=1),
        ]
    }
    engine = MultiTeamSimulationEngine(game_map, teams_agents, match_days=1, steps_per_day=[5])
    engine.run_match({"TeamA": StaticPlanBot(plan)})

    assert engine.traffic_tracker.daily_cell_stops[1][0] == 4


def test_synchronized_team_validation_preserves_rendezvous():
    """
    Verifies that a patrol car executing a 14-fuel trajectory across 30 steps passes
    validation because it shares a cell with a tanker mid-route.
    """
    w, h = 8, 8
    grid = [TerrainType.ROAD] * (w * h)  # Each move on SMOOTH road costs 1 step, 2 fuel
    game_map = GameMap(width=w, height=h, terrain_grid=grid)

    # Patrol starts at 0 with 4 fuel (can only make 2 road moves = 4 fuel before starving)
    # Refuel starts at 1, moves to 2 (1 step), and waits at 2 so Patrol meets it at cell 2 at t=2!
    agents = {
        0: AgentState(0, AgentType.PATROL, cell_id=0, fuel=4, max_fuel=12),
        1: AgentState(1, AgentType.REFUEL, cell_id=1, fuel=100, max_fuel=100),
    }
    # Patrol moves: 0->1 (t=0..1, fuel 4->2), 1->2 (t=1..2, fuel 2->0, arrives at 2 at t=2 -> refueled to 12!),
    # then 2->3->4->5->6->7 (5 more moves = 10 fuel, remaining fuel = 2). Total fuel used = 14 > 12!
    actions = {
        0: [
            AgentAction(AgentActionType.MOVE, target_cell_id=1),
            AgentAction(AgentActionType.MOVE, target_cell_id=2),
            AgentAction(AgentActionType.MOVE, target_cell_id=3),
            AgentAction(AgentActionType.MOVE, target_cell_id=4),
            AgentAction(AgentActionType.MOVE, target_cell_id=5),
            AgentAction(AgentActionType.MOVE, target_cell_id=6),
            AgentAction(AgentActionType.MOVE, target_cell_id=7),
        ],
        1: [
            AgentAction(AgentActionType.MOVE, target_cell_id=2),  # arrives at 2 at t=1
            AgentAction(AgentActionType.WAIT, wait_steps=6),      # stays at 2 through t=7
        ],
    }
    valid, msg = PreFlightValidator.validate_actions(game_map, agents, actions, max_steps=10)
    assert valid is True, f"Expected valid synchronized rendezvous, got: {msg}"
