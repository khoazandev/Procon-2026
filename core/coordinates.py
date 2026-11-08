from dataclasses import dataclass


@dataclass(frozen=True)
class HexCoord:
    q: int
    r: int
    s: int

    def __post_init__(self):
        if self.q + self.r + self.s != 0:
            raise ValueError(f"Invalid cube coordinates: {self.q} + {self.r} + {self.s} != 0")


# Official layout (Q&A Q1, verified on the official JP server 2026-11-08): EVEN rows are
# shifted right ("even-r"). Index = official direction (Q47): 0 up-left, 1 up-right,
# 2 right, 3 down-right, 4 down-left, 5 left.
_DIRS_EVEN_ROW = ((0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 0))
_DIRS_ODD_ROW = ((-1, -1), (0, -1), (1, 0), (0, 1), (-1, 1), (-1, 0))


def direction_deltas(y: int) -> tuple[tuple[int, int], ...]:
    return _DIRS_ODD_ROW if y & 1 else _DIRS_EVEN_ROW


def cell_id_to_xy(cell_id: int, width: int) -> tuple[int, int]:
    return (cell_id % width, cell_id // width)


def xy_to_cell_id(x: int, y: int, width: int) -> int:
    return y * width + x


def offset_to_cube(x: int, y: int) -> HexCoord:
    q = x - (y + (y & 1)) // 2
    return HexCoord(q, y, -q - y)


def cube_to_offset(coord: HexCoord) -> tuple[int, int]:
    return (coord.q + (coord.r + (coord.r & 1)) // 2, coord.r)


def hex_distance(x1: int, y1: int, x2: int, y2: int) -> int:
    q1 = x1 - (y1 + (y1 & 1)) // 2
    q2 = x2 - (y2 + (y2 & 1)) // 2
    dq, dr = q1 - q2, y1 - y2
    return (abs(dq) + abs(dr) + abs(dq + dr)) // 2


def neighbor_in_direction(x: int, y: int, d: int, width: int, height: int) -> tuple[int, int] | None:
    dx, dy = direction_deltas(y)[d]
    nx, ny = x + dx, y + dy
    return (nx, ny) if 0 <= nx < width and 0 <= ny < height else None


def direction_between(x1: int, y1: int, x2: int, y2: int) -> int | None:
    for d, (dx, dy) in enumerate(direction_deltas(y1)):
        if (x1 + dx, y1 + dy) == (x2, y2):
            return d
    return None


def get_neighbors(x: int, y: int, width: int, height: int) -> list[tuple[int, int]]:
    return [
        (x + dx, y + dy)
        for dx, dy in direction_deltas(y)
        if 0 <= x + dx < width and 0 <= y + dy < height
    ]
