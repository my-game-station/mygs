#!/usr/bin/env python3
"""Make the native app's static Nunito Sans faces from the web app's variable font.

The fontsource package ships one variable WOFF2 whose default instance is ExtraLight; the
native text engine draws a variable font at its default instance, so this pins the weights
the app uses (450 body, 400 through 850) as static TTFs named plain "Nunito Sans" (OFL 1.1, no
reserved font name). Run: python3 -I tools/fonts.py <fontsource nunito-sans dir> <out dir>
"""
import sys
from pathlib import Path
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

FACES = [(450, 400, "Regular"), (600, 600, "SemiBold"), (700, 700, "Bold")]

# Give intermediate weights distinct families so iced's discrete weight enum
# cannot substitute a neighbouring instance.
EXTRA = (400, 500, 650, 750, 780, 800, 850)
FACES.extend((w, 400, str(w)) for w in EXTRA)

# CSS letter-spacing for a fixed type role in logical pixels. iced does not
# expose tracking, so adjust each nonzero advance in font units at build time.
TRACKING = {
    "Section": (750, 16, -0.65),
    "Empty": (800, 20, -0.65),
    "Caption": (780, 14, -0.2),
    "Dialog": (800, 28, -0.9),
    "Toolbar": (750, 28, -0.65),
    "Game": (850, 28, -0.5),
    "Mark": (800, 28, 28 * 0.06),
    "Page": (850, 28, -1.2),
}
FACES.extend((weight, 400, name) for name, (weight, _, _) in TRACKING.items())

def main(source: Path, out: Path) -> None:
    variable = source / "files" / "nunito-sans-latin-wght-normal.woff2"
    for weight, weight_class, style in FACES:
        font = TTFont(variable)
        font.flavor = None
        font.recalcTimestamp = False
        static = instancer.instantiateVariableFont(font, {"wght": weight})
        static["OS/2"].usWeightClass = weight_class
        if style in TRACKING:
            _, size, spacing = TRACKING[style]
            delta = round(spacing * static["head"].unitsPerEm / size)
            advances = static["hmtx"].metrics
            for glyph, (advance, bearing) in advances.items():
                if advance:
                    advances[glyph] = (max(1, advance + delta), bearing)
        name = static["name"]
        for record in list(name.names):
            if record.nameID in (16, 17, 21, 22, 25):
                name.removeNames(nameID=record.nameID)
        family = f"Nunito Sans {style}" if weight in EXTRA else "Nunito Sans"
        for nid, value in {1: family, 2: "Regular" if weight in EXTRA else style,
                           4: f"Nunito Sans {style}", 6: f"NunitoSans-{style}"}.items():
            name.setName(value, nid, 3, 1, 0x409)
            name.setName(value, nid, 1, 0, 0)
        static.save(out / f"NunitoSans-{style}.ttf")

if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]))
