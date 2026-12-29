"""Letter shapes as areas: read from a font, their corners rounded, and written back as lines and curves."""
import math

from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from shapely.geometry import Polygon
from shapely.geometry.polygon import orient
from shapely.ops import unary_union

S = 4             # file units per design unit
LONG = 16         # a piece longer than this is a real straight line
TURN = 14         # degrees; a sharper turn is a real corner
CLOSE = .35       # how far a curve may leave the drawing, in units of 1000


def unit(a, b):
    d = math.dist(a, b) or 1
    return (b[0] - a[0]) / d, (b[1] - a[1]) / d


def at(c, t):
    u = 1 - t
    return tuple(u ** 3 * c[0][k] + 3 * u * u * t * c[1][k] + 3 * u * t * t * c[2][k] + t ** 3 * c[3][k] for k in (0, 1))


def fit(p, ta, tb):
    """Cubic curves through the points p, leaving along ta and arriving against tb (Schneider's method)."""
    long = math.dist(p[0], p[-1])
    if len(p) == 2:
        return [(p[0], (p[0][0] + ta[0] * long / 3, p[0][1] + ta[1] * long / 3), (p[1][0] + tb[0] * long / 3, p[1][1] + tb[1] * long / 3), p[1])]
    run = [0]
    for a, b in zip(p, p[1:]):
        run.append(run[-1] + math.dist(a, b))
    ts = [r / run[-1] for r in run]
    for _ in range(6):
        c00 = c01 = c11 = x0 = x1 = 0
        for q, t in zip(p, ts):
            u = 1 - t
            b0, b1, b2, b3 = u ** 3, 3 * u * u * t, 3 * u * t * t, t ** 3
            a0, a1 = (ta[0] * b1, ta[1] * b1), (tb[0] * b2, tb[1] * b2)
            rest = [q[k] - (b0 + b1) * p[0][k] - (b2 + b3) * p[-1][k] for k in (0, 1)]
            c00 += a0[0] ** 2 + a0[1] ** 2
            c01 += a0[0] * a1[0] + a0[1] * a1[1]
            c11 += a1[0] ** 2 + a1[1] ** 2
            x0 += a0[0] * rest[0] + a0[1] * rest[1]
            x1 += a1[0] * rest[0] + a1[1] * rest[1]
        det = c00 * c11 - c01 * c01
        la, lb = ((x0 * c11 - x1 * c01) / det, (c00 * x1 - c01 * x0) / det) if abs(det) > 1e-9 else (0, 0)
        if la < long * .01 or lb < long * .01:
            la = lb = long / 3
        c = (p[0], (p[0][0] + ta[0] * la, p[0][1] + ta[1] * la), (p[-1][0] + tb[0] * lb, p[-1][1] + tb[1] * lb), p[-1])
        far = [math.dist(at(c, t), q) for t, q in zip(ts, p)]
        worst = max(range(len(p)), key=far.__getitem__)
        if far[worst] < CLOSE:
            return [c]
        new = []
        for t, q in zip(ts, p):     # move each t to the nearest place on the curve
            e = 1e-4
            x, y = at(c, t)
            hx, hy = at(c, min(1, t + e))
            lx, ly = at(c, max(0, t - e))
            dx, dy = (hx - lx) / (2 * e), (hy - ly) / (2 * e)
            new.append(min(1, max(0, t + ((q[0] - x) * dx + (q[1] - y) * dy) / (dx * dx + dy * dy + 1e-9))))
        ts = [0, *new[1:-1], 1]
        if any(b <= a for a, b in zip(ts, ts[1:])):
            break
    worst = min(max(worst, 1), len(p) - 2)
    back = unit(p[worst + 1], p[worst - 1])
    return fit(p[:worst + 1], ta, back) + fit(p[worst:], (-back[0], -back[1]), tb)


def contour(pen, ring):
    p = [q for i, q in enumerate(ring) if math.dist(q, ring[i - 1]) > .02]
    n = len(p)

    def corner(i):
        a, b, c = p[i - 1], p[i], p[(i + 1) % n]
        u, v = unit(a, b), unit(b, c)
        turn = abs(math.degrees(math.atan2(u[0] * v[1] - u[1] * v[0], u[0] * v[0] + u[1] * v[1])))
        return turn > TURN, math.dist(a, b) > LONG, math.dist(b, c) > LONG
    marks = [corner(i) for i in range(n)]
    stops = [i for i, m in enumerate(marks) if any(m)] or [0, n // 4, n // 2, 3 * n // 4]
    pen.moveTo(p[stops[0]])
    for a, b in zip(stops, stops[1:] + [stops[0] + n]):
        part = [p[i % n] for i in range(a, b + 1)]
        if len(part) == 2:
            if b % n != stops[0]:
                pen.lineTo(part[1])
            continue

        def direction(i, step):
            """Along the straight line that meets the curve here; at a corner or in a round shape, along the curve itself."""
            sharp, before, after = marks[i % n]
            here, prev, nxt = p[i % n], p[(i - 1) % n], p[(i + 1) % n]
            if sharp:
                return unit(here, nxt if step > 0 else prev)
            if before and step > 0:
                return unit(prev, here)
            if after and step < 0:
                return unit(nxt, here)
            return unit(prev, nxt) if step > 0 else unit(nxt, prev)
        for c in fit(part, direction(a, 1), direction(b, -1)):
            pen.curveTo(*c[1:])
    pen.closePath()


class Rounded:
    """Passes a drawing on in whole file units, moved sideways by dx."""
    def __init__(self, pen, dx):
        self.pen, self.dx = pen, dx

    def __getattr__(self, name):
        return lambda *pts: getattr(self.pen, name)(*[((x + self.dx) * S, y * S) for x, y in pts])


def outline(shape, dx):
    tt = TTGlyphPen(None)
    pen = Rounded(Cu2QuPen(tt, max_err=.8), dx)
    for poly in getattr(shape, 'geoms', [shape]):
        if poly.is_empty or poly.area < 4:
            continue
        for ring, inside in ((poly.exterior, False), *((i, True) for i in poly.interiors)):
            pts = list(ring.coords)[:-1]
            if ring.is_ccw != inside:       # TrueType: outside clockwise, holes counter-clockwise
                pts.reverse()
            contour(pen, pts)
    glyph = tt.glyph(dropImpliedOnCurves=False)
    glyph.coordinates.toInt()
    return glyph


def flat(glyphs, name):
    """The glyph's area, in units of 1000."""
    pen = DecomposingRecordingPen(glyphs)
    glyphs[name].draw(pen)
    parts, ring = [], []
    for op, a in pen.value:
        if op == 'moveTo':
            ring = [a[0]]
        elif op == 'lineTo':
            ring.append(a[0])
        elif op == 'qCurveTo':
            if a[-1] is None:
                raise ValueError('closed curve without a corner')
            off = list(a[:-1])
            for i, c in enumerate(off):
                end = a[-1] if i == len(off) - 1 else ((c[0] + off[i + 1][0]) / 2, (c[1] + off[i + 1][1]) / 2)
                p = ring[-1]
                ring += [tuple((1 - t) ** 2 * p[k] + 2 * t * (1 - t) * c[k] + t * t * end[k] for k in (0, 1)) for t in (j / 24 for j in range(1, 25))]
        elif op == 'closePath' and len(ring) > 2:
            signed = sum(p[0] * q[1] - q[0] * p[1] for p, q in zip(ring, ring[1:] + ring[:1]))
            parts.append((abs(signed), signed < 0, Polygon(ring).buffer(0)))
    area = Polygon()
    for _, solid, poly in sorted(parts, key=lambda q: -q[0]):       # largest first, so that the C in the ring of a © is not cut out
        area = area.union(poly) if solid else area.difference(poly)
    return area


def soften(shape, r):
    """Outer corners become round, with radius r or as much as fits. Joins and inner corners stay as they are."""
    def ring(points):
        p = [q for q, before in zip(points, points[-1:] + points[:-1]) if math.dist(q, before) > .05]
        n = len(p)
        side = [math.dist(p[i], p[(i + 1) % n]) for i in range(n)]
        corners = {}
        for i in range(n):
            u, v = unit(p[i - 1], p[i]), unit(p[i], p[(i + 1) % n])
            turn = math.degrees(math.atan2(u[0] * v[1] - u[1] * v[0], u[0] * v[0] + u[1] * v[1]))
            if turn > 22:               # to the left, with the ink on the left: an outer corner
                corners[i] = turn
        if not corners:
            return p

        def walk(i, step, far):
            """The point `far` along the outline from corner i, and the first of the old points beyond it."""
            while True:
                j = (i + step) % n
                long = side[i if step > 0 else j]
                if far <= long:
                    t = far / long
                    return tuple(p[i][k] + (p[j][k] - p[i][k]) * t for k in (0, 1)), j
                far, i = far - long, j

        order = sorted(corners)
        room = {}                       # half the way to the next outer corner, on each side
        for i, j in zip(order, order[1:] + order[:1]):
            span = sum(side[k % n] for k in range(i, j if j > i else j + n))
            room[i, 1] = room[j, -1] = span * .49
        out = []
        for i, nxt in zip(order, order[1:] + order[:1]):
            half = math.radians(corners[i]) / 2
            cut = min(r * math.tan(half), r * 2.1, room[i, -1], room[i, 1])
            (start, _), (end, after) = walk(i, -1, cut), walk(i, 1, cut)
            k = 1 - 4 / 3 * math.tan(half / 2) / math.tan(half)      # a true circle for every angle
            c = (start, *(tuple(e[m] + (p[i][m] - e[m]) * (1 - k) for m in (0, 1)) for e in (start, end)), end)
            out += [at(c, t / 24) for t in range(25)]
            cut = min(r * math.tan(math.radians(corners[nxt]) / 2), r * 2.1, room[nxt, -1], room[nxt, 1])
            _, last = walk(nxt, -1, cut)
            count = (last - after) % n
            if count < n - 1 or len(order) == 1:        # nothing left between two rounded corners otherwise
                out += [p[(after + k) % n] for k in range(count + 1)]
        return out

    parts = []
    for poly in getattr(shape, 'geoms', [shape]):
        poly = orient(poly, 1)
        parts.append(Polygon(ring(list(poly.exterior.coords)[:-1]), [ring(list(i.coords)[:-1]) for i in poly.interiors]).buffer(0))
    return unary_union(parts)
