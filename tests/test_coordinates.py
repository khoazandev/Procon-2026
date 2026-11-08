import pytest
from core.coordinates import (
    HexCoord,
    offset_to_cube,
    cube_to_offset,
    get_neighbors,
    hex_distance,
    cell_id_to_xy,
    xy_to_cell_id,
    direction_between,
    neighbor_in_direction,
)

def test_cell_id_conversions():
    w, h = 10, 10
    assert xy_to_cell_id(0, 0, w) == 0
    assert xy_to_cell_id(9, 0, w) == 9
    assert xy_to_cell_id(0, 1, w) == 10
    assert xy_to_cell_id(9, 9, w) == 99
    assert cell_id_to_xy(55, w) == (5, 5)

def test_offset_cube_roundtrip():
    for y in range(8):
        for x in range(8):
            cube = offset_to_cube(x, y)
            assert cube.q + cube.r + cube.s == 0
            assert cube_to_offset(cube) == (x, y)

def test_hex_distance():
    assert hex_distance(0, 0, 0, 0) == 0
    assert hex_distance(2, 2, 3, 2) == 1
    assert hex_distance(0, 0, 1, 0) == 1

# Observed on the official JP procon-server (2026-11-08): (start, direction, end)
OFFICIAL_MOVES = [
    ((3, 2), 0, (3, 1)), ((3, 3), 0, (2, 2)), ((3, 4), 1, (4, 3)), ((3, 5), 1, (3, 4)),
    ((3, 1), 4, (2, 2)), ((2, 2), 4, (2, 3)), ((4, 3), 3, (4, 4)), ((3, 4), 3, (4, 5)),
]

def test_official_server_moves():
    for (x, y), d, end in OFFICIAL_MOVES:
        assert neighbor_in_direction(x, y, d, 8, 8) == end
        assert direction_between(x, y, *end) == d

def test_neighbors_even_r():
    assert get_neighbors(2, 2, 10, 10) == [(2, 1), (3, 1), (3, 2), (3, 3), (2, 3), (1, 2)]
    assert get_neighbors(2, 1, 10, 10) == [(1, 0), (2, 0), (3, 1), (2, 2), (1, 2), (1, 1)]

def test_boundary_neighbors():
    assert set(get_neighbors(0, 0, 10, 10)) == {(1, 0), (1, 1), (0, 1)}
    assert neighbor_in_direction(0, 0, 0, 10, 10) is None

def test_hex_distance_matches_bfs():
    from collections import deque
    w = h = 9
    for sx, sy in [(0, 0), (4, 4), (3, 5), (8, 1)]:
        dist = {(sx, sy): 0}
        q = deque([(sx, sy)])
        while q:
            x, y = q.popleft()
            for n in get_neighbors(x, y, w, h):
                if n not in dist:
                    dist[n] = dist[(x, y)] + 1
                    q.append(n)
        for (x, y), d in dist.items():
            assert hex_distance(sx, sy, x, y) == d
