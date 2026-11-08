"""Reproduces the official Q6 supplementary table (official/jp/docs/qa_action_detail.txt)."""
from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.map import GameMap, UdonSpot
from core.simulator import pad_plan, simulate_day
from core.terrain import RoadState, TerrainType

W = lambda n: AgentAction(AgentActionType.WAIT, wait_steps=n)


def q6_setup():
    # 1-row map: cell0 road SMOOTH, cell1 road CONGESTED, cell2 plain spot (stock 4), cell3 plain.
    gm = GameMap(
        width=4, height=1,
        terrain_grid=[TerrainType.ROAD, TerrainType.ROAD, TerrainType.PLAIN, TerrainType.PLAIN],
        spots={2: UdonSpot(spot_id=0, cell_id=2, chain_id=0, max_stock=4, current_stock=4)},
        road_states={0: RoadState.SMOOTH, 1: RoadState.CONGESTED},
    )
    starts = [0, 0, 0, 0, 2, 3, 3, 2]  # patrols A..G = ids 0..6, refuel car A = id 7
    agents = {
        i: AgentState(agent_id=i, agent_type=AgentType.REFUEL if i == 7 else AgentType.PATROL,
                      cell_id=c, fuel=3, max_fuel=3)
        for i, c in enumerate(starts)
    }
    return gm, agents


def moves(start, dirs_and_waits):
    """'R'/'L' = move right/left on the 1-row map, int = wait."""
    cur, acts = start, []
    for x in dirs_and_waits:
        if isinstance(x, int):
            acts.append(W(x))
        else:
            cur += 1 if x == "R" else -1
            acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=cur))
    return acts


Q6_PLAN = {
    0: ["R", "R", "R", 1], 1: [1, "R", "R", "R"], 2: [2, "R", "R", 1], 3: [3, "R", 2],
    4: ["L", "L", 2], 5: ["L", "L", 2], 6: [2, "L", "L"], 7: ["L", "L", 2],
}


def q6_plan(agents):
    return {i: moves(agents[i].cell_id, p) for i, p in Q6_PLAN.items()}


def test_q6_table_final_state():
    gm, agents = q6_setup()
    r = simulate_day(gm, agents, q6_plan(agents), 6, strict=True)
    assert r.valid, r.error
    expected = {0: (3, 0), 1: (3, 0), 2: (2, 1), 3: (1, 1), 4: (0, 3), 5: (1, 1), 6: (1, 1)}
    assert {i: (r.cells[i], r.fuels[i]) for i in range(7)} == expected
    assert r.cells[7] == 0
    got_udon = {i for i in range(7) if r.collected[i]}
    assert got_udon == {0, 1, 4, 5}          # C finds the stock empty, G loses the tie to B (Q26)
    assert r.udons == 4 and r.chains == {0}
    assert r.stays == {0: 12, 1: 17, 2: 12, 3: 7}   # "滞在数" final column


def test_q6_refuel_in_transit_and_fuel_on_arrival():
    gm, agents = q6_setup()
    r = simulate_day(gm, agents, q6_plan(agents), 6, strict=True, record_trace=True)
    a = [step[0] for step in r.trace]   # patrol A after reflect steps 1..6
    # A: arrives cell1 at t1 (fuel 3->1); refuelled at t2 while still in transit on cell1;
    # arrives cell2 at t3 consuming 2 (3->1); arrives cell3 at t5 (1->0).
    assert a == [(1, 1), (1, 3), (2, 1), (2, 1), (3, 0), (3, 0)]
    e = [step[4] for step in r.trace]   # patrol E collects at step 1 while standing on the spot
    assert e[0] == (2, 3)


def test_strict_rejects_like_the_server():
    gm, agents = q6_setup()
    plan = q6_plan(agents)
    assert not simulate_day(gm, agents, {**plan, 0: moves(0, ["R", "R", "R"])}, 6).valid     # A: day not filled
    assert not simulate_day(gm, agents, {**plan, 2: moves(0, [2, "R", "R", "R"])}, 6).valid  # C: overflows the day
    assert not simulate_day(gm, agents, {**plan, 3: moves(0, [3, "R", "R"])}, 6).valid       # D: fuel 1 < 2 (Q6 note)
    pond = GameMap(width=4, height=1, terrain_grid=[TerrainType.PLAIN, TerrainType.POND,
                   TerrainType.PLAIN, TerrainType.PLAIN])
    one = {0: AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=0, fuel=3, max_fuel=3)}
    assert not simulate_day(pond, one, {0: moves(0, ["R", 4])}, 6).valid


def test_pad_plan_fills_exactly():
    gm, agents = q6_setup()
    for a in agents.values():
        a.fuel = 10
    padded = pad_plan(gm, agents, {0: moves(0, ["R", "R", "R"]), 1: moves(0, ["R"] * 9)}, 6)
    assert padded[0][-1] == W(1)
    assert all(simulate_day(gm, {i: agents[i]}, {i: padded[i]}, 6).valid for i in (0, 1))
    assert padded[5] == [W(6)]   # agent absent from the plan waits all day


from core.match_cache import PreFlightValidator
from core.simulator import SimulationEngine


def test_validator_accepts_q6_and_pads_short_plans():
    gm, agents = q6_setup()
    ok, msg = PreFlightValidator.validate_actions(gm, agents, q6_plan(agents), 6)
    assert ok, msg
    short = {0: moves(0, ["R"])}                       # padded with a trailing wait -> valid
    assert PreFlightValidator.validate_actions(gm, agents, short, 6)[0]


def test_engine_day_matches_canonical_simulator():
    gm, agents = q6_setup()
    eng = SimulationEngine(game_map=gm, agents=agents, match_days=1, steps_per_day=[6])
    eng.simulate_day_discrete(q6_plan(agents), max_day_steps=6)
    assert {i: (a.cell_id, a.fuel) for i, a in eng.agents.items() if i < 7} == {
        0: (3, 0), 1: (3, 0), 2: (2, 1), 3: (1, 1), 4: (0, 3), 5: (1, 1), 6: (1, 1)}
    assert eng.total_udons_collected == 4
    assert gm.spots[2].current_stock == 0
    assert eng.calculate_scores().daily_unique_chains_sum == 1

