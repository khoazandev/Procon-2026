from dataclasses import dataclass

@dataclass(frozen=True)
class HexCoord:
    q: int
    r: int
    s: int

    def __post_init__(self):
        if self.q + self.r + self.s != 0:
            raise ValueError(f"Invalid cube coordinates: {self.q} + {self.r} + {self.s} != 0")

    def distance_to(self, other: "HexCoord") -> int:
        return (abs(self.q - other.q) + abs(self.r - other.r) + abs(self.s - other.s)) // 2

def cell_id_to_xy(cell_id: int, width: int) -> tuple[int, int]:
    return (cell_id % width, cell_id // width)

def xy_to_cell_id(x: int, y: int, width: int) -> int:
    return y * width + x

def offset_to_cube(x: int, y: int) -> HexCoord:
    # "odd-r" layout: shoves odd rows right
    q = x - (y - (y & 1)) // 2
    r = y
    s = -q - r
    return HexCoord(q, r, s)

def cube_to_offset(coord: HexCoord) -> tuple[int, int]:
    col = coord.q + (coord.r - (coord.r & 1)) // 2
    row = coord.r
    return (col, row)

def hex_distance(x1: int, y1: int, x2: int, y2: int) -> int:
    q1 = x1 - (y1 - (y1 & 1)) // 2
    r1 = y1
    s1 = -q1 - r1
    q2 = x2 - (y2 - (y2 & 1)) // 2
    r2 = y2
    s2 = -q2 - r2
    return (abs(q1 - q2) + abs(r1 - r2) + abs(s1 - s2)) // 2

def get_neighbors(x: int, y: int, width: int, height: int) -> list[tuple[int, int]]:
    is_odd = (y & 1) == 1
    if is_odd:
        diffs = [
            (0, -1),   # Upper-left
            (1, -1),   # Upper-right
            (-1, 0),   # Left
            (1, 0),    # Right
            (0, 1),    # Lower-left
            (1, 1),    # Lower-right
        ]
    else:
        diffs = [
            (-1, -1),  # Upper-left
            (0, -1),   # Upper-right
            (-1, 0),   # Left
            (1, 0),    # Right
            (-1, 1),   # Lower-left
            (0, 1),    # Lower-right
        ]
    neighbors = []
    for dx, dy in diffs:
        nx, ny = x + dx, y + dy
        if 0 <= nx < width and 0 <= ny < height:
            neighbors.append((nx, ny))
    return neighbors
