"""
Setup and sync skills to global Antigravity skills directory
"""
import os
import shutil
from pathlib import Path

GLOBAL_SKILLS_DIR = Path(r"C:\Users\Lenovo\.gemini\config\skills")

SKILL_1_DIR = GLOBAL_SKILLS_DIR / "search-algorithm-knowledge"
SKILL_2_DIR = GLOBAL_SKILLS_DIR / "execute-and-benchmark"

SKILL_1_DIR.mkdir(parents=True, exist_ok=True)
(SKILL_1_DIR / "scripts").mkdir(parents=True, exist_ok=True)
SKILL_2_DIR.mkdir(parents=True, exist_ok=True)
(SKILL_2_DIR / "scripts").mkdir(parents=True, exist_ok=True)

# Copy python scripts
shutil.copy2(
    r"C:\Users\Lenovo\Desktop\Procon-2026\tools\search_algo.py",
    SKILL_1_DIR / "scripts" / "search_algo.py",
)
shutil.copy2(
    r"C:\Users\Lenovo\Desktop\Procon-2026\tools\execute_benchmark.py",
    SKILL_2_DIR / "scripts" / "execute_benchmark.py",
)

SKILL_1_MD = """---
name: search-algorithm-knowledge
description: Use when searching, retrieving, learning, or adapting algorithms, data structures, and competitive programming templates (graph theory, min-cost max-flow, dynamic programming, geometry, trees) from TheAlgorithms repository via hybrid vector search or regex grep.
---

# Search Algorithm Knowledge (TheAlgorithms Integration)

## Overview
This skill integrates the complete **TheAlgorithms** repository (1,170+ verified algorithm implementations across 45 categories) directly into the agent's reasoning workflow. It provides:
1. **Hybrid Vector Search** (BM25 + TF-IDF + PyTorch Cosine Similarity) for semantic concept matching.
2. **Fast Regex / Ripgrep Search** for locating exact signatures, classes, and patterns with context snippets.
3. **Complexity & Docstring Extraction** to assess theoretical time & space bounds ($O(V + E)$, $O(N \\log N)$).
4. **Clean Code Retrieval** to extract ready-to-adapt implementation templates.

---

## When to Use This Skill
- When designing algorithms for competitive programming (e.g., KOSEN Procon, NAPROCK, Codeforces, ICPC).
- When looking for standard implementations:
  - **Graphs**: Dijkstra, A*, 0-1 BFS, Bellman-Ford, Floyd-Warshall, Tarjan (SCC), Kruskal, Prim, Eulerian path, Topological Sort.
  - **Network Flow**: Dinic, Edmonds-Karp, Ford-Fulkerson, Min-Cost Max-Flow (MCMF), Push-Relabel.
  - **Dynamic Programming**: VRP, TSP, Knapsack, Edit Distance, Longest Increasing Subsequence, Matrix Chain Multiplication.
  - **Data Structures**: Segment Tree, Fenwick Tree (BIT), Disjoint Set Union (DSU / Union-Find), Trie, AVL, Red-Black Tree, Treap, KD-Tree.
  - **Geometry**: Convex Hull (Graham Scan, Jarvis March), Line Sweep, Polygon Intersection, Voronoi.
  - **Search & Optimization**: Simulated Annealing, Genetic Algorithms, Branch & Bound, Backtracking.

---

## How to Query the Tool

### 1. Command-Line Interface (CLI)

```bash
# Vector Semantic Search (BM25 + Cosine Similarity)
python tools/search_algo.py "dijkstra shortest path" --top 5

# Vector Search restricted to a category
python tools/search_algo.py "min cut max flow" --category networking_flow

# Fast Regex / Grep Search with line snippets
python tools/search_algo.py "def dijkstra" --grep --top 5

# Inspect full source code of an algorithm
python tools/search_algo.py "graphs/dijkstra.py" --code

# Inspect clean core implementation without test boilerplate
python tools/search_algo.py "dynamic_programming/knapsack.py" --code --clean

# List all 45 categories and algorithm counts
python tools/search_algo.py --categories
```

### 2. Python API in Agents and Scripts

```python
from tools.search_algo import search_algorithm_knowledge, get_kb

# Semantic Vector Search
results = search_algorithm_knowledge("segment tree range query", category="data_structures", top_k=3)
for item in results["results"]:
    print(f"[{item['category']}] {item['name']} - Score: {item['score']}")
    print(f"Complexity: {item['complexity']}")
    print(f"File: {item['rel_path']}")

# Grep Pattern Search
grep_matches = search_algorithm_knowledge("class SegmentTree", mode="grep", top_k=3)

# Extract code
kb = get_kb()
code_info = kb.get_code("graphs/dijkstra.py", clean_core=True)
print(code_info["code"])
```

---

## Available Categories
- `graphs` (64 algorithms)
- `networking_flow` (Dinic, Ford-Fulkerson, Min Cut)
- `dynamic_programming` (50 algorithms)
- `data_structures` (112 algorithms: trees, heaps, stacks, queues)
- `geometry` (7 algorithms)
- `searches` (17 algorithms)
- `sorts` (50 algorithms)
- `backtracking` (21 algorithms)
- `maths` & `matrix` (194 algorithms)
- `machine_learning` & `neural_network` (47 algorithms)
- `genetic_algorithm` & `scheduling`
"""

SKILL_2_MD = """---
name: execute-and-benchmark
description: Use when running, verifying correctness, testing edge cases, or benchmarking execution time and memory usage for algorithm solutions using high-precision local sandboxes, Docker containers, or Judge0.
---

# Execute & Benchmark Engine

## Overview
This skill provides a multi-backend execution and benchmarking sandbox for competitive programming and algorithmic development:
1. **Local Precision Sandbox**: Sub-millisecond wall & CPU time tracking, peak memory monitoring (via psutil), and strict TLE/MLE enforcement.
2. **Docker Container Sandbox**: Fully isolated execution in ephemeral containers (`python:3.12-slim`, `gcc:latest`) with restricted CPU, memory, and zero network access.
3. **Judge0 API Integration**: Direct submission to Judge0 instances (self-hosted or RapidAPI) supporting standardized language runtimes.
4. **Statistical Benchmark Suite**: Computes Min, Mean, Median, Max, and StdDev over multiple iterations.
5. **Batch Test Case Evaluator**: Runs test suites with exact or float-tolerant output comparison.

---

## Verdict System
- **AC** (Accepted): Output matches expected output within tolerance.
- **WA** (Wrong Answer): Output mismatch with detailed unified diff.
- **TLE** (Time Limit Exceeded): Process killed after exceeding time quota (e.g. 1000ms).
- **MLE** (Memory Limit Exceeded): Process killed after exceeding memory quota (e.g. 256MB).
- **RTE** (Runtime Error): Non-zero return code or exception traceback.
- **CE** (Compilation Error): Compilation failure for compiled languages (C++).

---

## How to Use This Skill

### 1. Single Execution / Benchmark via CLI

```bash
# Benchmark Python solution over 5 iterations
python tools/execute_benchmark.py "solver/baseline_solver.py" --runs 5

# Run with stdin input and check expected output
python tools/execute_benchmark.py "print(int(input()) * 2)" --stdin "21" --expected "42"

# Enforce strict timeout (e.g. 500 ms) and memory limit (128 MB)
python tools/execute_benchmark.py "solution.py" --timeout 500 --memory 128

# Run using Docker sandbox
python tools/execute_benchmark.py "solution.py" --backend docker --stdin "test_input"

# Run using Judge0 API
python tools/execute_benchmark.py "solution.py" --backend judge0 --lang python
```

### 2. Batch Test Suite via JSON

```bash
# Run test cases from JSON file
python tools/execute_benchmark.py "solution.py" --tests tests/sample_cases.json
```

Where `sample_cases.json` is formatted as:
```json
[
  {"name": "Test-1", "input": "3 5\\n", "expected": "8\\n"},
  {"name": "Test-2", "input": "10 20\\n", "expected": "30\\n"}
]
```

### 3. Python API for Solvers and AI Engines

```python
from tools.execute_benchmark import execute_and_benchmark

# 1. Single benchmark
report = execute_and_benchmark(
    code="print(sum(range(1000000)))",
    iterations=5,
    backend="local",
    time_limit_ms=1000,
    memory_limit_mb=256,
)
print(f"Verdict: {report['verdict']}")
print(f"Time (ms): {report['time_stats_ms']['median']}")
print(f"Peak Memory: {report['peak_memory_mb']} MB")

# 2. Batch test evaluation
cases = [
    {"name": "Small", "input": "5\\n", "expected": "120\\n"},
    {"name": "Zero", "input": "0\\n", "expected": "1\\n"},
]
suite_report = execute_and_benchmark(
    code="import math; print(math.factorial(int(input())))",
    test_cases=cases,
    backend="local",
    time_limit_ms=500,
)
print(f"Passed: {suite_report['passed']}/{suite_report['total_tests']}")
```
"""

with open(SKILL_1_DIR / "SKILL.md", "w", encoding="utf-8") as f:
    f.write(SKILL_1_MD)

with open(SKILL_2_DIR / "SKILL.md", "w", encoding="utf-8") as f:
    f.write(SKILL_2_MD)

print("[OK] Successfully installed both skills into:")
print(f"  - {SKILL_1_DIR / 'SKILL.md'}")
print(f"  - {SKILL_2_DIR / 'SKILL.md'}")
