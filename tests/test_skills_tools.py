"""
Tests for search_algorithm_knowledge and execute_and_benchmark tools
"""
import pytest
from tools.search_algo import search_algorithm_knowledge, get_kb
from tools.execute_benchmark import execute_and_benchmark, LocalSandboxRunner, ExecutionResult


def test_search_vector_dijkstra():
    res = search_algorithm_knowledge("dijkstra shortest path", top_k=3, mode="vector")
    assert res["total_results"] > 0
    names = [r["name"].lower() for r in res["results"]]
    assert any("dijkstra" in n or "shortest path" in n for n in names)


def test_search_vector_category_filter():
    res = search_algorithm_knowledge("dinic max flow", category="networking_flow", top_k=3, mode="vector")
    assert res["total_results"] > 0
    for r in res["results"]:
        assert r["category"] == "networking_flow"


def test_search_grep():
    res = search_algorithm_knowledge("def dijkstra", mode="grep", top_k=3)
    assert res["total_matches"] > 0
    assert any("dijkstra" in r["entry"]["rel_path"].lower() for r in res["results"])


def test_get_code():
    kb = get_kb()
    code_info = kb.get_code("graphs/dijkstra.py", clean_core=True)
    assert "error" not in code_info
    assert "def dijkstra" in code_info["code"]


def test_execute_benchmark_ac():
    report = execute_and_benchmark(
        code="print(sum(i * 2 for i in range(100)))",
        expected="9900",
        iterations=3,
        backend="local",
    )
    assert report["verdict"] == "AC"
    assert report["time_stats_ms"]["mean"] > 0
    assert report["peak_memory_mb"] > 0


def test_execute_benchmark_wa():
    report = execute_and_benchmark(
        code="print(42)",
        expected="100",
        iterations=1,
        backend="local",
    )
    assert report["verdict"] == "WA"


def test_execute_benchmark_tle():
    report = execute_and_benchmark(
        code="import time; time.sleep(0.5)",
        iterations=1,
        backend="local",
        time_limit_ms=200,
    )
    assert report["verdict"] == "TLE"


def test_execute_batch_test_cases():
    test_cases = [
        {"name": "Add1", "input": "5 7\n", "expected": "12\n"},
        {"name": "Add2", "input": "-3 10\n", "expected": "7\n"},
    ]
    report = execute_and_benchmark(
        code="a, b = map(int, input().split()); print(a + b)",
        test_cases=test_cases,
        backend="local",
        time_limit_ms=1000,
    )
    assert report["all_passed"] is True
    assert report["passed"] == 2
