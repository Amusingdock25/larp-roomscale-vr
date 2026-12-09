#!/usr/bin/env bash
# (Re)creates vr-mod/deps/proton-cachyos-victory: a copy of the system's
# proton-cachyos-native (CachyOS package; PROTON_SRC= for another path) with
#   1. our wineserver (wine-cachyos at the exact commit of that Proton, plus
#      tools/patches/wineserver-view-tree.patch; built by
#      tools/build-wineserver.sh)  -- the big Proton-side speed-up;
#   2. two edits to the `proton` script:
#      a. `runinprefix` also sets up/updates the prefix (stock only does that
#         for `run`), so we never go through Proton's steam.exe stub, which
#         asserts ("steamclient_main.c:375 !status") without a Steam client;
#      b. no forced "fsr4" compat flag: stock proton-cachyos downloads FSR4
#         DLLs from the internet on every start (blocked by the sandbox anyway,
#         but we do not want the attempt).
# Run again after a proton-cachyos package update (then rebuild the wineserver:
# the server protocol must match the new Wine).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SRC="${PROTON_SRC:-/usr/share/steam/compatibilitytools.d/proton-cachyos-native}"
DST="$ROOT/deps/proton-cachyos-victory"
SERVER="$ROOT/deps/build/wineserver/server/wineserver"
[ -x "$SERVER" ] || { echo "build the wineserver first: tools/build-wineserver.sh" >&2; exit 1; }
want=$(cut -d' ' -f2 "$SRC/version")
built=$(cat "$ROOT/deps/build/wineserver/.proton-version" 2>/dev/null || echo unknown)
[ "$want" = "$built" ] || { echo "wineserver was built for '$built', Proton is '$want': rebuild it" >&2; exit 1; }
rm -rf "$DST.new"
cp -a --reflink=auto "$SRC" "$DST.new"
cp "$DST.new/files/bin/wineserver" "$DST.new/files/bin/wineserver.stock"
strip -o "$DST.new/files/bin/wineserver" "$SERVER"
python3 -I - "$DST.new/proton" <<'EOF'
import sys
p = sys.argv[1]; s = open(p).read()
a = 'g_session.init_session(sys.argv[1] != "runinprefix")'
b = '    g_session.compat_config.add("fsr4")\n'
assert a in s and b in s, "proton script changed upstream: review tools/setup-proton.sh"
s = s.replace(a, 'g_session.init_session(True)  # victory: set up the prefix for runinprefix too')
s = s.replace(b, '    # victory: no forced fsr4 (it downloads DLLs)\n')
open(p, "w").write(s)
EOF
rm -rf "$DST" && mv "$DST.new" "$DST"
echo "ready: $DST ($want, patched wineserver)"
