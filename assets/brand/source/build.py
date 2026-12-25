"""Build the MyGS C2 Flow family from the approved ribbon and editable lettering."""
import copy
import json
from pathlib import Path
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parent.parent
NS = 'http://www.w3.org/2000/svg'
ET.register_namespace('', NS)
SYMBOL = ET.parse(ROOT / 'source/approved-symbol.svg').getroot()
WORD = ET.parse(ROOT / 'source/wordmark.svg').getroot()
STYLES={
 'color':{'text':'#F3F6FA','background':'#151A21','symbol':'color'},
 'color-on-light':{'text':'#151A21','background':'#F3F6FA','symbol':'color'},
 'grayscale':{'text':'#F5F5F5','background':'#1B1B1B','symbol':'gray'},
 'grayscale-on-light':{'text':'#1B1B1B','background':'#F5F5F5','symbol':'gray'},
 'white':{'text':'#FFFFFF','background':'#151A21','symbol':'#FFFFFF'},
 'dark':{'text':'#151A21','background':'#F3F6FA','symbol':'#151A21'},
 'flat-blue':{'text':'#4C8DFF','background':'#151A21','symbol':'#4C8DFF'}}


def tag(e):
    return e.tag.rsplit('}', 1)[-1]


def content(master):
    return [copy.deepcopy(e) for e in master if tag(e) not in ('title', 'desc')]


def grey(value):
    if len(value) != 7 or not value.startswith('#'):
        return value
    r, g, b = bytes.fromhex(value[1:])
    n = round(.2126*r + .7152*g + .0722*b)
    return '#' + f'{n:02X}' * 3


def symbol(prefix, x, y, size, mode):
    g = ET.Element('g', transform=f'translate({x:g} {y:g}) scale({size/360:g}) translate(0 22)')
    g.extend(content(SYMBOL))
    if mode not in ('color', 'gray'):
        for parent in list(g.iter()):
            for child in list(parent):
                if tag(child) == 'defs' or child.get('fill') == 'url(#mygs-source-icon-shadow)':
                    parent.remove(child)
        for e in g.iter():
            if tag(e) == 'path':
                e.set('fill', mode)
    elif mode == 'gray':
        for e in g.iter():
            for key in ('fill', 'stroke', 'stop-color'):
                if key in e.attrib:
                    e.set(key, grey(e.get(key)))
    for e in g.iter():
        for key, value in e.items():
            e.set(key, value.replace('mygs-source-', prefix + '-'))
    return g


def word(x, y, color, scale=1):
    g = ET.Element('g', transform=f'translate({x:g} {y:g}) scale({scale:g})')
    g.extend(content(WORD))
    for e in g.iter():
        for key in ('fill', 'stroke'):
            if e.get(key, 'none') != 'none':
                e.set(key, color)
    return g


def layouts(style, config):
    width = int(WORD.get('viewBox').split()[2])

    def mark(layout, x, y, size):
        return symbol(f'mygs-c2-{layout}-{style}', x, y, size, config['symbol'])

    def letters(x, y, scale=1):
        return word(x, y, config['text'], scale)

    # Align the capitals to the ribbon's center. Let the descender hang below.
    stack_x = (220 - width * .84) / 2
    tile = ET.Element('rect', width='256', height='256', rx='56', fill=config['background'])
    return {
        'icon': (360, 360, [mark('icon', 0, 0, 360)]),
        'wordmark': (width + 32, 94, [letters(16, 16)]),
        'horizontal': (width + 156, 144, [
            mark('horizontal', 16, 16, 112), letters(140, 47.5)]),
        'horizontal-reversed': (width + 156, 144, [
            letters(16, 47.5), mark('horizontal-reversed', width + 28, 16, 112)]),
        'stacked': (220, 260, [
            mark('stacked', 20, 12, 180), letters(stack_x, 192, .84)]),
        'stacked-reversed': (220, 260, [
            letters(stack_x, 16, .84), mark('stacked-reversed', 20, 80, 180)]),
        'app-icon': (256, 256, [tile, mark('app-icon', 16, 16, 224)]),
    }


def build():
    out = ROOT / 'svg'
    out.mkdir(exist_ok=True)
    entries = []
    for style, config in STYLES.items():
        for layout, (w, h, body) in layouts(style, config).items():
            name = f'{layout}-{style}'
            title = f'mygs-c2-{name}-title'
            svg = ET.Element(f'{{{NS}}}svg', {
                'viewBox': f'0 0 {w} {h}', 'role': 'img', 'aria-labelledby': title})
            ET.SubElement(svg, 'title', id=title).text = (
                f'MyGS C2 Flow {name.replace("-", " ")}')
            svg.extend(body)
            ET.indent(svg)
            (out / f'{name}.svg').write_text(ET.tostring(svg, encoding='unicode') + '\n')
            entries.append(dict(name=name, layout=layout, style=style,
                                viewBox=[w, h], background=layout == 'app-icon'))
    manifest = dict(option='Flow', selected_symbol='midpoint rotated -45 degrees counterclockwise',
                    styles=STYLES, assets=entries)
    (ROOT / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(f'C2 Flow: built {len(entries)} SVGs')


if __name__ == '__main__':
    build()
