import pytest
from core.coordinates import (
    HexCoord,
    offset_to_cube,
    cube_to_offset,
    get_neighbors,
    hex_distance,
    cell_id_to_xy,
    xy_to_cell_id,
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

def test_neighbors_odd_r():
    neighbors_even = set(get_neighbors(2, 2, 10, 10))
    expected_even = {(1, 1), (2, 1), (1, 2), (3, 2), (1, 3), (2, 3)}
    assert neighbors_even == expected_even

    neighbors_odd = set(get_neighbors(2, 1, 10, 10))
    expected_odd = {(2, 0), (3, 0), (1, 1), (3, 1), (2, 2), (3, 2)}
    assert neighbors_odd == expected_odd

def test_boundary_neighbors():
    neighbors_corner = set(get_neighbors(0, 0, 10, 10))
    assert neighbors_corner == {(1, 0), (0, 1)}
