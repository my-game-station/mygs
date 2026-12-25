"""Draws the store and emulator logos in the four styles of the platform logos: lines, flat
tones, grey and colour.

Steam, Epic Games, GOG and Amazon Games keep the shapes of their owners' marks (`marks/`, trademarks of
Valve, Epic Games, GOG and Amazon). KytyPS5 follows the project's own icon. AstroPort is our own robot with
the MyGS mark. No mask in the colour ones: Android's vectors know none. Run: python3 stores.py
"""
import pathlib
import re

HERE = pathlib.Path(__file__).parent
# The dark ground of the cuts, so that a logo looks the same on a page and on any cover.
INK = "#151a21"
WHITE, LIGHT, MIDDLE, DARK, BLACK = "#ffffff", "#c3c8d0", "#868d99", "#474d58", "#15171b"
GREY = ("#f4f7fb", "#8f9cb0")


def mark(name, index=0):
    return re.findall(r'\sd="([^"]+)"', (HERE / "marks" / f"{name}.svg").read_text())[index]


def paint(name, colours, line):
    """A gradient from the first colour to the second along `line`, and how to fill with it; one colour is plain."""
    if isinstance(colours, str):
        return "", colours
    x1, y1, x2, y2 = line
    return (
        f'<linearGradient id="{name}" gradientUnits="userSpaceOnUse" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}">'
        f'<stop stop-color="{colours[0]}"/><stop offset="1" stop-color="{colours[1]}"/></linearGradient>'
    ), f"url(#{name})"


def tile(fill):
    return f'<rect x="1.2" y="1.9" width="21.6" height="20.2" rx="3" fill="{fill}"/>'


def steam(ground, arm=INK):
    defs, fill = paint("g", ground, (0, 0, 14.4, 24))
    # The disc is open where the arm leaves it, so no light line closes the arm at the edge.
    return (
        f'<defs>{defs}</defs><path d="M1.055 10.9A11 11 0 1 1 1.503 15.3Z" fill="{fill}"/>'
        f'<path d="{mark("steam", 1)}" fill="{arm}" transform="translate(1 1) scale(.34375)"/>'
    )


def epicgames(shield, letters):
    # The letters are holes in the shield, so their colour lies under it.
    defs, fill = paint("g", shield, (3, 0, 17, 24))
    more, under = paint("w", letters, (4, 2, 18, 22))
    return (
        f'<defs>{defs}{more}</defs><g transform="translate(.6 .6) scale(.95)">'
        f'<path d="M3 2.4h18v16.9l-9 3.8-9-3.8z" fill="{under}"/><path d="{mark("epicgames")}" fill="{fill}"/></g>'
    )


def gog(ground, ink=INK):
    path = mark("gog")
    letters = "M4,24.5" + path[path.index("M4,24.5") + 7:]
    defs, fill = paint("g", ground, (0, 0, 14.4, 24))
    return (
        f'<defs>{defs}</defs>{tile(fill)}'
        f'<path d="{letters}" fill="{ink}" transform="translate(-.24 .84) scale(.72)"/>'
    )


def amazon(ground, ink=INK, smile=INK):
    path = mark("amazon")
    cut = path.index("M252.81,83")
    defs, fill = paint("g", ground, (2, 1, 16, 24))
    return (
        f'<defs>{defs}</defs>{tile(fill)}<g transform="translate(3 7.8) scale(.0618)">'
        f'<path d="{path[:cut]}" fill="{ink}"/><path d="{path[cut:]}" fill="{smile}"/></g>'
    )


def kytyps5(colours, ink=INK, inner=INK):
    body = (
        "M256 154C330 154 380 160 406 178C432 196 447 244 459 302C471 358 466 398 430 408C400 416 380 398 360 368"
        "L326 318C316 304 306 300 290 300L222 300C206 300 196 304 186 318L152 368C132 398 112 416 82 408"
        "C46 398 41 358 53 302C65 244 80 196 106 178C132 160 182 154 256 154Z"
    )
    ears = "M92 196L113 82Q117 70 128 77L224 152ZM420 196L399 82Q395 70 384 77L288 152Z"
    inside = "M121 150L130 106L172 138ZM391 150L382 106L340 138Z"
    grips = "M82 256C102 272 122 288 130 304C136 316 124 350 110 386M430 256C410 272 390 288 382 304C376 316 388 350 402 386"
    scratches = "M64 318L84 338M60 342L78 360M448 318L428 338M452 342L434 360"
    # The gradient runs over the whole logo; the drawing is on a larger grid.
    defs, colour = paint("g", colours, (59.15, 30.41, 334.74, 483.16))

    def path(d, colour, width, fill=True):
        filled = colour if fill else "none"
        return f'<path d="{d}" fill="{filled}" stroke="{colour}" stroke-width="{width}"/>'

    return (
        f'<defs>{defs}</defs><g transform="translate(12 11.8) scale(.0508) translate(-256 -243)" '
        'stroke-linejoin="round" stroke-linecap="round">'
        + path(ears, colour, 16) + path(inside, inner, 6)
        # The dark outline of the project's icon, which also parts the ears from the body.
        + path(body, ink, 44) + path(body, colour, 14)
        + path(grips, ink, 15, False) + path(scratches, ink, 11, False)
        + path("M164 232Q194 198 224 232", ink, 20, False) + f'<circle cx="322" cy="220" r="26" fill="{ink}"/>'
        + path("M236 250L276 250L256 278Z", ink, 10) + "</g>"
    )


def astroport(shell, front, back, eye, visor, shine, antenna):
    behind = "M186 98.6L278.7 191.3A42 42 0 0 1 219.3 250.7L186 217.4Z"
    before = "M186 98.6L219.3 65.3A42 42 0 0 1 278.7 124.7L186 217.4Z"
    defs, helmet = paint("s", shell, (5, 2, 17, 17))
    more, over = paint("f", front, (291, 53, 186, 217.4))
    last, under = paint("b", back, (186, 98.6, 291, 263))
    ears, side = paint("e", front, (4.5, 12.65, 2.5, 17.61))
    half = f'<path d="{behind}" fill="{under}"/><path d="{before}" fill="{over}"/>'
    moon = '<path d="M{0} 16.29A1.87 2.31 0 0 1 {1} 16.29Q{2} 15.17 {0} 16.29Z"/>'
    return (
        f'<defs>{defs}{more}{last}{ears}</defs><g transform="rotate(-6 12.6 14.4)">'
        f'<path d="M13.15 7.35Q12.05 4.18 7.69 4.18" fill="none" stroke="{antenna}" stroke-width="1" stroke-linecap="round"/>'
        f'<g transform="translate(7.32 3.88) scale(.02457) rotate(-45) translate(-180 -158)">{half}'
        f'<g transform="translate(360 0) scale(-1 1)">{half}</g></g>'
        f'<rect x="2.5" y="12.65" width="2" height="4.96" rx="1" fill="{side}"/>'
        f'<g transform="translate(18.2 0)"><rect x="2.5" y="12.65" width="2" height="4.96" rx="1" fill="{side}"/></g>'
        f'<rect x="3.5" y="7.1" width="18.2" height="14.6" rx="6.86" fill="{helmet}"/>'
        f'<rect x="5.05" y="9.58" width="15.11" height="10.22" rx="4.5" fill="{visor}"/>'
        f'<path d="M7.62 12.65Q8.67 10.91 11.39 10.81" fill="none" stroke="{shine}" stroke-width=".64" stroke-linecap="round"/>'
        f'<g fill="{eye}" stroke="{eye}" stroke-width=".25" stroke-linejoin="round">{moon.format("7", "10.73", "8.87")}'
        f'{moon.format("14.47", "18.2", "16.33")}</g></g>'
    )


TRACE = {
    "steam": (
        '<circle cx="12" cy="12" r="11"/><circle cx="15.55" cy="9.2" r="4.15"/><circle cx="15.55" cy="9.2" '
        'r="2"/><path d="M1.2 10.9L6.6 13.2M1.8 15.6L6 17.3M11.4 9.3L8.6 13.2M15 13.3L11.7 15.9"/><path d="M6.6 '
        '13.2A2.95 2.95 0 1 1 6 17.3"/>'
    ),
    "epicgames": (
        '<path d="M5 1h14a1.6 1.6 0 0 1 1.6 1.6v15.8c0 .9-.3 1.3-1 1.6L12 23.1 4.4 20c-.7-.3-1-.7-1-1.6V2.6A1.6 1.6 '
        '0 0 1 5 1z"/><path d="M8.2 5H6.3v7.6h1.9M6.3 8.7H8M10 12.6V5h1a1.1 1.1 0 0 1 1.1 1.1v2a1.1 1.1 0 0 1-1.1 '
        '1.1h-1M14 5v7.6M17.9 7V6.1A1.1 1.1 0 0 0 16.8 5h-.1a1.1 1.1 0 0 0-1.1 1.1v5.4a1.1 1.1 0 0 0 1.1 1.1h.1a1.1 '
        '1.1 0 0 0 1.1-1.1v-.9" stroke-width="0.95"/><path d="M8 14.9a.75.75 0 0 0-1.3.5v.5a.75.75 0 0 0 '
        '1.4.35v-.4h-.6M9.2 16.6l.8-2 .8 2M12 16.6v-2l.75 1.1.75-1.1v2M16 14.6h-1.1v2H16M14.9 15.6h.9M18 '
        '14.7c-.4-.2-1.1-.1-1.1.4 0 .6 1.2.4 1.2 1 0 .6-.9.6-1.3.3" stroke-width="0.5"/><path d="M9.6 19l2.4 1 '
        '2.4-1"/>'
    ),
    "gog": (
        '<rect x="1.2" y="1.9" width="21.6" height="20.2" rx="3"/><path d="M7.9 5h-3a.7.7 0 0 0-.7.7v2.6a.7.7 0 0 0 '
        '.7.7h3zM7.9 9v1.4a.6.6 0 0 1-.6.6H4.4M10.8 5h2.4a.7.7 0 0 1 .7.7v2.6a.7.7 0 0 1-.7.7h-2.4a.7.7 0 0 '
        '1-.7-.7V5.7a.7.7 0 0 1 .7-.7zM19.8 5h-3a.7.7 0 0 0-.7.7v2.6a.7.7 0 0 0 .7.7h3zM19.8 9v1.4a.6.6 0 0 '
        '1-.6.6h-2.9M7.9 13.8h-3a.7.7 0 0 0-.7.7v3.2a.7.7 0 0 0 .7.7h3M10.8 13.8h2.4a.7.7 0 0 1 .7.7v3.2a.7.7 0 0 '
        '1-.7.7h-2.4a.7.7 0 0 1-.7-.7v-3.2a.7.7 0 0 1 .7-.7zM16.1 18.4v-3.9a.7.7 0 0 1 .7-.7h2.3a.7.7 0 0 1 '
        '.7.7v3.9M17.95 13.8v4.6" stroke-width="1"/>'
    ),
    "amazon": (
        '<rect x="1.2" y="1.9" width="21.6" height="20.2" rx="3"/><g transform="translate(1.35 .9) scale(.86)"><path '
        'd="M6.3 9.3v4.2a1.4 1.4 0 0 1-2.6.6M6.3 10.8a1.35 1.5 0 1 1-2.7 0 1.35 1.5 0 1 1 2.7 0zM10.2 9.3v3M10.2 '
        '10.8a1.35 1.5 0 1 1-2.7 0 1.35 1.5 0 1 1 2.7 0zM11.7 12.3v-3M11.7 10.4a1.05 1.1 0 0 1 2.1 0v1.9M13.8 '
        '10.4a1.05 1.1 0 0 1 2.1 0v1.9M17.2 10.8h2.6a1.3 1.5 0 1 0-.5 1.2M21.6 9.7c-.5-.5-1.4-.4-1.4.2 0 .9 1.5.5 '
        '1.5 1.5 0 .9-1.2 1-1.7.5" stroke-width="0.92"/></g><path d="M6 16.1c3.6 2.6 7.900 2.600 11.200 .2M15.300 '
        '15.600l2.500 .3-.6 2.300"/>'
    ),
    "kytyps5": (
        '<g transform="translate(12 11.8) scale(.0508) translate(-256 -243)" stroke-width="19.7"><path d="M92 '
        '196L113 82Q117 70 128 77L224 152ZM420 196L399 82Q395 70 384 77L288 152Z"/><path d="M256 154C330 154 380 160 '
        '406 178C432 196 447 244 459 302C471 358 466 398 430 408C400 416 380 398 360 368L326 318C316 304 306 300 290 '
        '300L222 300C206 300 196 304 186 318L152 368C132 398 112 416 82 408C46 398 41 358 53 302C65 244 80 196 106 '
        '178C132 160 182 154 256 154Z"/><path d="M256 154C330 154 380 160 406 178C432 196 447 244 459 302C471 358 '
        '466 398 430 408C400 416 380 398 360 368L326 318C316 304 306 300 290 300L222 300C206 300 196 304 186 318L152 '
        '368C132 398 112 416 82 408C46 398 41 358 53 302C65 244 80 196 106 178C132 160 182 154 256 154Z"/><path '
        'd="M82 256C102 272 122 288 130 304C136 316 124 350 110 386M430 256C410 272 390 288 382 304C376 316 388 350 '
        '402 386"/><path d="M64 318L84 338M60 342L78 360M448 318L428 338M452 342L434 360"/><path d="M164 232Q194 198 '
        '224 232"/><circle cx="322" cy="220" r="20"/><path d="M240 252L272 252L256 274Z"/></g>'
    ),
    "astroport": (
        '<g transform="rotate(-6 12.6 14.4)"><path d="M13.15 7.1Q12.05 4.3 9.6 4.2"/><g transform="translate(7.1 '
        '3.9) scale(.0262) rotate(-45) translate(-180 -158)" stroke-width="22"><path d="M186 98.6L278.7 191.3A42 42 '
        '0 0 1 219.3 250.7L186 217.4Z"/><path d="M186 98.6L219.3 65.3A42 42 0 0 1 278.7 124.7L186 217.4"/><g '
        'transform="translate(360 0) scale(-1 1)"><path d="M186 98.6L278.7 191.3A42 42 0 0 1 219.3 250.7L186 '
        '217.4Z"/><path d="M186 98.6L219.3 65.3A42 42 0 0 1 278.7 124.7L186 217.4"/></g></g><rect x="3.5" y="7.1" '
        'width="18.2" height="14.600" rx="6.860"/><rect x="6" y="10.200" width="13.200" height="8.700" rx="4"/><path '
        'd="M7.900 15.600a1.300 1.500 0 0 1 2.600 0M14.700 15.600a1.300 1.500 0 0 1 2.600 0"/><path d="M3.500 '
        '12.700a1 1 0 0 0-1.100 1v2.800a1 1 0 0 0 1.200 1M21.700 12.700a1 1 0 0 1 1.100 1v2.800a1 1 0 0 1-1.200 '
        '1"/></g>'
    ),
}
LOGOS = {
    "steam": {
        "flat": steam(DARK, WHITE), "grey": steam(GREY), "color": steam(("#62c3f5", "#1b4f9c"), WHITE),
    },
    "epicgames": {
        "flat": epicgames(DARK, WHITE), "grey": epicgames(("#8f9cb0", "#525d70"), ("#fff", "#e4e9f1")),
        "color": epicgames(("#5d626e", "#26282e"), ("#fff", "#cfd6e2")),
    },
    "gog": {
        "flat": gog(WHITE, BLACK), "grey": gog(GREY), "color": gog(("#c78bff", "#6b25c9")),
    },
    "amazon": {
        "flat": amazon(LIGHT, BLACK, DARK), "grey": amazon(GREY), "color": amazon(("#ffc24d", "#f07d00")),
    },
    "kytyps5": {
        "flat": kytyps5(WHITE, BLACK, MIDDLE), "grey": kytyps5(GREY), "color": kytyps5(("#8fd8ff", "#3f6df0")),
    },
    "astroport": {
        "flat": astroport(WHITE, "#b4bac4", "#747b87", WHITE, "#17191e", "#3c414a", WHITE),
        "grey": astroport(("#fff", "#ccd3df"), ("#cdd5e2", "#8f9cb0"), ("#5a6577", "#7d8a9f"),
                          "#f4f7fb", "#1b2028", "#3b4352", "#e6eaf1"),
        "color": astroport(("#fff", "#c3d2ee"), ("#7db8ff", "#3f7ff5"), ("#1f4fc0", "#3a74ea"),
                           "#5cc8ff", "#0d1420", "#24324a", "#dfe8f8"),
    },
}

for name, styles in LOGOS.items():
    for style, body in styles.items():
        body = body.replace("<defs></defs>", "")
        (HERE / f"{name}-{style}.svg").write_text(
            f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{body}</svg>\n'
        )
    (HERE / f"{name}-trace.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="-.6 -.6 25.2 25.2" fill="none" stroke="#f3f6fa" '
        f'stroke-width="1" stroke-linecap="round" stroke-linejoin="round">{TRACE[name]}</svg>\n'
    )
