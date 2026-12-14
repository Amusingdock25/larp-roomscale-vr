#!/usr/bin/env bash
# Runs larp (this repository, built by tools/build-larp.sh) on YOUR copy of the game, inside a bubblewrap sandbox
# with no network (tools/lib/sandbox.sh; prove it with tools/sandbox-selftest.sh). State lives in vr-mod/data/larp/
# (Wine prefix, caches, saves, logs). See vr-mod/README.md.
#   tools/run.sh                  flat screen (no VR)
#   VR=1 tools/run.sh             VR: start tools/vr.sh first (or `tools/vr.sh play` does both). Defaults: FSR upscaling at
#                                 "performance" (it gives the depth for the second eye), FSR frame generation (FG=1),
#                                 2560x1440, the game's motion blur off. The window shows a 16:9 spectator view.
#   NORETRY=1 ...                 do not relaunch larp's intermittent start crash/hang (see the end of this file)
# Settings: vr-mod/data/larp/vr.conf (template: vr-mod/vr.conf.example) or the in-VR menu. Any LARP_*, VICTORY_VR_*,
# VKD3D_*, RADV_*, ... variable you set wins.
# Paths (override with the variable): GAME_DIR (your game folder with game_scarlett_master.exe, default vr-mod/game),
# PROTON_DIR (tools/setup-proton.sh output), VKD3D_DIR (vkd3d-proton's d3d12.dll + d3d12core.dll), MS_D3D_DIR
# (d3dcompiler_47.dll + dxil.dll), FSR_DIR (AMD FidelityFX 4.1.1 DLLs), LARP_SRC (this repository).
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export DATA="$ROOT/data/larp"
. "$ROOT/tools/lib/sandbox.sh"
SRC="${LARP_SRC:-$(cd "$ROOT/.." && pwd)}"
BUILD="$SRC/target/x86_64-pc-windows-msvc/${PROFILE:-release}"
MS_D3D_DIR="${MS_D3D_DIR:-$ROOT/deps/ms-d3d}"
VKD3D_DIR="${VKD3D_DIR:-$ROOT/deps/vkd3d-proton}"
FSR_DIR="${FSR_DIR:-$ROOT/deps/fidelityfx}"
win() { local p="${1//\//\\}"; echo "Z:$p"; }
need() { [ -f "$1" ] || { echo "missing $1 ($2; vr-mod/README.md \"Setup\")" >&2; exit 1; }; }
need "$BUILD/larp.exe" "build it: tools/build-larp.sh"
need "$GAME_DIR/game_scarlett_master.exe" "your own game folder: set GAME_DIR or link it to vr-mod/game"
need "$PROTON_DIR/proton" "tools/build-wineserver.sh then tools/setup-proton.sh"
need "$MS_D3D_DIR/d3dcompiler_47.dll" "Microsoft's D3D compiler DLLs"
need "$MS_D3D_DIR/dxil.dll" "Microsoft's D3D compiler DLLs"
need "$VKD3D_DIR/d3d12.dll" "vkd3d-proton"
need "$VKD3D_DIR/d3d12core.dll" "vkd3d-proton"
sandbox_dirs
mkdir -p "$DATA/bin"
cmp -s "$BUILD/larp.exe" "$DATA/bin/larp.exe" || cp "$BUILD/larp.exe" "$DATA/bin/larp.exe"
rm -rf "$DATA/bin/shader-replace"; cp -r "$SRC/target/shader-replace" "$DATA/bin/shader-replace"
cp -u "$MS_D3D_DIR/d3dcompiler_47.dll" "$MS_D3D_DIR/dxil.dll" "$DATA/bin/"
cp "$VKD3D_DIR/d3d12.dll" "$VKD3D_DIR/d3d12core.dll" "$DATA/bin/"
# The offsets file tools/verify-exe.sh wrote for your exe (used by larp only when its BLAKE3 is your exe's).
OFFSETS="$DATA/cache/title-offsets.txt"
[ -f "$OFFSETS" ] && [ -z "${LARP_TITLE_OFFSETS+x}" ] && export LARP_TITLE_OFFSETS="$(win "$OFFSETS")"
if [ "${VR:-0}" = 1 ]; then
  # vr.conf: KEY=value lines, parsed (never sourced), only VICTORY_VR_*, LARP_* and FG; the environment wins.
  # Keys that the in-VR settings menu manages (vr/settings.rs) go into a defaults file (VICTORY_VR_DEFAULTS) instead of
  # the environment, so values saved from the menu win over vr.conf; a key set on the command line wins over both.
  MENU_KEYS=" $(grep -o '"VICTORY_VR_[A-Z0-9_]*"' "$SRC/crates/larp-gpu/src/vr/settings.rs" 2>/dev/null | tr -d '"' | tr '\n' ' ')"
  mkdir -p "$DATA/cache"; DEFAULTS_FILE="$DATA/cache/vr-defaults.txt"; : > "$DEFAULTS_FILE"
  [ "$MENU_KEYS" != " " ] && [ -z "${VICTORY_VR_DEFAULTS+x}" ] && export VICTORY_VR_DEFAULTS="$(win "$DEFAULTS_FILE")"
  if [ -f "$DATA/vr.conf" ]; then
    while IFS= read -r line || [ -n "$line" ]; do
      line="${line%%#*}"; line="${line%"${line##*[![:space:]]}"}"; line="${line#"${line%%[![:space:]]*}"}"
      [[ "$line" =~ ^(VICTORY_VR_[A-Z0-9_]+|LARP_[A-Z0-9_]+|FG)=([A-Za-z0-9_.,:;+-]*)$ ]] || { [ -n "$line" ] && echo "vr.conf: ignored: $line" >&2; continue; }
      k="${BASH_REMATCH[1]}"; v="${BASH_REMATCH[2]}"
      if [[ "$MENU_KEYS" == *" $k "* ]]; then [ -z "${!k+x}" ] && echo "$k=$v" >> "$DEFAULTS_FILE" && echo "vr.conf: $k=$v (default; the menu may override)"; continue; fi
      [ -z "${!k+x}" ] && export "$k=$v" && echo "vr.conf: $k=$v"
    done < "$DATA/vr.conf"
  fi
  export SANDBOX_XR=1 PCFSR=1
  export VICTORY_VR_XR=1
  # The game's motion blur smears near surfaces as the head moves: off in VR.
  export LARP_MOTION_BLUR="${LARP_MOTION_BLUR:-off}"
  export LARP_UPSCALER="${LARP_UPSCALER:-fsr}" LARP_UPSCALER_SCALE="${LARP_UPSCALER_SCALE:-performance}"
  export LARP_RESOLUTION="${LARP_RESOLUTION:-2560x1440}" FG="${FG:-1}"
fi
if [ "${FG:-0}" = 1 ]; then
  export PCFSR=1 LARP_UPSCALER="${LARP_UPSCALER:-fsr}" LARP_FRAME_GENERATION="${LARP_FRAME_GENERATION:-2x}" LARP_FRAME_GENERATOR="${LARP_FRAME_GENERATOR:-fsr}"
fi
if [ "${PCFSR:-0}" = 1 ]; then
  need "$FSR_DIR/amd_fidelityfx_loader_dx12.dll" "AMD FidelityFX SDK 4.1.1 DLLs (VR needs FSR)"
  mkdir -p "$DATA/bin/fsr"; cp -u "$FSR_DIR/"*.dll "$DATA/bin/fsr/"
  # AMD's loader loads its providers by bare name (the search starts beside larp.exe, not in fsr\).
  cp -u "$FSR_DIR/amd_fidelityfx_upscaler_dx12.dll" "$FSR_DIR/amd_fidelityfx_framegeneration_dx12.dll" "$DATA/bin/"
fi

envs=()
setdef() { local k=${1%%=*}; if [ -n "${!k+x}" ]; then envs+=("$k=${!k}"); else envs+=("$1"); fi; }
setdef LARP_SKIP_INTRO=1
# Uncapped (LARP_FRAME_INTERVAL_US= (empty) keeps the game's own 60 fps interval).
setdef LARP_FRAME_INTERVAL_US=1
# Uncapped also needs the game's own frame-rate cap lifted: its game clock steps at least 1/cap per frame (30 in the
# saved settings), so every frame shorter than 33.3 ms moved the world 33.3 ms (the world ran ~1.9x fast in VR, ~2.5x
# flat). 1000 = the game's "no limit": the step is the real frame time. LARP_FRAME_RATE=30/40/60 caps instead.
[ "${LARP_FRAME_INTERVAL_US:-1}" = 1 ] && setdef LARP_FRAME_RATE=1000
# larp's automatic Safe Mode (after a run that did not exit cleanly: frame generation off, a separate pipeline cache, no
# mods) would silently start VR without frame generation at ~45 ms a frame instead of ~16. Off; this launcher relaunches
# start crashes itself. LARP_SAFE_MODE=1 asks for it.
setdef LARP_SAFE_MODE=0
while IFS='=' read -r k _; do
  case "$k" in LARP_*|VKD3D_*|RADV_*|MESA_*|DXVK_*|PROTON_*|WINE*|VK_*|VICTORY_VR*|XRT_*|OXR_*) setdef "$k=${!k}";; esac
done < <(env)
envs+=(LARP_GAME_DIR="$(win "$GAME_DIR")" LARP_CACHE_DIR="$(win "$DATA/cache")"
       LARP_DATA_DIR="$(win "$DATA/saves")"
       STEAM_COMPAT_DATA_PATH="$DATA/prefix" STEAM_COMPAT_CLIENT_INSTALL_PATH="$DATA/steam-stub"
       SteamAppId=0 SteamGameId=0 WINEDEBUG="${WINEDEBUG:--all}"
       WINEDLLOVERRIDES="mmdevapi=b;d3d12,d3d12core=n;d3dcompiler_47,dxil=n,b;winemenubuilder.exe=d"
       VKD3D_SHADER_CACHE_PATH="$DATA/vkd3d-cache" MESA_SHADER_CACHE_DIR="$DATA/mesa-cache"
       MESA_SHADER_CACHE_MAX_SIZE=16G PROTON_ENABLE_WAYLAND=1)
sandbox_args || exit 1
for kv in "${envs[@]}"; do SANDBOX+=(--setenv "${kv%%=*}" "${kv#*=}"); done
# larp's intermittent start failures are relaunched automatically, at most twice in all (NORETRY=1: never):
# - a crash in the first 90 s (larp's start crash, a few % of launches; not VR code);
# - the start hang: the game logic runs (larp-hle's "local player unarmed state ... Some(" line) but the picture stays
#   on the loading screen (under HANG_DRAWS=100 draws a frame) 30 s later. Watched only in a run's first 180 s.
mkdir -p "$DATA/logs"
# Your saves live inside this checkout (vr-mod/data/larp/saves, ignored by git): deleting or re-cloning the folder, or
# `git clean -x`, deletes them. Before every start, copy them OUTSIDE the checkout (SAVE_BACKUP=0: never; the newest
# SAVE_BACKUP_KEEP=20 copies are kept; SAVE_BACKUP_DIR= another place). vr-mod/README.md "Your saves".
SAVES="$DATA/saves/7952987A/saves"
if [ "${SAVE_BACKUP:-1}" = 1 ] && [ -d "$SAVES" ] && [ -n "$(ls -A "$SAVES" 2>/dev/null)" ]; then
  BACKUPS="${SAVE_BACKUP_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/larp-roomscale-vr/save-backups}"
  b="$BACKUPS/saves-$(date +%Y%m%d-%H%M%S)"
  if mkdir -p "$BACKUPS" && cp -a "$SAVES" "$b.tmp" && mv "$b.tmp" "$b"; then
    echo "saves backed up: $b"
    ls -1d "$BACKUPS"/saves-2* 2>/dev/null | head -n -"${SAVE_BACKUP_KEEP:-20}" | while IFS= read -r old; do rm -rf -- "$old"; done
  else
    echo "WARNING: could not back up your saves to $BACKUPS (SAVE_BACKUP_DIR= another place, SAVE_BACKUP=0 to skip)" >&2
    rm -rf -- "$b.tmp"
  fi
fi
for try in 0 1 2; do
  stamp=$(date +%Y%m%d-%H%M%S)
  log="$DATA/logs/play-$stamp.txt"
  ln -sfn "play-$stamp.txt" "$DATA/logs/latest.txt"
  echo "log: $log"
  run=("${SANDBOX[@]}" /usr/bin/python3 "$PROTON_DIR/proton" runinprefix
       cmd /c "$(win "$DATA/bin/larp.exe") run $(win "$GAME_DIR/game_scarlett_master.exe") --execute --console ${CONSOLE:-series-s} $* > $(win "$log") 2>&1")
  [ -n "${SECS:-}" ] && run=(timeout --kill-after=10 "$SECS" "${run[@]}")
  t0=$SECONDS
  "${run[@]}" &
  pid=$!
  trap 'kill "$pid" 2>/dev/null' INT TERM HUP
  hung=0 ws=""
  if [ "${NORETRY:-0}" != 1 ] && [ $try -lt 2 ]; then
    while kill -0 "$pid" 2>/dev/null && [ $((SECONDS - t0)) -lt 180 ]; do
      sleep 2
      wl=$(grep -an "local player unarmed state changed.*Some(" "$log" 2>/dev/null | head -1 | cut -d: -f1)
      [ -z "$wl" ] && continue
      ws="${ws:-$SECONDS}"
      [ $((SECONDS - ws)) -lt 30 ] && continue
      d=$(tail -n +"$wl" "$log" | grep -ao "[0-9]* draws/frame" | tail -1 | cut -d' ' -f1)
      if [ -n "$d" ] && [ "$d" -lt "${HANG_DRAWS:-100}" ]; then
        hung=1
        echo "larp's start hang (the world runs, the picture still the loading screen: $d draws/frame): starting again" | tee -a "$log"
        kill "$pid" 2>/dev/null
      fi
      break
    done
  fi
  wait "$pid"
  rc=$?
  trap - INT TERM HUP
  echo "exit $rc" >> "$log"
  if [ "${NORETRY:-0}" != 1 ] && [ $try -lt 2 ]; then
    if [ $hung = 1 ]; then sleep 3; continue; fi
    if [ $((SECONDS - t0)) -lt 90 ] && grep -aq "larp: unhandled exception" "$log"; then
      echo "larp crashed in its first 90 s ($(grep -ao 'unhandled exception [^ ]* at [^ ]*' "$log" | head -1)): starting again" | tee -a "$log"
      sleep 2
      continue
    fi
  fi
  break
done
exit $rc
