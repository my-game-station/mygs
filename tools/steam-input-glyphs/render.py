#!/usr/bin/env python3
"""MyGS button icons for Steam Input origins.

Draws every icon from the shapes below (our own drawing, MIT, no vendor artwork) in two masters:
a large one for 128 and 256 px and a small one fitted to the 32 px pixel grid. Writes:
  assets/steam-input-glyphs/svg/<family>/<stem>.svg and <stem>-small.svg      sources
  assets/steam-input-glyphs/origins.tsv           origin, family, name, coloured face (read by the shim)
  stores/steam/runtime/native/glyphs/<family>/<stem>-<size>.png and <stem>-256.svg   shipped
  assets/steam-input-glyphs/sheet.png             review sheet of the shipped renders
<stem> is <origin>-<base>, plus -color or -solid on a coloured face button.
Renders with rsvg-convert (librsvg), a build-time tool listed in docs/DEPENDENCIES.md.
"""

import base64
import math
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ASSETS = ROOT / "assets/steam-input-glyphs"
SHIP = ROOT / "stores/steam/runtime/native/glyphs"
# Steam's small, medium and large; small comes from the small master.
SIZES = (32, 128, 256)

# Steam's base styles. Light is a light button with dark detail, dark the reverse, knockout a
# clear button with light detail over a soft dark halo, for any game HUD. Colours from tokens.rs.
BASES = {
    "light": {"body": "#f3f6fa", "ink": "#182438", "soft": "#d9e7ff", "halo": None},  # DARK.fg, LIGHT.fg, LIGHT.accent_soft
    "dark": {"body": "#171f2a", "ink": "#f3f6fa", "soft": "#223959", "halo": None},  # DARK.surface, DARK.fg, DARK.accent_soft
    "knockout": {"body": "none", "ink": "#ffffff", "soft": "#4c8dff59", "halo": "#0b0f16"},
}
ACCENT, ON_ACCENT = "#4c8dff", "#ffffff"  # tokens.rs accent, on_accent: a pressed part
FACES = ("neutral", "color", "solid")
# Face colours: on a light body, on a dark or clear body, and as a solid fill.
FACE_COLORS = {
    "cross": ("#2f6fe0", "#7fb0ff", "#3b7bea"),
    "circle": ("#d63447", "#ff6b78", "#e0414f"),
    "triangle": ("#128a6c", "#3fd6aa", "#1fa883"),
    "square": ("#c0479f", "#f38fd6", "#d05cb3"),
    "A": ("#2f8f3a", "#6cd65c", "#3a9e45"),
    "B": ("#d63447", "#ff6b78", "#e0414f"),
    "X": ("#2f6fe0", "#6fa8ff", "#3b7bea"),
    "Y": ("#a87800", "#ffc933", "#f0b819"),
}

# A monoline letterform set, cap height 10, drawn on centrelines with round caps.
FONT = {
    "A": (7.2, "M0 10 L3.6 0 L7.2 10 M1.35 6.6 H5.85"),
    "B": (6.4, "M0 0 V10 H3.9 A2.5 2.5 0 0 0 3.9 5 H0 M0 0 H3.5 A2.5 2.5 0 0 1 3.5 5"),
    "E": (5.2, "M5.2 0 H0 V10 H5.2 M0 5 H4.4"),
    "F": (5.4, "M5.4 0 H0 V10 M0 5 H4.4"),
    "H": (5.8, "M0 0 V10 M5.8 0 V10 M0 5 H5.8"),
    "L": (5.2, "M0 0 V10 H5.2"),
    "P": (6.0, "M0 10 V0 H3.4 A2.6 2.6 0 0 1 3.4 5.2 H0"),
    "R": (6.0, "M0 10 V0 H3.5 A2.5 2.5 0 0 1 3.5 5 H0 M3.3 5 L6.0 10"),
    "S": (5.8, "M5.5 1.4 C4.9 0.5 4 0 2.9 0 C1.3 0 0.2 1 0.2 2.5 C0.2 5.6 5.8 4.4 5.8 7.4 C5.8 9 4.5 10 2.9 10 C1.7 10 0.6 9.4 0 8.4"),
    "T": (6.6, "M0 0 H6.6 M3.3 0 V10"),
    "X": (6.6, "M0 0 L6.6 10 M6.6 0 L0 10"),
    "Y": (6.6, "M0 0 L3.3 5 L6.6 0 M3.3 5 V10"),
    "Z": (6.2, "M0 0 H6.2 L0 10 H6.2"),
    "n": (5.4, "M0 3.6 V10 M0 6.3 A2.7 2.7 0 0 1 5.4 6.3 V10"),
    "1": (3.0, "M0 2.4 L3 0 V10"),
    "2": (6.0, "M0.1 2.8 A2.85 2.85 0 0 1 5.8 2.8 C5.8 4.9 3.9 6.3 0 10 H6"),
    "3": (6.0, "M0.4 0 H5.6 L2.5 4 A3.05 3.05 0 1 1 0.1 8.6"),
    "4": (6.4, "M4.6 10 V0 L0 6.9 H6.4"),
}


def f(v):
    return f"{v:.2f}".rstrip("0").rstrip(".")


def element(d, fill, stroke, sw):
    s = f'<path d="{d}" fill="{fill}"'
    if stroke:
        s += f' stroke="{stroke}" stroke-width="{f(sw)}" stroke-linecap="round" stroke-linejoin="round"'
    return s + "/>"


class Pen:
    """One icon in one style. The large master works on a 64 grid; the small master is the same
    grid rendered at 32 px, so its 4 unit outlines on even coordinates land as 2 px on pixels."""

    def __init__(self, base, face, small):
        self.base, self.face, self.small = base, face, small
        b = BASES[base]
        self.body, self.ink, self.soft, self.halo = b["body"], b["ink"], b["soft"], b["halo"]
        self.ow = 4.0 if small else 3.5  # outline
        self.dw = 3.0 if small else 2.75  # detail
        self.hw = 3.0 if small else 3.5  # halo beyond a stroke
        self.parts, self.halos = [], []

    def size(self, big, small):
        return small if self.small else big

    def path(self, d, fill="none", stroke=None, sw=None, halo=True):
        sw = self.ow if sw is None else sw
        self.parts.append(element(d, fill, stroke, sw))
        if self.halo and halo and (fill != "none" or stroke):
            self.halos.append(element(d, self.halo if fill != "none" else "none", self.halo, (sw if stroke else 0) + self.hw))

    def shape(self, d, fill=None):
        """A button body with its outline; fill ACCENT is the pressed state."""
        self.path(d, fill=self.body if fill is None else fill, stroke=self.ink)

    def text(self, label, cx, cy, h, lw, color, spacing=2.0):
        s = h / 10
        gap = spacing * lw / s
        width = sum(FONT[c][0] for c in label) + gap * (len(label) - 1)
        x, ds = 0.0, []
        for c in label:
            w, d = FONT[c]
            ds.append(f'<path transform="translate({f(x)} 0)" d="{d}"/>')
            x += w + gap
        head = f'<g transform="translate({f(cx - width * s / 2)} {f(cy - h / 2)}) scale({f(s)})" fill="none" stroke-linecap="round" stroke-linejoin="round" '
        self.parts.append(head + f'stroke="{color}" stroke-width="{f(lw / s)}">' + "".join(ds) + "</g>")
        if self.halo:
            self.halos.append(head + f'stroke="{self.halo}" stroke-width="{f((lw + self.hw) / s)}">' + "".join(ds) + "</g>")

    def face_paint(self, key):
        """(body fill, mark colour) for a face button."""
        if key is None or self.face == "neutral":
            return None, self.ink
        light, bright, solid = FACE_COLORS[key]
        if self.face == "color":
            return None, light if self.base == "light" else bright
        return solid, "#182438" if key == "Y" else "#ffffff"

    def svg(self):
        halo = f'<g opacity="0.6">{"".join(self.halos)}</g>' if self.halos else ""
        return (
            '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">'
            + halo
            + "".join(self.parts)
            + "</svg>\n"
        )


# ---- geometry


def rpoly(points, radii):
    """A closed polygon with each corner rounded by a circular cubic of radius r."""
    if not isinstance(radii, (list, tuple)):
        radii = [radii] * len(points)
    n = len(points)

    def toward(a, b, dist):
        dx, dy = b[0] - a[0], b[1] - a[1]
        length = math.hypot(dx, dy)
        return (a[0] + dx / length * dist, a[1] + dy / length * dist)

    d = []
    for i in range(n):
        p0, p1, p2 = points[i - 1], points[i], points[(i + 1) % n]
        r = radii[i]
        cmd = "M" if i == 0 else "L"
        if r <= 0:
            d.append(f"{cmd}{f(p1[0])} {f(p1[1])}")
            continue
        a, b = toward(p1, p0, r), toward(p1, p2, r)
        c1, c2 = toward(a, p1, r * 0.5523), toward(b, p1, r * 0.5523)
        d.append(f"{cmd}{f(a[0])} {f(a[1])}")
        d.append(f"C{f(c1[0])} {f(c1[1])} {f(c2[0])} {f(c2[1])} {f(b[0])} {f(b[1])}")
    return " ".join(d) + " Z"


def rrect(x, y, w, h, r):
    return rpoly([(x, y), (x + w, y), (x + w, y + h), (x, y + h)], r)


def circle(cx, cy, r):
    return f"M{f(cx - r)} {f(cy)} A{f(r)} {f(r)} 0 1 0 {f(cx + r)} {f(cy)} A{f(r)} {f(r)} 0 1 0 {f(cx - r)} {f(cy)} Z"


DIRS = {"N": (0, -1), "S": (0, 1), "W": (-1, 0), "E": (1, 0)}


def tri(p, cx, cy, d, w, h, color):
    """A solid arrowhead centred on (cx, cy), pointing d."""
    dx, dy = DIRS[d] if isinstance(d, str) else d
    tip = (cx + dx * h / 2, cy + dy * h / 2)
    bx, by = cx - dx * h / 2, cy - dy * h / 2
    px, py = -dy * w / 2, dx * w / 2
    pts = [tip, (bx + px, by + py), (bx - px, by - py)]
    p.path("M" + " L".join(f"{f(x)} {f(y)}" for x, y in pts) + " Z", fill=color, stroke=color, sw=1.6)


def arc_arrow(p, cx, cy, rx, ry, t0, t1, color):
    """An elliptical arc from angle t0 to t1 (degrees, clockwise on screen) ending in a head."""
    steps = 64
    pts = []
    for i in range(steps + 1):
        t = math.radians(t0 + (t1 - t0) * i / steps)
        pts.append((cx + rx * math.cos(t), cy + ry * math.sin(t)))
    t = math.radians(t1)
    sign = 1 if t1 > t0 else -1
    tx, ty = -rx * math.sin(t) * sign, ry * math.cos(t) * sign
    length = math.hypot(tx, ty)
    tx, ty = tx / length, ty / length
    w, h = p.size((9, 7), (11, 8))
    p.path("M" + " L".join(f"{f(x)} {f(y)}" for x, y in pts), stroke=color, sw=p.dw)
    end = pts[-1]
    tri(p, end[0] + tx * h * 0.35, end[1] + ty * h * 0.35, (tx, ty), w, h, color)


# ---- shapes on the 64 grid, straight edges on even units

FACE = circle(32, 32, 26)
PILL = rrect(6, 18, 52, 28, 14)
TILE = rrect(6, 6, 52, 52, 12)
PADDLE = rrect(16, 6, 32, 52, 16)


def bumper_d(side):
    return rpoly([(6, 18), (58, 18), (58, 46), (6, 46)], [14, 6, 6, 6] if side == "L" else [6, 14, 6, 6])


def trigger_d(side):
    return rpoly([(14, 6), (50, 6), (50, 58), (14, 58)], [18, 10, 6, 6] if side == "L" else [10, 18, 6, 6])


def face(label, key):
    def draw(p):
        fill, mark = p.face_paint(key)
        p.shape(FACE, fill)
        p.text(label, 32, 32, p.size(21, 23), p.size(4.75, 4.6), mark)

    return draw


def ps_face(symbol):
    def draw(p):
        fill, mark = p.face_paint(symbol)
        p.shape(FACE, fill)
        lw = p.size(4.5, 4.6)
        if symbol == "cross":
            p.path("M22.5 22.5 L41.5 41.5 M41.5 22.5 L22.5 41.5", stroke=mark, sw=lw)
        elif symbol == "circle":
            p.path(circle(32, 32, 10.5), stroke=mark, sw=lw)
        elif symbol == "triangle":
            p.path("M32 19.5 L44 39.5 L20 39.5 Z", stroke=mark, sw=lw)
        else:
            p.path(rrect(22, 22, 20, 20, 1.5), stroke=mark, sw=lw)

    return draw


def bumper(side, label):
    def draw(p):
        p.shape(bumper_d(side))
        p.text(label, 32, 32, p.size(13, 15), p.size(3.5, 3.8), p.ink)

    return draw


def trigger(side, label, click=False):
    def draw(p):
        p.shape(trigger_d(side), ACCENT if click else None)
        p.text(label, 32, 36, p.size(13, 13.5), p.size(3.5, 3.6), ON_ACCENT if click else p.ink)

    return draw


def stick(label, mode, d=None):
    """Top view. Move: base ring, cap and four ways. Click: the cap pressed. A direction: the stick
    pushed that way with one arrowhead outside it (no ring in the small master)."""

    def draw(p):
        lh, lw = p.size(10, 12), p.size(3.4, 3.8)
        if mode == "dir":
            dx, dy = DIRS[d]
            if p.small:
                cx, cy, r = 32 - dx * 7, 32 - dy * 7, 17
                p.shape(circle(cx, cy, r))
                p.text(label, cx, cy, 14, 4.2, p.ink)
                tri(p, 32 + dx * 20.5, 32 + dy * 20.5, d, 24, 12, p.ink)
            else:
                cx, cy = 32 - dx * 6, 32 - dy * 6
                p.shape(circle(cx, cy, 20))
                p.path(circle(cx, cy, 11), fill=p.body, stroke=p.ink)
                p.text(label, cx, cy, lh, lw, p.ink)
                tri(p, 32 + dx * 21.5, 32 + dy * 21.5, d, 17, 9.5, p.ink)
            return
        p.shape(FACE)
        click = mode == "click"
        p.path(circle(32, 32, p.size(12, 14)), fill=ACCENT if click else p.body, stroke=p.ink)
        p.text(label, 32, 32, lh, lw, ON_ACCENT if click else p.ink)
        if mode == "move":
            for w in "NSWE":
                dx, dy = DIRS[w]
                at = p.size(19.2, 20)
                tri(p, 32 + dx * at, 32 + dy * at, w, p.size(8.5, 9), p.size(5, 5), p.ink)

    return draw


CROSS = [(22, 6), (42, 6), (42, 22), (58, 22), (58, 42), (42, 42), (42, 58), (22, 58), (22, 42), (6, 42), (6, 22), (22, 22)]
CROSS_R = [4, 4, 2, 4, 4, 2, 4, 4, 2, 4, 4, 2]
CROSS_ARM = {
    "N": ([(22, 6), (42, 6), (42, 24), (22, 24)], [4, 4, 0, 0]),
    "S": ([(22, 40), (42, 40), (42, 58), (22, 58)], [0, 0, 4, 4]),
    "W": ([(6, 22), (24, 22), (24, 42), (6, 42)], [4, 0, 0, 4]),
    "E": ([(40, 22), (58, 22), (58, 42), (40, 42)], [0, 4, 4, 0]),
}


def ps_key(d):
    north = [(24, 6), (40, 6), (40, 20), (32, 28), (24, 20)]
    rot = {"N": lambda x, y: (x, y), "S": lambda x, y: (64 - x, 64 - y), "E": lambda x, y: (64 - y, x), "W": lambda x, y: (y, 64 - x)}[d]
    return rpoly([rot(x, y) for x, y in north], [3.5, 3.5, 2, 2.5, 2])


def dpad(ps, mode, d=None):
    """A cross, or PlayStation's four separate keys. A direction is its arm pressed (accent)."""

    def draw(p):
        if ps:
            for w in "NSWE":
                p.shape(ps_key(w), ACCENT if w == d else None)
            centre = {"N": (32, 14), "S": (32, 50), "W": (14, 32), "E": (50, 32)}
        else:
            outline = rpoly(CROSS, CROSS_R)
            p.path(outline, fill=p.body)
            if d:
                pts, r = CROSS_ARM[d]
                p.path(rpoly(pts, r), fill=ACCENT)
            p.path(outline, stroke=p.ink)
            centre = {"N": (32, 14.5), "S": (32, 49.5), "W": (14.5, 32), "E": (49.5, 32)}
        for w in "NSWE" if mode == "move" else d:
            cx, cy = centre[w]
            if mode == "move":
                tri(p, cx, cy, w, p.size(8, 9), p.size(5, 6), p.ink)
            else:
                tri(p, cx, cy, w, p.size(10, 11), p.size(6.2, 7), ON_ACCENT)

    return draw


def pad_corners(model):
    if model == "ds5":
        return [(6, 16), (58, 16), (54, 48), (10, 48)]
    return [(6, 18), (58, 18), (58, 46), (6, 46)]


def touchpad(model, region, mode, d=None):
    """The touchpad from above. The half in use is tinted and divided; a click fills it (accent)."""

    def draw(p):
        whole = pad_corners(model)
        outline = rpoly(whole, 6)
        p.path(outline, fill=p.body)
        (x0, y0), (x1, _), (x2, y2), (x3, _) = whole
        if region == "C":
            area, cx = (whole, 6), 32
        elif region == "L":
            area, cx = ([(x0, y0), (32, y0), (32, y2), (x3, y2)], [6, 0, 0, 6]), 19
        else:
            area, cx = ([(32, y0), (x1, y0), (x2, y2), (32, y2)], [0, 6, 6, 0]), 45
        click = mode == "click"
        p.path(rpoly(*area), fill=ACCENT if click else p.soft, halo=False)
        if region != "C":
            p.path(f"M32 {y0} V{y2}", stroke=p.ink, sw=p.dw)
        p.path(outline, stroke=p.ink)
        cy = 32
        if mode == "touch":
            p.path(circle(cx, cy, p.size(4.5, 5)), fill=p.ink)
        elif mode == "click":
            p.path(circle(cx, cy, p.size(4.5, 5)), fill=ON_ACCENT)
        elif mode == "swipe":
            half = 14 if region == "C" else 10
            x0_ = cx - half
            if not p.small:
                for i, x in enumerate((x0_, x0_ + 4)):
                    p.path(circle(x, cy, 1.4 + 0.3 * i), fill=p.ink)
                p.path(f"M{f(x0_ + 8)} {cy} H{f(cx + half - 5)}", stroke=p.ink, sw=4)
            else:
                p.path(f"M{f(x0_)} {cy} H{f(cx + half - 5)}", stroke=p.ink, sw=4)
            tri(p, cx + half - 3.5, cy, "E", p.size(10, 11), 7, p.ink)
        else:
            dx, dy = DIRS[d]
            tri(p, cx + dx * 2.5, cy + dy * 2.5, d, p.size(13, 14), p.size(8, 9), p.ink)

    return draw


def small_button(kind):
    """Menu and system buttons: Xbox and Switch circles, PlayStation pills, Switch's square Capture."""

    def draw(p):
        ink = p.ink
        if kind.startswith("ps_"):
            p.shape(PILL)
        elif kind == "capture":
            p.shape(rrect(10, 10, 44, 44, 10))
        else:
            p.shape(FACE)
        if kind == "menu":
            p.path("M21 24 H43 M21 32 H43 M21 40 H43", stroke=ink, sw=4)
        elif kind == "view":
            p.path(rrect(19, 19, 17, 17, 3.5), stroke=ink, sw=p.dw + 0.5)
            p.path(rrect(28, 28, 17, 17, 3.5), fill=p.body, stroke=ink, sw=p.dw + 0.5)
        elif kind == "share":
            p.path("M21 33 V43 H43 V33 M32 37 V19 M25 26 L32 19 L39 26", stroke=ink, sw=3.5)
        elif kind == "start":
            p.path("M26.5 21.5 L43 32 L26.5 42.5 Z", fill=ink, stroke=ink, sw=3)
        elif kind == "back":
            p.path("M37.5 21.5 L21 32 L37.5 42.5 Z", fill=ink, stroke=ink, sw=3)
        elif kind == "plus":
            p.path("M32 20 V44 M20 32 H44", stroke=ink, sw=5)
        elif kind == "minus":
            p.path("M20 32 H44", stroke=ink, sw=5)
        elif kind == "capture":
            p.path(circle(32, 32, 10), fill=ink)
        elif kind == "ps_options":
            p.path("M23 26 H41 M23 32 H41 M23 38 H41", stroke=ink, sw=p.size(3, 3))
        elif kind == "ps_share":
            if p.small:  # too small for the word: the share mark
                p.path("M24 31 V38.5 H40 V31 M32 34 V22.5 M27 27.5 L32 22.5 L37 27.5", stroke=ink, sw=3)
            else:
                p.text("SHARE", 32, 32, 8.5, 2.4, ink, spacing=1.4)
        elif kind == "ps_create":
            p.path("M32 38.5 V25 M26.5 39 L22 28 M37.5 39 L42 28", stroke=ink, sw=p.size(2.25, 3))
        elif kind == "ps_mute":
            p.path(rrect(28, 21, 8, 12.5, 4), stroke=ink, sw=p.dw)
            p.path("M23.5 29.5 A8.5 8.5 0 0 0 40.5 29.5 M32 38 V42", stroke=ink, sw=p.dw)

    return draw


# A pad silhouette, centred on the origin, 50 by 28: body, shoulders and two grips.
PAD_PATH = [
    ("M", (-14, -12)),
    ("C", (-19, -12), (-22, -10), (-23, -6)),
    ("C", (-25, 1), (-25, 9), (-22, 13)),
    ("C", (-19, 16), (-14, 15), (-12, 11)),
    ("C", (-10, 7), (-8, 5), (-5, 5)),
    ("L", (5, 5)),
    ("C", (8, 5), (10, 7), (12, 11)),
    ("C", (14, 15), (19, 16), (22, 13)),
    ("C", (25, 9), (25, 1), (23, -6)),
    ("C", (22, -10), (19, -12), (14, -12)),
]


def pad(p, cx, cy, s, rot=0.0, sy=1.0):
    """The pad silhouette, scaled, flattened by sy (tilted away) and rotated by rot degrees."""
    c, si = math.cos(math.radians(rot)), math.sin(math.radians(rot))

    def tf(pt):
        x, y = pt[0] * s, pt[1] * s * sy
        return (cx + x * c - y * si, cy + x * si + y * c)

    def line(*pts):
        return "M" + " L".join(f"{f(x)} {f(y)}" for x, y in map(tf, pts))

    d = []
    for cmd, *pts in PAD_PATH:
        d.append(cmd + " ".join(f"{f(x)} {f(y)}" for x, y in map(tf, pts)))
    p.path(" ".join(d) + " Z", fill=p.body, stroke=p.ink, sw=p.size(3, 3.5))
    # A d-pad on the left, a face button on the right.
    p.path(line((-16, -3), (-8, -3)) + " " + line((-12, -7), (-12, 1)), stroke=p.ink, sw=p.size(2.75, 3))
    x, y = tf((12, -3))
    p.path(circle(x, y, p.size(2.8, 3.2) * max(sy, 0.75)), fill=p.ink)


def gyro(mode):
    """Motion: the pad on a tile. Move shakes it; pitch, yaw and roll turn it about one axis."""

    def draw(p):
        p.shape(TILE)
        ink = p.ink
        if mode == "move":
            pad(p, 32, 33, p.size(0.62, 0.56))
            for a in (180, 0):
                t0, t1 = math.radians(a - 32), math.radians(a + 32)
                r = p.size(21, 19)
                p.path(
                    f"M{f(32 + r * math.cos(t0))} {f(33 + r * math.sin(t0))} A{r} {r} 0 0 1 {f(32 + r * math.cos(t1))} {f(33 + r * math.sin(t1))}",
                    stroke=ink,
                    sw=p.dw,
                )
        elif mode == "pitch":
            pad(p, 29, 34, 0.6, sy=0.5)
            arc_arrow(p, 32, 32, 22, 19, 45, -52, ink)
        elif mode == "yaw":
            pad(p, 32, 26, 0.62)
            arc_arrow(p, 32, 37, 21, 10, 25, 152, ink)
        else:
            pad(p, 32, 41, 0.58, rot=-16)
            arc_arrow(p, 32, 41, 22, 22, 213, 327, ink)

    return draw


def paddle(label):
    def draw(p):
        p.shape(PADDLE)
        p.text(label, 32, 32, p.size(12, 12.5), p.size(3.4, 3.6), p.ink)

    return draw


def fn_button(side):
    """DualSense Edge Fn: the bumper outline marks its side."""

    def draw(p):
        p.shape(bumper_d(side))
        p.text("Fn", 32, 32, p.size(13, 15), p.size(3.5, 3.8), p.ink)

    return draw


# ---- the origin tables (EInputActionOrigin; the Xbox-order controls match origins.rs)

WAYS = (("N", "Up"), ("S", "Down"), ("W", "Left"), ("E", "Right"))


def stick_set(side, name):
    word = "Left" if side == "L" else "Right"
    rows = [(stick(side, "move"), f"{word} Stick"), (stick(side, "click"), name)]
    rows += [(stick(side, "dir", d), f"{word} Stick {w}") for d, w in WAYS]
    return rows


def dpad_set(ps):
    return [(dpad(ps, "dir", d), f"D-pad {w}") for d, w in WAYS]


def touch_set(model, region):
    word = {"L": "Left Touchpad", "R": "Right Touchpad", "C": "Touchpad"}[region]
    rows = [
        (touchpad(model, region, "touch"), f"{word} Touch"),
        (touchpad(model, region, "swipe"), f"{word} Swipe"),
        (touchpad(model, region, "click"), f"{word} Click"),
    ]
    rows += [(touchpad(model, region, "dir", d), f"{word} {w}") for d, w in WAYS]
    return rows


def gyro_set():
    return [(gyro("move"), "Gyro"), (gyro("pitch"), "Gyro Pitch"), (gyro("yaw"), "Gyro Yaw"), (gyro("roll"), "Gyro Roll")]


def playstation(model):
    # The third field marks a face button drawn in colour.
    rows = [(ps_face(s), s.capitalize(), True) for s in ("cross", "circle", "triangle", "square")]
    rows += [(bumper("L", "L1"), "L1"), (bumper("R", "R1"), "R1")]
    if model == "ds5":
        rows += [(small_button("ps_options"), "Options"), (small_button("ps_create"), "Create"), (small_button("ps_mute"), "Mute")]
    else:
        rows += [(small_button("ps_options"), "Options"), (small_button("ps_share"), "Share")]
    for region in "LRC":
        rows += touch_set(model, region)
    rows += [
        (trigger("L", "L2"), "L2"),
        (trigger("L", "L2", True), "L2 Click"),
        (trigger("R", "R2"), "R2"),
        (trigger("R", "R2", True), "R2 Click"),
    ]
    rows += stick_set("L", "L3") + stick_set("R", "R3") + dpad_set(True) + gyro_set()
    rows.append((dpad(True, "move"), "D-pad"))
    if model == "ds5":
        # DualSense Edge: back buttons and Fn.
        rows += [(paddle("L"), "Left Back"), (paddle("R"), "Right Back"), (fn_button("L"), "Left Fn"), (fn_button("R"), "Right Fn")]
    return rows


def xbox(series):
    rows = [(face(c, c), c, True) for c in "ABXY"]
    rows += [(bumper("L", "LB"), "LB"), (bumper("R", "RB"), "RB")]
    if series:
        rows += [(small_button("menu"), "Menu"), (small_button("view"), "View")]
    else:
        rows += [(small_button("start"), "Start"), (small_button("back"), "Back")]
    rows += [
        (trigger("L", "LT"), "LT"),
        (trigger("L", "LT", True), "LT Click"),
        (trigger("R", "RT"), "RT"),
        (trigger("R", "RT", True), "RT Click"),
    ]
    rows += stick_set("L", "Left Stick Click") + stick_set("R", "Right Stick Click") + dpad_set(False)
    rows.append((dpad(False, "move"), "D-pad"))
    if series:
        # Elite paddles: left lower P4, left upper P3, right lower P2, right upper P1.
        rows += [(paddle(n), n) for n in ("P4", "P3", "P2", "P1")]
        rows.append((small_button("share"), "Share"))
    return rows


def switch_pro():
    # Switch face buttons stay neutral, as in Steam.
    rows = [(face(c, None), c) for c in "ABXY"]
    rows += [(bumper("L", "L"), "L"), (bumper("R", "R"), "R")]
    rows += [(small_button("plus"), "Plus"), (small_button("minus"), "Minus"), (small_button("capture"), "Capture")]
    rows += [
        (trigger("L", "ZL"), "ZL"),
        (trigger("L", "ZL", True), "ZL Click"),
        (trigger("R", "ZR"), "ZR"),
        (trigger("R", "ZR", True), "ZR Click"),
    ]
    rows += stick_set("L", "Left Stick Click") + stick_set("R", "Right Stick Click") + dpad_set(False)
    rows += gyro_set()
    rows.append((dpad(False, "move"), "D-pad"))
    return rows


# family -> (first origin, rows); each family's origins are consecutive.
FAMILIES = {
    "dualshock4": (50, playstation("ds4")),
    "xbox_series": (114, xbox(True)),
    "xbox_360": (153, xbox(False)),
    "switch_pro": (192, switch_pro()),
    "dualsense": (258, playstation("ds5")),
}
EXPECTED_LAST = {"dualshock4": 103, "xbox_series": 147, "xbox_360": 181, "switch_pro": 225, "dualsense": 316}


def stem(origin, base, face):
    return f"{origin}-{base}" + ("" if face == "neutral" else f"-{face}")


def build():
    """(table rows, {(family, stem): (large svg, small svg)})."""
    table, sources = [], {}
    for family, (first, rows) in FAMILIES.items():
        assert first + len(rows) - 1 == EXPECTED_LAST[family], family
        for i, (draw, name, *coloured) in enumerate(rows):
            origin = first + i
            table.append((origin, family, name, bool(coloured)))
            for base in BASES:
                for face in FACES if coloured else ("neutral",):
                    masters = []
                    for small in (False, True):
                        pen = Pen(base, face, small)
                        draw(pen)
                        masters.append(pen.svg())
                    sources[(family, stem(origin, base, face))] = tuple(masters)
    return table, sources


def rsvg(svg_path, png_path, size):
    subprocess.run(["rsvg-convert", "-w", str(size), "-h", str(size), "-o", str(png_path), str(svg_path)], check=True)


def data_uri(path):
    return "data:image/png;base64," + base64.b64encode(path.read_bytes()).decode()


SHEET_GROUNDS = (
    ("light", "light", "#edf1f7", "#182438"),  # LIGHT.bg
    ("dark", "dark", "#10141d", "#f3f6fa"),  # DARK.bg
    ("knockout", "knockout on a bright scene", "#b8c4d2", "#182438"),
    ("knockout", "knockout on a dark scene", "#2a3340", "#f3f6fa"),
)


def write_sheet(table):
    """The shipped renders: each icon's 128 px PNG at 64 and its 32 px PNG at its own size, coloured
    faces by default, then the neutral and solid faces."""
    cols, cw, ch = 12, 112, 92
    blocks, y = [], 0
    for family in FAMILIES:
        cells = []
        for origin, fam, name, coloured in table:
            if fam == family:
                cells.append((origin, "color" if coloured else "neutral", name))
        cells += [(o, face, f"{n} {face}") for o, fam, n, c in table if fam == family and c for face in ("neutral", "solid")]
        rows = math.ceil(len(cells) / cols)
        blocks.append(f'<text x="12" y="{y + 26}" font-family="sans-serif" font-size="20" font-weight="bold" fill="#182438">{family}</text>')
        y += 38
        for base, title, ground, label in SHEET_GROUNDS:
            blocks.append(f'<rect x="0" y="{y}" width="{cols * cw}" height="{rows * ch + 22}" fill="{ground}"/>')
            blocks.append(f'<text x="12" y="{y + 16}" font-family="sans-serif" font-size="12" fill="{label}">{title}</text>')
            y += 22
            for i, (origin, face, name) in enumerate(cells):
                x0, y0 = (i % cols) * cw + 8, y + (i // cols) * ch + 4
                s = stem(origin, base, face)
                big, small = SHIP / family / f"{s}-128.png", SHIP / family / f"{s}-32.png"
                blocks.append(f'<image x="{x0}" y="{y0}" width="64" height="64" href="{data_uri(big)}"/>')
                blocks.append(f'<image x="{x0 + 70}" y="{y0 + 16}" width="32" height="32" href="{data_uri(small)}"/>')
                blocks.append(f'<text x="{x0}" y="{y0 + 80}" font-family="sans-serif" font-size="10" fill="{label}">{origin} {name}</text>')
            y += rows * ch
        y += 10
    svg = (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{cols * cw}" height="{y}" viewBox="0 0 {cols * cw} {y}">'
        '<rect width="100%" height="100%" fill="#ffffff"/>' + "".join(blocks) + "</svg>"
    )
    sheet_svg = ASSETS / "sheet.svg"
    sheet_svg.write_text(svg)
    try:
        subprocess.run(["rsvg-convert", "-o", str(ASSETS / "sheet.png"), str(sheet_svg)], check=True)
    finally:
        sheet_svg.unlink()


def main():
    if not shutil.which("rsvg-convert"):
        sys.exit("rsvg-convert (librsvg) is needed to render the icons")
    table, sources = build()
    for d in (ASSETS / "svg", SHIP):
        if d.exists():
            shutil.rmtree(d)
    for (family, s), (large, small) in sources.items():
        src = ASSETS / "svg" / family
        src.mkdir(parents=True, exist_ok=True)
        (src / f"{s}.svg").write_text(large)
        (src / f"{s}-small.svg").write_text(small)
        out = SHIP / family
        out.mkdir(parents=True, exist_ok=True)
        # The stand-in names the SVG after the large PNG.
        shutil.copyfile(src / f"{s}.svg", out / f"{s}-256.svg")
        rsvg(src / f"{s}-small.svg", out / f"{s}-32.png", 32)
        for size in SIZES[1:]:
            rsvg(src / f"{s}.svg", out / f"{s}-{size}.png", size)
    (ASSETS / "origins.tsv").write_text("".join(f"{o}\t{fam}\t{n}\t{'color' if c else '-'}\n" for o, fam, n, c in table))
    write_sheet(table)
    print(f"{len(table)} origins, {len(sources)} variants, {len(sources) * len(SIZES)} renders")


if __name__ == "__main__":
    main()
