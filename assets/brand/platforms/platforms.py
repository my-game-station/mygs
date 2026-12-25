"""Draws the platform logos in four styles: lines, flat tones, grey and
colour. Flat has two to five fixed tones from white to black; grey and colour have a gradient.

PlayStation and Xbox use their own marks, and the PS2 to the PS5 also their lettering (`<name>-wide`,
wider than high; `marks/`, Simple Icons, CC0 drawings of trademarks of
Sony and Microsoft); the others are our own drawings. Run: python3 platforms.py
"""
import pathlib
import re

HERE = pathlib.Path(__file__).parent


def si(name):
    text = (HERE / "marks" / f"{name}.svg").read_text()
    return f'<path d="{re.search(chr(32) + "d=" + chr(34) + "([^" + chr(34) + "]+)", text)[1]}"/>'


PS,XBX=si("playstation"),si("xbox")
d=lambda x,y,r=1:f'<circle cx="{x}" cy="{y}" r="{r}" class="d"/>'
cr=lambda x,y,s=1.7:f'<path d="M{x} {y-s}v{2*s}M{x-s} {y}h{2*s}"/>'
r=lambda x,y,w,h,q,c="":f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{q}"{c}/>'
sc=' class="s"'
NR=("#ff5a5f","#c3101f"); GB=("#c7d86a","#6d8a2a")
# Nintendo's mark: the left half in outline with a full stick, the right half full with an open one.
# "z M" holds a half together for `filled`; the inner edges run the other way round, so they are holes.
JOYCONS=('<path d="M6.9 2.2H11.58V21.8H6.9A4.9 4.9 0 0 1 2 16.9V7.1A4.9 4.9 0 0 1 6.9 2.2z '
    'M6.9 3.83A3.27 3.27 0 0 0 3.63 7.1V16.9A3.27 3.27 0 0 0 6.9 20.17H9.95V3.83z '
    'M6.96 6.29a1.83 1.83 0 0 1 0 3.66a1.83 1.83 0 0 1 0-3.66z'
    'M13.71 2.2H17.1A4.9 4.9 0 0 1 22 7.1V16.9A4.9 4.9 0 0 1 17.1 21.8H13.71z '
    'M17.58 10.99a2 2 0 0 0 0 4a2 2 0 0 0 0-4z"/>')
L={
    "ps1": (PS,"",("#ffffff","#ffffff")),  # `playstation` draws its colours
    "ps2": (PS,"",("#7f98ff","#25c4ee")),
    "ps3": (PS,"",("#ffffff","#a9b4c6")),
    "ps4": (PS,"",("#5aa8ff","#2a6cf0")),
    "ps5": (PS,"",("#ffffff","#dbe9ff")),
    "psp": (r(.8,6.5,22.4,11,5.5),r(6,8.5,12,7,.8,sc)+cr(3.5,12,1.1)+d(20.5,11,.65)+d(20.5,13.2,.65),("#a9b6cc","#55627a")),
    "vita": (r(.8,6.5,22.4,11,5.5),r(6.3,8.3,11.4,7.4,.8,sc)+d(3.6,10.3,.9)+d(3.6,14,1.1)+d(20.4,10.3,.9)+d(20.4,14,1.1),("#5fb4ff","#1d5fc4")),
    "xbox": (XBX,"",("#8fdc5a","#2f8f1f")),
    "xbox-360": (XBX,"",("#a8e063","#4c9a2a")),
    "switch": (JOYCONS,"",NR),
    "switch-2": (JOYCONS,"",("#ff7a50","#c3101f")),
    "wii": (r(7.7,1.5,8.6,21,2.2),cr(12,5.8,1.6)+d(12,10.5,1.3)+d(9.9,13.7,.5)+d(12,13.7,.5)+d(14.1,13.7,.5)+d(12,17,.8)+d(12,19.3,.8),("#8fe0ff","#3aa0d8")),
    "wii-u": (r(.8,5.5,22.4,13,3.2),r(6.8,8,10.4,7.5,.6,sc)+d(3.8,8.8,1.1)+d(20.2,8.8,1.1)+cr(3.8,13.3,1)+d(20.2,13,.8),("#5fd0f0","#1787b8")),
    "gamecube": ('<path d="M12 1.8l9 5v10.4l-9 5-9-5V6.8z"/>','<path d="M3.3 7L12 11.8 20.7 7M12 11.8v10"/><path d="M9 4.5l5.5 3" />',("#9a86ff","#4a35b8")),
    "n64": ('<path d="M4.8 5.5C6.5 4.3 8.7 5 9.8 5.3h4.4c1.1-.3 3.3-1 5 .2 1.9 1.4 2.6 3.9 2.5 6.5l-.5 5c-.4 2.3-3 2.3-3.5 0l-.8-4h-2.8l-.6 6.5c-.2 2-2.8 2-3 0L9.9 13H7.1l-.8 4c-.5 2.3-3.1 2.3-3.5 0l-.5-5c-.1-2.6.6-5.1 2.5-6.5z"/>',cr(5.9,8.9,1.5)+d(12,8,.9)+d(12,14.2,1.2)+d(16.5,10.3,.8)+d(18.3,8.5,.8)+d(18.3,11,.6),("#ffcf4a","#2f9e4f")),
    "snes": ('<path d="M6.8 6.5h10.4a5.5 5.5 0 1 1-4 9.3h-2.4a5.5 5.5 0 1 1-4-9.3z"/>',cr(6.8,12,1.9)+d(17.2,9.9)+d(17.2,14.1)+d(15.1,12)+d(19.3,12)+'<path d="M10.5 13.2l.8-1.5M12.7 13.2l.8-1.5"/>',("#b9a8ea","#6a55b5")),
    "nes": (r(1.2,6.5,21.6,11,1.3),cr(5.6,12,2)+'<path d="M9.8 13.3h1.5M12.5 13.3h1.5"/>'+d(16.7,13,1.2)+d(20,13,1.2),("#ff7a6a","#a8201a")),
    "3ds": (r(3.5,2,17,9.4,1.8)+r(3.5,12.6,17,9.4,1.8),r(5.6,4,12.8,5.4,.5,sc)+r(8,14.3,8,5.8,.5,sc)+d(5.7,15.5,.9)+d(18.3,15.5,.8)+d(5.7,18.8,.6),("#ff7580","#b81828")),
    "ds": (r(3,2.5,18,8.9,1.5)+r(3,12.6,18,8.9,1.5),r(7,4.3,10,5.3,.4,sc)+r(7,14.4,10,5.3,.4,sc)+cr(5,17,.9)+d(19,16,.6)+d(19,18,.6),("#b8c4d6","#5f6d84")),
    "game-boy": ('<path d="M6.5 1.5h11a1.5 1.5 0 0 1 1.5 1.5v15.5a4 4 0 0 1-4 4H6.5A1.5 1.5 0 0 1 5 21V3a1.5 1.5 0 0 1 1.5-1.5z"/>',r(7.3,4,9.4,7,.7,sc)+cr(8.7,15.3,1.6)+d(15.6,14.5)+d(13.2,16.3)+'<path d="M13.5 20.3l1.5-1.8M15.6 20.3l1.2-1.4"/>',GB),
    "gba": ('<path d="M4.5 5.5c4.5-1.3 10.5-1.3 15 0 2.3.7 3.5 2.3 3.5 4.5v4.5c0 2.3-1.8 4-4.2 4H5.2C2.8 18.5 1 16.8 1 14.5V10c0-2.2 1.2-3.8 3.5-4.5z"/>',r(6.8,7.5,10.4,7.2,.7,sc)+cr(4,11,1.2)+d(19.3,11.8,.9)+d(21,9.9,.9),("#a48cff","#5136b8")),
    "genesis": ('<path d="M6.3 6.8h11.4c3.4 0 5.7 2.5 5.3 5.8-.5 3.8-4.5 6-7.4 3.7-1.3-1-2.3-1.4-3.6-1.4s-2.3.4-3.6 1.4C5.5 18.6 1.5 16.4 1 12.6.6 9.3 2.9 6.8 6.3 6.8z"/>',cr(6,11.5,1.9)+d(14.9,12.6,.95)+d(17.3,11.6,.95)+d(19.7,10.6,.95)+'<path d="M11.2 9.2h1.6"/>',("#7f93b8","#3a4a70")),
    "saturn": ('<path d="M6.5 6.5h11c3.3 0 5.5 2.3 5.5 5.5 0 3.3-2.8 5.8-6 5-1.9-.5-3.3-.8-5-.8s-3.1.3-5 .8c-3.2.8-6-1.7-6-5 0-3.2 2.2-5.5 5.5-5.5z"/>',cr(5.8,11.5,1.9)+"".join(d(x,y,.75) for x,y in((14.8,12.8),(17,12.2),(19.2,11.5),(14.5,10.2),(16.6,9.6),(18.7,9))),("#6f8ae0","#28397f")),
    "dreamcast": ('<path d="M7.5 3.5h9c3.6 0 5.7 3 5.7 7 0 4.7-1.6 9.8-4.2 9.8-2.3 0-2.2-3.8-6-3.8s-3.7 3.8-6 3.8c-2.6 0-4.2-5.1-4.2-9.8 0-4 2.1-7 5.7-7z"/>',r(9,5.5,6,5,.6,sc)+d(5.8,8,1.2)+cr(5.8,12.3,1.3)+d(18.2,8.2,.75)+d(18.2,12,.75)+d(16.5,10.1,.75)+d(19.9,10.1,.75),("#ff9a4a","#d8541a")),
    "arcade": ('<path d="M6.5 1.5h11l1 5.5-1.3 1v5.5l2.3 2.5v6.5h-15V16l2.3-2.5V8L5.5 7z"/>','<path d="M6 6.9h12M5 16.3h14"/>'+r(8.8,8.7,6.4,4.3,.4,sc)+d(9.3,14.8,.65)+d(13,14.8,.5)+d(14.7,14.8,.5)+r(10,18.3,4,2.6,.3,sc),("#ff6ad5","#7a2fd0")),
    "pc": (r(1.5,3,21,14,2)+'<path d="M8 19.5h8a1 1 0 0 1 0 2H8a1 1 0 0 1 0-2zM10.5 16.5h3v3.5h-3z"/>',r(3.7,5.2,16.6,9.6,.8,sc),("#5aa0ff","#2257c0")),
    "phone": (r(6.5,1.5,11,21,2.3),r(8.2,4,7.6,14.5,.6,sc)+'<path d="M11 20.5h2"/>',("#7fe0a8","#249a64")),
}


def dots(cuts, attributes):
    return cuts.replace(' class="d"', attributes).replace(' class="s"', attributes)


def graded(solid, cuts, top, bottom):
    black = ' fill="#000" stroke="none"'
    screens = "".join(re.findall(r'<rect[^>]* class="s"/>', cuts)).replace(' class="s"', "")
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><defs>'
        f'<linearGradient id="g" x1="0" y1="0" x2=".6" y2="1"><stop stop-color="{top}"/>'
        f'<stop offset="1" stop-color="{bottom}"/></linearGradient>'
        '<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="24" height="24">'
        f'<g fill="#fff">{solid}</g><g fill="none" stroke="#000" stroke-width="1.1" '
        f'stroke-linecap="round" stroke-linejoin="round">{dots(cuts, black)}</g></mask></defs>'
        '<rect width="24" height="24" fill="url(#g)" mask="url(#m)"/>'
        f'<g fill="{top}" fill-opacity=".34">{screens}</g></svg>\n'
    )


def lines(solid, cuts):
    if solid is JOYCONS:  # Outline and full halves tell the mark apart, so it is not stroked.
        solid = solid.replace("<path", '<path fill="#f3f6fa" stroke="none"')
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="-.6 -.6 25.2 25.2" fill="none" '
        'stroke="#f3f6fa" stroke-linecap="round" stroke-linejoin="round">'
        f'{solid}{dots(cuts, "")}</svg>\n'
    )


def playstation(p, blue, green, yellow):
    """The first PlayStation's mark: the P in one colour, the S under it in three slanted bands."""
    letter, ring = PS.replace("zm4.656 16.241", "zM13.64 18.837").removeprefix('<path d="').removesuffix('"/>').split("z", 1)
    edge = lambda y, x: f"{2.596 + y + .33 * (x - 8.984):.2f}"
    band = lambda top, bottom, colour: (
        f'<path d="M0 {edge(top, 0)}L24 {edge(top, 24)}V{edge(bottom, 24)}L0 {edge(bottom, 0)}z" fill="{colour}"/>'
    )
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><defs>'
        f'<clipPath id="s"><path d="{ring}"/></clipPath></defs><g clip-path="url(#s)">'
        f'{band(-20, 11.1, blue)}{band(11.1, 14.3, green)}{band(14.3, 40, yellow)}</g>'
        f'<path d="{letter}z" fill="{p}"/></svg>\n'
    )


def wide(name, top, bottom):
    """The console's lettering, after the mark on the PS4 and the PS5. 24 high, `WIDE` wide."""
    word = si(name.replace("ps", "playstation"))
    start, scale = (31.2, 2.2) if name in ("ps4", "ps5") else (0, 2.4)
    # The PS2's lines are thinner than a pixel on a card.
    bold = ' stroke="url(#g)" stroke-width=".32"' if name == "ps2" else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDE[name]} 24"><defs>'
        '<linearGradient id="g" gradientUnits="userSpaceOnUse" x1="0" y1="{0}" x2="0" y2="{1}">'.format(
            *((9.4, 14.6) if start == 0 else (2.6, 21.4)))
        + f'<stop stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient></defs>'
        + (f'<g fill="url(#g)">{PS}</g>' if start else "")
        + f'<g transform="translate({start} {12 - 12 * scale:g}) scale({scale})" fill="url(#g)"{bold}>{word}</g></svg>\n'
    )


WIDE = {"ps2": 57.6, "ps3": 57.6, "ps4": 84, "ps5": 84}
W, LT, MD, DK, BK = "#ffffff", "#c3c8d0", "#868d99", "#474d58", "#15171b"
# A logo's tones: its parts, its dots and its screens.
TONES = {
    "psp": ((LT,), BK, DK), "vita": ((W,), BK, DK), "switch": ((W, MD), BK, DK), "switch-2": ((LT, DK), BK, DK),
    "wii": ((W,), MD, DK), "wii-u": ((W,), MD, DK), "n64": ((LT,), DK, DK), "snes": ((LT,), DK, DK),
    "nes": ((MD,), BK, DK), "3ds": ((W, LT), DK, BK), "ds": ((LT, MD), BK, BK), "game-boy": ((LT,), DK, MD),
    "gba": ((MD,), BK, BK), "genesis": ((DK,), W, DK), "saturn": ((MD,), W, DK), "dreamcast": ((W,), MD, DK),
    "arcade": ((MD,), W, BK), "pc": ((W, MD), BK, DK), "phone": ((W,), MD, DK),
}
# The P and the S of the PlayStation mark.
PS_TONES = {"ps1": (W, MD), "ps2": (LT, DK), "ps3": (MD, LT), "ps4": (LT, LT), "ps5": (W, W)}
LINES = {"genesis": W, "saturn": W, "wii": MD, "wii-u": MD, "dreamcast": MD, "phone": DK}


def filled(shapes, tones):
    parts = []
    for shape in re.findall(r"<[^>]+/>", shapes):
        path = re.fullmatch(r'<path d="(.*)"/>', shape)
        parts += [f'<path d="{d}"/>' for d in re.split(r"(?<=[zZ])(?=M)", path[1])] if path else [shape]
    return "".join(part.replace("/>", f' fill="{tones[min(i, len(tones) - 1)]}"/>') for i, part in enumerate(parts))


def tones(name, solid, cuts):
    if name in PS_TONES:
        body = filled(solid.replace("zm4.656 16.241", "zM13.64 18.837"), PS_TONES[name])
    elif name.startswith("xbox"):
        ground, ink = (DK, W) if name == "xbox" else (LT, DK)
        body = f'<circle cx="12" cy="12" r="11.6" fill="{ground}"/>' + filled(solid, (ink,))
    elif name == "gamecube":
        body = (
            f'<path d="M12 1.8l9 5-9 5-9-5z" fill="{W}"/><path d="M3 6.8l9 5v10.4l-9-5z" fill="{MD}"/>'
            f'<path d="M21 6.8l-9 5v10.4l9-5z" fill="{DK}"/>'
            f'<path d="M9 4.5l5.5 3" stroke="{BK}" stroke-width="1.1" stroke-linecap="round"/>'
        )
    else:
        parts, dot, screen = TONES[name]
        cuts = cuts.replace(' class="s"', f' fill="{screen}" stroke="none"')
        cuts = cuts.replace(' class="d"', f' fill="{dot}" stroke="none"')
        body = filled(solid, parts) + (
            f'<g fill="none" stroke="{LINES.get(name, BK)}" stroke-width="1.1" stroke-linecap="round" '
            f'stroke-linejoin="round">{cuts}</g>'
        )
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{body}</svg>\n'


for name, (solid, cuts, colours) in L.items():
    for style, text in (
        ("trace", lines(solid, cuts)),
        ("flat", tones(name, solid, cuts)),
        ("grey", graded(solid, cuts, "#f4f7fb", "#8f9cb0")),
        ("color", graded(solid, cuts, *colours)),
    ):
        if name == "ps1" and style in ("flat", "color"):
            text = playstation(*(("#ff2438", "#1f86d8", "#12b5a6", "#ffc61a") if style == "color" else (W, "#7d8594", "#aab1bd", "#d5d9e0")))
        (HERE / f"{name}-{style}.svg").write_text(text)
    if name in WIDE:
        for style, ends in (("trace", ("#f3f6fa",) * 2), ("flat", (W, W)), ("grey", ("#f4f7fb", "#a9b4c4")), ("color", colours)):
            (HERE / f"{name}-wide-{style}.svg").write_text(wide(name, *ends))
