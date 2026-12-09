#!/usr/bin/env bash
# Checks YOUR copy of the game's executable against what the VR mod expects, and writes the offsets file larp reads.
# Nothing is downloaded, nothing in your game folder is changed, and no game data leaves your machine.
#   tools/verify-exe.sh                       uses $GAME_DIR/game_scarlett_master.exe (default vr-mod/game/...)
#   tools/verify-exe.sh /path/to/game_scarlett_master.exe
# What it does: tools/sigscan.py finds each address the mod hooks or reads (26 of them) in your exe's code by a short
# byte pattern, requires exactly one match each, and compares with the addresses built into the mod. On success it
# writes data/larp/cache/title-offsets.txt (addresses + your exe's BLAKE3); tools/run.sh passes it to larp, which uses
# it only if the BLAKE3 is the running exe's. Needs python3 and b3sum (Arch/CachyOS: pacman -S b3sum).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
EXE="${1:-${GAME_DIR:-$ROOT/game}/game_scarlett_master.exe}"
[ -f "$EXE" ] || { echo "no exe at $EXE (set GAME_DIR, link your game folder to vr-mod/game, or pass the path)" >&2; exit 1; }
command -v b3sum >/dev/null || echo "note: b3sum not installed: the check still runs, but larp will ignore the offsets file" >&2
mkdir -p "$ROOT/data/larp/cache"
if python3 -I "$ROOT/tools/sigscan.py" "$EXE" --out "$ROOT/data/larp/cache/title-offsets.txt"; then
  echo "OK: your exe matches the build the VR mod supports (1.0.2.1)."
else
  echo "Your exe does NOT match the supported build (see the lines above). larp itself refuses builds it does not know;" >&2
  echo "the VR mod's addresses would need new patterns for it (vr-mod/README.md \"Other builds\")." >&2
  exit 1
fi
