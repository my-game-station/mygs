"""Validate and rasterize every MyGS asset and package the C2 Flow family."""
import io
import json
import re
import subprocess
import sys
import zipfile
import xml.etree.ElementTree as ET

sys.dont_write_bytecode = True
from PIL import Image, ImageChops
from build import ROOT, STYLES, tag
from sheet import sheet

LAYOUTS = ('icon', 'wordmark', 'horizontal', 'horizontal-reversed',
           'stacked', 'stacked-reversed', 'app-icon')
# The window, the installed icon and About's shadow need pixels; everything else is an SVG.
PIXELS = ('app-icon-color', 'icon-color')
seen = set()


def render(path, width):
    data = subprocess.check_output(['rsvg-convert', str(path), '-w', str(width)])
    image = Image.open(io.BytesIO(data)).convert('RGBA')
    assert image.width == width and image.getbbox(), path
    return data, image


def validate(path, gray=False):
    data = path.read_text()
    root = ET.fromstring(data)
    title = root.find('{*}title')
    assert title is not None and title.text.startswith('MyGS '), path
    assert title.get('id') and title.get('id') == root.get('aria-labelledby'), path
    assert 'font' not in data.lower() and '\u2014' not in data, path
    ids = [e.get('id') for e in root.iter() if e.get('id')]
    assert len(ids) == len(set(ids)) and seen.isdisjoint(ids), path
    seen.update(ids)
    assert set(re.findall(r'url\(#([^)]+)\)', data)) <= set(ids), path
    for e in root.iter():
        assert tag(e) in {'svg', 'title', 'g', 'path', 'rect', 'defs', 'linearGradient', 'stop'}, path
        if gray:
            for key in ('fill', 'stroke', 'stop-color'):
                value = e.get(key, '')
                if value.startswith('#'):
                    r, g, b = bytes.fromhex(value[1:])
                    assert r == g == b, (path, value)


def export(original):
    png = ROOT / 'png'
    png.mkdir(exist_ok=True)
    manifest = json.loads((ROOT / 'manifest.json').read_text())
    names = {f'{layout}-{style}' for layout in LAYOUTS for style in STYLES}
    assert manifest['styles'] == STYLES and len(manifest['assets']) == len(names) == 49
    assert names == {item['name'] for item in manifest['assets']}
    assert names == {f.stem for f in (ROOT / 'svg').glob('*.svg')}
    for item in manifest['assets']:
        name = item['name']
        path = ROOT / f'svg/{name}.svg'
        gray = item['style'].startswith('grayscale')
        validate(path, gray)
        width = 1024 if item['layout'] in ('icon', 'app-icon') else 1440
        data, image = render(path, width)
        if gray:
            r, g, b, _ = image.split()
            assert not ImageChops.difference(r, g).getbbox(), path
            assert not ImageChops.difference(g, b).getbbox(), path
        if name == 'icon-color':
            assert render(path, 720)[1].tobytes() == original, path
        if name == 'app-icon-color':
            # What the desktop window and the packages ship is the app icon with the blue box.
            data = render(ROOT / 'app-icon/app-icon.svg', width)[0]
        if name in PIXELS:
            (png / f'{name}.png').write_bytes(data)
    assert set(PIXELS) == {f.stem for f in png.glob('*.png')}
    subprocess.run(['rsvg-convert', '-o', str(ROOT / 'preview.png')],
                   input=sheet(ROOT, manifest), check=True)
    print('C2 Flow: 49 SVGs passed, including 14 neutral grayscale renders.')
    print('Color icon matches the approved ribbon pixel for pixel at 720 px.')


def package():
    files = [ROOT / name for name in ('LICENSE', 'README.md', 'manifest.json', 'preview.png')]
    for folder, suffixes in [('source', ('.py', '.svg')), ('svg', ('.svg',)),
                             ('png', ('.png',)), ('modules', ('.py', '.svg'))]:
        files.extend(p for p in (ROOT / folder).iterdir() if p.suffix in suffixes)
    archive = ROOT / 'mygs-logo-pack.zip'
    with zipfile.ZipFile(archive, 'w') as pack:
        for path in sorted(files):
            # Use fixed timestamps so rebuilding unchanged artwork yields the same archive.
            entry = zipfile.ZipInfo(f'{archive.stem}/{path.relative_to(ROOT).as_posix()}')
            entry.external_attr = 0o100644 << 16
            pack.writestr(entry, path.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)
    print(f'Created {archive.name} with {len(files)} files.')


if __name__ == '__main__':
    if not __debug__:
        sys.exit('Run without -O to enable validation.')
    for source in (ROOT / 'source').glob('*.svg'):
        validate(source)
        render(source, 720)
    original = render(ROOT / 'source/approved-symbol.svg', 720)[1].tobytes()
    export(original)
    for script in ('fold.py', 'input_icons.py'):
        subprocess.run([sys.executable, str(ROOT / 'modules' / script)], check=True)
    package()
