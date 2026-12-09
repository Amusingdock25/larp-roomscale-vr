#!/usr/bin/env bash
# Builds WayVR (desktop overlay for VR; formerly wlx-overlay-s, dashboard built in) from source (no AUR)
# into deps/wayvr/bin/wayvr. Source: deps/src/wayvr, git clone at a fixed tag (review before bumping).
# The clone and `cargo fetch` are the only network steps; the build runs with
# no network (unshare -rn, cargo --offline). Features: openxr (Monado) + wayland (PipeWire capture on KDE)
# only: no OpenVR, X11, Whisper (speech) or OSC.
#   tools/build-wayvr.sh
# System packages used (official repos): base-devel cmake libxkbcommon fontconfig dbus alsa-lib dav1d
# pipewire clang openxr; Rust via rustup (the release needs rustc >= 1.95; system rust is older).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEPS="$(readlink -f "$ROOT/deps")"
WAYVR_TAG="${WAYVR_TAG:-v26.12.0}" TOOLCHAIN="${TOOLCHAIN:-1.98.1}"
export CARGO_HOME="$DEPS/cargo-home" CARGO_TARGET_DIR="$DEPS/build/wayvr"
mkdir -p "$DEPS/src" "$DEPS/wayvr/bin"
[ -d "$DEPS/src/wayvr" ] || git clone -q --depth 1 --branch "$WAYVR_TAG" https://github.com/wayvr-org/wayvr.git "$DEPS/src/wayvr"
echo "wayvr $(git -C "$DEPS/src/wayvr" rev-parse HEAD) ($WAYVR_TAG), rust $TOOLCHAIN"
cd "$DEPS/src/wayvr"
rustup run "$TOOLCHAIN" cargo fetch --locked -q
unshare -rn env RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" rustup run "$TOOLCHAIN" cargo build --release --offline --locked \
  -p wayvr --no-default-features --features openxr,wayland 2>&1 | grep -E '^(error|warning: unused)|Finished' || true
install -m755 "$CARGO_TARGET_DIR/release/wayvr" "$DEPS/wayvr/bin/wayvr"
echo "installed: $DEPS/wayvr/bin/wayvr; run tools/vr.sh"
