# Design Specification: Procon-2026 "HEXUDON" Engine, Visualizer & Solver System

## 1. Overview & Objectives
This document specifies the architecture, data models, simulation mechanics, and solver framework for the **NAPROCK 18th International Programming Contest (Takamatsu, Japan) - "HEXUDON"**.

The goal is to develop:
1. **Accurate Core Engine (`core/`)**: Hexagonal grid coordinate math, complete rule verification (terrain travel times, fuel consumption, dynamic traffic jam states, patrol/refuel agent interactions, multi-day carry-over, stock tracking, and official tie-breaking score calculations).
2. **Interactive Visualizer (`visualizer/`)**: A fast web/canvas dashboard to render maps, replay multi-day matches step-by-step, inspect fuel levels, stock, traffic history, and scoring metrics in real-time.
3. **Mock Environment & Map Generator (`mock_server/`)**: Tools to generate realistic benchmark maps ($8 \times 8$ to $32 \times 32$, 3-8 agents, 4-10 days) and simulate the official server protocol.
4. **Intelligent Solvers (`solver/`)**: Modular pathfinding (A*, Multi-Objective Dijkstra), Franchise Chain Clustering, Mobile Charging Rendezvous scheduling, and Multi-Day Meta-Heuristics (Large Neighborhood Search / Beam Search).

---

## 2. Hexagonal Grid & Coordinate System

### 2.1 Offset vs. Axial vs. Cube Coordinates
The contest defines map cells using an offset layout with linear integer cell IDs:
$\text{Cell ID} = y \times W + x$, where $x \in [0, W-1]$, $y \in [0, H-1]$.
As seen in Figure 1 of the problem statement:
- Rows are staggered (odd rows shifted right / odd-r layout).
- Each cell has 6 neighbors:
  - For even row $y$:
    - Upper-left: $(x-1, y-1)$
    - Upper-right: $(x, y-1)$
    - Left: $(x-1, y)$
    - Right: $(x+1, y)$
    - Lower-left: $(x-1, y+1)$
    - Lower-right: $(x, y+1)$
  - For odd row $y$:
    - Upper-left: $(x, y-1)$
    - Upper-right: $(x+1, y-1)$
    - Left: $(x-1, y)$
    - Right: $(x+1, y)$
    - Lower-left: $(x, y+1)$
    - Lower-right: $(x+1, y+1)$

To enable $O(1)$ heuristic distance calculation and symmetrical vector operations, the system will convert offset coordinates $(x, y)$ to **Cube Coordinates** $(q, r, s)$ with $q + r + s = 0$:
$$\text{Distance}(A, B) = \frac{|q_A - q_B| + |r_A - r_B| + |s_A - s_B|}{2}$$

---

## 3. Data Models & Game Rules

### 3.1 Terrain Types & Movement Costs
| Terrain Type | Integer ID | Travel Time (Steps) | Fuel Consumption | Passable |
| :--- | :---: | :---: | :---: | :---: |
| **Plain** | 0 | 2 | 1 | Yes |
| **Mountain** | 1 | 3 | 2 | Yes |
| **Pond** | 2 | $\infty$ | - | No |
| **Road (Smooth)** | 3 | 1 | 2 | Yes |
| **Road (Congested)** | 4 | 2 | 2 | Yes |
| **Road (Jam)** | 5 | 4 | 2 | Yes |

*Rule:* Travel time and fuel consumption depend on the **current cell's terrain** at the instant the movement command is initiated.

### 3.2 Dynamic Road Traffic Mechanics
- **Traffic count**: For each road cell $c$, $\text{traffic}(c, d) = \frac{\sum_{\text{teams}} \sum_{\text{agents}} \text{stop\_steps}(c, \text{prev 2 days})}{\text{num\_teams}}$.
- Day 1: All roads are **Smooth**.
- Day 2: Evaluated using Day 1 stop steps.
- Day $d \ge 3$: Evaluated using Day $d-1$ and Day $d-2$ stop steps.
- State evaluation with thresholds $(\theta_{\text{cong}}, \theta_{\text{jam}})$:
  - $\text{traffic} < \theta_{\text{cong}} \implies \text{Smooth}$
  - $\theta_{\text{cong}} \le \text{traffic} < \theta_{\text{jam}} \implies \text{Congested}$
  - $\text{traffic} \ge \theta_{\text{jam}} \implies \text{Traffic Jam}$

### 3.3 Udon Spots, Chains & Stock
- Spots located on Plain cells.
- Each spot $s$ has:
  - `chain_id`: Franchise chain ID $\in [0, K-1]$.
  - `max_stock`: Integer $\in [1, \text{num\_agents}]$.
  - `current_stock`: Starts at `max_stock` each day; decreases by 1 when a patrol car collects.
- Patrol Car constraint: Can collect at most 1 portion from spot $s$ per day.
- Team independence: Stocks are completely isolated between competing teams.

### 3.4 Agents & Actions
- Total agents $N \in [3, 8]$.
- Assigned roles:
  - **Patrol Car (`PATROL`)**: Collects Udon, consumes fuel, bounded max fuel capacity $C_{\text{fuel}}$.
  - **Refueling Car (`REFUEL`)**: Cannot collect Udon, infinite fuel, refuels any Patrol Car in the same cell at any step to 100% capacity.
- Commands per step for agent $i$:
  - `MOVE(direction)`: Moves to adjacent neighbor cell (requires sufficient remaining steps in day and sufficient fuel).
  - `WAIT(steps)`: Waits at current cell for $k$ steps.
- Multi-day inheritance:
  - Agent position $(x, y)$ and Patrol Car remaining fuel carry over across days.
  - Spots' stock refills to `max_stock` at the start of each day.

### 3.5 Scoring & Ranking Function
Evaluation hierarchy:
1. **Primary Score**: $S_1 = |\bigcup_{d=1}^D \text{ChainsVisited}(d)|$ (Total unique franchise chains visited).
2. **Secondary Score**: $S_2 = \sum_{d=1}^D |\text{ChainsVisited}(d)|$ (Sum of daily unique franchise chains).
3. **Tertiary Score**: $S_3 = \text{Total Portions of Udon Collected}$.
4. **Quaternary Score**: $S_4 = -\sum_{d=1}^D \text{ResponseTime}(d)$ (Lower response time wins).

---

## 4. Architecture & Module Breakdown

```
procon-2026/
├── core/
│   ├── __init__.py
│   ├── coordinates.py      # Axial/Cube/Offset hex conversions, neighbors, distance
│   ├── terrain.py          # Terrain Enums, properties, cost lookups
│   ├── map.py              # Map grid, spots, chains, stocks
│   ├── agent.py            # Agent state (Patrol/Refuel, fuel, step progress)
│   ├── traffic.py          # Multi-day traffic stop accumulator & threshold evaluator
│   └── simulator.py        # Step-by-step validator & execution engine, scorekeeper
├── visualizer/
│   ├── app.py              # FastAPI server serving API and static files
│   └── static/
│       ├── index.html      # Responsive hex visualizer UI
│       ├── style.css       # Visual styling
│       └── visualizer.js   # Canvas hex renderer, playback controls, inspector
├── mock_server/
│   ├── map_generator.py    # Synthetic map builder (8x8 to 32x32, balanced terrain, chains)
│   └── match_runner.py     # End-to-end multi-day match runner
├── solver/
│   ├── pathfinding.py      # Hex A* & constrained energy pathfinding
│   ├── clustering.py       # K-Means / VRP route allocator for agents & chains
│   ├── rendezvous.py       # Mobile charging rendezvous coordinator
│   └── optimizer.py        # Meta-heuristic route scheduler
└── tests/
    ├── test_coordinates.py
    ├── test_traffic.py
    ├── test_simulator.py
    └── test_solver.py
```

---

## 5. Verification & Testing Plan
- **Unit Tests**:
  - Test hex coordinate wrapping, neighbor adjacency, and Euclidean/Manhattan-equivalent hex distances.
  - Test terrain movement delays (e.g. 2 steps on plain, 3 on mountain, 1 on smooth road) and mid-step state transitions.
  - Test fuel depletion, illegal moves when empty, and instantaneous refueling when sharing a cell with a Refuel car.
  - Test spot stock decrementing and daily replenishment.
  - Test 5-tier scoring function.
- **Integration Tests**:
  - Run complete 5-day matches on generated maps.
  - Verify zero state desynchronization between simulator and visualizer playback JSON.
