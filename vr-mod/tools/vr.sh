#!/usr/bin/env bash
# One command for VR: our sandboxed Monado (tools/monado.sh) + WayVR on top (tools/wayvr.sh), both
# without network. Ctrl+C (or the game ending, with `game`) stops everything.
#   tools/vr.sh                  Monado + WayVR; simulated HMD unless HEADSET=1
#   HEADSET=1 tools/vr.sh        real headset (hidraw/usb into Monado's sandbox)
#   tools/vr.sh play             ... and the game in VR once both are up: VR=1 tools/run.sh
#                                (every env var passes through, e.g. FG=0, LARP_RESOLUTION)
#   WAYVR=0 tools/vr.sh          Monado only
# Logs: data/logs/monado.txt, data/logs/wayvr.txt, the game's data/logs/latest.txt
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
SOCK="$RUNTIME_DIR/victory-xr/monado_comp_ipc"
pgrep -x monado-service >/dev/null && { echo "monado-service is already running (stop: pkill -KILL -x monado-service)" >&2; exit 1; }
rm -f "$SOCK"   # stale after a crash: else the wait below passes at once

pids=()
cleanup() {
  trap - EXIT INT TERM
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  pkill -KILL -x monado-service 2>/dev/null || true   # ignores SIGTERM when started in the background
  pkill -x wayvr 2>/dev/null || true
}
trap cleanup EXIT INT TERM

"$ROOT/tools/monado.sh" </dev/null >/dev/null 2>&1 & pids+=($!)
for _ in $(seq 150); do [ -S "$SOCK" ] && break; kill -0 "${pids[0]}" 2>/dev/null || break; sleep 0.1; done
[ -S "$SOCK" ] || { echo "Monado did not start: see data/logs/monado.txt" >&2; tail -5 "$ROOT/data/logs/monado.txt" >&2; exit 1; }
echo "Monado up ($([ "${HEADSET:-0}" = 1 ] && echo headset || echo "simulated HMD")); log data/logs/monado.txt"

if [ "${WAYVR:-1}" = 1 ]; then
  "$ROOT/tools/wayvr.sh" </dev/null >/dev/null 2>&1 & pids+=($!)
  echo "WayVR starting; log data/logs/wayvr.txt (first start: KDE asks which screen to share)"
fi

if [ "${1:-}" = play ] || [ "${1:-}" = larp ]; then
  sleep 2
  VR=1 "$ROOT/tools/run.sh"
else
  echo "Running. Game: VR=1 tools/run.sh in another terminal. Ctrl+C here stops VR."
  wait "${pids[0]}" || true
  echo "Monado exited (crash?): see data/logs/monado.txt" >&2; tail -5 "$ROOT/data/logs/monado.txt" >&2
fi
