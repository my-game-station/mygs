# MyGS (My Game Station)

[Download the brand pack](mygs-logo-pack.zip) · [Preview all 49 logos](preview.png) · [MIT license](LICENSE)

The official MyGS logo pairs the [folded ribbon](source/approved-symbol.svg)
with the [name](source/wordmark.svg) in MyGS Display Heavy, the heaviest of the
[MyGS fonts](../fonts/). The y has a slanted cut, like the gap in the ribbon. The
logos hold outlines, so no font has to be installed to show them.

## Logo files

Every logo is an [SVG](svg/). The two
[PNGs](png/) are only for the window, the installed icon and the shadow in About, which need pixels. The
[manifest](manifest.json) lists each layout, style, size and background.

- Choose the symbol, wordmark, horizontal pair, stacked pair or app icon.
  Both pairs also come in reverse order.
- In `color` and `grayscale`, My and GS have two colors. Use them on dark surfaces. Use the `-on-light` versions on
  light surfaces. White, dark and flat blue are single-color versions.
- Only the app icon has a background tile.

## Palette

| Use | Color |
| --- | --- |
| Background | `#151A21` |
| Raised surface | `#242C38` |
| Accent and flat blue | `#4C8DFF` |
| Light foreground | `#F3F6FA` |
| Ribbon front | `#4386F5` to `#5495FF` |
| Ribbon back | `#3978DB` to `#4388F8` |

## Module icons

The MyGS app, host, phone and TV share the main logo. Only four modules have
their own icons. Each [module icon](modules/) comes in three versions:

- `<name>` has a transparent background, for dark surfaces. Use it by default.
- `<name>-on-light` has a transparent background with graphite details, for light surfaces.
- `<name>-tile` sits on the graphite rounded tile, for places that need an app-style icon.

- [MyStreamStation](modules/mystreamstation.svg) and [Streamscope](modules/streamscope.svg) use folded ribbons.
- [MyInput](modules/myinput.svg) and [MyInputV](modules/myinputv.svg) use the main ribbon inside a controller.

## Tray icons

The desktop tray shows the cross alone, without a tile. The [drawings](tray/) have three states, `normal`,
`playing` and `offline`, each `-light` for dark panels and `-dark` for light panels.

## Rebuild

Run these commands from `assets/brand/` with Python 3, Pillow and `rsvg-convert` available.
When the font has changed, run `python3 source/lettering.py` first (it needs fontTools): it writes the
name into `source/wordmark.svg` and the two logos with the box in `app-icon/`.

```sh
python3 source/build.py
python3 source/export.py
```

The builder reads both source SVGs and writes the 49 logos and manifest.
The exporter checks SVG structure, titles, IDs, gradient references and grayscale
values. It renders the two PNGs and compares the color symbol with the approved
ribbon pixel for pixel at 720 px.

The exporter also renders the preview, runs `modules/fold.py` and
`modules/input_icons.py`, and writes `mygs-logo-pack.zip`. The input icons
read [icon-color.svg](svg/icon-color.svg), so rebuild the logos first.

## In the apps

The logo is the blue cross with the name, `svg/horizontal-color.svg`: in the desktop's footer, on top of the phone and TV apps and on the
start screens. The box is a variant for the app icon, the TV tiles, About and the card of an update.
The desktop app reads `app-icon/` and `svg/` itself, and its window and packages use `png/app-icon-color.png`,
which `source/export.py` draws from `app-icon.svg`.
`python3 assets/brand/source/apps.py`, run from the repository root, makes the TV and Launcher banners, the square Android icon and the
adaptive app icon (foreground, background colour and monochrome layer).
`apps/android/tools/generate_icons.py --logos` makes the Android vectors of the cross, the box, both with the name, and the name alone.

## App icon and the logo with the name

The files in [app-icon](app-icon/):

| File | Use |
| --- | --- |
| `app-icon.svg` | The icon of the desktop app and of Android, and the box in the TV banners: a white cross on blue to graphite |
| `cross-white.svg` | The cross alone: the front layer of the Android icon |
| `logo.svg` | The box with the name, on dark pages: About on the desktop and the phone |
| `logo-on-light.svg` | The same on light pages |
| `browser-icon.svg` | The icon of a browser tab: the blue cross, drawn for 16 pixels |

`python3 assets/brand/source/apps.py`, run from the repository root, makes the Android icon and the TV banners.
