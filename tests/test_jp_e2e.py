import os, pathlib
import pytest

EXE = pathlib.Path("official/jp/server/procon-server-windows-amd64.exe")


@pytest.mark.skipif(os.environ.get("HEXUDON_E2E") != "1" or not EXE.exists(),
                    reason="set HEXUDON_E2E=1 and download the JP procon-server binary")
def test_full_match_on_official_server_matches_our_simulator():
    from tools.jp_e2e import play
    out = play("official/jp/maps/r1_m1.json", day_seconds=4)
    assert sorted(out["submitted"]) == list(range(out["days"]))
    assert out["mismatches"] == []
