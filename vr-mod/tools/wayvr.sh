#!/usr/bin/env bash
# Runs WayVR (deps/wayvr, tools/build-wayvr.sh) as an OpenXR overlay on our Monado (tools/monado.sh must be
# running; tools/vr.sh starts both), in its own bwrap sandbox: no network namespace (its dashboard would
# otherwise fetch Steam store data, cover art, skymaps, models), own HOME (data/wayvr-home, not $HOME).
# It gets only what a desktop overlay needs:
#   - Wayland socket (its windows), PipeWire socket (screen frames), Monado's socket + read-only install,
#   - the session bus THROUGH xdg-dbus-proxy filtered to org.freedesktop.portal.Desktop (KDE's screen-cast
#     dialog), nothing else on the bus,
#   - /dev/dri, and /dev/uinput (it types/clicks into the desktop: that is what it is for).
# Apps started from WayVR's dashboard run inside this sandbox too (no network, no $HOME).
#   tools/wayvr.sh            (WAYVR_ARGS="--show" etc. pass extra flags)
# Log: data/logs/wayvr.txt ; its config lives in data/wayvr-home/.config/wayvr and data/wayvr-home/.wayvr
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WAYVR="$(readlink -f "${WAYVR_DIR:-$ROOT/deps/wayvr}")"
MONADO="$(readlink -f "${MONADO_DIR:-$ROOT/deps/monado}")"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
SOCK="$RUNTIME_DIR/victory-xr/monado_comp_ipc"
WV_RUN="$RUNTIME_DIR/victory-wayvr"   # its runtime dir: the filtered bus socket + what it creates itself
HOME_DIR="$ROOT/data/wayvr-home"
[ -x "$WAYVR/bin/wayvr" ] || { echo "no $WAYVR/bin/wayvr (build: tools/build-wayvr.sh)" >&2; exit 1; }
[ -n "${WAYLAND_DISPLAY:-}" ] || { echo "needs a Wayland session" >&2; exit 1; }
[ -S "$SOCK" ] || { echo "monado-service is not running (no $SOCK; start tools/monado.sh or tools/vr.sh)" >&2; exit 1; }
[ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] || { echo "no session bus (needed for the screen-cast portal)" >&2; exit 1; }
pgrep -x wayvr >/dev/null && { echo "wayvr is already running" >&2; exit 1; }
mkdir -p "$HOME_DIR/.config/wayvr" "$ROOT/data/logs" "$WV_RUN"; chmod 700 "$WV_RUN"   # .config/wayvr: it saves the screen-share token there (else KDE asks every start)
# Leftovers of the last run. Must go: in its PID namespace WayVR always gets the same small PID, so a
# stale wayvr.pid always looks alive to its own single-instance check.
rm -f "$WV_RUN"/{bus,wayvr.pid,wayvr.disp} "$WV_RUN"/wayland-*

# Filtered session bus: only the desktop portal (ScreenCast; its Request/Session objects live on it).
xdg-dbus-proxy "$DBUS_SESSION_BUS_ADDRESS" "$WV_RUN/bus" --filter --talk=org.freedesktop.portal.Desktop &
PROXY=$!
trap 'kill $PROXY 2>/dev/null || true' EXIT
for _ in $(seq 50); do [ -S "$WV_RUN/bus" ] && break; sleep 0.1; done
[ -S "$WV_RUN/bus" ] || { echo "xdg-dbus-proxy did not start" >&2; exit 1; }

args=(bwrap --clearenv --die-with-parent --new-session --unshare-all --hostname wayvr
  --ro-bind /usr /usr
  --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 --symlink usr/bin /sbin
  --ro-bind /etc /etc --ro-bind /sys /sys --proc /proc --dev /dev
  --dev-bind /dev/dri /dev/dri --dev-bind-try /dev/uinput /dev/uinput --ro-bind-try /run/udev /run/udev
  --ro-bind-try /var/cache/fontconfig /var/cache/fontconfig
  --tmpfs /tmp --tmpfs /run --tmpfs /home
  --ro-bind "$WAYVR" "$WAYVR" --ro-bind "$MONADO" "$MONADO"
  --bind "$HOME_DIR" "$HOME_DIR"
  --perms 0700 --dir "$RUNTIME_DIR"
  --bind "$WV_RUN" "$WV_RUN"
  --ro-bind "$RUNTIME_DIR/$WAYLAND_DISPLAY" "$WV_RUN/$WAYLAND_DISPLAY"
  --ro-bind "$RUNTIME_DIR/pipewire-0" "$WV_RUN/pipewire-0"
  --ro-bind "$SOCK" "$WV_RUN/monado_comp_ipc"
  --setenv XDG_RUNTIME_DIR "$WV_RUN" --setenv WAYLAND_DISPLAY "$WAYLAND_DISPLAY"
  --setenv DBUS_SESSION_BUS_ADDRESS "unix:path=$WV_RUN/bus"
  --setenv XR_RUNTIME_JSON "$MONADO/share/openxr/1/openxr_monado.json"
  --setenv HOME "$HOME_DIR" --setenv PATH /usr/bin
  --setenv XDG_SESSION_TYPE wayland --setenv XDG_CURRENT_DESKTOP "${XDG_CURRENT_DESKTOP:-KDE}"
  --setenv LANG "${LANG:-C.UTF-8}" --setenv RUST_LOG "${RUST_LOG:-info}"
  --chdir "$HOME_DIR")
echo "wayvr: log $ROOT/data/logs/wayvr.txt"
# No `exec`: the trap must stop the proxy when WayVR ends.
"${args[@]}" "$WAYVR/bin/wayvr" --openxr --wait ${WAYVR_ARGS:-} 2>&1 | tee "$ROOT/data/logs/wayvr.txt"
