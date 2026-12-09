#!/usr/bin/env python3
"""Draws rust/assets/rust-macos-1024.png, the Rust edition's macOS app icon.

The Nightly icon's layout (assets/nightly/app-icon.icon) in crimson: a sky of ember glows and
two clouds, ordered-dithered (8x8 Bayer) on a 6 px grid into a fixed crimson palette, the
official T3 wordmark from assets/prod/logo.svg, and a Rust cogwheel badge with its R. The
squircle traces nightly-macos-1024.png's own (an 824 px body at 100 px), shadow included.

Needs python3 and rsvg-convert (librsvg >= 2.52): python3 rust/assets/generate-rust-icon.py
"""

import base64
import math
import pathlib
import struct
import subprocess
import zlib

OUT = pathlib.Path(__file__).with_name("rust-macos-1024.png")
SIZE = 1024
BODY = 100.0
SIDE = 824.0
CELL = 6

# One corner of the Nightly squircle as (along, inset) fractions of the body, from its diagonal
# to where it meets the straight edge; the other seven halves mirror it.
CORNER = [
    (0.07609, 0.07609), (0.08799, 0.06474), (0.09527, 0.05845), (0.10133, 0.05359),
    (0.11104, 0.04649), (0.11833, 0.04166), (0.12439, 0.03796), (0.13167, 0.03385),
    (0.13896, 0.03011), (0.14502, 0.02724), (0.15352, 0.02359), (0.16687, 0.01863),
    (0.17536, 0.01593), (0.18386, 0.01354), (0.19964, 0.00987), (0.21299, 0.00760),
    (0.22633, 0.00585), (0.24333, 0.00395), (0.26032, 0.00254), (0.28216, 0.00140),
    (0.31371, 0.00030), (0.35376, 0.0),
]

T3 = (
    "M33.4509 93V47.56H15.5309V37H64.3309V47.56H46.4109V93H33.4509ZM86.7253 93.96C82.832 93.96 "
    "78.9653 93.4533 75.1253 92.44C71.2853 91.3733 68.032 89.88 65.3653 87.96L70.4053 78.04C72.5386 "
    "79.5867 75.0186 80.8133 77.8453 81.72C80.672 82.6267 83.5253 83.08 86.4053 83.08C89.6586 83.08 "
    "92.2186 82.44 94.0853 81.16C95.952 79.88 96.8853 78.12 96.8853 75.88C96.8853 73.7467 96.0586 "
    "72.0667 94.4053 70.84C92.752 69.6133 90.0853 69 86.4053 69H80.4853V60.44L96.0853 42.76L97.5253 "
    "47.4H68.1653V37H107.365V45.4L91.8453 63.08L85.2853 59.32H89.0453C95.9253 59.32 101.125 60.8667 "
    "104.645 63.96C108.165 67.0533 109.925 71.0267 109.925 75.88C109.925 79.0267 109.099 81.9867 "
    "107.445 84.76C105.792 87.48 103.259 89.6933 99.8453 91.4C96.432 93.1067 92.0586 93.96 86.7253 "
    "93.96Z"
)
# The wordmark at 0.86 of Nightly's, lifted toward the upper left to make room for the badge.
T3_SCALE = 5.88
T3_AT = (168.0 - 15.53 * T3_SCALE, 236.0 - 37.0 * T3_SCALE)

# The badge: a Rust cogwheel centred low on the right, its R a slab serif on a 100-unit body.
GEAR_AT = (726.0, 734.0)
GEAR_R = 164.0
R_GLYPH = (
    "M0 0H55C78 0 90 12 90 28C90 41 82 50 69 54L86 85H93V100H62L45 60H35V85H45V100H0V85H11V15H0Z"
    "M35 15H51C61 15 66 20.5 66 29C66 38 60.5 45 50 45H35Z"
)

CLOUD = (
    "M7 23.5C7 18.9 10.8 15.2 15.5 15.2C16.9 10.7 21.1 7.5 26.1 7.5C31 7.5 35.2 10.5 36.7 14.8C38.5 "
    "13.2 40.9 12.2 43.5 12.2C49.1 12.2 53.7 16.4 54.1 21.8C57 22.2 59.2 24 60 26.5H8.2C7.4 25.7 7 "
    "24.7 7 23.5Z"
)
CLOUD_HIGHLIGHT = (
    "M11 22.9C12.7 19.8 16 18 19.5 18.5C21 13.4 25.6 10 30.8 10.6C35 11 38.3 13.9 39.4 17.7C43.8 "
    "15.5 49 17.3 51.1 21.7C46.2 20.3 41.9 21 37.7 22.1C29.6 24.2 21.5 21.3 11 22.9Z"
)
# Nightly's horizon bands (background.svg, a 128 box drawn 834 px wide at 95 px).
BANDS = [
    ("M-12 119C14 99 39 99 63 110C87 121 110 116 140 96V140H-12V119Z", "#3a0611", 0.5),
    ("M-12 129C15 111 42 112 66 122C91 132 114 124 140 107V140H-12V129Z", "#ff7a3d", 0.22),
]

# Every colour a sky cell can take; each cell dithers between the two nearest.
PALETTE = [
    "#16020a", "#2a0510", "#410914", "#5c0d18", "#7a121b", "#99191c", "#b8241d", "#d5361f",
    "#ea5124", "#f6722f", "#fd9845", "#ffbf6e", "#ffe0a8", "#f7a07a", "#e86a4c", "#c9403c",
    "#9a2638", "#6c1830",
]

BAYER = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
]


def rgb(hex_color):
    return tuple(int(hex_color[i : i + 2], 16) for i in (1, 3, 5))


def mix(a, b, t):
    return tuple(a[i] + (b[i] - a[i]) * t for i in range(3))


def ramp(stops, t):
    t = min(max(t, 0.0), 1.0)
    for (t0, c0), (t1, c1) in zip(stops, stops[1:]):
        if t <= t1:
            return mix(c0, c1, (t - t0) / (t1 - t0) if t1 > t0 else 0.0)
    return stops[-1][1]


def squircle_path():
    """The body outline, clockwise from the top edge."""
    def at(u, v):
        return BODY + u * SIDE, BODY + v * SIDE

    # The top-left corner, from the left edge's end round to the top edge's start.
    top_left = [(i, a) for a, i in CORNER[::-1]] + [(a, i) for a, i in CORNER[1:]]
    points = []
    for transform in (
        lambda u, v: (u, v),
        lambda u, v: (1 - v, u),
        lambda u, v: (1 - u, 1 - v),
        lambda u, v: (v, 1 - u),
    ):
        points.extend(transform(u, v) for u, v in top_left)
    coords = [at(u, v) for u, v in points]
    return "M" + "L".join(f"{x:.2f} {y:.2f}" for x, y in coords) + "Z"


def parse_path(d):
    """Absolute M/L/H/V/C/Z path data as polygons, curves flattened."""
    tokens = []
    number = ""
    for ch in d:
        if ch.isalpha():
            if number:
                tokens.append(float(number))
                number = ""
            tokens.append(ch)
        elif ch in " ,":
            if number:
                tokens.append(float(number))
                number = ""
        elif ch == "-" and number and number[-1] != "e":
            tokens.append(float(number))
            number = ch
        else:
            number += ch
    if number:
        tokens.append(float(number))
    polygons, current, x, y, i, command = [], [], 0.0, 0.0, 0, None
    while i < len(tokens):
        if isinstance(tokens[i], str):
            command = tokens[i]
            i += 1
            if command == "Z":
                if current:
                    polygons.append(current)
                current = []
                continue
        if command == "M":
            x, y = tokens[i], tokens[i + 1]
            i += 2
            current = [(x, y)]
            command = "L"
        elif command == "L":
            x, y = tokens[i], tokens[i + 1]
            i += 2
            current.append((x, y))
        elif command == "H":
            x = tokens[i]
            i += 1
            current.append((x, y))
        elif command == "V":
            y = tokens[i]
            i += 1
            current.append((x, y))
        elif command == "C":
            x1, y1, x2, y2, x3, y3 = tokens[i : i + 6]
            i += 6
            for step in range(1, 13):
                t = step / 12
                s = 1 - t
                current.append((
                    s**3 * x + 3 * s * s * t * x1 + 3 * s * t * t * x2 + t**3 * x3,
                    s**3 * y + 3 * s * s * t * y1 + 3 * s * t * t * y2 + t**3 * y3,
                ))
            x, y = x3, y3
    if current:
        polygons.append(current)
    return polygons


class Shape:
    """A filled polygon set with a Gaussian-soft edge, sampled at canvas points."""

    def __init__(self, d, transform, blur):
        self.polygons = [[transform(px, py) for px, py in poly] for poly in parse_path(d)]
        self.blur = blur
        xs = [p[0] for poly in self.polygons for p in poly]
        ys = [p[1] for poly in self.polygons for p in poly]
        pad = 3 * blur + 1
        self.bounds = (min(xs) - pad, min(ys) - pad, max(xs) + pad, max(ys) + pad)

    def coverage(self, x, y):
        x0, y0, x1, y1 = self.bounds
        if not (x0 <= x <= x1 and y0 <= y <= y1):
            return 0.0
        inside = False
        nearest = math.inf
        for poly in self.polygons:
            for (ax, ay), (bx, by) in zip(poly, poly[1:] + poly[:1]):
                if (ay > y) != (by > y) and x < (bx - ax) * (y - ay) / (by - ay) + ax:
                    inside = not inside
                dx, dy = bx - ax, by - ay
                length = dx * dx + dy * dy
                t = 0.0 if length == 0 else min(max(((x - ax) * dx + (y - ay) * dy) / length, 0), 1)
                ex, ey = ax + t * dx - x, ay + t * dy - y
                nearest = min(nearest, ex * ex + ey * ey)
        signed = math.sqrt(nearest) * (1 if inside else -1)
        if self.blur == 0:
            return 1.0 if inside else 0.0
        return 0.5 * (1 + math.erf(signed / (self.blur * math.sqrt(2))))


def cloud_layer(left, top, width, flip, blur):
    scale = width / 64

    def place(px, py):
        return left + (64 - px if flip else px) * scale, top + py * scale

    return (
        Shape(CLOUD, place, blur * scale),
        Shape(CLOUD_HIGHLIGHT, place, blur * scale),
        (left + 7 * scale, left + 57 * scale) if not flip else (left + 57 * scale, left + 7 * scale),
    )


def band_layer(d):
    def place(px, py):
        return 95 + px * 834 / 128, 95 + py * 834 / 128

    return Shape(d, place, 0)


SKY = [(0.0, rgb("#1e030a")), (0.48, rgb("#4c0912")), (1.0, rgb("#86141a"))]
CLOUD_FILL = [(0.0, rgb("#ff9a62")), (0.52, rgb("#e8492f")), (1.0, rgb("#a81f36"))]
CLOUD_ALPHA = [(0.0, 0.62), (0.52, 0.74), (1.0, 0.6)]


def glow(u, v, center, radii, stops):
    d = math.hypot((u - center[0]) / radii[0], (v - center[1]) / radii[1])
    for (t0, c0, a0), (t1, c1, a1) in zip(stops, stops[1:]):
        if d <= t1:
            t = (d - t0) / (t1 - t0)
            return mix(c0, c1, t), a0 + (a1 - a0) * t
    return stops[-1][1], 0.0


def sky_color(x, y, clouds, bands):
    u, v = (x - BODY) / SIDE, (y - BODY) / SIDE
    # Nightly's `night` gradient runs from (12, 6) to (116, 124) of its 128 box.
    du, dv = 0.8125, 0.9219
    t = ((u - 0.094) * du + (v - 0.047) * dv) / (du * du + dv * dv)
    color = ramp(SKY, t)
    tint, alpha = glow(u, v, (0.72, 0.17), (0.66, 0.56), [
        (0.0, rgb("#ff6b2b"), 0.66), (0.5, rgb("#c8301e"), 0.26), (1.0, rgb("#5a0c14"), 0.0)])
    color = mix(color, tint, alpha)
    tint, alpha = glow(u, v, (0.3, 1.04), (0.8, 0.56), [
        (0.0, rgb("#ff8a3d"), 0.46), (1.0, rgb("#7a1218"), 0.0)])
    color = mix(color, tint, alpha)
    for band, fill, opacity in bands:
        cover = band.coverage(x, y)
        if cover:
            color = mix(color, rgb(fill), cover * opacity)
    for body, highlight, (x0, x1) in clouds:
        cover = body.coverage(x, y)
        if cover > 0.002:
            along = (x - x0) / (x1 - x0)
            color = mix(color, ramp(CLOUD_FILL, along), cover * ramp(
                [(s, (a, a, a)) for s, a in CLOUD_ALPHA], along)[0])
            shine = highlight.coverage(x, y)
            if shine > 0.002:
                color = mix(color, rgb("#ffd9bf"), shine * 0.36)
    return color


def nearest_pair(color, palette):
    def distance(a, b):
        r = (a[0] + b[0]) / 2
        dr, dg, db = a[0] - b[0], a[1] - b[1], a[2] - b[2]
        return (2 + r / 256) * dr * dr + 4 * dg * dg + (2 + (255 - r) / 256) * db * db

    ranked = sorted(palette, key=lambda p: distance(color, p))
    a, b = ranked[0], ranked[1]
    ab = [b[i] - a[i] for i in range(3)]
    length = sum(c * c for c in ab)
    t = 0.0 if length == 0 else sum((color[i] - a[i]) * ab[i] for i in range(3)) / length
    return a, b, min(max(t, 0.0), 1.0)


def dithered_sky():
    palette = [rgb(c) for c in PALETTE]
    clouds = [
        cloud_layer(438.0, 211.0, 772.0, True, 2.5),
        cloud_layer(-381.0, 406.6, 1287.5, False, 2.5),
    ]
    bands = [(band_layer(d), fill, opacity) for d, fill, opacity in BANDS]
    cells = int(SIZE // CELL) + 1
    grid = []
    for row in range(cells):
        line = []
        for column in range(cells):
            x, y = column * CELL + CELL / 2, row * CELL + CELL / 2
            a, b, t = nearest_pair(sky_color(x, y, clouds, bands), palette)
            line.append(b if t > (BAYER[row % 8][column % 8] + 0.5) / 64 else a)
        grid.append(line)
    sparkle(grid)
    return grid


# Ember sparks in pixel-art form: (column, row, arm) on the dither grid, Nightly's stars placed.
SPARKS = [
    (34, 35, 0), (75, 31, 0), (40, 24, 2), (142, 61, 0), (137, 80, 1), (27, 92, 0), (85, 25, 1),
    (151, 44, 0), (31, 68, 1),
]


def sparkle(grid):
    ivory, gold = rgb("#fff1d6"), rgb("#ffc977")
    for column, row, arm in SPARKS:
        grid[row][column] = ivory
        for reach in range(1, arm + 1):
            tone = ivory if reach < arm else gold
            for dc, dr in ((reach, 0), (-reach, 0), (0, reach), (0, -reach)):
                grid[row + dr][column + dc] = tone


def png(width, height, rows):
    raw = b"".join(b"\x00" + row for row in rows)

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def sky_png(grid):
    rows = []
    for y in range(SIZE):
        line = grid[y // CELL]
        rows.append(bytes(
            int(round(channel)) for x in range(SIZE) for channel in line[x // CELL]))
    return png(SIZE, SIZE, rows)


def gear_path(cx, cy, outer):
    root, teeth = outer * 0.83, 16
    pitch = 2 * math.pi / teeth
    points = []
    for tooth in range(teeth):
        angle = tooth * pitch - math.pi / 2
        for offset, radius in ((-0.29, root), (-0.2, outer), (0.2, outer), (0.29, root)):
            a = angle + offset * pitch
            points.append((cx + radius * math.cos(a), cy + radius * math.sin(a)))
        for step in (0.43, 0.57):
            a = angle + step * pitch
            points.append((cx + root * math.cos(a), cy + root * math.sin(a)))
    return "M" + "L".join(f"{x:.2f} {y:.2f}" for x, y in points) + "Z"


def circle(cx, cy, r):
    return (f"M{cx - r:.2f} {cy:.2f}a{r:.2f} {r:.2f} 0 1 0 {2 * r:.2f} 0"
            f"a{r:.2f} {r:.2f} 0 1 0 {-2 * r:.2f} 0Z")


def icon_svg(sky):
    body = squircle_path()
    cx, cy = GEAR_AT
    hub = GEAR_R * 0.64
    gear = gear_path(cx, cy, GEAR_R) + circle(cx, cy, hub)
    rivets = "".join(
        circle(cx + GEAR_R * 0.735 * math.cos(a), cy + GEAR_R * 0.735 * math.sin(a), GEAR_R * 0.05)
        for a in (-math.pi / 2 + k * 2 * math.pi / 5 for k in range(5)))
    r_scale = hub * 1.18 / 100
    r_at = (cx - 46.5 * r_scale, cy - 50 * r_scale)
    t3 = f'transform="translate({T3_AT[0]:.2f} {T3_AT[1]:.2f}) scale({T3_SCALE})"'
    rr = f'transform="translate({r_at[0]:.2f} {r_at[1]:.2f}) scale({r_scale:.4f})"'
    sky_href = "data:image/png;base64," + base64.b64encode(sky).decode()
    return f"""<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
  width="{SIZE}" height="{SIZE}" viewBox="0 0 {SIZE} {SIZE}">
  <defs>
    <clipPath id="body"><path d="{body}"/></clipPath>
    <filter id="dock" x="-20%" y="-20%" width="140%" height="140%" color-interpolation-filters="sRGB">
      <feDropShadow dx="0" dy="6" stdDeviation="16" flood-color="#000" flood-opacity="0.28"/>
    </filter>
    <filter id="lift" x="-20%" y="-20%" width="140%" height="140%" color-interpolation-filters="sRGB">
      <feDropShadow dx="0" dy="10" stdDeviation="12" flood-color="#1a0207" flood-opacity="0.55"/>
    </filter>
    <filter id="bevel" x="-5%" y="-5%" width="110%" height="110%" color-interpolation-filters="sRGB">
      <feMorphology in="SourceAlpha" operator="erode" radius="5" result="core"/>
      <feGaussianBlur in="core" stdDeviation="1.4" result="soft"/>
      <feFlood flood-color="#e4b3a9"/>
      <feComposite in2="SourceAlpha" operator="in" result="rim"/>
      <feComposite in="SourceGraphic" in2="soft" operator="in" result="face"/>
      <feMerge><feMergeNode in="rim"/><feMergeNode in="face"/></feMerge>
    </filter>
    <linearGradient id="porcelain" x1="0" y1="0" x2="0" y2="1">
      <stop stop-color="#ffffff"/>
      <stop offset="0.6" stop-color="#fff7f4"/>
      <stop offset="1" stop-color="#f6dfda"/>
    </linearGradient>
    <linearGradient id="hub" x1="0" y1="0" x2="0" y2="1">
      <stop stop-color="#c8281f"/>
      <stop offset="0.55" stop-color="#9c1a1a"/>
      <stop offset="1" stop-color="#6a0d16"/>
    </linearGradient>
    <linearGradient id="rim" x1="0" y1="{BODY}" x2="0" y2="{BODY + SIDE}" gradientUnits="userSpaceOnUse">
      <stop stop-color="#fff3ea" stop-opacity="0.5"/>
      <stop offset="0.28" stop-color="#ffd8c8" stop-opacity="0.16"/>
      <stop offset="0.7" stop-color="#ffb08a" stop-opacity="0.08"/>
      <stop offset="1" stop-color="#ffc2a0" stop-opacity="0.3"/>
    </linearGradient>
  </defs>
  <path d="{body}" fill="#2a0510" filter="url(#dock)"/>
  <g clip-path="url(#body)">
    <image x="0" y="0" width="{SIZE}" height="{SIZE}" style="image-rendering:pixelated"
      xlink:href="{sky_href}" href="{sky_href}"/>
    <g filter="url(#lift)"><g filter="url(#bevel)">
      <path {t3} d="{T3}" fill="url(#porcelain)"/>
    </g></g>
    <g filter="url(#lift)"><g filter="url(#bevel)">
      <path d="{gear}" fill="url(#porcelain)" fill-rule="evenodd"/>
    </g></g>
    <circle cx="{cx}" cy="{cy}" r="{hub:.2f}" fill="url(#hub)"/>
    <circle cx="{cx}" cy="{cy}" r="{hub - 3:.2f}" fill="none" stroke="#ff8a5c" stroke-opacity="0.45"
      stroke-width="3"/>
    <path d="{rivets}" fill="#7a121b"/>
    <g filter="url(#lift)"><g filter="url(#bevel)">
      <path {rr} d="{R_GLYPH}" fill="url(#porcelain)" fill-rule="evenodd"/>
    </g></g>
    <path d="{body}" fill="none" stroke="url(#rim)" stroke-width="14"/>
  </g>
</svg>
"""


def main():
    svg = icon_svg(sky_png(dithered_sky()))
    subprocess.run(
        ["rsvg-convert", "--width", str(SIZE), "--height", str(SIZE), "--format", "png",
         "--output", str(OUT)],
        input=svg.encode(),
        check=True,
    )
    print(OUT)


if __name__ == "__main__":
    main()
