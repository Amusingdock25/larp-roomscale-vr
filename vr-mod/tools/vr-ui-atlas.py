#!/usr/bin/env python3
# the VR interface's font atlas. Bakes Noto Sans (regular and bold) at the exact pixel sizes the
# interface draws (no resampling at run time: crisp in the headset after the mip chain) into one 8-bit coverage
# atlas, plus a glyph table. larp's `vr/ui.rs` includes the output (`vr/ui_font.bin`):
#
#   python3 tools/vr-ui-atlas.py [LARP_SRC_DIR]     (default: $LARP_SRC or the repository root)
#
# Format (little-endian): b"VUI1", u32 atlas w, u32 atlas h; u32 styles, per style: f32 size, u32 ox (glyph origin
# x inside its cell), u32 oy (baseline y inside its cell), f32 line height; u32 glyphs, per glyph: u32 style,
# u32 codepoint, u16 x, u16 y, u16 w, u16 h (cell in the atlas), f32 advance (px); then the atlas (w*h bytes).
import os
import struct
import sys
from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("LARP_SRC", os.path.dirname(ROOT))
OUT = os.path.join(SRC, "crates/larp-gpu/src/vr/ui_font.bin")
FONTS = "/usr/share/fonts/noto"
REG = os.path.join(FONTS, "NotoSans-Regular.ttf")
BOLD = os.path.join(FONTS, "NotoSans-Bold.ttf")

# (name, font, pixel size). The interface's styles, by index (the Rust side names them the same way).
STYLES = [
    ("body", REG, 30),
    ("small", REG, 24),
    ("heading", BOLD, 36),
    ("title", BOLD, 50),
]
# Printable ASCII plus the few symbols the interface uses (Noto Sans has all of these).
CHARS = [chr(c) for c in range(0x20, 0x7F)] + ["°", "·", "–", "—", "’", "‘", "“", "”", "‹", "›",
                                              "→", "←", "↑", "↓", "•", "…", "×", "é"]
PAD = 4
ATLAS_W = 1024


def main():
    cells = []
    for si, (name, path, size) in enumerate(STYLES):
        font = ImageFont.truetype(path, size)
        asc, desc = font.getmetrics()
        for ch in CHARS:
            adv = font.getlength(ch)
            w = int(adv + 0.999) + 2 * PAD
            h = asc + desc + 2 * PAD
            cells.append((si, ord(ch), ch, w, h, adv, font, asc))
    # Row packing.
    pos = []
    x = y = row_h = 0
    for c in cells:
        w, h = c[3], c[4]
        if x + w > ATLAS_W:
            x, y, row_h = 0, y + row_h, 0
        pos.append((x, y))
        x += w
        row_h = max(row_h, h)
    atlas_h = y + row_h
    atlas = Image.new("L", (ATLAS_W, atlas_h), 0)
    draw_cache = {}
    for (si, cp, ch, w, h, adv, font, asc), (x0, y0) in zip(cells, pos):
        cell = Image.new("L", (w, h), 0)
        ImageDraw.Draw(cell).text((PAD, PAD + asc), ch, font=font, fill=255, anchor="ls")
        atlas.paste(cell, (x0, y0))
    out = bytearray(b"VUI1")
    out += struct.pack("<II", ATLAS_W, atlas_h)
    out += struct.pack("<I", len(STYLES))
    for name, path, size in STYLES:
        font = ImageFont.truetype(path, size)
        asc, desc = font.getmetrics()
        out += struct.pack("<fIIf", float(size), PAD, PAD + asc, float(asc + desc))
    out += struct.pack("<I", len(cells))
    for (si, cp, ch, w, h, adv, font, asc), (x0, y0) in zip(cells, pos):
        out += struct.pack("<IIHHHHf", si, cp, x0, y0, w, h, float(adv))
    out += atlas.tobytes()
    with open(OUT, "wb") as f:
        f.write(out)
    print(f"wrote {OUT}: {len(cells)} glyphs, atlas {ATLAS_W}x{atlas_h}, {len(out)} bytes")


if __name__ == "__main__":
    main()
