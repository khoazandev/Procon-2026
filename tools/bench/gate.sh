#!/usr/bin/env bash
# A/B gate: BASE vs CAND map by map (VN mock maps, then JP maps), early stop on a loss.
# Usage: BASE_EXE=a.exe CAND_EXE=b.exe OUT=dir [BASE_FLAGS=HEXUDON_X,..] [CAND_FLAGS=..]
#        [BUDGET=10] [THREADS=16] [VN="Veasy1 .."] [JP="final_m1 .."] bash tools/bench/gate.sh
set -u
here="$(cd "$(dirname "$0")" && pwd)"
: "${BASE_EXE:?}" "${CAND_EXE:?}" "${OUT:?}"
BUDGET="${BUDGET:-10}"; THREADS="${THREADS:-16}"
VN="${VN-Veasy1 Vmedium1 Vmedium31 Vhard1 Vhard31 Vvhard1}"
JP="${JP-final_m1 r1_m1 r1_m2 r1_m3 r1_m4 r1_m5 r1_m6 rehearsal repechage_m1 repechage_m2 repechage_m3 semi_m1 semi_m2 semi_m3 semi_m4}"
mkdir -p "$OUT"
winpath() { cygpath -w "$1" 2>/dev/null || echo "$1"; }
run() { # side exe flags kind map tag
  local side=$1 exe=$2 flags=$3 kind=$4 map=$5 tag=$6 envs=() f
  IFS=',' read -ra fl <<< "$flags"
  for f in "${fl[@]}"; do [ -n "$f" ] && envs+=("$f=1"); done
  local log="$OUT/$side-$map$tag.log" json="$OUT/$side-$map$tag.json"
  if [ "$kind" = vn ]; then
    env "${envs[@]}" HEXUDON_MOCK_MAPS="$(winpath "$here/maps/vn/multi-f2-$map.json")" \
      "$exe" bench-mock --maps "$map" --threads "$THREADS" --budget "$BUDGET" --verbose-days --out "$json" > "$log" 2>&1
    RC=$?
  else
    env "${envs[@]}" "$exe" bench-jp --maps "$map" --teams 10 --threads "$THREADS" --budget "$BUDGET" --verbose-days --out "$json" > "$log" 2>&1
    RC=$?
  fi
  # a run without a result row (crash, missing exe, bad map file) must fail the gate, not be skipped
  python -I "$here/gatesum.py" --check "$log" "$map" || {
    echo "GATE FAIL: no result row for $side $map (see $log; exe exit $RC)"; exit 1; }
}
for kind in vn jp; do
  maps=$VN; [ "$kind" = jp ] && maps=$JP
  for m in $maps; do
    run base "$BASE_EXE" "${BASE_FLAGS:-}" $kind "$m" ""
    run cand "$CAND_EXE" "${CAND_FLAGS:-}" $kind "$m" ""
    python -I "$here/gatesum.py" "$OUT"; rc=$?
    if [ $rc -eq 2 ] && [ ! -e "$OUT/cand-$m-r2.log" ]; then
      echo "brand loss on $m: rerunning both sides once"
      run base "$BASE_EXE" "${BASE_FLAGS:-}" $kind "$m" "-r2"
      run cand "$CAND_EXE" "${CAND_FLAGS:-}" $kind "$m" "-r2"
      python -I "$here/gatesum.py" "$OUT"; rc=$?
    fi
    # udon floor (exit 1) is a whole-run criterion: only a brand loss stops early
    [ $rc -eq 2 ] && { echo "GATE FAIL after $m (brand loss)"; exit 1; }
  done
done
python -I "$here/gatesum.py" "$OUT"; rc=$?
[ $rc -ne 0 ] && { echo "GATE FAIL (exit $rc)"; exit 1; }
echo "GATE PASS"
