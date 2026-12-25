"""Generate the MyStreamStation and Streamscope icons.

Each fold reflects the rest of the ribbon across a 45 degree crease.
The two faces overlap in a triangle at the corner.
"""

import math
import pathlib
import re

OUT = pathlib.Path(__file__).resolve().parent
SIZE, RADIUS = 1024, 225
BG, LIGHT_FG = "#151A21", "#F3F6FA"
FRONT = ("#4386F5", "#5495FF")  # the logo's front face gradient
BACK = ("#3473D6", "#3E82EE")  # darker back face for the module icons


def reflect(p, origin, d):
    vx, vy = p[0] - origin[0], p[1] - origin[1]
    dot = vx * d[0] + vy * d[1]
    return (origin[0] + 2 * dot * d[0] - vx, origin[1] + 2 * dot * d[1] - vy)


class Ribbon:
    """A strip folded at given crease positions; produces world-space pieces.

    lengths: centre-line length of each straight piece. turns: +1/-1 per fold, chosen so the
    world heading follows `headings`. Free ends are round.
    """

    def __init__(self, w, lengths, headings, start, over, face0="front", round_start=True, round_end=True):
        self.w = w
        self.lengths = lengths
        self.pieces = []  # (polygon, face, z)
        s = [0.0]
        for length in lengths[:-1]:
            s.append(s[-1] + length)
        total = s[-1] + lengths[-1]
        creases = []  # (origin, unit direction) in unfolded coordinates
        for k in range(1, len(lengths)):
            creases.append(s[k])
        # Pick each crease's slope so the folded heading matches the wanted world heading.
        slopes = []
        for k in range(len(creases)):
            for t in (1, -1):
                trial = slopes + [t]
                if self._heading(creases, trial, k + 1, headings[0]) == headings[k + 1]:
                    slopes.append(t)
                    break
            else:
                raise ValueError("no fold reaches the wanted heading")
        self.creases = [((c, 0.0), (1 / math.sqrt(2), t / math.sqrt(2))) for c, t in zip(creases, slopes)]
        h = w / 2
        z = 0
        face = face0
        for j in range(len(lengths)):
            # piece j between crease j-1 (left) and crease j (right) in unfolded coordinates
            left = self._crease_x(j - 1, s, slopes, h) if j > 0 else None
            right = self._crease_x(j, s, slopes, h) if j < len(lengths) - 1 else None
            poly = []
            if left is None:
                poly += self._cap((0.0, 0.0), h, math.pi / 2, 3 * math.pi / 2) if round_start else [(0.0, h), (0.0, -h)]
            else:
                poly += [(left[1], h), (left[0], -h)]
            if right is None:
                poly += self._cap((total, 0.0), h, -math.pi / 2, math.pi / 2) if round_end else [(total, -h), (total, h)]
            else:
                poly += [(right[0], -h), (right[1], h)]
            world = [self._to_world(p, j, headings[0], start) for p in poly]
            if j > 0:
                z = z + (1 if over[j - 1] else -1)
            self.pieces.append((world, face, z))
            face = "back" if face == "front" else "front"

    @staticmethod
    def _cap(c, r, a0, a1, n=24):
        return [(c[0] + r * math.cos(a0 + (a1 - a0) * i / n), c[1] + r * math.sin(a0 + (a1 - a0) * i / n)) for i in range(n + 1)]

    @staticmethod
    def _crease_x(k, s, slopes, h):
        """x of crease k at y=-h and y=+h (crease: x = s + t*y)."""
        c, t = s[k + 1], slopes[k]
        return (c - t * h, c + t * h)

    def _fold(self, p, j, creases, slopes):
        # piece j: apply R_j first ... R_1 last (all in unfolded coordinates)
        for k in reversed(range(j)):
            d = (1 / math.sqrt(2), slopes[k] / math.sqrt(2))
            p = reflect(p, (creases[k], 0.0), d)
        return p

    def _heading(self, creases, slopes, j, h0):
        a = self._fold((0.0, 0.0), j, creases, slopes)
        b = self._fold((1.0, 0.0), j, creases, slopes)
        d = (b[0] - a[0], b[1] - a[1])
        d = self._rotate(d, h0)
        return (round(d[0]), round(d[1]))

    @staticmethod
    def _rotate(v, heading):
        # rotate local +x onto `heading` (a unit axis vector)
        hx, hy = heading
        return (v[0] * hx - v[1] * hy, v[0] * hy + v[1] * hx)

    def _to_world(self, p, j, h0, start):
        q = self._fold(p, j, [c[0][0] for c in self.creases], [round(c[1][1] * math.sqrt(2)) for c in self.creases])
        q = self._rotate(q, h0)
        return (start[0] + q[0], start[1] + q[1])


def path(points):
    return "M" + " L".join(f"{x:.1f} {y:.1f}" for x, y in points) + " Z"


def render(ribbons, extra="", shift=(0, 0)):
    """Draw every ribbon piece by layer, each lower piece shaded where an upper one lies on it."""
    pieces = []
    for r in ribbons:
        pieces += r.pieces
    pieces = [([(x + shift[0], y + shift[1]) for x, y in poly], face, z) for poly, face, z in pieces]
    defs = [
        f'<linearGradient id="front" x1="0" y1="1" x2="1" y2="0"><stop stop-color="{FRONT[0]}"/><stop offset="1" stop-color="{FRONT[1]}"/></linearGradient>',
        f'<linearGradient id="back" x1="0" y1="1" x2="1" y2="0"><stop stop-color="{BACK[0]}"/><stop offset="1" stop-color="{BACK[1]}"/></linearGradient>',
        '<filter id="soft" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="9"/></filter>',
    ]
    body = []
    order = sorted(range(len(pieces)), key=lambda i: pieces[i][2])
    for n, i in enumerate(order):
        poly, face, z = pieces[i]
        body.append(f'<path d="{path(poly)}" fill="url(#{face})"/>')
        above = [pieces[k][0] for k in order[n + 1 :] if pieces[k][2] > z]
        if above:
            defs.append(f'<clipPath id="c{i}"><path d="{path(poly)}"/></clipPath>')
            shade = "".join(f'<path d="{path(p)}" fill="#0B1E44"/>' for p in above)
            body.append(f'<g clip-path="url(#c{i})" opacity="0.45"><g filter="url(#soft)">{shade}</g></g>')
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIZE} {SIZE}"><defs>{"".join(defs)}</defs>'
        f'<rect width="{SIZE}" height="{SIZE}" rx="{RADIUS}" fill="{BG}"/>{"".join(body)}{extra}</svg>'
    )


def bounds(ribbons):
    xs = [x for r in ribbons for poly, _, _ in r.pieces for x, _ in poly]
    ys = [y for r in ribbons for poly, _, _ in r.pieces for _, y in poly]
    return min(xs), min(ys), max(xs), max(ys)


def centre(ribbons):
    x0, y0, x1, y1 = bounds(ribbons)
    return (SIZE / 2 - (x0 + x1) / 2, SIZE / 2 - (y0 + y1) / 2)


def stream_station(w=94, half_w=290, half_h=196, peek=80, rise=80, s=118):
    xl, xr, yt, yb = 512 - half_w, 512 + half_w, 512 - half_h, 512 + half_h  # frame centre-line
    # starts at the top strip's free end, peeking right of the right side; goes left (back face),
    # folds down the left side (front), along the bottom (back), up the right side (front) and
    # rises past the top to a round end. Front faces lie on top at every crossing.
    r = Ribbon(
        w,
        [xr + peek - xl, yb - yt, xr - xl, yb - (yt - rise)],
        [(-1, 0), (0, 1), (1, 0), (0, -1)],
        (xr + peek, yt),
        over=[True, False, True],
        face0="back",
    )
    ribbons = [r]
    shift = centre(ribbons)
    cx, cy = (xl + xr) / 2 + shift[0] + 34, (yt + yb) / 2 + shift[1]
    tri = (
        f'<path d="M{cx - s * 0.5:.1f} {cy - s * 0.66:.1f} L{cx + s * 0.62:.1f} {cy:.1f} '
        f'L{cx - s * 0.5:.1f} {cy + s * 0.66:.1f} Z" fill="{LIGHT_FG}" stroke="{LIGHT_FG}" '
        'stroke-width="30" stroke-linejoin="round"/>'
    )
    lines = ""
    for dy, length in ((-50, 52), (0, 80), (50, 52)):
        xr_ = cx - s * 0.5 - 52
        lines += (
            f'<line x1="{xr_ - length:.1f}" y1="{cy + dy:.1f}" x2="{xr_:.1f}" y2="{cy + dy:.1f}" '
            f'stroke="{LIGHT_FG}" stroke-width="24" stroke-linecap="round" opacity="0.8"/>'
        )
    return render(ribbons, lines + tri, shift)


def streamscope(w=84, arm=190, m=210, dot=108):
    """Mirror-symmetric viewfinder: each corner one ribbon folded once; the horizontal arms
    show the front and lie on top, the vertical arms show the back."""
    a, b = m, SIZE - m
    corners = [
        ((a + arm, a), [(-1, 0), (0, 1)]),
        ((b - arm, a), [(1, 0), (0, 1)]),
        ((b - arm, b), [(1, 0), (0, -1)]),
        ((a + arm, b), [(-1, 0), (0, -1)]),
    ]
    ribbons = [Ribbon(w, [arm, arm], hd, st, over=[False]) for st, hd in corners]
    c = SIZE / 2
    mid = f'<circle cx="{c}" cy="{c}" r="{dot}" fill="{LIGHT_FG}"/>'
    return render(ribbons, mid, centre(ribbons))


TILE_RE = re.compile(r'<rect width="1024" height="1024" rx="\d+" fill="#151A21"/>')


def write_icon(name, svg):
    """Write each icon three ways: <name> on a transparent background (the default, for dark
    surfaces), <name>-on-light for light surfaces, and <name>-tile on the graphite rounded tile."""
    if not TILE_RE.search(svg):
        raise ValueError(f"{name}: no tile to remove")
    bare = TILE_RE.sub("", svg)
    # on a light surface the light details (play arrow, circle) take the graphite colour
    on_light = bare.replace("#F3F6FA", "#151A21")
    for suffix, text in (("", bare), ("-on-light", on_light), ("-tile", svg)):
        (OUT / f"{name}{suffix}.svg").write_text(text)
    print(f"{name}: transparent, on light and tiled")


if __name__ == "__main__":
    write_icon("mystreamstation", stream_station())
    write_icon("streamscope", streamscope())
