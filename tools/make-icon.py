#!/usr/bin/env python3
"""Regenera los iconos de hexmic: el logo de Hex con un microfono al centro.

El mark de Hex son dos anillos hexagonales y un hexagono solido en el medio.
Aca ese hexagono solido se reemplaza por un microfono: mismo lenguaje visual,
pero dice "microfono" en vez de "nada".

Sin dependencias (ni cairo, ni librsvg, ni PIL): rasteriza por supersampling y
escribe PNG a mano. El SVG se genera de la misma geometria para que no se
desincronice.

Uso:
    python3 tools/make-icon.py            # PNG + SVG
    python3 tools/make-icon.py --preview   # ademas build/icons/preview.png
"""

import math
import struct
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
BUILD = ROOT / "build" / "icons"
SS = 4  # muestras por eje; 16 por pixel

# --- geometria (todo normalizado 0..1) ------------------------------------
CX = CY = 0.5

RING_OUT = (0.438, 0.374)   # anillo exterior: circunradio fuera / dentro
RING_IN = (0.306, 0.254)    # anillo interior

# El panel pinta a ~16 px: el icono del tray llena el canvas y engorda el trazo.
# El borde externo toca 0.5, que es el maximo sin que se recorte.
TRAY_RING = (0.500, 0.415)

# Microfono, dimensionado para caber dentro del anillo interior (cir. 0.254).
MIC_TOP = 0.335
MIC_BODY_H = 0.195
MIC_BODY_W = 0.135
MIC_ARC_CY = 0.520
MIC_ARC_R = 0.132
MIC_ARC_T = 0.042
MIC_STEM_TOP = 0.652
MIC_STEM_BOT = 0.700
MIC_STEM_W = 0.042
MIC_BASE_HALF = 0.070

TRAY_MIC_SCALE = 1.42  # en 22 px no hay lugar para dos anillos: micro grande
APP_MIC_SCALE = 0.86   # deja aire dentro del anillo interior
APP_MIC_DY = -0.018    # lo sube para que la base no pelee con el vertice


def hexagon(cx, cy, r):
    """Hexagono con vertices arriba/abajo y lados verticales (el de Hex)."""
    return [
        (cx + r * math.cos(math.radians(90 + i * 60)),
         cy + r * math.sin(math.radians(90 + i * 60)))
        for i in range(6)
    ]


def in_poly(x, y, poly):
    inside = False
    n = len(poly)
    for i in range(n):
        x1, y1 = poly[i]
        x2, y2 = poly[(i + 1) % n]
        if (y1 > y) != (y2 > y):
            if x < (x2 - x1) * (y - y1) / (y2 - y1) + x1:
                inside = not inside
    return inside


def seg_dist(px, py, ax, ay, bx, by):
    dx, dy = bx - ax, by - ay
    L2 = dx * dx + dy * dy
    t = 0.0 if L2 == 0 else max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / L2))
    return math.hypot(px - (ax + t * dx), py - (ay + t * dy))


def ring(x, y, radii):
    out, inn = radii
    return in_poly(x, y, hexagon(CX, CY, out)) and not in_poly(x, y, hexagon(CX, CY, inn))


def mic_body(x, y):
    half = MIC_BODY_W / 2
    top, bot = MIC_TOP, MIC_TOP + MIC_BODY_H
    return seg_dist(x, y, CX, top + half, CX, bot - half) <= half


def mic_arc(x, y):
    d = math.hypot(x - CX, y - MIC_ARC_CY)
    return y >= MIC_ARC_CY and abs(d - MIC_ARC_R) <= MIC_ARC_T / 2


def mic_stem(x, y):
    return seg_dist(x, y, CX, MIC_STEM_TOP, CX, MIC_STEM_BOT) <= MIC_STEM_W / 2


def mic_base(x, y):
    return seg_dist(x, y, CX - MIC_BASE_HALF, MIC_STEM_BOT + 0.014,
                    CX + MIC_BASE_HALF, MIC_STEM_BOT + 0.014) <= MIC_STEM_W / 2


def microphone(x, y, scale=1.0, dy=0.0):
    y -= dy
    if scale != 1.0:
        x = 0.5 + (x - 0.5) / scale
        y = 0.5 + (y - 0.5) / scale
    return mic_body(x, y) or mic_arc(x, y) or mic_stem(x, y) or mic_base(x, y)


def squircle(x, y, r=0.455, n=4.2):
    dx, dy = abs(x - 0.5), abs(y - 0.5)
    return dx ** n + dy ** n <= r ** n


# --- sombreadores ---------------------------------------------------------
def shade_tray(x, y):
    """Monocromo blanco: legible sobre barra oscura y sobre barra clara."""
    if ring(x, y, TRAY_RING) or microphone(x, y, TRAY_MIC_SCALE):
        return (1.0, 1.0, 1.0, 1.0)
    return (0.0, 0.0, 0.0, 0.0)


def _silver(y):
    t = min(1.0, max(0.0, (y - 0.16) / 0.68))
    hi = (0.98, 0.98, 1.00)
    lo = (0.70, 0.71, 0.75)
    return tuple(hi[i] * (1 - t) + lo[i] * t for i in range(3))


def shade_app(x, y):
    """Version a color para el grid de aplicaciones."""
    if not squircle(x, y):
        return (0.0, 0.0, 0.0, 0.0)

    t = min(1.0, max(0.0, (y - 0.05) / 0.90))
    base = tuple(0.105 * (1 - t) + 0.052 * t for _ in range(3))

    # borde interior apenas mas claro
    edge = max(abs(x - 0.5), abs(y - 0.5))
    if edge > 0.424:
        base = tuple(c + 0.045 for c in base)

    if ring(x, y, RING_OUT) or ring(x, y, RING_IN) or microphone(x, y, APP_MIC_SCALE, APP_MIC_DY):
        return _silver(y) + (1.0,)
    return base + (1.0,)


# --- rasterizado ----------------------------------------------------------
def render(size, shade):
    rows = []
    inv = 1.0 / size
    n = SS * SS
    for py in range(size):
        row = bytearray()
        for px in range(size):
            ar = ag = ab = aa = 0.0
            for sy in range(SS):
                for sx in range(SS):
                    x = (px + (sx + 0.5) / SS) * inv
                    y = (py + (sy + 0.5) / SS) * inv
                    r, g, b, a = shade(x, y)
                    ar += r * a
                    ag += g * a
                    ab += b * a
                    aa += a
            a = aa / n
            if a > 0.004:
                row += bytes((
                    int(round(ar / aa * 255)),
                    int(round(ag / aa * 255)),
                    int(round(ab / aa * 255)),
                    int(round(a * 255)),
                ))
            else:
                row += b"\x00\x00\x00\x00"
        rows.append(bytes(row))
    return rows


def write_png(path, w, h, rows):
    raw = b"".join(b"\x00" + r for r in rows)

    def chunk(tag, data):
        body = tag + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 9))
    png += chunk(b"IEND", b"")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(png)


def preview(path, sizes=(16, 22, 32, 48)):
    """Dos franjas (fondo oscuro y claro) con el icono a tamano real."""
    pad = 10
    w = pad * (len(sizes) + 1) + sum(sizes)
    rowh = max(sizes) + pad
    h = rowh * 2 + pad
    canvas = [bytearray(w * 4) for _ in range(h)]

    def fill(y0, y1, color):
        for py in range(y0, y1):
            row = canvas[py]
            for px in range(w):
                row[px * 4:px * 4 + 4] = color

    mid = rowh + pad // 2
    fill(0, mid, bytes((30, 30, 32, 255)))
    fill(mid, h, bytes((240, 240, 242, 255)))

    for band in (0, mid):
        x0 = pad
        for size in sizes:
            icon = render(size, shade_tray)
            y0 = band + (rowh - pad - size) // 2
            for i in range(size):
                row = canvas[y0 + i]
                src = icon[i]
                for j in range(size):
                    r, g, b, a = src[j * 4:j * 4 + 4]
                    if a == 0:
                        continue
                    k = (x0 + j) * 4
                    bg = row[k:k + 4]
                    af = a / 255
                    row[k] = int(r * af + bg[0] * (1 - af))
                    row[k + 1] = int(g * af + bg[1] * (1 - af))
                    row[k + 2] = int(b * af + bg[2] * (1 - af))
                    row[k + 3] = 255
            x0 += size + pad

    write_png(path, w, h, [bytes(r) for r in canvas])


# --- SVG ------------------------------------------------------------------
def svg_tray():
    pts = " ".join(f"{x:.4f},{y:.4f}" for x, y in hexagon(CX, CY, sum(TRAY_RING) / 2))
    half = MIC_BODY_W / 2
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 1 1">
  <title>hexmic</title>
  <g fill="none" stroke="#ffffff" stroke-width="{TRAY_RING[0] - TRAY_RING[1]:.4f}" stroke-linejoin="round">
    <polygon points="{pts}"/>
  </g>
  <g transform="translate({CX} {CY}) scale({TRAY_MIC_SCALE}) translate({-CX} {-CY})">
    <rect x="{CX - half:.4f}" y="{MIC_TOP:.4f}" width="{MIC_BODY_W:.4f}" height="{MIC_BODY_H:.4f}" rx="{half:.4f}" fill="#ffffff"/>
    <path d="M {CX - MIC_ARC_R:.4f} {MIC_ARC_CY:.4f} A {MIC_ARC_R:.4f} {MIC_ARC_R:.4f} 0 0 1 {CX + MIC_ARC_R:.4f} {MIC_ARC_CY:.4f}"
          fill="none" stroke="#ffffff" stroke-width="{MIC_ARC_T:.4f}" stroke-linecap="round"/>
    <line x1="{CX}" y1="{MIC_STEM_TOP:.4f}" x2="{CX}" y2="{MIC_STEM_BOT:.4f}" stroke="#ffffff" stroke-width="{MIC_STEM_W:.4f}" stroke-linecap="round"/>
    <line x1="{CX - MIC_BASE_HALF:.4f}" y1="{MIC_STEM_BOT + 0.018:.4f}" x2="{CX + MIC_BASE_HALF:.4f}" y2="{MIC_STEM_BOT + 0.018:.4f}" stroke="#ffffff" stroke-width="{MIC_STEM_W:.4f}" stroke-linecap="round"/>
  </g>
</svg>
"""


def svg_app():
    def poly(r, sw):
        mid = sum(r) / 2
        pts = " ".join(f"{x:.4f},{y:.4f}" for x, y in hexagon(CX, CY, mid))
        return f'<polygon points="{pts}" fill="none" stroke="url(#silver)" stroke-width="{r[0] - r[1]:.4f}" stroke-linejoin="round"/>'

    half = MIC_BODY_W / 2
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 1 1">
  <title>hexmic</title>
  <defs>
    <linearGradient id="silver" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#fbfbfd"/>
      <stop offset="1" stop-color="#b3b5ba"/>
    </linearGradient>
    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#1b1b1d"/>
      <stop offset="1" stop-color="#0e0e10"/>
    </linearGradient>
    <clipPath id="squircle">
      <rect x="0.045" y="0.045" width="0.91" height="0.91" rx="0.20"/>
    </clipPath>
  </defs>
  <rect x="0.045" y="0.045" width="0.91" height="0.91" rx="0.20" fill="url(#bg)" stroke="#3a3b3f" stroke-width="0.004"/>
  <g clip-path="url(#squircle)">
    {poly(RING_OUT, None)}
    {poly(RING_IN, None)}
    <rect x="{CX - half:.4f}" y="{MIC_TOP:.4f}" width="{MIC_BODY_W:.4f}" height="{MIC_BODY_H:.4f}" rx="{half:.4f}" fill="url(#silver)"/>
    <g transform="translate(0 {APP_MIC_DY}) translate({CX} {CY}) scale({APP_MIC_SCALE}) translate({-CX} {-CY})">
      <rect x="{CX - half:.4f}" y="{MIC_TOP:.4f}" width="{MIC_BODY_W:.4f}" height="{MIC_BODY_H:.4f}" rx="{half:.4f}" fill="url(#silver)"/>
      <path d="M {CX - MIC_ARC_R:.4f} {MIC_ARC_CY:.4f} A {MIC_ARC_R:.4f} {MIC_ARC_R:.4f} 0 0 1 {CX + MIC_ARC_R:.4f} {MIC_ARC_CY:.4f}"
            fill="none" stroke="url(#silver)" stroke-width="{MIC_ARC_T:.4f}" stroke-linecap="round"/>
      <line x1="{CX}" y1="{MIC_STEM_TOP:.4f}" x2="{CX}" y2="{MIC_STEM_BOT:.4f}" stroke="url(#silver)" stroke-width="{MIC_STEM_W:.4f}" stroke-linecap="round"/>
      <line x1="{CX - MIC_BASE_HALF:.4f}" y1="{MIC_STEM_BOT + 0.014:.4f}" x2="{CX + MIC_BASE_HALF:.4f}" y2="{MIC_STEM_BOT + 0.014:.4f}" stroke="url(#silver)" stroke-width="{MIC_STEM_W:.4f}" stroke-linecap="round"/>
    </g>
  </g>
</svg>
"""


def main():
    ASSETS.mkdir(parents=True, exist_ok=True)
    BUILD.mkdir(parents=True, exist_ok=True)

    for size in (16, 22, 24, 32, 48, 64, 96):
        write_png(BUILD / f"hexmic-tray-{size}.png", size, size, render(size, shade_tray))
    for size in (32, 48, 64, 128, 256, 512):
        write_png(BUILD / f"hexmic-{size}.png", size, size, render(size, shade_app))

    tray = svg_tray()
    (ASSETS / "hexmic-tray.svg").write_text(tray)
    # Variante symbolic: el Shell la recolorea segun el color de la barra.
    (ASSETS / "hexmic-tray-symbolic.svg").write_text(tray.replace("#ffffff", "#2e3436"))
    (ASSETS / "hexmic.svg").write_text(svg_app())

    if "--preview" in sys.argv:
        preview(BUILD / "preview.png")

    print("PNG:", ", ".join(sorted(p.name for p in BUILD.glob("*.png"))))
    print("SVG:", ", ".join(sorted(p.name for p in ASSETS.glob("*.svg"))))


if __name__ == "__main__":
    main()
