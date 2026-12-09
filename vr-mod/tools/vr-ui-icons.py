#!/usr/bin/env python3
# the VR interface's controller diagrams. Draws a stylised Valve Index controller and a generic
# Touch-style controller (right-hand versions; the left-hand ones are mirrored) as two 8-bit coverage planes (fill and
# line) at the exact pixel size the Help page draws them (no resampling at run time), plus the anchor point of each
# control (where a callout's leader line ends). larp's `vr/ui_icons.bin` is the output:
#
#   python3 tools/vr-ui-icons.py [LARP_SRC_DIR]     (default: $LARP_SRC or the repository root)
#
# Format (little-endian): b"VUC1", u32 count; per icon: u32 id (0 index-right, 1 index-left, 2 touch-right, 3
# touch-left), u32 w, u32 h, u32 anchors; per anchor: 8 bytes name (ascii, NUL-padded), f32 x, f32 y (px in the icon);
# then the fill plane (w*h bytes) and the line plane (w*h bytes).
# The drawing is a diagram, not a product photo: its job is "which part is which", with the callouts beside it.
import os
import struct
import sys
from PIL import Image, ImageDraw

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("LARP_SRC", os.path.dirname(ROOT))
OUT = os.path.join(SRC, "crates/larp-gpu/src/vr/ui_icons.bin")

W, H = 300, 420
SS = 4  # supersampling for the anti-aliasing


def rrect(d, box, r, s):
    """A rounded rectangle (the supersampled canvas: coordinates are 1x and scaled by s)."""
    x0, y0, x1, y1 = box
    return [(x0 * s, y0 * s, x1 * s, y1 * s), r * s]


class Layers:
    def __init__(self):
        self.fill = Image.new("L", (W * SS, H * SS), 0)
        self.line = Image.new("L", (W * SS, H * SS), 0)
        self.fd = ImageDraw.Draw(self.fill)
        self.ld = ImageDraw.Draw(self.line)

    def rect(self, box, r, fill=True, stroke=3):
        (x0, y0, x1, y1), rr = rrect(None, box, r, SS)
        if fill:
            self.fd.rounded_rectangle((x0, y0, x1, y1), radius=rr, fill=255)
        self.ld.rounded_rectangle((x0, y0, x1, y1), radius=rr, outline=255, width=stroke * SS)

    def ellipse(self, cx, cy, rx, ry, fill=True, stroke=3, arc=None):
        box = ((cx - rx) * SS, (cy - ry) * SS, (cx + rx) * SS, (cy + ry) * SS)
        if fill:
            self.fd.ellipse(box, fill=255)
        if arc is None:
            self.ld.ellipse(box, outline=255, width=stroke * SS)
        else:
            self.ld.arc(box, arc[0], arc[1], fill=255, width=stroke * SS)

    def poly(self, pts, stroke=3):
        p = [(x * SS, y * SS) for x, y in pts]
        self.fd.polygon(p, fill=255)
        self.ld.line(p + [p[0]], fill=255, width=stroke * SS, joint="curve")

    def line_seg(self, a, b, stroke=3):
        self.ld.line([(a[0] * SS, a[1] * SS), (b[0] * SS, b[1] * SS)], fill=255, width=stroke * SS)

    def done(self):
        return (self.fill.resize((W, H), Image.LANCZOS).tobytes(), self.line.resize((W, H), Image.LANCZOS).tobytes())


def index_right():
    """Valve Index, right hand: a tracking ring around the puck, the stick on top, A and B on the front-right, the
    trigger under the index finger, the grip band on the back of the handle."""
    L = Layers()
    L.ellipse(150, 124, 122, 84, fill=False, stroke=5, arc=(186, 354))  # the tracking ring (the top arc)
    L.rect((44, 96, 256, 176), 40)  # the puck
    L.ellipse(108, 122, 22, 22)  # the stick (its click is sprint)
    L.ellipse(108, 122, 7, 7, stroke=2)
    L.rect((80, 146, 136, 168), 11)  # the trackpad under the stick (press = D-pad by direction; centre = Menu)
    L.ellipse(203, 112, 15, 15)  # A
    L.ellipse(203, 150, 15, 15)  # B
    L.rect((110, 166, 206, 360), 46)  # the handle
    L.rect((196, 226, 226, 298), 14)  # the trigger
    L.rect((118, 240, 132, 336), 7, fill=False, stroke=3)  # the grip band
    anchors = {"rs": (108, 122), "rpad": (108, 157), "ra": (203, 112), "rb": (203, 150), "rt": (222, 262), "rg": (125, 300)}
    return L.done(), anchors


def touch_right():
    """A generic Touch-style controller, right hand: an open ring above a rounded body, the stick and A/B on top."""
    L = Layers()
    L.ellipse(150, 120, 112, 92, fill=False, stroke=6)  # the ring (closed)
    L.rect((58, 110, 242, 196), 36)  # the top
    L.ellipse(104, 140, 22, 22)  # the stick
    L.ellipse(104, 140, 7, 7, stroke=2)
    L.ellipse(196, 128, 13, 13)  # A
    L.ellipse(196, 160, 13, 13)  # B
    L.rect((112, 180, 204, 362), 42)  # the handle
    L.rect((194, 240, 222, 306), 13)  # the trigger
    L.rect((118, 250, 132, 340), 7, fill=False, stroke=3)  # the grip band
    anchors = {"rs": (104, 140), "ra": (196, 128), "rb": (196, 160), "rt": (218, 272), "rg": (125, 306)}
    return L.done(), anchors


def mirror(planes, anchors):
    fill, line = planes
    fi = Image.frombytes("L", (W, H), fill).transpose(Image.FLIP_LEFT_RIGHT).tobytes()
    li = Image.frombytes("L", (W, H), line).transpose(Image.FLIP_LEFT_RIGHT).tobytes()
    return (fi, li), {k: (W - x, y) for k, (x, y) in anchors.items()}


# Index: the trackpad under the stick (`rpad`/`lpad`): the right one is View (first person held), the left one is the
# D-pad by direction with the Menu in its centre (xr.rs "dpad_dir"/"dpad_press").
# Left-hand anchors use the left controller's names: the stick `ls`, the trigger `lt`, the grip `lg`, the face buttons
# `la`/`lb` (Index: A and B; Touch: X and Y, named by the callouts). The Index left has no Menu button: its Menu is the
# stick's press (the callout on `ls`).
def rename(anchors, pairs):
    return {pairs.get(k, k): v for k, v in anchors.items()}


ICONS = []
(p, a) = index_right()
ICONS.append((0, p, a))
(p2, a2) = mirror(p, a)
ICONS.append((1, p2, rename(a2, {"rs": "ls", "rpad": "lpad", "ra": "la", "rb": "lb", "rt": "lt", "rg": "lg"})))
(p, a) = touch_right()
ICONS.append((2, p, a))
(p2, a2) = mirror(p, a)
# Touch's left menu button: no drawn part, an anchor above the face buttons (the callout points at it).
ICONS.append((3, p2, rename(a2, {"rs": "ls", "ra": "la", "rb": "lb", "rt": "lt", "rg": "lg"}) | {"menu": (150.0, 150.0)}))


def main():
    out = bytearray(b"VUC1")
    out += struct.pack("<I", len(ICONS))
    for ident, (fill, line), anchors in ICONS:
        out += struct.pack("<IIII", ident, W, H, len(anchors))
        for name, (x, y) in anchors.items():
            out += name.encode("ascii").ljust(8, b"\0")[:8] + struct.pack("<ff", float(x), float(y))
        out += fill + line
    with open(OUT, "wb") as f:
        f.write(out)
    print(f"wrote {OUT}: {len(ICONS)} icons, {len(out)} bytes")


if __name__ == "__main__":
    main()
