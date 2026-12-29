"""Builds the MyGS fonts: MyGS Display (big), MyGS Title (medium) and MyGS Text (small).

Tall small letters, heavy strokes, tight spacing and round ends. Most letters start from Nunito Sans, brought to these proportions; y, k, K,
G, Q, l, i, j, 6 and 9 are drawn here. y, k and K have a slanted cut, like the gap in the cross of the logo. Nunito Sans is under the SIL
Open Font License 1.1, which also covers these fonts (OFL.txt).

Needs Python 3 with fontTools, shapely and numpy. Run: python3 assets/fonts/build.py [name ...]   Writes res/font/, and the copies for Android.
"""
import math
import sys
import unicodedata
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.ttLib import TTFont
from fontTools.ttLib.scaleUpem import scale_upem
from shapely import transform
from shapely.affinity import rotate, scale, translate
from shapely.geometry import Polygon, box
from shapely.ops import unary_union

import numpy as np

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
from outline import S, at, flat, outline, soften  # noqa: E402

SOURCE = HERE.parents[1] / 'apps/desktop-native/assets/fonts'
OUT = HERE / 'res/font'
# The Android apps use the system's Roboto beside these fonts, so their copies have its line height. Nothing else differs (tools/test_fonts.py).
ANDROID = HERE.parents[1] / 'apps/android/ui-common/src/main/res/font'
ANDROID_FONTS = 'Display Bold', 'Title Bold', 'Title SemiBold', 'Text Bold', 'Text SemiBold', 'Text Regular'
ROBOTO = .9277, .2441            # up and down, in parts of the em

# source: weight of Nunito Sans; cap, low: how much capitals and small letters gain on every side; ends: corner radius; cut: width of the slanted gap in y, k and K (0 is none); air: space between letters, 1 is Display Heavy's; share: how
# much of WIDE is taken over; high: heights of x and l
FONTS = {
    'Display Heavy': dict(weight=900, source=850, cap=23, low=11, ends=72, cut=26, air=1, share=1, high=(535, 755)),
    'Display Bold': dict(weight=700, source=800, cap=4, low=1, ends=62, cut=26, air=1.25, share=1, high=(530, 750)),
    'Title Bold': dict(weight=700, source=800, cap=7, low=4, ends=58, cut=30, air=1.6, share=.8, high=(530, 745)),
    'Title SemiBold': dict(weight=600, source=650, cap=6, low=4, ends=50, cut=34, air=1.75, share=.8, high=(526, 742)),
    'Text Bold': dict(weight=700, source=750, cap=0, low=0, ends=48, cut=0, air=None, share=.3, high=(522, 730)),
    'Text SemiBold': dict(weight=600, source=650, cap=0, low=0, ends=40, cut=0, air=None, share=.3, high=(522, 730)),
    'Text Regular': dict(weight=400, source=500, cap=0, low=0, ends=32, cut=0, air=None, share=.3, high=(522, 730)),
}
# The letter widths of Display Heavy.
WIDE = dict(M=805, S=538, a=502, m=762, e=500, t=375, o=525, n=480, A=700, B=592, C=598, D=645, E=495, F=488, H=598, I=208, J=412, L=438, N=632, O=722, P=552,
            R=580, T=530, U=608, V=670, W=960, X=618, Y=630, Z=558, b=572, c=462, d=578, f=415, g=575, h=520, p=560, q=542, r=358, s=415, u=512, v=550, w=798,
            x=535, z=460)
WIDE.update({'0': 590, '1': 438, '2': 510, '3': 528, '4': 588, '5': 515, '7': 510, '8': 568})


def file_name(name):
    return f'mygs_{name.lower().replace(" ", "_")}.ttf'


def path(*items):
    """A closed outline. (x, y) sharp corner, (x, y, r) round corner, (x1, y1, x2, y2, x, y) curve to x, y."""
    corners = [(p[-2:] if len(p) == 6 else p[:2]) for p in items]
    out, n = [], len(items)
    for i, p in enumerate(items):
        if len(p) == 6:
            a = out[-1]
            out += [at((a, p[:2], p[2:4], p[4:]), t / 60) for t in range(1, 61)]
        elif len(p) == 2 or not p[2]:
            out.append(p[:2])
        else:
            q, nxt = corners[i - 1], corners[(i + 1) % n]
            if len(items[(i + 1) % n]) == 6:
                nxt = items[(i + 1) % n][:2]
            la, lb = math.dist(p[:2], q), math.dist(p[:2], nxt)
            u, v = ((q[0] - p[0]) / la, (q[1] - p[1]) / la), ((nxt[0] - p[0]) / lb, (nxt[1] - p[1]) / lb)
            half = math.acos(max(-1, min(1, u[0] * v[0] + u[1] * v[1]))) / 2
            cut = min(p[2] / math.tan(half), la * .49, lb * .49)
            a, b = (p[0] + u[0] * cut, p[1] + u[1] * cut), (p[0] + v[0] * cut, p[1] + v[1] * cut)
            k = .5523 if half > .6 else .62
            out += [at((a, (a[0] + (p[0] - a[0]) * k, a[1] + (p[1] - a[1]) * k), (b[0] + (p[0] - b[0]) * k, b[1] + (p[1] - b[1]) * k), b), t / 30) for t in range(31)]
    return Polygon(out).buffer(0)


def oval(cx, cy, rx, ry, square=2.0):
    """An ellipse; above 2 it becomes a little fuller, like the bowls of these fonts."""
    pts = []
    for i in range(400):
        t = math.tau * i / 400
        c, s = math.cos(t), math.sin(t)
        pts.append((cx + rx * math.copysign(abs(c) ** (2 / square), c), cy + ry * math.copysign(abs(s) ** (2 / square), s)))
    return Polygon(pts)


def drawn(p, thin_low, thin_cap):
    """The letters drawn here, in the heaviest weight, then thinned until their strokes match the rest."""
    thin, cut, e = thin_low, p['cut'], p['ends']
    X, UP = 535, 755

    def lean(shape, share=1, wide=True):
        """Thinner strokes at the same outer height, and the same outer width when `wide`."""
        t = thin * share
        if not t:
            return shape
        x0, y0, x1, y1 = shape.bounds
        q = shape.buffer(-t, join_style='mitre')
        a0, b0, a1, b1 = q.bounds
        q = scale(q, 1, (y1 - y0) / (b1 - b0), origin=(0, b0))
        q = translate(q, 0, y0 - b0)
        return translate(scale(q, (x1 - x0 - t * .8) / (a1 - a0), 1, origin=(a0, 0)), x0 - a0, 0) if wide else q

    out = {}
    stem = lambda x, w, top: box(x, 0, x + w - 2 * thin, top)
    out['l'] = soften(stem(0, 182, UP), e)
    out['ı'] = soften(stem(0, 182, X), e)
    dot_y = X + 26 + 86 + (p['air'] - 1) * 20
    dot = lambda x: oval(x, dot_y, 95 - thin * .7, 86 - thin * .6, 2.15)
    mid = lambda s: (s.bounds[0] + s.bounds[2]) / 2
    out['i'] = unary_union([out['ı'], dot(mid(out['ı']))])
    hook = path((132, X), (314, X), (314, -10), (314, -155, 240, -233, 120, -233), (45, -233, 0, -195, 0, -142), (0, -85, 32, -55, 80, -55), (118, -55, 132, -38, 132, 2))
    hook = soften(lean(hook, wide=False), e)
    out['j'] = unary_union([hook, dot(hook.bounds[2] - (182 - 2 * thin) / 2)])

    # y: two strokes and a soft hook; the cut runs under the left stroke, like the gap in the cross of the logo
    long = path((365, X), (544, X), (338, -28), (300, -130, 235, -235, 118, -235), (52, -235, 14, -200, 14, -150), (14, -96, 42, -64, 88, -64), (150, -64, 172, -20, 196, 33))
    arm = path((-14, X), (176, X), (290, 200), (262, 100), (169, 41))
    whole = unary_union([arm, long])
    if cut:
        # The arm's lower corner, found again after thinning: the cut starts there.
        inner = whole.buffer(-thin, join_style='mitre') if thin else whole
        corner = min(inner.exterior.coords, key=lambda q: math.dist(q, (169, 41 + thin)))
        x0, y0, x1, y1 = whole.bounds
        a0, b0, a1, b1 = inner.bounds
        a = (x0 + (corner[0] - a0) * (x1 - x0 - thin * .8) / (a1 - a0), y0 + (corner[1] - b0) * (y1 - y0) / (b1 - b0))
        whole = lean(whole)
        slope = math.atan2(65, 93)
        u, v = (math.cos(slope), math.sin(slope)), (math.sin(slope), -math.cos(slope))
        reach, start = 128 - thin * 1.6, -90
        gap = Polygon([(a[0] + u[0] * start, a[1] + u[1] * start), (a[0] + u[0] * reach, a[1] + u[1] * reach),
                       (a[0] + u[0] * reach + v[0] * cut, a[1] + u[1] * reach + v[1] * cut), (a[0] + u[0] * start + v[0] * cut, a[1] + u[1] * start + v[1] * cut)])
        keep = whole.difference(gap)
        keep = max(getattr(keep, 'geoms', [keep]), key=lambda g: g.area)
        assert keep.area > whole.area * .94, ('the cut takes a piece off the y', keep.area / whole.area)
        whole = keep
    out['y'] = tops(lean(whole) if not cut else whole, e, X)

    # k and K: the leg stands free of the arm
    def kay(high, w, arm_pts, leg_pts):
        # the arm and leg move left with the thinner stem, so the letter closes up like its neighbours
        st = stem(0, w, high)
        ar, le = (translate(lean(Polygon(q), .9, wide=False), -thin * .7, 0) for q in (arm_pts, leg_pts))
        body = soften(unary_union([st, ar]), e)
        if cut:
            leg = le.difference(unary_union([st, ar]).buffer(cut, join_style='mitre'))
            leg = max(getattr(leg, 'geoms', [leg]), key=lambda g: g.area)
            return unary_union([body, feet(leg, e)])
        return soften(unary_union([st, ar, le]), e)
    out['k'] = kay(UP, 190, [(90, 74), (90, 270), (352, X), (588, X)], [(150, 297), (290, 385), (582, 0), (378, 0)])
    thin = thin_cap                             # capitals and digits from here on
    out['K'] = kay(705, 206, [(100, 113), (100, 352), (430, 705), (690, 705)], [(150, 375), (290, 497), (668, 0), (440, 0)])

    # G: a round C with a level bar
    left = oval(345, 352, 345, 376, 2.08)
    outer = unary_union([left.intersection(box(-9, -50, 345.1, 800)), oval(345, 352, 322, 376, 2.2).intersection(box(345, -50, 900, 800))])
    ring = outer.difference(oval(338, 356, 158, 200, 2.05)).difference(Polygon([(400, 428), (400, 462), (700, 640), (900, 640), (900, 428)]))
    bar = path((318, 268, 80), (318, 428, 80), (667, 428, 105), (664, 268), (480, 268))
    ring = unary_union([ring, bar])
    out['G'] = soften(lean(ring, .82), e + 6)

    big = oval(361, 350, 361, 362, 2.08).difference(oval(361, 350, 158, 170, 2.05))
    tail = path((330, 60), (345, -5), (395, -100, 432, -152, 508, -152), (582, -152, 630, -108, 630, -52), (630, -14, 604, 8, 572, 8), (545, 8, 538, 28, 575, 70))
    out['Q'] = unary_union([lean(big, .82), lean(tail, .7)]) if thin else unary_union([big, tail])

    six = unary_union([oval(275, 232, 275, 250, 2.08), path((0, 232), (0, 415, 125, 612, 268, 705), (478, 705), (250, 462), (275, 232))])
    six = soften(lean(six.difference(oval(275, 232, 90, 92, 2.05)), .82), e)
    out['6'] = six
    out['9'] = rotate(six, 180, origin=((six.bounds[0] + six.bounds[2]) / 2, 352))
    return out


class Drawn:
    """A finished glyph that flat() can read."""
    def __init__(self, glyph, table):
        self.glyph, self.table = glyph, table

    def draw(self, pen):
        self.glyph.draw(pen, self.table)


def tops(shape, e, high):
    """Round the stroke ends at the top; the corners along the cut stay crisp."""
    upper = soften(shape, e)
    return unary_union([upper.intersection(box(-999, high * .45, 2000, 2000)), shape.intersection(box(-999, -999, 2000, high * .45 + .01))])


def feet(shape, e):
    lower = soften(shape, e)
    cutoff = 118
    return unary_union([lower.intersection(box(-999, -999, 2000, cutoff)), shape.intersection(box(-999, cutoff - .01, 2000, 2000))])


def levels(pairs):
    """Move heights: straight steps between the given (from, to) pairs, unchanged steps outside them."""
    src, dst = map(np.array, zip(*sorted(pairs)))

    def f(xy):
        y = xy[:, 1]
        out = np.interp(y, src, dst)
        out = np.where(y < src[0], y - src[0] + dst[0], np.where(y > src[-1], y - src[-1] + dst[-1], out))
        return np.column_stack([xy[:, 0], out])
    return f


def dense(shape):
    return shape.segmentize(12)


def build(name, p):
    font = TTFont(SOURCE / f'NunitoSans-{p["source"]}.ttf', recalcTimestamp=False)
    glyphs, cmap = font.getGlyphSet(), font.getBestCmap()
    heavy = TTFont(SOURCE / 'NunitoSans-850.ttf')
    hglyphs = heavy.getGlyphSet()
    char = {n: chr(c) for c, n in sorted(cmap.items(), reverse=True)}
    high, tall = p['high']
    text = p['air'] is None
    shapes, wide, sides = {}, {}, {}
    for n in font.getGlyphOrder():
        shape, width = flat(glyphs, n), font['hmtx'][n][0]
        ch = char.get(n, '')
        base = unicodedata.normalize('NFD', ch)[:1] or ch
        if shape.is_empty:
            shapes[n], wide[n], sides[n] = shape, width, None
            continue
        x0, _, x1, _ = shape.bounds
        sides[n] = (x0, width - x1)
        small = base.islower() or ch in 'ıªº'
        gain = p['low'] if small else p['cap'] if ch.isalnum() or base.isalpha() else round(p['cap'] * .55)
        if ch in '¹²³¼½¾™©®ªº¸':
            gain = round(gain * .2)             # tiny signs would fill in
        shape = shape.buffer(gain, join_style='mitre', mitre_limit=2.5) if gain else shape
        if small:
            shape = transform(dense(shape), levels([(-181 - gain, -206), (-gain, 0), (484 + gain, high), (705 + gain, tall)])).simplify(.03)
        elif gain:
            shape = transform(dense(shape), levels([(-gain, 0), (705 + gain, 705)])).simplify(.03)
        if base in WIDE and (ch.isalnum()):
            hx = flat(hglyphs, cmap[ord(base)]).bounds
            mine_w = flat(glyphs, cmap[ord(base)]).bounds
            grow = {True: 11, False: 23}[small] * 2
            ratio = WIDE[base] / (hx[2] - hx[0] + grow)
            ratio = 1 + (ratio - 1) * p['share']
            plain = mine_w[2] - mine_w[0] + 2 * gain
            target = plain * ratio
            shape = scale(shape, target / plain, 1, origin=(0, 0))
            done = soften(shape, p['ends'])
            if len(ch) == 1 and base == ch:         # rounding takes a little off slanted strokes; give it back
                lost = target - (done.bounds[2] - done.bounds[0])
                shape = scale(shape, (target + lost) / target, 1, origin=(0, 0))
                done = soften(shape, p['ends'])
            shape = done
        else:
            shape = soften(shape, p['ends'])
        shapes[n] = shape
        wide[n] = width

    def stroke(ch):
        """The width of a letter's first upright stroke."""
        part = shapes[cmap[ord(ch)]].intersection(box(-99, 140, 2000, 141))
        first = min(getattr(part, 'geoms', [part]), key=lambda g: g.bounds[0]).bounds
        return first[2] - first[0]
    mine = {} if text else drawn(p, max(0, (182 - stroke('n')) / 2), max(0, (206 - stroke('H')) / 2))
    for ch, shape in mine.items():
        shapes[cmap[ord(ch)]] = shape
    if mine:                                    # accented letters on the drawn y and i
        for ch in 'ýÿìíîï':
            n, body = cmap[ord(ch)], shapes[cmap[ord('y' if ch in 'ýÿ' else 'ı')]]
            mark = shapes[n].intersection(box(-999, high + 22, 2000, 2000))
            shift = {'ì': -18, 'í': 18, 'ý': 18}.get(ch, 0)
            shapes[n] = unary_union([body, translate(mark, mid_top(body, high) + shift - (mark.bounds[0] + mark.bounds[2]) / 2)])

    scale_upem(font, 1000 * S)
    if not text:
        for t in ('GPOS',):
            del font[t]
    place, wrong = {}, []
    digits = [cmap[ord(c)] for c in '0123456789']
    full = max(shapes[n].bounds[2] - shapes[n].bounds[0] for n in digits)
    for n, shape in shapes.items():
        if shape.is_empty:
            w = wide[n]
            if char.get(n) in (' ', '\u00a0'):
                w = {None: w + 8}.get(p['air'], 196 + 22 * ((p['air'] or 0) - 1))
            font['hmtx'][n] = (round(w * S), 0)
            continue
        x0, _, x1, _ = shape.bounds
        if wide[n] == 0:                        # a mark that sits on the letter before it
            dx, adv = 0, 0
        elif n in digits:
            adv = full + (34 * p['air'] if not text else 74)
            dx = (adv - x0 - x1) / 2
        elif text:
            l, r = sides[n]
            dx, adv = l + 7 - x0, l + r + x1 - x0 + 14
        else:
            l, r = (float(np.interp(q, [-17, 31, 55, 74, 110], [8, 20, 37, 46, 62])) * p['air'] for q in sides[n])
            if char.get(n) in ('l', 'i', 'ı', 'j'):
                l, r = (37 * p["air"],) * 2 if char[n] != 'j' else (-56, 37 * p["air"])
            if char.get(n) in ('y', 'k', 'K', 'ý', 'ÿ'):
                l, r = (5 * p['air'] if char[n] in 'yýÿ' else 37 * p["air"]), 8 * p["air"]
            dx, adv = l - x0, l + r + x1 - x0
        font['glyf'][n] = outline(shape, dx)
        back = flat({n: Drawn(font['glyf'][n], font['glyf'])}, n)         # the finished curves must be the drawing
        off = back.symmetric_difference(translate(scale(shape, S, S, origin=(0, 0)), dx * S, 0)).area / S / S
        if off > 40 + shape.area * .006:
            wrong.append((char.get(n, n), round(off / shape.area, 3)))
        font['hmtx'][n] = (round(adv * S), round((x0 + dx) * S))
        if char.get(n) and adv:
            place[char[n]] = (shape, dx, adv)
    assert not wrong, (name, wrong)
    if not text:
        addOpenTypeFeaturesFromString(font, kerning(place, cmap, p['air']))
    family, style = name.split()
    # Old programs know only Regular and Bold; other weights get a family name of their own for them.
    linked = style in ('Regular', 'Bold')
    for i in (1, 2, 3, 4, 6, 16, 17, 21, 22, 25):
        font['name'].removeNames(nameID=i)
    names = {1: f'MyGS {family}' if linked else f'MyGS {family} {style}', 2: style if linked else 'Regular', 3: f'2.000;MyGS{family}-{style}', 4: f'MyGS {family} {style}',
             6: f'MyGS{family}-{style}', 16: f'MyGS {family}', 17: style}
    for i, words in names.items():
        font['name'].setName(words, i, 3, 1, 0x409)
    font['OS/2'].usWeightClass = p['weight']
    font['OS/2'].fsSelection = (font['OS/2'].fsSelection & ~0x61) | (0x20 if style == 'Bold' else 0x40)
    font['head'].macStyle = int(style == 'Bold')
    font['OS/2'].sxHeight = round(high * S)
    font['name'].setName(font['name'].getDebugName(0) + '. Changed into the MyGS fonts, Copyright 2026 MyGS contributors', 0, 3, 1, 0x409)
    font.recalcTimestamp = False        # the same script writes the same bytes
    OUT.mkdir(parents=True, exist_ok=True)
    font.save(OUT / file_name(name))
    if name in ANDROID_FONTS:
        copy = TTFont(OUT / file_name(name), recalcTimestamp=False)
        up, down = (round(v * copy['head'].unitsPerEm) for v in ROBOTO)
        for table, high, low, gap in (('hhea', 'ascent', 'descent', 'lineGap'), ('OS/2', 'sTypoAscender', 'sTypoDescender', 'sTypoLineGap')):
            for field, value in ((high, up), (low, -down), (gap, 0)):
                setattr(copy[table], field, value)
        ANDROID.mkdir(parents=True, exist_ok=True)
        copy.save(ANDROID / file_name(name))
    return name


def mid_top(body, high):
    """Where an accent belongs: over the middle of the letter's top."""
    x0, _, x1, _ = body.intersection(box(-999, high - 120, 2000, high + 5)).bounds
    return (x0 + x1) / 2


def kerning(place, cmap, air):
    """Pairs that stand further apart than two straight stems move together; pairs that come too close move apart."""
    want, close, step = 68 * air, 24 * air, 20
    letters = [c for c in place if c.isalpha() or c in '.,\'"’‘“”-–—!?&']

    def edges(c):
        shape, dx, adv = place[c]
        shape = shape.simplify(1)       # enough for measuring gaps
        lo, hi = {}, {}
        for y in range(-260, 960, step):
            part = shape.intersection(box(-999, y - 40, 3000, y + step + 40))
            if not part.is_empty:
                lo[y], hi[y] = part.bounds[0] + dx, adv - part.bounds[2] - dx
        return lo, hi
    side = {c: edges(c) for c in letters}
    keys = {c: (np.array([side[c][0].get(y, 999.) for y in range(-260, 960, step)]), np.array([side[c][1].get(y, 999.) for y in range(-260, 960, step)])) for c in letters}
    rules = []
    for a in letters:
        for b in letters:
            gap = min(float((keys[a][1] + keys[b][0]).min()), 190.)
            move = -min(100, (gap - want) * .85) if gap > want else (close - gap if gap < close else 0)
            if abs(move) > 6:
                rules.append(f'pos {cmap[ord(a)]} {cmap[ord(b)]} {round(move * S)};')
    return 'feature kern {\n' + '\n'.join(rules) + '\n} kern;'


if __name__ == '__main__':
    chosen = sys.argv[1:] or list(FONTS)      # python3 build.py "Display Heavy" builds one
    with ProcessPoolExecutor() as pool:
        print(*pool.map(build, chosen, [FONTS[n] for n in chosen]), sep=', ')
    # Self-check: nothing the apps' font has today is missing, line height is the same, digits are equally wide.
    today = TTFont(SOURCE / 'NunitoSans-500.ttf')
    for name in FONTS:
        f = TTFont(OUT / file_name(name))
        cm = f.getBestCmap()
        assert set(today.getBestCmap()) <= set(cm), name
        assert (f['hhea'].ascent, f['hhea'].descent) == (today['hhea'].ascent * S, today['hhea'].descent * S), name
        assert len({f['hmtx'][cm[ord(c)]][0] for c in '0123456789'}) == 1, name
