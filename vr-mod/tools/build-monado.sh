#!/usr/bin/env bash
# Builds the OpenXR runtime Monado from source (no AUR) into deps/monado, plus wayland-protocols
# (XML only; Monado's Wayland window needs it and CachyOS does not install it by default) into
# deps/wayland-protocols. Sources: deps/src (git clone at a fixed tag; review before bumping).
# The clone is the only network step; configure/build/install run with no network (unshare -rn).
#   tools/build-monado.sh
# System packages used (all official repos, already present here): cmake ninja meson eigen3
# vulkan-headers glslang shaderc libdrm wayland libbsd hidapi libusb sdl2 openxr python-mako.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEPS="$(readlink -f "$ROOT/deps")"
MONADO_TAG="${MONADO_TAG:-v25.1.0}" WLP_TAG="${WLP_TAG:-1.50}"
mkdir -p "$DEPS/src" "$DEPS/build"
[ -d "$DEPS/src/monado" ] || git clone -q --depth 1 --branch "$MONADO_TAG" https://gitlab.freedesktop.org/monado/monado.git "$DEPS/src/monado"
[ -d "$DEPS/src/wayland-protocols" ] || git clone -q --depth 1 --branch "$WLP_TAG" https://gitlab.freedesktop.org/wayland/wayland-protocols.git "$DEPS/src/wayland-protocols"
echo "monado $(git -C "$DEPS/src/monado" rev-parse HEAD) ($MONADO_TAG)"
# Upstream fix on top of the tag (SteamVR >= 2.18.2's Lighthouse driver crashes Monado 25.1 in Init:
# upstream cfa6078 "d/steamvr_lh: expose IVRDriverInput_005"; SteamVR >= 2.16.1 calls a 35th IVRServer method:
# upstream 4156456 "Update for SteamVR 2.16.1"; headset (compute compositor) drew cylinder layers, e.g. WayVR's
# curved screens, (w/h)^2 too tall: upstream 69834fe "c/cylinder: Fix aspectRatio"). Applied once; skipped if already in.
for p in "$ROOT"/tools/patches/monado-*.patch; do
  git -C "$DEPS/src/monado" apply --reverse --check "$p" 2>/dev/null || git -C "$DEPS/src/monado" apply "$p"
done

[ -f "$DEPS/build/wayland-protocols/build.ninja" ] || unshare -rn meson setup "$DEPS/build/wayland-protocols" "$DEPS/src/wayland-protocols" \
  --prefix="$DEPS/wayland-protocols" -Dtests=false
unshare -rn meson install -C "$DEPS/build/wayland-protocols" >/dev/null

PKG_CONFIG_PATH="$DEPS/wayland-protocols/share/pkgconfig" unshare -rn cmake -S "$DEPS/src/monado" -B "$DEPS/build/monado" -G Ninja \
  -DCMAKE_BUILD_TYPE=RelWithDebInfo -DCMAKE_INSTALL_PREFIX="$DEPS/monado" \
  -DXRT_FEATURE_SERVICE=ON -DBUILD_TESTING=OFF -DBUILD_DOC=OFF >/dev/null
grep -E '^XRT_(HAVE_WAYLAND|FEATURE_SERVICE|BUILD_DRIVER_SIMULATED):' "$DEPS/build/monado/CMakeCache.txt"
unshare -rn ninja -C "$DEPS/build/monado" -j"$(nproc)" | tail -1
unshare -rn ninja -C "$DEPS/build/monado" install >/dev/null
echo "installed: $DEPS/monado (manifest share/openxr/1/openxr_monado.json); run tools/monado.sh"
