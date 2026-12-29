"""Writes the name MyGS in MyGS Display Heavy as outlines: source/wordmark.svg and the name in app-icon/logo.svg and logo-on-light.svg.

Run it only when the font changes, from assets/brand/: python3 source/lettering.py   Needs fontTools. The logos themselves hold outlines only.
"""
import re
from pathlib import Path

from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont

ROOT = Path(__file__).resolve().parent.parent
FONT = ROOT.parent / 'fonts/res/font/mygs_display_heavy.ttf'
TOP, HIGH = 2.25, 45.5      # the capitals' place in the drawing
LOW_TIP, HIGH_TIP = -16, 736        # round letters reach a little below and above the straight ones
EDGE = 1.25                 # free space on the left and right
AIR = .35                   # a little more room between letters than in running text
WORD = 'MyGS'


def lettering():
    """The four outlines, the left edge of the G, the right edge of the S."""
    font = TTFont(FONT)
    glyphs, cmap = font.getGlyphSet(), font.getBestCmap()
    em = font['head'].unitsPerEm / 1000
    k = HIGH / ((HIGH_TIP - LOW_TIP) * em)
    base = TOP + HIGH + LOW_TIP * em * k
    kern = {}
    for lookup in font['GPOS'].table.LookupList.Lookup:
        for sub in lookup.SubTable:
            sub = getattr(sub, 'ExtSubTable', sub)
            if hasattr(sub, 'PairSet'):
                for first, pairs in zip(sub.Coverage.glyphs, sub.PairSet):
                    kern.update({(first, p.SecondGlyph): p.Value1.XAdvance for p in pairs.PairValueRecord if p.Value1})
    paths, edges, x, before = [], [], None, None
    for name in (cmap[ord(c)] for c in WORD):
        box = BoundsPen(glyphs)
        glyphs[name].draw(box)
        x = EDGE - box.bounds[0] * k if x is None else x + kern.get((before, name), 0) * k + AIR
        pen = SVGPathPen(glyphs, lambda v: f'{v:.3f}'.rstrip('0').rstrip('.'))
        glyphs[name].draw(TransformPen(pen, (k, 0, 0, -k, x, base)))
        paths.append(pen.getCommands())
        edges.append((x + box.bounds[0] * k, x + box.bounds[2] * k))
        x += glyphs[name].width * k
        before = name
    return paths, edges[2][0], edges[3][1]


def main():
    paths, left, right = lettering()
    width = round(right + EDGE)
    # build.py colours the last two letters and runs their gradient between the two edges.
    (ROOT / 'source/wordmark.svg').write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} 62" role="img" aria-labelledby="mygs-lettering-title" data-gs="{left:.1f} {right:.1f}">\n'
        '  <title id="mygs-lettering-title">MyGS lettering</title>\n  <g fill="#F3F6FA">\n'
        + ''.join(f'    <path d="{p}"/>\n' for p in paths) + '  </g>\n</svg>\n')
    for name, ink in (('logo', '#f3f6fa'), ('logo-on-light', '#1a202a')):
        file = ROOT / f'app-icon/{name}.svg'
        box = file.read_text().split('<defs><linearGradient id="w3"')[0]
        whole = round(290 + 2.35 * (width - EDGE) + 15.3)
        box = re.sub(r'viewBox="0 0 \d+ 256"', f'viewBox="0 0 {whole} 256"', box, count=1)
        file.write_text(
            box + f'<defs><linearGradient id="w3" gradientUnits="userSpaceOnUse" x1="{left:.1f}" y1="0" x2="{right:.1f}" y2="50"><stop offset="0" stop-color="#6db0ff"/>'
            '<stop offset="1" stop-color="#2f6fe0"/></linearGradient></defs><g transform="translate(290 82) scale(2.35000)">'
            f'<g fill="{ink}">' + ''.join(f'<path d="{p}"/>' for p in paths[:2]) + '</g><g fill="url(#w3)">' + ''.join(f'<path d="{p}"/>' for p in paths[2:]) + '</g></g></svg>\n')
    print(f'MyGS lettering: {width} wide; box logo {whole} by 256')


if __name__ == '__main__':
    main()
