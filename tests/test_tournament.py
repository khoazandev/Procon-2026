import pytest
from mock_server.tournament import run_head_to_head_match
from solver.apex_champion_solver import ApexChampionSolver
from solver.baseline_solver import BaselineSolver

def test_tournament_match_execution():
    # Run a fast 2-day match between ApexChampionSolver and BaselineSolver on a 10x10 map
    solver_a = ApexChampionSolver()
    solver_b = BaselineSolver()

    result = run_head_to_head_match(
        solver_a=solver_a,
        solver_b=solver_b,
        width=10,
        height=10,
        num_agents=4,
        num_chains=3,
        num_spots=6,
        num_days=2,
        steps_per_day=[15, 15],
        seed=100,
    )

    assert "score_a" in result
    assert "score_b" in result
    assert "winner" in result
    # Winner must be "A", "B", or "TIE"
    assert result["winner"] in ["A", "B", "TIE"]
