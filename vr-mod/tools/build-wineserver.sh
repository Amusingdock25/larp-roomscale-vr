#!/usr/bin/env bash
# Builds only `wineserver` from the exact Wine source of the installed
# proton-cachyos-native, with the view-tree patch (tools/patches/, from VIctory).
# Why: the title keeps tens of thousands of 64 KiB memory views; stock
# wineserver walks them all on every map/unmap (measured on an RX 7900 XT:
# 8.4 -> 17.6 fps with the patch). The server protocol must match the Proton
# exactly, hence the pinned source. Then run tools/setup-proton.sh.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PROTON_SRC="${PROTON_SRC:-/usr/share/steam/compatibilitytools.d/proton-cachyos-native}"
PROTON_VER=$(cut -d' ' -f2 "$PROTON_SRC/version") # e.g. cachyos-11.0-20261015-native
SRC="$ROOT/deps/src"; BUILD="$ROOT/deps/build/wineserver"
mkdir -p "$SRC" "$BUILD"
rm -rf "$SRC/proton-cachyos"
git clone --quiet --depth 1 --branch "$PROTON_VER" https://github.com/CachyOS/proton-cachyos.git "$SRC/proton-cachyos"
WINE_COMMIT=$(git -C "$SRC/proton-cachyos" ls-tree HEAD wine | awk '{print $3}')
echo "proton $PROTON_VER -> wine-cachyos $WINE_COMMIT"
rm -rf "$SRC/wine-cachyos"
git init --quiet "$SRC/wine-cachyos"
git -C "$SRC/wine-cachyos" fetch --quiet --depth 1 https://github.com/CachyOS/wine-cachyos.git "$WINE_COMMIT"
git -C "$SRC/wine-cachyos" checkout --quiet FETCH_HEAD
(cd "$SRC/wine-cachyos" && patch -p1 < "$ROOT/tools/patches/wineserver-view-tree.patch" && ./autogen.sh)
rm -rf "$BUILD" && mkdir -p "$BUILD"
cd "$BUILD"
"$SRC/wine-cachyos/configure" --enable-win64 --without-mingw --without-x --without-freetype \
  --without-wayland --without-vulkan --without-gstreamer --without-pulse --without-alsa --without-cups \
  --without-sane --without-gphoto --without-krb5 --without-netapi --without-opencl --without-pcap \
  --without-usb --without-v4l2 --without-dbus --without-gnutls --without-sdl --without-udev \
  --without-unwind --without-capi --without-oss --without-ffmpeg > configure.log 2>&1
grep -q 'HAVE_LINUX_NTSYNC_H 1' include/config.h || { echo "no linux/ntsync.h: the server would lack ntsync" >&2; exit 1; }
make -j"$(nproc)" server/wineserver > make.log 2>&1
echo "$PROTON_VER" > .proton-version
echo "built $BUILD/server/wineserver"
