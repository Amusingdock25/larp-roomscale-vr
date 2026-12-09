# shellcheck shell=bash
# Shared bubblewrap sandbox for running the game (sourced by run.sh and
# sandbox-selftest.sh). See vr-mod/README.md "Sandbox".
#
# What the sandboxed process gets:
#   * NO network: its own empty network namespace (only a loopback device,
#     not connected to the host's). No /run/dbus, no systemd-resolved/nscd
#     sockets, no Steam IPC, no X11 socket: nothing that could proxy traffic.
#   * Read-only: /usr, /etc, /sys, the game dump, the Proton build, the staged
#     larp.exe.
#   * Read-write: only data/ subfolders (prefix, caches, saves, logs, home).
#   * Devices: GPU (/dev/dri), /dev/ntsync, controllers (/dev/input; hidraw
#     only with SANDBOX_HIDRAW=1).
#   * Display: the Wayland socket only (Wine's Wayland driver). Audio: PipeWire
#     and its PulseAudio socket.
# Overhead: namespaces only; no syscall filtering or emulation, so no measurable
# performance cost.

ROOT="${ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)}"
GAME_DIR="$(readlink -f "${GAME_DIR:-$ROOT/game}")"   # your own game folder (or a link to it at vr-mod/game)
DATA="${DATA:-$ROOT/data}"
PROTON_DIR="$(readlink -f "${PROTON_DIR:-$ROOT/deps/proton-cachyos-victory}")"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

sandbox_dirs() {
  mkdir -p "$DATA"/{prefix,cache,saves,logs,home,bin,mesa-cache,vkd3d-cache,steam-stub}
}

# Fills the array SANDBOX with the bwrap command line (without the program).
sandbox_args() {
  SANDBOX=(bwrap
    --clearenv                          # first: later --setenv calls survive it
    --die-with-parent --new-session
    --unshare-all                       # user, ipc, pid, net, uts, cgroup
    --hostname victory
    --ro-bind /usr /usr
    --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 --symlink usr/bin /sbin
    --ro-bind /etc /etc
    --ro-bind /sys /sys
    --proc /proc
    --dev /dev
    --dev-bind /dev/dri /dev/dri
    --dev-bind-try /dev/ntsync /dev/ntsync
    --dev-bind-try /dev/input /dev/input
    --ro-bind-try /run/udev /run/udev
    --tmpfs /tmp
    --tmpfs /run
    --perms 0700 --dir "$RUNTIME_DIR"
    --setenv XDG_RUNTIME_DIR "$RUNTIME_DIR"
    --tmpfs /home
    --ro-bind "$GAME_DIR" "$GAME_DIR"
    --ro-bind "$PROTON_DIR" "$PROTON_DIR"
    --ro-bind "$DATA/bin" "$DATA/bin"
  )
  local d
  for d in prefix cache saves logs home mesa-cache vkd3d-cache steam-stub; do
    SANDBOX+=(--bind "$DATA/$d" "$DATA/$d")
  done
  if [ "${SANDBOX_HIDRAW:-0}" = 1 ]; then
    for d in /dev/hidraw*; do [ -e "$d" ] && SANDBOX+=(--dev-bind "$d" "$d"); done
  fi
  # VR (SANDBOX_XR=1): our Monado build (deps/monado, read-only: the OpenXR client library and
  # its manifest) and the IPC socket of monado-service running on the host (tools/monado.sh).
  # A unix socket to one local daemon: the network namespace stays empty.
  if [ "${SANDBOX_XR:-0}" = 1 ]; then
    local xr_dir sock="$RUNTIME_DIR/victory-xr/monado_comp_ipc"
    xr_dir="$(readlink -f "${MONADO_DIR:-$ROOT/deps/monado}")"
    [ -f "$xr_dir/share/openxr/1/openxr_monado.json" ] || { echo "SANDBOX_XR=1: no Monado in $xr_dir (tools/build-monado.sh)" >&2; return 1; }
    [ -S "$sock" ] || { echo "SANDBOX_XR=1: monado-service is not running (no $sock; start tools/vr.sh)" >&2; return 1; }
    SANDBOX+=(--ro-bind "$xr_dir" "$xr_dir" --ro-bind "$sock" "$RUNTIME_DIR/monado_comp_ipc"
              --setenv XR_RUNTIME_JSON "$xr_dir/share/openxr/1/openxr_monado.json")
  fi
  # Display: Wayland only. (An X11 socket would let the game read keystrokes
  # of, and type into, every other X11 window: that is a sandbox escape.)
  if [ -n "${WAYLAND_DISPLAY:-}" ] && [ -S "$RUNTIME_DIR/$WAYLAND_DISPLAY" ]; then
    SANDBOX+=(--ro-bind "$RUNTIME_DIR/$WAYLAND_DISPLAY" "$RUNTIME_DIR/$WAYLAND_DISPLAY"
              --setenv WAYLAND_DISPLAY "$WAYLAND_DISPLAY")
  fi
  # Audio.
  [ -S "$RUNTIME_DIR/pipewire-0" ] && SANDBOX+=(--ro-bind "$RUNTIME_DIR/pipewire-0" "$RUNTIME_DIR/pipewire-0")
  [ -S "$RUNTIME_DIR/pulse/native" ] && SANDBOX+=(--ro-bind "$RUNTIME_DIR/pulse/native" "$RUNTIME_DIR/pulse/native")
  SANDBOX+=(
    --setenv HOME "$DATA/home"
    --setenv PATH /usr/bin
    --setenv LANG "${LANG:-C.UTF-8}"
    --setenv TERM "${TERM:-xterm}"
    --chdir "$DATA/home")
}
