from core.agent import AgentType, AgentActionType, AgentAction, AgentState


def test_agent_initialization():
    patrol = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=15, fuel=10, max_fuel=10)
    assert patrol.fuel == 10
    assert patrol.max_fuel == 10
    assert patrol.agent_type == AgentType.PATROL

    refuel = AgentState(agent_id=1, agent_type=AgentType.REFUEL, cell_id=15, fuel=999, max_fuel=999)
    assert refuel.agent_type == AgentType.REFUEL


def test_agent_state_lifecycle():
    a = AgentState(agent_id=0, agent_type=AgentType.PATROL, cell_id=15, fuel=8, max_fuel=12)
    a.collected_chains.add(1)
    a.daily_collected_chains.add(1)
    a.daily_collected_spots.add(3)
    a.reset_daily()
    assert a.daily_collected_chains == set()
    assert a.daily_collected_spots == set()
    assert a.collected_chains == {1}


def test_agent_action_types():
    move_action = AgentAction(action_type=AgentActionType.MOVE, target_cell_id=16)
    assert move_action.action_type == AgentActionType.MOVE
    assert move_action.target_cell_id == 16

    wait_action = AgentAction(action_type=AgentActionType.WAIT, wait_steps=2)
    assert wait_action.action_type == AgentActionType.WAIT
    assert wait_action.wait_steps == 2
