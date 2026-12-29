#!/usr/bin/env python3
"""Puts the brand pack into the apps. Run from the repository root: python3 assets/brand/source/apps.py

The desktop app reads the files of app-icon/ itself. Android: the TV banner (320x180 dp, drawn at 1280x720), the
launcher flavour's banner, the square icon of shortcuts and of the TV's channel, and an adaptive icon
(foreground, background colour, monochrome layer) shared by the phone and TV apps. The logo and the
box as vectors come from apps/android/tools/generate_icons.py --logos.
Needs Python 3 with Pillow and rsvg-convert.
"""
import io, pathlib, subprocess
import xml.etree.ElementTree as ET
from PIL import Image, ImageDraw, ImageFont

BRAND = pathlib.Path("assets/brand/svg")
ICON = pathlib.Path("assets/brand/app-icon")
# The icon's ground, from its light corner to its dark one: where, colour.
GROUND = ((0, "#6DB0FF"), (.42, "#2F6FE0"), (1, "#1A202A"))
ANDROID = pathlib.Path("apps/android")
NODPI = ANDROID / "ui-common/src/main/res/drawable-nodpi"


def render(svg, width):
    png = subprocess.run(["rsvg-convert", "-w", str(width), str(svg)], check=True, capture_output=True).stdout
    im = Image.open(io.BytesIO(png)).convert("RGBA")
    return im.crop(im.getbbox())  # tight to the drawing


def wordmark():
    """The name of logo.svg without its box, which ends 254 units in."""
    wide = 4 * int(ET.parse(ICON / "logo.svg").getroot().get("viewBox").split()[2])
    png = subprocess.run(["rsvg-convert", "-w", str(wide), str(ICON / "logo.svg")], check=True, capture_output=True).stdout
    im = Image.open(io.BytesIO(png)).convert("RGBA").crop((4 * 256, 0, wide, 1024))
    return im.crop(im.getbbox())


def fit(im, w, h):
    scale = min(w / im.width, h / im.height)
    return im.resize((round(im.width * scale), round(im.height * scale)), Image.LANCZOS)


def centered(canvas, im, dy=0):
    canvas.alpha_composite(im, ((canvas.width - im.width) // 2, (canvas.height - im.height) // 2 + dy))


def ground(w, h):
    """The dark ground of the TV banners."""
    svg = (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><defs><linearGradient id="g" '
           f'gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="{w}" y2="{h}"><stop stop-color="#222936"/>'
           f'<stop offset="1" stop-color="#10141A"/></linearGradient></defs><rect width="{w}" height="{h}" fill="url(#g)"/></svg>')
    png = subprocess.run(["rsvg-convert"], input=svg.encode(), check=True, capture_output=True).stdout
    return Image.open(io.BytesIO(png)).convert("RGBA")


def banner(path, caption=None):
    canvas = ground(1280, 720)
    box = render(ICON / "app-icon.svg", 1228).resize((308, 308), Image.LANCZOS)
    # The capitals are 147 high and stand level with the middle of the box; the y hangs below. Box and name together stand in the middle.
    capitals = 147
    letters = ET.parse("assets/brand/source/wordmark.svg").getroot().get("viewBox").split()
    name = fit(wordmark(), capitals * (float(letters[2]) - 2.5) / 45.5, 300)
    left = (1280 - 384 - name.width) // 2
    middle = 360 if caption is None else 342
    canvas.alpha_composite(box, (left, middle - 154))
    canvas.alpha_composite(name, (left + 384, middle - capitals // 2 - (0 if caption is None else 24)))
    if caption is not None:
        font = ImageFont.truetype("assets/fonts/res/font/mygs_title_semibold.ttf", 76)
        inset, top, *_ = font.getbbox(caption)
        ImageDraw.Draw(canvas).text((left + 386 - inset, middle + 130 - top), caption, font=font, fill=(0xB9, 0xC6, 0xDC, 255))
    path.parent.mkdir(parents=True, exist_ok=True)
    canvas.convert("RGB").save(path, optimize=True)


def layer(svg, path, size):
    # 108 dp layer at 4x; the symbol stays inside the 66 dp safe circle (50 to 56 dp across).
    canvas = Image.new("RGBA", (432, 432), (0, 0, 0, 0))
    centered(canvas, fit(render(svg, 1600), size, size))
    canvas.save(path, optimize=True)


def main():
    for path in ("phone/src/main/res/drawable-nodpi/phone_icon.png", "tv/src/main/res/drawable-nodpi/tv_icon.png"):
        render(ICON / "app-icon.svg", 2048).resize((512, 512), Image.LANCZOS).save(ANDROID / path, optimize=True)

    banner(ANDROID / "tv/src/main/res/drawable-nodpi/tv_banner.png")
    banner(ANDROID / "tv/src/launcher/res/drawable-nodpi/tv_banner.png", "Launcher")

    layer(ICON / "cross-white.svg", NODPI / "app_icon_foreground.png", 200)
    layer(BRAND / "icon-white.svg", NODPI / "app_icon_monochrome.png", 224)
    anydpi = ANDROID / "ui-common/src/main/res/mipmap-anydpi-v26"
    anydpi.mkdir(parents=True, exist_ok=True)
    (anydpi / "app_icon.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<!-- The MyGS app icon (assets/brand), made by assets/brand/source/apps.py. -->\n'
        '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
        ' <background android:drawable="@drawable/app_icon_background"/>\n'
        ' <foreground android:drawable="@drawable/app_icon_foreground"/>\n'
        ' <monochrome android:drawable="@drawable/app_icon_monochrome"/>\n'
        '</adaptive-icon>\n')
    # The gradient runs over the 72 dp that are seen, as over the whole of app-icon.svg.
    items = "".join(f'    <item android:offset="{at}" android:color="{colour}"/>\n' for at, colour in GROUND)
    drawable = ANDROID / "ui-common/src/main/res/drawable/app_icon_background.xml"
    drawable.write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<vector xmlns:android="http://schemas.android.com/apk/res/android" xmlns:aapt="http://schemas.android.com/aapt"\n'
        ' android:width="108dp" android:height="108dp" android:viewportWidth="108" android:viewportHeight="108">\n'
        ' <path android:pathData="M0,0h108v108h-108z">\n'
        '  <aapt:attr name="android:fillColor">\n'
        '   <gradient android:type="linear" android:startX="23.6" android:startY="18" android:endX="84.4" android:endY="90">\n'
        f'{items}   </gradient>\n  </aapt:attr>\n </path>\n</vector>\n')


if __name__ == "__main__":
    main()
