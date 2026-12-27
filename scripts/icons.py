#!/usr/bin/env python3
"""Draws every picture there is of godl's icon:

  src/icons/          godl.svg and app*.png for Linux, godl.ico for the Windows
                      programs, godl.icns for the Mac application, and
                      godl-template.png for the Mac's menu bar
  src/webui/static/   icon-*.png and favicon.ico

Android draws its own, from the same shapes in android/res/drawable.
Needs resvg ("cargo install resvg").
"""

import struct
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ICONS, WEB = ROOT / "src/icons", ROOT / "src/webui/static"

# An arrow that lands in water, and is white from where it goes in. In a small
# icon, edges that aren't on the border of two pixels blur, so those have
# measures of their own: the size of the grid, the corners' radius, the
# waterline and how high its waves are, the arrow's top, its tip and half its
# width, and how thick its shaft and its head are.
BIG = 512, 118, 206, 15, 63, 411, 143, 66, 66
SMALL = {
    16: (16, 3.5, 6.5, 0.5, 1.5, 13.3, 4.7, 2, 2.2),
    20: (20, 4.5, 8.5, 0.5, 2.5, 16.5, 5.7, 2, 2.6),
    22: (22, 5, 8.5, 0.5, 2, 18.6, 7.6, 4, 3),
    24: (24, 5.5, 9.5, 0.5, 2.5, 20.4, 8.2, 4, 3.2),
    32: (32, 7.5, 13, 0.9, 3.5, 26, 9.2, 4, 4.2),
}


def svg(size, *shapes):
    return "\n".join([f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}">', *shapes, "</svg>"]) + "\n"


def wave(n, start, y, height):
    """A sine of five halves, 0.4 of the icon's width each: up first."""
    w, h = 0.4 * n, height * 4 / 3
    a, b = 0.4244 * w, 0.5756 * w
    bends = "".join(f"s{b:.4g} {s * h:.4g} {w:.4g} 0" for s in (1, -1, 1, -1))
    return f"M{start * n:.4g} {y:.4g}c{a:.4g} {-h:.4g} {b:.4g} {-h:.4g} {w:.4g} 0{bends}"


def tile(size=512, square=False):
    """Square is for the systems that cut out a shape of their own."""
    n, r, level, height, top, tip, half, shaft, head = SMALL.get(size, BIG)
    big, r = n == 512, 0 if square else r
    sky, sea, deep = (("#F8FDFF", "#A6DBFF"), "#3BA8FF", 0.34) if big else (("#E3F4FF", "#9AD4FF"), "#2F98FD", 0)
    c, end, arm = n / 2, tip - head / 2, half - head / 2
    left, right = c - shaft / 2, c + shaft / 2
    surface = wave(n, -0.283, level, height)
    shapes = [
        "<defs>",
        f'<linearGradient id="sky" x2=".35" y2="1"><stop stop-color="{sky[0]}"/><stop offset=".5" stop-color="{sky[1]}"/></linearGradient>',
        f'<linearGradient id="sea" x2="0" y2="1"><stop offset="{deep}" stop-color="{sea}"/><stop offset="1" stop-color="#0E57D6"/></linearGradient>',
        "</defs>",
        f'<rect width="{n}" height="{n}" rx="{r}" fill="url(#sky)"/>',
        f'<path d="M{c:g} {level + n / 8:g}V{top + shaft / 2:g}" stroke="#0B3F9E" stroke-width="{shaft}" stroke-linecap="round"/>',
        f'<path d="{surface}V{n - r}H{n}a{r} {r} 0 0 1-{r} {r}H{r}a{r} {r} 0 0 1-{r}-{r}H{-n}z" fill="url(#sea)"/>',
        # The surface is a little lower at the shaft's left than at its right.
        f'<path d="M{left:g} {level + 0.6 * height:g}L{right:g} {level - 0.36 * height:g}V{end:g}H{left:g}z" fill="#fff"/>',
        f'<path d="M{c - arm:g} {end - arm:g}L{c:g} {end:g}L{c + arm:g} {end - arm:g}" fill="none" stroke="#fff" stroke-width="{head}" stroke-linecap="round" stroke-linejoin="round"/>',
    ]
    if big:
        behind = f'<path d="{wave(n, -0.693, 196, 15)}V260H{-n}z" fill="#8CCFFF" opacity=".75"/>'
        shapes.insert(6, behind)
        shapes.append(f'<path d="{surface}" fill="none" stroke="#fff" stroke-width="9" opacity=".9"/>')
    if big and not square:
        light = [(0, 1), (0.35, 0.25), (0.65, 0.1), (1, 0.8)]
        stops = "".join(f'<stop offset="{at}" stop-color="#fff" stop-opacity="{o}"/>' for at, o in light)
        shapes.insert(3, f'<linearGradient id="rim" x2="1" y2="1">{stops}</linearGradient>')
        shapes.append(f'<rect x="4" y="4" width="504" height="504" rx="{r - 4}" fill="none" stroke="url(#rim)" stroke-width="8"/>')
    return svg(n, *shapes)


def mac(size):
    """Mac icons leave a margin around them, with their shadow in it."""
    if size in SMALL:
        return tile(size)
    return svg(
        1024,
        '<filter id="blur" x="-.2" y="-.2" width="1.4" height="1.4"><feGaussianBlur stdDeviation="14"/></filter>',
        '<rect x="100" y="112" width="824" height="824" rx="190" fill="#03184A" opacity=".4" filter="url(#blur)"/>',
        tile().replace("<svg", '<svg x="100" y="100" width="824" height="824"'),
    )


def mark():
    """In one color, for 18 points of a menu bar with two pixels each."""
    return svg(
        36,
        '<g fill="none" stroke="#000" stroke-width="4" stroke-linecap="round" stroke-linejoin="round">',
        '<path d="M18 4V21M10.5 13.5L18 21L25.5 13.5"/>',
        '<path d="M4 31c3.5 0 3.5-2.5 7-2.5s3.5 2.5 7 2.5 3.5-2.5 7-2.5 3.5 2.5 7 2.5"/>',
        "</g>",
    )


def png(drawing, size):
    resvg = ["resvg", "--resources-dir", ".", "-w", str(size), "-h", str(size), "-", "-c"]
    return subprocess.run(resvg, input=drawing.encode(), stdout=subprocess.PIPE, check=True).stdout


def ico(sizes):
    images = [png(tile(n), n) for n in sizes]
    head, at = struct.pack("<HHH", 0, 1, len(sizes)), 6 + 16 * len(sizes)
    for n, image in zip(sizes, images):
        head += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(image), at)
        at += len(image)
    return head + b"".join(images)


def icns():
    kinds = {"icp4": 16, "icp5": 32, "ic11": 32, "ic12": 64, "ic07": 128, "ic13": 256, "ic08": 256, "ic14": 512, "ic09": 512, "ic10": 1024}
    images = {n: png(mac(n), n) for n in set(kinds.values())}
    body = b"".join(kind.encode() + struct.pack(">I", 8 + len(images[n])) + images[n] for kind, n in kinds.items())
    return b"icns" + struct.pack(">I", 8 + len(body)) + body


(ICONS / "godl.svg").write_text(tile())
for n in 16, 22, 24, 32, 48, 64, 128, 256:
    (ICONS / f"app{n}.png").write_bytes(png(tile(n), n))
(ICONS / "godl.ico").write_bytes(ico([16, 20, 24, 32, 40, 48, 64, 256]))
(ICONS / "godl.icns").write_bytes(icns())
(ICONS / "godl-template.png").write_bytes(png(mark(), 36))
(WEB / "favicon.ico").write_bytes(ico([16, 32, 48]))
for name, n, square in ("180", 180, True), ("192", 192, False), ("512", 512, False), ("maskable-512", 512, True):
    (WEB / f"icon-{name}.png").write_bytes(png(tile(square=square), n))
