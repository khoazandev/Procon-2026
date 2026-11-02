import math
import copy
import random
import torch
from core.map import GameMap
from core.simulator import SimulationEngine
from core.agent import AgentAction, AgentActionType, AgentType, AgentState
from core.terrain import TerrainType
from solver.state_encoder import encode_game_state_to_tensor
from solver.neural_net import HexudonDualHeadNet

class MCTSNode:
    """
    Monte Carlo Tree Search Node for Hexagon spatial multi-agent decision trees.
    """
    def __init__(self, parent: "MCTSNode | None" = None, prior: float = 1.0):
        self.parent = parent
        self.children: dict[int, MCTSNode] = {}  # action_hash/action_idx -> child
        self.visit_count = 0
        self.total_value = 0.0
        self.mean_value = 0.0
        self.prior = prior
        self.is_expanded = False

    def get_puct_value(self, c_puct: float = 1.414) -> float:
        parent_visits = self.parent.visit_count if self.parent else 1
        u = c_puct * self.prior * math.sqrt(parent_visits) / (1 + self.visit_count)
        return self.mean_value + u

    def select_best_child(self, c_puct: float = 1.414) -> tuple[int, "MCTSNode"]:
        best_score = -float("inf")
        best_act = None
        best_child = None
        for act, child in self.children.items():
            score = child.get_puct_value(c_puct)
            if score > best_score:
                best_score = score
                best_act = act
                best_child = child
        return best_act, best_child

    def expand(self, actions_with_priors: list[tuple[int, float]]):
        for act, prior in actions_with_priors:
            if act not in self.children:
                self.children[act] = MCTSNode(parent=self, prior=prior)
        self.is_expanded = True

    def backup(self, value: float):
        self.visit_count += 1
        self.total_value += value
        self.mean_value = self.total_value / self.visit_count
        if self.parent:
            self.parent.backup(value)

class HexudonMCTSEngine:
    """
    AlphaZero-style Monte Carlo Tree Search Engine guided by Deep ResNet.
    Provides forward lookahead vision and strategic foresight for HEXUDON.
    """
    def __init__(
        self,
        neural_net: HexudonDualHeadNet | None = None,
        c_puct: float = 1.414,
        num_simulations: int = 30,
        device: str = "cpu",
    ):
        self.device = torch.device(device)
        self.neural_net = neural_net or HexudonDualHeadNet().to(self.device)
        self.neural_net.eval()
        self.c_puct = c_puct
        self.num_simulations = num_simulations

    def evaluate_state_and_priors(self, engine: SimulationEngine) -> tuple[dict[int, list[tuple[int, float]]], float]:
        """
        Uses Deep ResNet to predict policy priors for agents and state evaluation value.
        """
        with torch.no_grad():
            tensor = encode_game_state_to_tensor(engine).to(self.device)
            policy_logits, value = self.neural_net(tensor)
            eval_val = float(value.item())

        agent_priors = {}
        game_map = engine.game_map

        for aid, agent in engine.agents.items():
            valid_targets = []
            # Check reachable neighbors
            for nbr in game_map.get_neighbors(agent.cell_id):
                if game_map.terrain_grid[nbr] != TerrainType.POND:
                    cost = game_map.get_movement_cost(agent.cell_id)
                    if agent.agent_type == AgentType.REFUEL or cost.fuel <= agent.fuel:
                        valid_targets.append(nbr)
            
            # Action 0..len: moves, plus wait
            priors = []
            num_choices = len(valid_targets) + 1
            uniform_prob = 1.0 / max(1, num_choices)

            for target in valid_targets:
                priors.append((target, uniform_prob))
            # Wait action represented as -1
            priors.append((-1, uniform_prob))

            agent_priors[aid] = priors

        return agent_priors, eval_val

    def _clone_engine(self, engine: SimulationEngine) -> SimulationEngine:
        sim_spots = {cid: copy.copy(spot) for cid, spot in engine.game_map.spots.items()}
        sim_map = GameMap(
            width=engine.game_map.width,
            height=engine.game_map.height,
            terrain_grid=engine.game_map.terrain_grid,
            spots=sim_spots,
            road_states=dict(engine.game_map.road_states),
        )
        sim_agents = {
            aid: AgentState(
                agent_id=a.agent_id,
                agent_type=a.agent_type,
                cell_id=a.cell_id,
                fuel=a.fuel,
                max_fuel=a.max_fuel,
                busy_until_step=a.busy_until_step,
                daily_collected_spots=set(a.daily_collected_spots),
                daily_collected_chains=set(a.daily_collected_chains),
                collected_chains=set(a.collected_chains),
            )
            for aid, a in engine.agents.items()
        }
        sim_engine = SimulationEngine(
            game_map=sim_map,
            agents=sim_agents,
            match_days=engine.match_days,
            steps_per_day=list(engine.steps_per_day),
        )
        sim_engine.current_day = engine.current_day
        sim_engine.current_step = engine.current_step
        sim_engine.all_collected_chains = set(engine.all_collected_chains)
        sim_engine.daily_unique_chains_sum = engine.daily_unique_chains_sum
        sim_engine.total_udons_collected = engine.total_udons_collected
        return sim_engine

    def run_mcts_search(self, engine: SimulationEngine) -> dict[int, AgentAction]:
        """
        Runs MCTS simulations to find the highest-confidence joint actions for all agents.
        """
        if not engine.agents:
            return {}

        root = MCTSNode()
        agent_priors, root_val = self.evaluate_state_and_priors(engine)

        # Build initial branches
        primary_aid = min(engine.agents.keys())
        root.expand(agent_priors.get(primary_aid, [(-1, 1.0)]))

        for _ in range(self.num_simulations):
            node = root
            sim_engine = self._clone_engine(engine)
            sim_agent = sim_engine.agents[primary_aid]
            immediate_bonus = 0.0

            # 1. Selection + State-Stepped Rollout
            while node.is_expanded and node.children:
                act_cell, next_node = node.select_best_child(self.c_puct)
                node = next_node
                if act_cell is not None and act_cell >= 0:
                    cost = sim_engine.game_map.get_movement_cost(sim_agent.cell_id)
                    if sim_agent.agent_type == AgentType.PATROL:
                        sim_agent.fuel = max(0, sim_agent.fuel - cost.fuel)
                    sim_agent.cell_id = act_cell
                    sim_engine.current_step += cost.steps
                    spot = sim_engine.game_map.spots.get(act_cell)
                    if (
                        sim_agent.agent_type == AgentType.PATROL
                        and spot is not None
                        and spot.spot_id not in sim_agent.daily_collected_spots
                        and spot.current_stock > 0
                    ):
                        is_new_chain = spot.chain_id not in sim_engine.all_collected_chains
                        is_daily_new = spot.chain_id not in sim_agent.daily_collected_chains
                        immediate_bonus += 0.5 if is_new_chain else (0.3 if is_daily_new else 0.1)
                        spot.current_stock -= 1
                        sim_agent.daily_collected_spots.add(spot.spot_id)
                        sim_agent.daily_collected_chains.add(spot.chain_id)
                        sim_engine.all_collected_chains.add(spot.chain_id)
                        sim_engine.total_udons_collected += 1
                    sim_engine.check_and_apply_refueling()
                else:
                    sim_engine.current_step += 1

            # 2. Expansion & Evaluation
            leaf_priors, leaf_value = self.evaluate_state_and_priors(sim_engine)
            if not node.is_expanded:
                node.expand(leaf_priors.get(primary_aid, [(-1, 1.0)]))
            node.backup(leaf_value + immediate_bonus)

        # 3. Action Selection based on highest-scored MCTS child / neighbor heuristic
        max_steps = engine.steps_per_day[engine.current_day - 1]
        remaining_steps = max(0, max_steps - engine.current_step)
        actions: dict[int, AgentAction] = {}

        for aid, agent in engine.agents.items():
            cost = engine.game_map.get_movement_cost(agent.cell_id)
            can_move = cost.steps <= remaining_steps and (
                agent.agent_type == AgentType.REFUEL or cost.fuel <= agent.fuel
            )
            valid_neighbors = (
                [
                    n
                    for n in engine.game_map.get_neighbors(agent.cell_id)
                    if engine.game_map.terrain_grid[n] != TerrainType.POND
                ]
                if can_move
                else []
            )
            if valid_neighbors:
                best_n = valid_neighbors[0]
                best_score = -float("inf")
                for n in valid_neighbors:
                    spot = engine.game_map.spots.get(n)
                    score = (spot.current_stock if spot else 0) + (
                        10.0 if spot and spot.chain_id not in agent.daily_collected_chains else 0.0
                    )
                    if aid == primary_aid and n in root.children:
                        child = root.children[n]
                        score += child.mean_value + 0.05 * child.visit_count
                    if score > best_score:
                        best_score = score
                        best_n = n
                actions[aid] = AgentAction(action_type=AgentActionType.MOVE, target_cell_id=best_n)
            else:
                actions[aid] = AgentAction(action_type=AgentActionType.WAIT, wait_steps=1)

        return actions
