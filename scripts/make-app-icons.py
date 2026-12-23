#!/usr/bin/env python3
"""Make every platform's app icon from the art in dist/icon.

    scripts/make-app-icons.py     (needs rsvg-convert and Pillow)

Master art (issue #880): ``dist/icon/crosspond-mark.svg`` is the foreground
glyph alone on a transparent 1024 canvas — the user's clean vector SVG
(214x213, ``#571DFF`` background + two white-to-``#D1D1D1`` gradient paths),
normalized: optically centred on its combined bounding box and enlarged from
~60% to ~70% of the canvas width so it reads at small sizes. The flat
``crosspond-mark-mono.svg`` beside it is the same glyph in solid white, for
Liquid Glass Clear/Tinted derivation. The violet background is *not* baked
into the mark: it lives in ``dist/macos/Crosspond.icon/icon.json`` as a fill
specialization (``#571DFF`` light, a slightly desaturated darker violet
``#4C2BC4`` for dark), and this script repeats those same fills when it
flattens the icon for platforms without Liquid Glass.

``dist/macos/Crosspond.icon`` is the Liquid Glass document (macOS + iOS
``AppIcon.icon``); ``dist/icon/crosspond-solid-macos-{Default,Dark}.png`` are
its finished, flattened looks. Where a platform can follow the system it gets
both looks; where it can't (Windows, Linux, macOS before 26) it gets Dark,
which reads on any taskbar. It also writes the icon the apps draw themselves,
crosspond-icon.svg: the finished violet tile with the gradient mark, not the
mark alone, so an in-app logo matches the app icon. Android keeps the flat mark
as its own tinted glyph source.

The results are committed, so packaging needs none of this. Run it when the art
changes. The Android colours (values/ and values-night/) are written by hand
to match BG/DARK below; Android is flat on purpose: the mark and tile as
separate layers.
"""

import io
import re
import shutil
import subprocess
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ART = ROOT / "dist/icon"
DOCUMENT = ROOT / "dist/macos/Crosspond.icon"

BG = "#571DFF"  # light background (icon.json fill specialization)
BG_DARK = "#4C2BC4"  # dark background: same hue, darker + desaturated
CORNER_OVER_TILE = 185.4 / 824

MASTER = (ART / "crosspond-mark.svg").read_text()
MONO = (ART / "crosspond-mark-mono.svg").read_text()
PATHS = re.findall(r'<path[^>]*\bd="([^"]+)"', MASTER)
assert len(PATHS) == 2, PATHS
DEFS = re.search(r"<defs>.*</defs>", MASTER, re.S).group(0)
MARK = " ".join(PATHS)  # both subpaths, for single-path consumers

# Tight framing for small spaces (tabs, in-app logos): the glyph is centred
# on the 1024 canvas, so an 800 square centred on it crops with 70% width.
TIGHT_AT, TIGHT = 112, 800


def _shift_pair(m):
    return f"{float(m[1]) - TIGHT_AT:.2f},{float(m[2]) - TIGHT_AT:.2f}"


LOGO_PATHS = [re.sub(r"(-?\d+\.\d+),(-?\d+\.\d+)", _shift_pair, p) for p in PATHS]
LOGO_DEFS = re.sub(
    r'\b(x1|x2)="(-?[\d.]+)"',
    lambda m: f'{m[1]}="{float(m[2]) - TIGHT_AT:.2f}"',
    re.sub(
        r'\b(y1|y2)="(-?[\d.]+)"',
        lambda m: f'{m[1]}="{float(m[2]) - TIGHT_AT:.2f}"',
        DEFS.replace('id="paint0_linear_1_99"', 'id="lg0"').replace(
            'id="paint1_linear_1_99"', 'id="lg1"'
        ),
    ),
)


def rsvg(svg, size):
    png = subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size)],
        input=svg.encode(),
        capture_output=True,
        check=True,
    ).stdout
    return Image.open(io.BytesIO(png)).convert("RGBA")


def mark_paths(fill):
    return "\n".join(f'<path fill="{fill}" d="{p}"/>' for p in PATHS)


def gradient_fill(i):
    return f"url(#paint{i}_linear_1_99)" if i == 0 else "url(#paint1_linear_1_99)"


def gradient_paths():
    return "\n".join(
        f'<path fill="{gradient_fill(i)}" d="{p}"/>' for i, p in enumerate(PATHS)
    )


def fullbleed(bg, mono=False):
    """The finished icon as a full-bleed opaque square (system masks it)."""
    body = mark_paths("#FFFFFF") if mono else gradient_paths()
    defs = "" if mono else DEFS
    return rsvg(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">'
        f'<rect width="1024" height="1024" fill="{bg}"/>'
        f"{body}{defs}</svg>",
        1024,
    )


def finished(bg):
    """The finished icon, squircle-cropped with transparent corners."""
    return rsvg(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">'
        f'<rect width="1024" height="1024" rx="{1024 * CORNER_OVER_TILE:.1f}" fill="{bg}"/>'
        f"{gradient_paths()}{DEFS}</svg>",
        1024,
    )


def icon_svg(bg):
    """The finished icon as standalone SVG: violet squircle + gradient mark."""
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">\n'
        f'<rect width="1024" height="1024" rx="{1024 * CORNER_OVER_TILE:.1f}" fill="{bg}"/>\n'
        f"{gradient_paths()}\n{DEFS}\n</svg>\n"
    )


def tile_svg(bg):
    """Standalone SVG icon: violet tile + gradient mark (Apple's 824 grid)."""
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" '
        'viewBox="0 0 1024 1024" fill="none">\n'
        f'<rect x="100" y="100" width="824" height="824" rx="{824 * CORNER_OVER_TILE}" fill="{bg}"/>\n'
        f'<path fill="url(#paint0)" transform="translate(512 512) scale(.8047) translate(-512 -512)" d="{PATHS[0]}"/>\n'
        f'<path fill="url(#paint1)" transform="translate(512 512) scale(.8047) translate(-512 -512)" d="{PATHS[1]}"/>\n'
        "<defs>"
        '<linearGradient id="paint0" x1="311.22" y1="206.11" x2="860.41" y2="748.78" '
        'gradientUnits="userSpaceOnUse" gradientTransform="translate(512 512) scale(.8047) translate(-512 -512)">'
        '<stop stop-color="#FFFFFF"/><stop offset="1" stop-color="#D1D1D1"/></linearGradient>'
        '<linearGradient id="paint1" x1="778.23" y1="413.50" x2="719.90" y2="713.75" '
        'gradientUnits="userSpaceOnUse" gradientTransform="translate(512 512) scale(.8047) translate(-512 -512)">'
        '<stop stop-color="#FFFFFF"/><stop offset="1" stop-color="#D1D1D1"/></linearGradient>'
        "</defs>\n</svg>\n"
    )


def logo_svg(fill):
    paths = "\n".join(f'<path fill="{fill}" d="{p}"/>' for p in LOGO_PATHS)
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {TIGHT} {TIGHT}">\n'
        f"{paths}\n</svg>\n"
    )


def inset(icon, size, tile):
    """The finished icon at `tile` pixels, centred on a clear `size` canvas."""
    canvas = Image.new("RGBA", (size, size))
    scaled = icon.resize((tile, tile), Image.LANCZOS)
    at = (size - tile) // 2
    canvas.alpha_composite(scaled, (at, at))
    return canvas


def macos_before_26(dark):
    # Apple's grid: an 824 tile on 1024, shadow baked in. The dmg shows it too.
    shadow = rsvg(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">'
        '<filter id="s" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="14"/></filter>'
        f'<rect x="100" y="112" width="824" height="824" rx="{824 * CORNER_OVER_TILE}" '
        'fill="#000" fill-opacity=".35" filter="url(#s)"/></svg>',
        1024,
    )
    shadow.alpha_composite(inset(dark, 1024, 824))
    return shadow


def windows_ico(dark, path):
    frames = []
    for size in (16, 24, 32, 48, 64, 128, 256):
        tile = size - 2 * round(size / 32)
        frames.append(inset(dark, size, tile))
    frames[-1].save(
        path,
        format="ICO",
        sizes=[f.size for f in frames],
        append_images=frames[:-1],
        bitmap_format="png",
    )


def android_foreground():
    """The adaptive icon's foreground, flat, its colour from values/ and
    values-night/. The mark takes the same share of the 72dp a launcher shows as
    of the 1024 canvas, and so stays well inside the 66dp safe circle."""
    scale = round(72 / 1024, 5)
    at = round((108 - 1024 * scale) / 2, 4)
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<!-- Written by scripts/make-app-icons.py. -->\n"
        '<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
        '    android:width="108dp"\n'
        '    android:height="108dp"\n'
        '    android:viewportWidth="108"\n'
        '    android:viewportHeight="108">\n'
        f'    <group android:translateX="{at}" android:translateY="{at}" android:scaleX="{scale}" android:scaleY="{scale}">\n'
        "        <path\n"
        '            android:fillColor="@color/icon_foreground"\n'
        f'            android:pathData="{MARK}" />\n'
        "    </group>\n"
        "</vector>\n"
    )


def main():
    light = fullbleed(BG)
    dark = fullbleed(BG_DARK)

    # Master art + the Liquid Glass documents (macOS and iOS share the art;
    # the iOS copy is written by hand/Wired in the Xcode project — see the
    # copy below so both stay in sync when this runs).
    finished(BG).save(ART / "crosspond-solid-macos-Default.png")
    finished(BG_DARK).save(ART / "crosspond-solid-macos-Dark.png")
    for doc in (
        DOCUMENT,
        ROOT / "apps/ios/Zeron/Assets.xcassets/AppIcon.icon",
    ):
        (doc / "Assets").mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ART / "crosspond-mark.svg", doc / "Assets/mark.svg")
        shutil.copyfile(ART / "crosspond-mark-mono.svg", doc / "Assets/mark-mono.svg")
        if doc != DOCUMENT:
            shutil.copyfile(DOCUMENT / "icon.json", doc / "icon.json")
    macos_before_26(finished(BG_DARK)).save(ROOT / "dist/macos/icon-1024.png")

    # Linux and Windows.
    inset(dark, 1024, 896).save(ROOT / "dist/zeron.png")
    windows_ico(dark, ROOT / "dist/windows/zeron.ico")
    (ROOT / "dist/zeron.svg").write_text(tile_svg(BG))

    # iOS flattened appiconset (the AppIcon.icon Liquid Glass bundle beside
    # it is the primary source on iOS 26+; these PNGs stay as the fallback
    # set the generator has always shipped). Tinted is white on black, which
    # the system colours itself.
    ios = ROOT / "apps/ios/Zeron/Assets.xcassets/AppIcon.appiconset"
    light.convert("RGB").save(ios / "AppIcon1024.png")
    dark.convert("RGB").save(ios / "AppIcon1024-dark.png")
    tinted_bg = Image.new("RGBA", (1024, 1024), (0, 0, 0, 255))
    tinted_bg.alpha_composite(fullbleed("#000000", mono=True))
    tinted_bg.convert("RGB").save(ios / "AppIcon1024-tinted.png")

    # Android.
    (ROOT / "apps/android/app/src/main/res/drawable/ic_launcher_foreground.xml").write_text(android_foreground())

    # The website: the finished tile as favicon (it reads on any tab colour),
    # PNG fallbacks, and the 180px home-screen icon from the light icon.
    site = ROOT / "apps/landing/public"
    (site / "favicon.svg").write_text(tile_svg(BG))
    tight_gradient = (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {TIGHT} {TIGHT}">\n'
        + "\n".join(
            f'<path fill="url(#lg{i})" d="{p}"/>' for i, p in enumerate(LOGO_PATHS)
        )
        + f"\n{LOGO_DEFS}\n</svg>\n"
    )
    (site / "assets/icons").mkdir(parents=True, exist_ok=True)
    (site / "assets/icons/crosspond-mark.svg").write_text(tight_gradient)
    tile = rsvg(tile_svg(BG), 128)
    tile.save(site / "assets/zeron-favicon-light.png")
    tile.save(site / "assets/zeron-favicon-dark.png")
    light.resize((180, 180), Image.LANCZOS).convert("RGB").save(site / "assets/zeron-app-icon.png")

    # The icon the apps draw themselves: the finished app icon, so a screen's
    # Crosspond logo is the new icon rather than the bare mark. iOS reads it
    # from its asset catalog without tinting; zgx draws it as its own asset;
    # Android's adaptive launcher icon uses the flat mark and background above,
    # and keeps this glyph source for its tinted icon set.
    icon = icon_svg(BG)
    (ROOT / "assets/icons/crosspond-icon.svg").write_text(icon)
    (ROOT / "apps/zgx/ui/assets/icons/crosspond-icon.svg").write_text(icon)
    (site / "assets/icons/crosspond-icon.svg").write_text(icon)
    ios_icon = ROOT / "apps/ios/Zeron/Assets.xcassets/crosspond-icon.imageset"
    ios_icon.mkdir(parents=True, exist_ok=True)
    (ios_icon / "crosspond-icon.svg").write_text(icon)
    # (Retire the old mark-only logo asset if a checkout still has it.)
    shutil.rmtree(ROOT / "apps/ios/Zeron/Assets.xcassets/zeron-logo.imageset", ignore_errors=True)
    (ROOT / "apps/android/icons/zeron.svg").write_text(logo_svg("#000000"))

    # zgx's sample project pictures: Crosspond's, and the iOS app's.
    favicons = ROOT / "apps/zgx/ui/assets/favicons"
    inset(dark, 64, 60).save(favicons / "zeron.png")
    light.resize((64, 64), Image.LANCZOS).convert("RGB").save(favicons / "ios.png")


if __name__ == "__main__":
    main()
