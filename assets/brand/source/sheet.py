"""Contact sheet captions are hand-drawn centerlines on a 6 by 9 grid."""

GLYPHS = {
    '2': 'M0 2.2Q.3 0 3 0Q6 0 6 2.3Q6 3.6 4.4 5L0 9H6',
    'A': 'M0 9L3 0L6 9M1 6H5',
    'B': 'M0 9V0H3.5C6.6 0 6.6 4.4 3.5 4.4H0M3.5 4.4C7 4.4 7 9 3.5 9H0',
    'C': 'M6 1Q5 0 3 0Q0 0 0 3V6Q0 9 3 9Q5 9 6 8',
    'D': 'M0 9V0H2Q6 0 6 4V5Q6 9 2 9Z',
    'E': 'M6 0H0V9H6M0 4.5H5',
    'F': 'M6 0H0V9M0 4.5H5',
    'G': 'M6 1Q5 0 3 0Q0 0 0 3V6Q0 9 3 9Q5 9 6 8V5H3.5',
    'H': 'M0 0V9M6 0V9M0 4.5H6',
    'I': 'M3 0V9',
    'K': 'M0 0V9M6 0L0 5.5M2.5 3.3L6 9',
    'L': 'M0 0V9H6',
    'M': 'M0 9V0L3 5L6 0V9',
    'N': 'M0 9V0L6 9V0',
    'O': 'M0 3Q0 0 3 0Q6 0 6 3V6Q6 9 3 9Q0 9 0 6Z',
    'P': 'M0 9V0H3.5C7 0 7 5 3.5 5H0',
    'R': 'M0 9V0H3.5C7 0 7 5 3.5 5H0M3 5L6 9',
    'S': 'M5.7 1C4 -1 0 -.1 0 2.3C0 5.5 6 3.5 6 6.7C6 9.1 2 10 .2 8',
    'T': 'M0 0H6M3 0V9',
    'U': 'M0 0V6Q0 9 3 9Q6 9 6 6V0',
    'V': 'M0 0L3 9L6 0',
    'W': 'M0 0L1 9L3 4L5 9L6 0',
    'Y': 'M0 0L3 5L6 0M3 5V9',
    'Z': 'M0 0H6L0 9H6',
    '/': 'M0 10L6 -1',
}


def caption(words, x, y, size=1.45, color='#F3F6FA', center=False):
    if center:
        x -= (len(words) * 10 - 4) * size / 2
    paths = ''.join(f'<path transform="translate({i*10} 0)" d="{GLYPHS[ch]}"/>'
                    for i, ch in enumerate(words.upper()) if ch != ' ')
    return (f'<g transform="translate({x} {y}) scale({size})" fill="none" stroke="{color}" '
            f'stroke-width="1.4" stroke-linejoin="round" stroke-linecap="round">{paths}</g>')


def sheet(root, manifest):
    def sample(name, x, y, w, h):
        data = (root / f'svg/{name}.svg').read_text()
        return data.replace('<svg ', f'<svg x="{x}" y="{y}" width="{w}" height="{h}" ', 1)

    # The large hero has its own paint servers even when the same logo appears below.
    hero = sample('horizontal-color', 44, 0, 850, 324).replace('mygs-', 'hero-mygs-')
    parts = ['<svg xmlns="http://www.w3.org/2000/svg" width="2048" height="1752">',
             '<rect width="2048" height="1752" fill="#151A21"/>', hero,
             caption('MY GAME STATION', 1420, 109, 1.7, '#4C8DFF'),
             caption(f"C2 / {manifest['option']}", 1420, 159, 4.3)]
    columns = [('icon', 324, 156), ('wordmark', 564, 286),
               ('horizontal', 922, 378), ('horizontal-reversed', 1320, 378),
               ('stacked', 1611, 160), ('stacked-reversed', 1780, 160),
               ('app-icon', 1941, 156)]
    titles = ['ICON', 'WORDMARK', 'HORIZONTAL', 'REVERSED', 'STACKED', 'REVERSED', 'APP ICON']
    for title, (_, x, _) in zip(titles, columns):
        parts.append(caption(title, x, 342, 1.35, '#F3F6FA', True))
    for i, (style, config) in enumerate(manifest['styles'].items()):
        y = 384 + i * 192
        ink = '#151A21' if style in ('color-on-light', 'grayscale-on-light', 'dark') else '#F3F6FA'
        parts.append(f'<rect x="24" y="{y}" width="2000" height="180" rx="18" '
                     f'fill="{config["background"]}" stroke="#242C38" stroke-width="3"/>')
        name, _, light = style.partition('-on-')
        parts.append(caption(name.replace('-', ' '), 56, y + (67 if light else 83), 1.6, ink))
        if light:
            parts.append(caption('ON LIGHT', 56, y + 99, 1.25, ink))
        for layout, x, width in columns:
            if layout == 'app-icon':
                parts.append(f'<rect x="{x-80}" y="{y+5}" width="160" height="170" rx="14" '
                             'fill="#242C38"/>')
                width = 128
            parts.append(sample(f'{layout}-{style}', x-width/2, y+7, width, 166))
    return ''.join(parts + ['</svg>']).encode()
