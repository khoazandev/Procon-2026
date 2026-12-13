#!/usr/bin/env bash
# Live-mode smoke: local `serve` + `play --mode live`, optionally with an external engine exe.
# Usage: EXE=x.exe CONFIG=live-map.json OUT=dir TAG=name [FLAGS=HEXUDON_X,..] [ENGINE=engine.exe]
#        [PORT=8097] [BOTS=3] [SEL=45] [THREADS=16] [SELECT_MS=9000] [POLL_MS=220] bash tools/bench/live-smoke.sh
set -u
: "${EXE:?}" "${CONFIG:?}" "${OUT:?}" "${TAG:?}"
mkdir -p "$OUT"
envs=("HEXUDON_ENGINE_SELECT_MS=${SELECT_MS:-9000}" "HEXUDON_DAY_POLL_MIN_MS=${POLL_MS:-220}")
IFS=',' read -ra fl <<< "${FLAGS:-}"
for f in "${fl[@]}"; do [ -n "$f" ] && envs+=("$f=1"); done
[ -n "${ENGINE:-}" ] && envs+=("HEXUDON_LIVE_ENGINE_EXE=${ENGINE}")
port="${PORT:-8097}"; q="$(basename "$CONFIG" .json)"
HEXUDON_SERVE_SELECT_SEC="${SEL:-45}" "$EXE" serve --config "$CONFIG" --addr "127.0.0.1:$port" \
  --teams 1 --bots "${BOTS:-3}" > "$OUT/$TAG-serve.log" 2>&1 &
sp=$!
sleep 2
env "${envs[@]}" "$EXE" play --url "http://127.0.0.1:$port" --username me --password x -q "$q" \
  --mode live --threads "${THREADS:-16}" --verbose > "$OUT/$TAG.log" 2>&1
echo "play exit=$?" >> "$OUT/$TAG.log"
kill "$sp" 2>/dev/null
wp=$(ps -p "$sp" -o winpid= 2>/dev/null | tr -d ' '); [ -n "$wp" ] && taskkill //F //PID "$wp" > /dev/null 2>&1
grep -a "match finished\|play exit" "$OUT/$TAG.log"
