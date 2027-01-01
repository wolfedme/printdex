#!/usr/bin/env python3
"""Draws the empty states' pictures (assets/empty-*.svg, except the shelf).

Same hand as empty-shelf.svg: dimetric solids in the PETG, PLA and TPU
material ramps with a 1px edge and a soft contact shadow. What is not
there yet is a dashed outline in a slate that reads on light and dark.

    python3 tools/gen_empty.py
"""

import math
import pathlib

OUT = pathlib.Path(__file__).resolve().parent.parent / "assets"
# top, side, shade, edge: DESIGN.md "Material ramps".
PETG = ("#ffca91", "#f49752", "#d16631", "#ae5528")
PLA = ("#90e2e1", "#2bb3b9", "#008693", "#006d78")
TPU = ("#f6b7e0", "#de75b4", "#b54481", "#943569")
SLATE = "#7f8c9a"
K = 0.45


class Pic:
    def __init__(self, cx, cy):
        self.o, self.cx, self.cy = [], cx, cy

    def pt(self, x, y, z):
        return f"{self.cx + x - y:.1f},{self.cy + (x + y) * K - z:.1f}"

    def poly(self, pts, attrs):
        self.o.append(f'<polygon points="{" ".join(self.pt(*q) for q in pts)}" {attrs}/>')

    def shadow(self, x, y, rx):
        self.o.append(
            f'<ellipse cx="{self.cx + x - y:.1f}" cy="{self.cy + (x + y) * K:.1f}" '
            f'rx="{rx:.1f}" ry="{rx * K:.1f}" fill="#000" fill-opacity="0.16"/>'
        )

    def box(self, x, y, z, w, d, h, ramp):
        """A solid whose footprint is centred on (x, y)."""
        top, side, shade, edge = ramp
        a, b, c, e = x - w / 2, x + w / 2, y - d / 2, y + d / 2
        ink = f'stroke="{edge}" stroke-width="1" stroke-linejoin="round"'
        self.poly([(a, e, z), (b, e, z), (b, e, z + h), (a, e, z + h)], f'fill="{side}" {ink}')
        self.poly([(b, c, z), (b, e, z), (b, e, z + h), (b, c, z + h)], f'fill="{shade}" {ink}')
        self.poly([(a, c, z + h), (b, c, z + h), (b, e, z + h), (a, e, z + h)], f'fill="{top}" {ink}')

    def ghost(self, x, y, z, w, d, h):
        """The outline of a print that is not there."""
        a, b, c, e = x - w / 2, x + w / 2, y - d / 2, y + d / 2
        dash = (
            f'fill="{SLATE}" fill-opacity="0.06" stroke="{SLATE}" stroke-width="1.25" '
            'stroke-dasharray="3.5 3" stroke-linejoin="round" stroke-linecap="round"'
        )
        self.poly([(a, e, z), (b, e, z), (b, e, z + h), (a, e, z + h)], dash)
        self.poly([(b, c, z), (b, e, z), (b, e, z + h), (b, c, z + h)], dash)
        self.poly([(a, c, z + h), (b, c, z + h), (b, e, z + h), (a, e, z + h)], dash)

    def plate(self, half, lines):
        """A build plate with its grid."""
        ink = f'stroke="{SLATE}" stroke-opacity="0.7" stroke-width="1" stroke-linejoin="round"'
        h = half
        self.poly([(-h, -h, 0), (h, -h, 0), (h, h, 0), (-h, h, 0)], f'fill="{SLATE}" fill-opacity="0.10" {ink}')
        self.poly([(-h, h, 0), (h, h, 0), (h, h, -4), (-h, h, -4)], f'fill="{SLATE}" fill-opacity="0.28" {ink}')
        self.poly([(h, -h, 0), (h, h, 0), (h, h, -4), (h, -h, -4)], f'fill="{SLATE}" fill-opacity="0.40" {ink}')
        for i in range(1, lines):
            v = -h + 2 * h * i / lines
            for a, b in (((v, -h, 0), (v, h, 0)), ((-h, v, 0), (h, v, 0))):
                (x1, y1), (x2, y2) = (self.pt(*q).split(",") for q in (a, b))
                self.o.append(
                    f'<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" '
                    f'stroke="{SLATE}" stroke-opacity="0.35" stroke-width="1"/>'
                )

    def save(self, name, note):
        body = "\n".join(self.o)
        (OUT / name).write_text(
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 120" width="240" height="120">\n'
            f"  <!-- {note} Drawn by tools/gen_empty.py. -->\n{body}\n</svg>\n"
        )


def queue():
    p = Pic(120, 78)
    p.ghost(-34, 34, 0, 30, 30, 36)
    p.ghost(0, 0, 0, 30, 30, 22)
    p.shadow(34, -34, 24)
    p.box(34, -34, 0, 30, 30, 30, PLA)
    # The next one is on the plate; the rest are only planned.
    p.save("empty-queue.svg", "The print queue: one print, and room for what comes next.")


def spool(cx, cy, r, fill, ramp):
    top, side, shade, edge = ramp
    hub = r * 0.32
    wound = math.sqrt(hub**2 + fill * ((r * 0.9) ** 2 - hub**2))
    o = [
        f'<ellipse cx="{cx}" cy="{cy + r + 1}" rx="{r * 0.8:.1f}" ry="{r * 0.14:.1f}" fill="#000" fill-opacity="0.16"/>',
        # The far flange and the width of the spool, then the near flange.
        f'<circle cx="{cx + 7}" cy="{cy - 3}" r="{r}" fill="{SLATE}" fill-opacity="0.35" stroke="{SLATE}" stroke-width="1"/>',
        f'<circle cx="{cx + 4}" cy="{cy - 2}" r="{wound:.1f}" fill="{shade}"/>',
        f'<circle cx="{cx}" cy="{cy}" r="{r}" fill="{SLATE}" fill-opacity="0.22" stroke="{SLATE}" stroke-width="1"/>',
        f'<circle cx="{cx}" cy="{cy}" r="{wound:.1f}" fill="{side}" stroke="{edge}" stroke-width="1"/>',
    ]
    rr = hub + 4
    while rr < wound - 2:
        o.append(f'<circle cx="{cx}" cy="{cy}" r="{rr:.1f}" fill="none" stroke="{top}" stroke-opacity="0.55" stroke-width="0.8"/>')
        rr += 4
    o.append(f'<circle cx="{cx}" cy="{cy}" r="{hub:.1f}" fill="{top}" stroke="{edge}" stroke-width="1"/>')
    o.append(f'<circle cx="{cx}" cy="{cy}" r="{hub * 0.42:.1f}" fill="{edge}"/>')
    return o


def filament():
    p = Pic(0, 0)
    p.o += spool(64, 72, 30, 0.55, TPU)
    p.o += spool(174, 76, 26, 0.3, PETG)
    p.o += spool(118, 64, 38, 1.0, PLA)
    p.save("empty-filament.svg", "The filament drawer: three spools, full, half and nearly done.")


def printers():
    p = Pic(120, 86)
    p.shadow(0, 0, 58)
    frame = ("#aab6c2", "#8594a3", "#6c7b8a", "#54616e")
    p.box(0, 0, 0, 64, 64, 8, frame)
    p.box(-28, -28, 8, 6, 6, 50, frame)
    p.box(28, -28, 8, 6, 6, 50, frame)
    p.box(0, 0, 8, 46, 46, 3, ("#d4dce4", "#aab6c2", "#8594a3", "#54616e"))
    for i, h in enumerate((7, 7, 7)):
        p.box(0, 2, 11 + i * 7, 20, 20, h, PETG)
    p.box(0, -28, 40, 62, 5, 7, frame)
    p.box(0, -18, 36, 14, 14, 15, PLA)
    p.save("empty-printers.svg", "A printer with a print half done.")


def presets():
    p = Pic(120, 74)
    p.shadow(0, 0, 44)
    z = 0
    for ramp, h, gap in ((PLA, 16, 7), (PETG, 10, 7), (TPU, 6, 0)):
        p.box(0, 0, z, 44, 44, h, ramp)
        z += h + gap
    p.save("empty-presets.svg", "Presets: one cube in thick, medium and fine layers.")


def results():
    p = Pic(120, 66)
    p.plate(46, 6)
    p.ghost(0, 0, 0, 34, 34, 34)
    p.save("empty-results.svg", "No results: an empty build plate and the outline of what was sought.")


if __name__ == "__main__":
    for draw in (queue, filament, printers, presets, results):
        draw()
