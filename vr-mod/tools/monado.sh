#!/usr/bin/env bash
# Runs our source-built Monado (vr-mod/deps/monado, tools/build-monado.sh) as the OpenXR runtime
# service, itself inside a no-network bubblewrap sandbox. The game sandbox
# (SANDBOX_XR=1 / VR=1 tools/run.sh) gets only its socket and the read-only install.
#
#   tools/monado.sh                 simulated HMD (no headset needed), window on Wayland
#   HEADSET=1 tools/monado.sh       real headset: also passes /dev/hidraw* and /dev/bus/usb; display in
#                                   direct mode (KWin leases the headset's output; no desktop window)
#     LH=steamvr (default if SteamVR is installed): Lighthouse tracking by SteamVR's own driver
#       (Valve Index/Vive, like Envision's "SteamVR" setting): SteamVR read-only, the Lighthouse
#       calibration folder (Steam/config/lighthouse) writable, chaperone + steamvr.vrsettings read-only;
#       no other Steam file. STEAMVR_PATH=<dir> if SteamVR is elsewhere.
#     LH=survive (libsurvive, open source, 6DoF; own calibration in data/monado-home) / LH=vive (3DoF)
#   SIMULATED_LEFT=wmr SIMULATED_RIGHT=wmr tools/monado.sh   simulated controllers too (inputs stay 0)
# Stop with Ctrl+C; started in the background it ignores SIGTERM/SIGINT: pkill -KILL -x monado-service.
# Log: data/logs/monado.txt
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MONADO="$(readlink -f "${MONADO_DIR:-$ROOT/deps/monado}")"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
XR_RUN="$RUNTIME_DIR/victory-xr"   # Monado's own runtime dir: its socket appears here
[ -x "$MONADO/bin/monado-service" ] || { echo "no $MONADO/bin/monado-service (build: tools/build-monado.sh)" >&2; exit 1; }
[ -n "${WAYLAND_DISPLAY:-}" ] || { echo "needs a Wayland session" >&2; exit 1; }
pgrep -x monado-service >/dev/null && { echo "monado-service is already running" >&2; exit 1; }
mkdir -p "$ROOT/data/monado-home" "$ROOT/data/logs" "$XR_RUN"; chmod 700 "$XR_RUN"
rm -f "$XR_RUN/monado_comp_ipc" "$XR_RUN/monado_comp_ipc.lock"   # stale after a crash

args=(bwrap --clearenv --die-with-parent --new-session --unshare-all --hostname monado
  --ro-bind /usr /usr
  --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 --symlink usr/bin /sbin
  --ro-bind /etc /etc --ro-bind /sys /sys --proc /proc --dev /dev
  --dev-bind /dev/dri /dev/dri --ro-bind-try /run/udev /run/udev
  --tmpfs /tmp --tmpfs /run --tmpfs /home
  --ro-bind "$MONADO" "$MONADO"
  --bind "$ROOT/data/monado-home" "$ROOT/data/monado-home"
  # Its own runtime dir (read-write, empty but for the socket it creates) plus the Wayland
  # socket; not the user's runtime dir (no session bus).
  --perms 0700 --dir "$RUNTIME_DIR"
  --bind "$XR_RUN" "$XR_RUN"
  --ro-bind "$RUNTIME_DIR/$WAYLAND_DISPLAY" "$XR_RUN/$WAYLAND_DISPLAY"
  --setenv XDG_RUNTIME_DIR "$XR_RUN" --setenv WAYLAND_DISPLAY "$WAYLAND_DISPLAY"
  --setenv HOME "$ROOT/data/monado-home" --setenv PATH /usr/bin
  --setenv XRT_LOG "${XRT_LOG:-info}"
  --chdir "$ROOT/data/monado-home")
if [ "${HEADSET:-0}" = 1 ]; then
  args+=(--dev-bind-try /dev/bus/usb /dev/bus/usb --dev-bind-try /dev/input /dev/input)
  for d in /dev/hidraw*; do [ -e "$d" ] && args+=(--dev-bind "$d" "$d"); done
  STEAM_ROOT="$(readlink -f "$HOME/.steam/root" 2>/dev/null || true)"
  SVR="${STEAMVR_PATH:-$STEAM_ROOT/steamapps/common/SteamVR}"
  LH="${LH:-$([ -f "$SVR/drivers/lighthouse/bin/linux64/driver_lighthouse.so" ] && echo steamvr || echo survive)}"
  if [ "$LH" != steamvr ]; then args+=(--setenv LH_DRIVER "$LH"); fi
  if [ "$LH" = steamvr ]; then
    args+=(--setenv STEAMVR_LH_ENABLE true)   # Monado 25.1: the steamvr builder (LH_DRIVER=steamvr is refused)
    [ -f "$SVR/drivers/lighthouse/bin/linux64/driver_lighthouse.so" ] || { echo "LH=steamvr: no SteamVR at $SVR (STEAMVR_PATH=)" >&2; exit 1; }
    # The driver finds Steam's config at $HOME/.steam/root/config (HOME = data/monado-home here).
    SR="$ROOT/data/monado-home/.steam/root"
    mkdir -p "$SR/config/lighthouse"
    args+=(--ro-bind "$SVR" "$SVR" --setenv STEAMVR_PATH "$SVR"
      --bind "$STEAM_ROOT/config/lighthouse" "$SR/config/lighthouse"
      --ro-bind-try "$STEAM_ROOT/config/chaperone_info.vrchap" "$SR/config/chaperone_info.vrchap"
      --ro-bind-try "$STEAM_ROOT/config/steamvr.vrsettings" "$SR/config/steamvr.vrsettings")
  fi
  # Display mode: Monado picks the highest refresh (Index: 144 Hz). Another: XRT_COMPOSITOR_DESIRED_MODE=<n>
  # (Index: 0 = 90 Hz, 1 = 144, 2 = 120, 3 = 80; list: XRT_COMPOSITOR_PRINT_MODES=1, data/logs/monado.txt).
  # A headset blinking on/off was the Index's power connection, not the mode.
  echo "headset: Lighthouse driver $LH, display mode ${XRT_COMPOSITOR_DESIRED_MODE:-auto}"
else
  args+=(--setenv SIMULATED_ENABLE 1 --setenv XRT_COMPOSITOR_FORCE_WAYLAND 1)
fi
# Not started from a terminal (e.g. in the background): do not watch stdin (Enter = quit).
[ -t 0 ] || args+=(--setenv XRT_NO_STDIN 1)
# Our own debugging switches pass through (e.g. XRT_COMPOSITOR_*, SIMULATED_*, QWERTY_*).
while IFS='=' read -r k _; do
  case "$k" in XRT_*|SIMULATED_*|QWERTY_*|OXR_*|IPC_*|U_*|LH_*|LIGHTHOUSE_*|STEAMVR_LH_*|SURVIVE_*) args+=(--setenv "$k" "${!k}");; esac
done < <(env)
echo "monado-service: socket $XR_RUN/monado_comp_ipc, log $ROOT/data/logs/monado.txt"
"${args[@]}" "$MONADO/bin/monado-service" 2>&1 | tee "$ROOT/data/logs/monado.txt"
