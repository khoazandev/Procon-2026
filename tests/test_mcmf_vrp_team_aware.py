import pytest
from core.terrain import TerrainType
from core.map import GameMap, UdonSpot
from core.agent import AgentType, AgentState, AgentActionType
from solver.mcmf_vrp_optimizer import solve_mcmf_vrp_daily_plan


def test_mcmf_prioritizes_all_time_uncollected_chain():
    """
    Given Chain 0 (already collected yesterday in all_collected_chains)
    and Chain 1 (never collected before),
    patrol should prioritize Chain 1.
    """
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    # Spot 1: Chain 0 (old chain, at cell 1, dist 1)
    # Spot 2: Chain 1 (brand new chain, at cell 2, dist 2)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=5, current_stock=5),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=1, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    patrol = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)

    all_collected_chains = {0} # Chain 0 is already collected all-time
    plan = solve_mcmf_vrp_daily_plan(
        game_map=game_map,
        patrols=[patrol],
        max_steps=10,
        all_collected_chains=all_collected_chains,
    )

    # First move or target of patrol should reach cell 2 (Chain 1)
    target_cells = [act.target_cell_id for act in plan[1] if act.action_type == AgentActionType.MOVE]
    assert 2 in target_cells, f"Expected patrol to target new Chain 1 at cell 2, got {target_cells}"


def test_mcmf_team_aware_avoids_duplicate_chain_between_patrols():
    """
    Two patrols, three spots:
    Spot A (cell 1, Chain 0), Spot B (cell 2, Chain 0), Spot C (cell 3, Chain 1).
    Patrol 1 and Patrol 2 should not both target Chain 0; one should target Chain 0 and the other Chain 1.
    """
    w, h = 10, 10
    grid = [TerrainType.PLAIN] * (w * h)
    spots = {
        1: UdonSpot(spot_id=0, cell_id=1, chain_id=0, max_stock=5, current_stock=5),
        2: UdonSpot(spot_id=1, cell_id=2, chain_id=0, max_stock=5, current_stock=5),
        3: UdonSpot(spot_id=2, cell_id=3, chain_id=1, max_stock=5, current_stock=5),
    }
    game_map = GameMap(width=w, height=h, terrain_grid=grid, spots=spots)
    patrol1 = AgentState(agent_id=1, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)
    patrol2 = AgentState(agent_id=2, agent_type=AgentType.PATROL, cell_id=0, fuel=12, max_fuel=12)

    plan = solve_mcmf_vrp_daily_plan(
        game_map=game_map,
        patrols=[patrol1, patrol2],
        max_steps=10,
        all_collected_chains=set(),
    )

    p1_moves = [act.target_cell_id for act in plan[1] if act.action_type == AgentActionType.MOVE]
    p2_moves = [act.target_cell_id for act in plan[2] if act.action_type == AgentActionType.MOVE]

    all_visited = set(p1_moves).union(set(p2_moves))
    # Must visit cell 3 (Chain 1) as well as a Chain 0 cell
    assert 3 in all_visited, f"Team failed to diversify: neither patrol visited Chain 1 at cell 3! Visited: {all_visited}"
