"""Official HEXUDON JSON formats (format.pdf, config_json.md) <-> internal model."""
from dataclasses import dataclass
from core.agent import AgentAction, AgentActionType, AgentState, AgentType
from core.coordinates import cell_id_to_xy, direction_between, neighbor_in_direction, xy_to_cell_id
from core.map import GameMap, UdonSpot
from core.terrain import RoadState, TerrainType

WIRE_TERRAIN = {0: TerrainType.PLAIN, 1: TerrainType.ROAD, 2: TerrainType.MOUNTAIN, 3: TerrainType.POND}


@dataclass
class MatchParams:
    day_steps: list
    day_seconds: list
    fuel_limit: int
    players: int
    busy: int
    jammed: int
    starts_at: float = 0.0


def parse_config(data):
    if "problem" in data:  # procon-server -config file
        p = data["problem"]
        width, height, cells, starts = p["width"], p["height"], p["cells"], p["agentStarts"]
        players = len(data.get("teams", [])) or 1
    else:  # "map configuration before the match" (JP /setting, VN /api/game/config)
        p = data
        width, height, cells, starts = p["map"]["width"], p["map"]["height"], p["map"]["cells"], p["agents"]
        players = p.get("players", 1)
    terrain = [WIRE_TERRAIN[c] for row in cells for c in row]
    spots = {
        s["pos"]: UdonSpot(spot_id=i, cell_id=s["pos"], chain_id=s["brand"], max_stock=s["stocks"],
                           current_stock=s["stocks"])
        for i, s in enumerate(p["spots"])
    }
    params = MatchParams(
        day_steps=list(p["daySteps"]), day_seconds=list(p["daySeconds"]), fuel_limit=int(p["fuelLimits"]),
        players=int(players), busy=int(p["busyThreshold"]), jammed=int(p["jammedThreshold"]),
        starts_at=float(p.get("startsAt", 0) or 0),
    )
    return GameMap(width=width, height=height, terrain_grid=terrain, spots=spots), list(starts), params


def build_agents(starts, kinds, fuel_limit):
    return {
        i: AgentState(agent_id=i, agent_type=AgentType(k), cell_id=c, fuel=fuel_limit, max_fuel=fuel_limit)
        for i, (c, k) in enumerate(zip(starts, kinds))
    }


def apply_day(game_map, agents, data):
    for i, a in enumerate(data["agents"]):
        st = agents[i]
        if "kind" in a:
            st.agent_type = AgentType(a["kind"])
        st.cell_id, st.fuel = a["pos"], a["fuel"]
        st.reset_daily()
    game_map.road_states = {t["pos"]: RoadState(t["status"]) for t in data.get("traffics", [])}
    game_map.others = list(data.get("others", []))
    game_map.reset_daily_stocks()
    return int(data["day"])


def encode_plan(game_map, agents, plan):
    w = game_map.width
    out = []
    for aid in sorted(agents):
        cur, seq = agents[aid].cell_id, []
        for act in plan.get(aid, []):
            if act.action_type == AgentActionType.WAIT:
                if seq and seq[-1] < 0:
                    seq[-1] -= act.wait_steps
                else:
                    seq.append(-act.wait_steps)
                continue
            d = direction_between(*cell_id_to_xy(cur, w), *cell_id_to_xy(act.target_cell_id, w))
            if d is None:
                raise ValueError(f"agent {aid}: {cur}->{act.target_cell_id} is not one hex step")
            seq.append(d)
            cur = act.target_cell_id
        out.append(seq)
    return out


def decode_plan(game_map, agents, actions):
    w, h = game_map.width, game_map.height
    plan = {}
    for aid, seq in zip(sorted(agents), actions):
        cur, acts = agents[aid].cell_id, []
        for v in seq:
            if v < 0:
                acts.append(AgentAction(AgentActionType.WAIT, wait_steps=-v))
                continue
            nxt = neighbor_in_direction(*cell_id_to_xy(cur, w), v, w, h)
            if nxt is None:
                raise ValueError(f"agent {aid}: direction {v} leaves the map at cell {cur}")
            cur = xy_to_cell_id(*nxt, w)
            acts.append(AgentAction(AgentActionType.MOVE, target_cell_id=cur))
        plan[aid] = acts
    return plan
