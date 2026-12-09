#!/usr/bin/env python3
"""Find the title's VR code addresses in YOUR copy of the executable by byte pattern.

Stdlib only; run as:  python3 -I tools/sigscan.py [EXE] [--out OFFSETS.json] [--patterns FILE]

For every entry of tools/sigscan-patterns.json (26 entries, ~760 bytes of code in total, see the
note at the top of that file) it:
  1. finds the pattern in the .text section of the exe (``??`` = any byte: relocated displacements);
  2. requires exactly one match (a pattern that matches twice is an error, never a guess);
  3. converts the match to an RVA: "start" = the match is the target; "rip" = the match holds an
     instruction that reads the target through a RIP-relative displacement (target = match + ref_end
     + int32 at disp_at);
  4. compares the RVA with the value the code uses today (the "rva" field, build 1.0.2.1).

Exit status 0 only if every entry resolves to its expected RVA. With --out it writes the offsets file
that larp reads (LARP_TITLE_OFFSETS=<file>); larp uses the file only when its build hash matches.
The output (key=value lines) contains offsets and hashes only, never code bytes.
"""

import argparse
import hashlib
import json
import os
import re
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_PATTERNS = os.path.join(HERE, "sigscan-patterns.json")
IMAGE_BASE_EXPECTED = 0x140000000


def parse_pe(data):
    """Return (image_base, {section name: (rva, raw_offset, raw_size, virtual_size)})."""
    if data[:2] != b"MZ":
        raise SystemExit("not a PE file")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise SystemExit("bad PE signature")
    nsec = struct.unpack_from("<H", data, pe + 6)[0]
    optsz = struct.unpack_from("<H", data, pe + 20)[0]
    magic = struct.unpack_from("<H", data, pe + 24)[0]
    if magic != 0x20B:
        raise SystemExit("not a PE32+ (64-bit) image")
    image_base = struct.unpack_from("<Q", data, pe + 24 + 24)[0]
    secs = {}
    for i in range(nsec):
        o = pe + 24 + optsz + 40 * i
        name = data[o:o + 8].rstrip(b"\0").decode("ascii", "replace")
        vsz, va, rsz, raw = struct.unpack_from("<IIII", data, o + 8)
        secs[name] = (va, raw, rsz, vsz)
    return image_base, secs


def compile_pattern(pat):
    parts = []
    for tok in pat.split():
        if tok == "??":
            parts.append(b".")
        else:
            parts.append(re.escape(bytes([int(tok, 16)])))
    return re.compile(b"".join(parts), re.DOTALL)


def resolve(entry, data, text_raw, text_size, text_rva, match_start):
    """RVA of the target for one match in .text."""
    if entry["resolve"] == "start":
        return text_rva + match_start
    disp = struct.unpack_from("<i", data, text_raw + match_start + entry["disp_at"])[0]
    return text_rva + match_start + entry["ref_end"] + disp


def exe_blake3(path):
    """BLAKE3 of the exe via b3sum if it is installed (stdlib has no BLAKE3); '' otherwise."""
    import shutil
    import subprocess
    tool = shutil.which("b3sum")
    if not tool:
        return ""
    out = subprocess.run([tool, "--no-names", path], capture_output=True, text=True, check=False).stdout
    return out.split()[0] if out.split() else ""


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("exe", nargs="?", default=os.path.join(HERE, "..", "game", "game_scarlett_master.exe"))
    ap.add_argument("--patterns", default=DEFAULT_PATTERNS)
    ap.add_argument("--out", help="write the offsets file (JSON) here")
    args = ap.parse_args()

    with open(args.patterns, encoding="utf-8") as f:
        spec = json.load(f)
    with open(args.exe, "rb") as f:
        data = f.read()
    image_base, secs = parse_pe(data)
    if image_base != IMAGE_BASE_EXPECTED:
        print(f"warning: image base {image_base:#x} (the patterns were made for {IMAGE_BASE_EXPECTED:#x}; "
              "RVAs are still valid)", file=sys.stderr)
    text_rva, text_raw, text_size, text_vsz = secs[".text"]
    text = data[text_raw:text_raw + min(text_size, text_vsz)]

    ok_all = True
    found = {}
    for e in spec["entries"]:
        rx = compile_pattern(e["pattern"])
        matches = [m.start() for m in rx.finditer(text)]
        if len(matches) != 1:
            ok_all = False
            found[e["name"]] = {"status": "ambiguous" if matches else "missing", "matches": len(matches)}
            print(f"{e['name']:24} {found[e['name']]['status']} ({len(matches)} matches)")
            continue
        rva = resolve(e, data, text_raw, text_size, text_rva, matches[0])
        expected = int(e["rva"], 16)
        good = rva == expected
        ok_all &= good
        found[e["name"]] = {"rva": f"{rva:#x}", "status": "ok" if good else "mismatch",
                            "expected": e["rva"]}
        print(f"{e['name']:24} {rva:#010x} {'ok' if good else 'MISMATCH, expected ' + e['rva']}")

    exe_sha = hashlib.sha256(data).hexdigest()
    print(f"exe sha256 {exe_sha} ({len(data)} bytes); {'ALL OK' if ok_all else 'FAILED'}")
    if args.out and ok_all:
        blake3 = exe_blake3(args.exe)
        if not blake3:
            print("note: no b3sum on PATH: build_blake3 is empty and larp will ignore this file", file=sys.stderr)
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        with open(args.out, "w", encoding="utf-8") as f:
            f.write("# larp title offsets (tools/sigscan.py). larp reads it via LARP_TITLE_OFFSETS and uses it only\n")
            f.write("# when build_blake3 is the running exe's BLAKE3 (the same hash larp prints as `build`).\n")
            f.write(f"build_blake3={blake3}\n")
            f.write(f"exe_sha256={exe_sha}\n")
            f.write(f"exe_size={len(data)}\n")
            for name, v in found.items():
                f.write(f"{name}={v['rva']}\n")
        print(f"wrote {args.out}")
    return 0 if ok_all else 1


if __name__ == "__main__":
    sys.exit(main())
