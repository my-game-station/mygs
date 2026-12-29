#!/usr/bin/env python3
"""Generate the Android vector drawables from the desktop's icon sources.

Reads the Lucide icon sources (ISC, lucide-svelte) and the mark of other sources, and writes:

- ui-common/src/main/res/drawable/ic_<icon>.xml for the Lucide icons the Android screens use;
- ui-common/src/main/res/drawable/mark_other.xml, the mark of a source without a logo, from
  apps/desktop-native/assets/sources with its strokes made heavier so it survives a cover's size.
- ui-common/src/main/res/drawable/store_<name>.xml, the logos of assets/brand/stores in colour, and
  store_<name>_plain.xml without, in the style chosen for each.
- ui-common/src/main/res/drawable/mygs_box.xml and mygs_logo.xml: MyGS's own icon and its logo with the name, from
  assets/brand/app-icon, and start_wordmark.xml, the name alone for the start screens.

Usage: generate_icons.py [--lucide <lucide-svelte/dist/icons>] [--logos: the source marks and logos only]
"""
import argparse
import json
import pathlib
import re
import xml.etree.ElementTree as ET

ANDROID = pathlib.Path(__file__).resolve().parent.parent
REPO = ANDROID.parent.parent
DRAWABLES = ANDROID / "ui-common/src/main/res/drawable"
UI_ICONS = [
    "bell-ring", "chevron-right", "gamepad-2",
    "laptop", "monitor", "search", "shield-alert",
    "tv", "wrench",
    # TV Settings: the desktop's category and section icons, and the About points.
    "check", "cpu", "info", "library", "package", "palette", "radio", "settings",
    "sliders-horizontal", "volume-2", "zap",
    # TV game panel tabs and rows, and the Offline tag on covers.
    "download", "sparkles", "wifi-off",
    # TV in-game overlay: its tabs and the Stats dashboard.
    # MyGS Launcher's app menu.
    "arrow-left-right", "eye-off", "trash-2",
    # MyGS Launcher's Apps tools: Show hidden apps.
    "eye",
    "circuit-board", "gauge", "log-out", "memory-stick", "monitor-play", "thermometer", "timer", "wifi",
    # Phone Controllers: the Keyboard & mouse kind and the New tile.
    "keyboard", "plus",
    # Phone Settings: the device card on About.
    "smartphone",
    # MyGS Launcher's row tools: Sort.
    "arrow-up-down",
    # MyGS Launcher Devices: Rename.
    "pencil",
    # MyGS Launcher's Filter tool: Playable first and Reset.
    "arrow-up-narrow-wide", "rotate-ccw",
    # Phone notifications: the top bar's bell and a card's close mark.
    "bell", "x",
]
SOURCES = REPO / "apps/desktop-native/assets/sources"
MARKS = ["other"]
LOGO_SOURCES = REPO / "assets/brand/stores"
# Each logo and its style without colour.
LOGOS = {"steam": "flat", "epicgames": "grey", "gog": "flat", "amazon": "grey", "kytyps5": "flat", "astroport": "flat"}
OWN = {"mygs_symbol": "svg/icon-color", "mygs_logo": "svg/horizontal-color", "mygs_box": "app-icon/app-icon", "mygs_box_logo": "app-icon/logo"}
# The outline mark is drawn about 18 dp wide on a TV cover: 1.5 times
# the desktop's stroke keeps their thin lines at least a pixel and a half wide.
MARK_STROKE = 1.5


def number(value):
    return f"{float(value):g}"


def path_data(tag, attrs):
    """SVG element to VectorDrawable path data (Android vectors only draw paths)."""
    if tag == "path":
        return attrs["d"]
    if tag in ("circle", "ellipse"):
        cx, cy = float(attrs["cx"]), float(attrs["cy"])
        rx = float(attrs.get("rx", attrs.get("r")))
        ry = float(attrs.get("ry", attrs.get("r")))
        return (
            f"M{number(cx - rx)},{number(cy)}"
            f"a{number(rx)},{number(ry)} 0 1,0 {number(2 * rx)},0"
            f"a{number(rx)},{number(ry)} 0 1,0 {number(-2 * rx)},0"
        )
    if tag == "rect":
        x, y = float(attrs.get("x", 0)), float(attrs.get("y", 0))
        w, h = float(attrs["width"]), float(attrs["height"])
        r = float(attrs.get("rx", 0))
        if r == 0:
            return f"M{number(x)},{number(y)}h{number(w)}v{number(h)}h{number(-w)}z"
        return (
            f"M{number(x + r)},{number(y)}h{number(w - 2 * r)}"
            f"a{number(r)},{number(r)} 0 0,1 {number(r)},{number(r)}v{number(h - 2 * r)}"
            f"a{number(r)},{number(r)} 0 0,1 {number(-r)},{number(r)}h{number(-(w - 2 * r))}"
            f"a{number(r)},{number(r)} 0 0,1 {number(-r)},{number(-r)}v{number(-(h - 2 * r))}"
            f"a{number(r)},{number(r)} 0 0,1 {number(r)},{number(-r)}z"
        )
    if tag == "line":
        return f"M{attrs['x1']},{attrs['y1']}L{attrs['x2']},{attrs['y2']}"
    if tag in ("polyline", "polygon"):
        values = attrs["points"].replace(",", " ").split()
        points = [f"{values[i]},{values[i + 1]}" for i in range(0, len(values), 2)]
        return "M" + "L".join(points) + ("z" if tag == "polygon" else "")
    raise SystemExit(f"unsupported SVG element {tag}")


def drawable(icon, lucide):
    source = (lucide / f"{icon}.svelte").read_text()
    match = re.search(r"const iconNode = (\[.*\]);", source)
    if not match:
        raise SystemExit(f"no icon data in {icon}.svelte")
    paths = "\n".join(
        f'  <path android:pathData="{path_data(tag, attrs)}" android:fillColor="#00000000" '
        'android:strokeColor="#FFFFFFFF" android:strokeWidth="2" '
        'android:strokeLineCap="round" android:strokeLineJoin="round"/>'
        for tag, attrs in json.loads(match.group(1))
    )
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        f"<!-- Generated by apps/android/tools/generate_icons.py from the Lucide icon "
        f'"{icon}" (ISC). Do not edit. -->\n'
        '<vector xmlns:android="http://schemas.android.com/apk/res/android" '
        'android:width="24dp" android:height="24dp" '
        'android:viewportWidth="24" android:viewportHeight="24"'
        f"{MIRRORED_ATTR if icon in MIRRORED else ''}>\n"
        f"{paths}\n</vector>\n"
    )


# Icons that point along the reading direction: Android flips them in a right-to-left language.
MIRRORED = {"chevron-right", "log-out"}
MIRRORED_ATTR = ' android:autoMirrored="true"'
NUMBER = re.compile(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")


def absolute_moves(tokens):
    """A relative move made absolute: some Android versions (the owner's Android 11 TV) measure one after a
    close from the last point drawn instead of the closed shape's start, which scatters a mark's letters.
    Takes and returns spaced tokens; other relative commands are left as they are."""
    arity = {"m": 2, "l": 2, "h": 1, "v": 1, "c": 6, "s": 4, "q": 4, "t": 2, "a": 7, "z": 0}
    out, x, y, start = [], 0.0, 0.0, (0.0, 0.0)
    i, command = 0, ""
    while i < len(tokens):
        written = tokens[i].isalpha()
        if written:
            command = tokens[i]
            i += 1
        kind, relative = command.lower(), command.islower()
        values = tokens[i:i + arity[kind]]
        i += arity[kind]
        if kind == "z":
            x, y = start
            out.append(command)
            continue
        numbers = [float(v) for v in values]
        if kind == "h":
            x = numbers[0] + (x if relative else 0)
        elif kind == "v":
            y = numbers[0] + (y if relative else 0)
        else:
            x, y = numbers[-2] + (x if relative else 0), numbers[-1] + (y if relative else 0)
        if kind == "m":
            start = (x, y)
            out += ["M", *(f"{v:.4f}".rstrip("0").rstrip(".") for v in start)]
            # Pairs after a move are lines from it: relative ones stay relative to the new point.
            command = "l" if relative else "L"
            if i < len(tokens) and not tokens[i].isalpha():
                out.append(command)
        else:
            out += [command, *values] if written else values
    return out


def spaced(d):
    """Path data with every value apart: an arc's two flags may be written run together
    ("a4 4 0 00.02.4"), which Android's path parser reads as one number."""
    out, i, command, count = [], 0, "", 0
    while i < len(d):
        c = d[i]
        if c in " ,\t\n":
            i += 1
        elif c.isalpha():
            out.append(c)
            command, count, i = c, 0, i + 1
        elif command in "aA" and count % 7 in (3, 4):
            out.append(c)
            count, i = count + 1, i + 1
        else:
            match = NUMBER.match(d, i)
            out.append(match.group())
            count, i = count + 1, match.end()
    return " ".join(out)


def mark(source, stroke=1.0):
    """A source mark's SVG as a vector drawable: groups for transforms, inherited stroke style, gradients."""
    root = ET.parse(source).getroot()
    name = source.relative_to(REPO)
    gradients = {node.get("id"): node for node in root.iter() if node.tag.endswith("linearGradient")}
    x, y, w, h = (float(v) for v in root.get("viewBox").split())
    lines = []

    def color(value, opacity=1.0):
        value = (value or "none").lstrip("#")
        if value == "none":
            return "#00000000"
        if len(value) == 3:
            value = "".join(c * 2 for c in value)
        return f"#{round(255 * float(opacity)):02X}{value.upper()}"

    def walk(node, inherited, depth):
        tag = node.tag.split("}")[-1]
        keys = ("fill", "fill-rule", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin")
        style = dict(
            item.split(":", 1) for item in (node.get("style") or "").split(";") if ":" in item
        )
        current = {
            **inherited,
            **{k: node.get(k, style.get(k)) for k in keys if node.get(k, style.get(k)) is not None},
        }
        if tag in ("metadata", "defs", "clipPath", "title"):
            return
        # SVG applies a transform list right to left: its first entry is the outermost group.
        steps = []
        for kind, args in re.findall(r"(translate|scale|rotate|matrix)\(([^)]*)\)", node.get("transform", "")):
            if kind == "matrix":
                # A matrix without rotation or skew: a translation over a scale.
                a, b, c, d, e, f = (float(v) for v in args.replace(",", " ").split())
                if b or c:
                    raise ValueError(f"{name}: a rotating matrix is not supported")
                steps += [("translate", f"{e} {f}"), ("scale", f"{a} {d}")]
            else:
                steps.append((kind, args))
        for kind, args in steps:
            a = [float(v) for v in args.replace(",", " ").split()]
            if kind == "rotate":
                pivot = f' android:pivotX="{number(a[1])}" android:pivotY="{number(a[2])}"' if len(a) > 1 else ""
                lines.append(f'{"  " * depth}<group android:rotation="{number(a[0])}"{pivot}>')
                depth += 1
                continue
            b = a[1] if len(a) > 1 else (0 if kind == "translate" else a[0])
            axis = "translate" if kind == "translate" else "scale"
            lines.append(
                f'{"  " * depth}<group android:{axis}X="{number(a[0])}" '
                f'android:{axis}Y="{number(b)}">'
            )
            depth += 1
        if tag in ("svg", "g"):
            for child in node:
                walk(child, current, depth)
        else:
            shape(tag, node, current, depth)
        for _ in steps:
            depth -= 1
            lines.append(f"{'  ' * depth}</group>")

    def shape(tag, node, current, depth):
        width = float(current.get("stroke-width", 1)) * stroke
        plain, inner = [], []
        for key, value in (("fillColor", current.get("fill", "#000")), ("strokeColor", current.get("stroke"))):
            graded = re.fullmatch(r"url\(#(.+)\)", value or "")
            if graded:
                inner.append(gradient(key, gradients[graded[1]], depth + 1, tag, node))
            else:
                plain.append(f'android:{key}="{color(value)}" ')
        lines.append(
            f'{"  " * depth}<path android:pathData="{" ".join(absolute_moves(spaced(path_data(tag, node.attrib)).split()))}" '
            f'{"".join(plain)}'
            f'android:strokeWidth="{number(width)}" '
            f'android:strokeLineCap="{current.get("stroke-linecap", "butt")}" '
            f'android:strokeLineJoin="{current.get("stroke-linejoin", "miter")}"'
            + ("/>" if not inner else ">\n" + "\n".join(inner) + f'\n{"  " * depth}</path>')
        )

    def gradient(key, node, depth, tag, of_shape):
        at = [float(node.get(end)) for end in ("x1", "y1", "x2", "y2")]
        if node.get("gradientUnits") != "userSpaceOnUse":
            if tag != "rect":
                raise ValueError(f"{name}: a gradient in the shape's own box is supported on a rect only")
            left, top, wide, high = (float(of_shape.get(k, 0)) for k in ("x", "y", "width", "height"))
            at = [left + at[0] * wide, top + at[1] * high, left + at[2] * wide, top + at[3] * high]
        pad = "  " * depth
        ends = " ".join(f'android:{to}="{number(v)}"' for to, v in zip(("startX", "startY", "endX", "endY"), at))
        stops = "".join(
            f'\n{pad}  <item android:offset="{number(stop.get("offset", 0))}" android:color="{color(stop.get("stop-color"), stop.get("stop-opacity", 1))}"/>'
            for stop in node
        )
        return (
            f'{pad}<aapt:attr name="android:{key}"><gradient android:type="linear" {ends}>{stops}\n'
            f"{pad}</gradient></aapt:attr>"
        )

    walk(root, {}, 2)
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        f"<!-- Generated by apps/android/tools/generate_icons.py from "
        f"{name} (see its README). Do not edit. -->\n"
        '<vector xmlns:android="http://schemas.android.com/apk/res/android" '
        f'{AAPT if gradients else ""}'
        f'android:width="{number(24 * w / max(w, h))}dp" android:height="{number(24 * h / max(w, h))}dp" '
        f'android:viewportWidth="{number(w)}" android:viewportHeight="{number(h)}">\n'
        f'  <group android:translateX="{number(-x or 0)}" android:translateY="{number(-y or 0)}">\n'
        + "\n".join(lines)
        + "\n  </group>\n</vector>\n"
    )


AAPT = 'xmlns:aapt="http://schemas.android.com/aapt" '


def start_wordmark():
    """The name in the middle of a fixed frame, so that the start screens' layers keep their size whatever the lettering's width."""
    source = REPO / "assets/brand/svg/wordmark-color.svg"
    _, _, wide, _ = (float(v) for v in ET.parse(source).getroot().get("viewBox").split())
    drawing = mark(source)
    frame = 'android:width="136dp" android:height="55dp" android:viewportWidth="232" android:viewportHeight="94">'
    drawing, sizes = re.subn(r'android:width="[^"]*" android:height="[^"]*" android:viewportWidth="[^"]*" android:viewportHeight="[^"]*">', frame, drawing)
    drawing, moves = re.subn(r'<group android:translateX="0" android:translateY="0">', f'<group android:translateX="{number((232 - wide) / 2)}" android:translateY="0">', drawing, count=1)
    assert sizes == moves == 1
    return drawing


def self_check():
    # The Android 11 path parser workarounds: a close's relative move and run-together arc flags.
    assert absolute_moves("m 1 2 3 4 z m 1 1 2 2".split()) == [
        "M", "1", "2", "l", "3", "4", "z", "M", "2", "3", "l", "2", "2"
    ]
    assert absolute_moves("M 1 1 h 2 v 3 m 1 1 l 1 0".split()) == "M 1 1 h 2 v 3 M 4 5 l 1 0".split()
    assert spaced("a4 4 0 00.02.4") == "a 4 4 0 0 0 .02 .4"


def resource(icon, prefix):
    return prefix + icon.replace("-", "_")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--lucide",
        type=pathlib.Path,
        default=REPO / "apps/desktop/node_modules/lucide-svelte/dist/icons",
    )
    parser.add_argument("--logos", action="store_true")
    options = parser.parse_args()
    self_check()
    for icon in [] if options.logos else UI_ICONS:
        (DRAWABLES / f"{resource(icon, 'ic_')}.xml").write_text(drawable(icon, options.lucide))
    for name in MARKS:
        (DRAWABLES / f"mark_{name}.xml").write_text(mark(SOURCES / f"{name}.svg", MARK_STROKE))
    for name, plain in LOGOS.items():
        (DRAWABLES / f"store_{name}.xml").write_text(mark(LOGO_SOURCES / f"{name}-color.svg"))
        (DRAWABLES / f"store_{name}_plain.xml").write_text(mark(LOGO_SOURCES / f"{name}-{plain}.svg"))
    for name, source in OWN.items():
        (DRAWABLES / f"{name}.xml").write_text(mark(REPO / f"assets/brand/{source}.svg"))
    (DRAWABLES / "start_wordmark.xml").write_text(start_wordmark())


if __name__ == "__main__":
    main()
