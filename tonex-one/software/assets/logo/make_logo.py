#!/usr/bin/env python3
"""Generates a crisp, modern ToneX One Software icon (128x128 RGBA + multi-size Windows .ico).
Zero external dependencies — pure Python PNG/ICO encoder!"""
import math, os, struct, zlib

DIR = os.path.dirname(os.path.abspath(__file__))

def clamp(x, lo=0.0, hi=1.0):
    return lo if x < lo else (hi if x > hi else x)

def blend(dst, src, a):
    a = clamp(a)
    return (
        dst[0] * (1.0 - a) + src[0] * a,
        dst[1] * (1.0 - a) + src[1] * a,
        dst[2] * (1.0 - a) + src[2] * a,
        clamp(dst[3] + a * (1.0 - dst[3])),
    )

def sd_round_rect(x, y, hx, hy, r):
    qx = abs(x) - hx + r
    qy = abs(y) - hy + r
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r

def render(size: int) -> bytes:
    """Render size x size RGBA bytes depicting a stylized mini ToneX One pedal with glowing LEDs."""
    out = bytearray(size * size * 4)
    inv = 2.0 / size
    for py in range(size):
        ny = (py + 0.5) * inv - 1.0  # -1..+1
        for px in range(size):
            nx = (px + 0.5) * inv - 1.0
            col = (0.0, 0.0, 0.0, 0.0)

            # Outer rounded app tile (deep charcoal with subtle teal-slate gradient)
            d_tile = sd_round_rect(nx, ny, 0.92, 0.92, 0.24)
            if d_tile < 0.03:
                aa = clamp((0.02 - d_tile) / 0.04)
                bg_r = 22.0 + (1.0 - ny) * 10.0
                bg_g = 26.0 + (1.0 - ny) * 14.0
                bg_b = 34.0 + (1.0 - ny) * 18.0
                col = blend(col, (bg_r, bg_g, bg_b), aa)
                # Subtle cyan/teal rim glow
                rim = clamp(1.0 - abs(d_tile + 0.015) / 0.035) * aa
                col = blend(col, (68.0, 195.0, 225.0), rim * 0.45)

            # Inner ToneX One mini-pedal chassis (sleek vertical enclosure)
            d_ped = sd_round_rect(nx, ny, 0.52, 0.74, 0.12)
            if d_ped < 0.03:
                aa = clamp((0.015 - d_ped) / 0.03)
                ped_r = 36.0 + (0.5 - ny) * 8.0
                ped_g = 40.0 + (0.5 - ny) * 10.0
                ped_b = 48.0 + (0.5 - ny) * 12.0
                col = blend(col, (ped_r, ped_g, ped_b), aa)
                # Pedal metallic edge bevel
                edge = clamp(1.0 - abs(d_ped + 0.012) / 0.026) * aa
                col = blend(col, (115.0, 130.0, 150.0), edge * 0.6)

            # 3 mini-knobs across top (Bass / Mid / Treble) with glowing teal/amber/crimson LEDs
            mini_knobs = [
                (-0.28, -0.46, (65.0, 225.0, 235.0)),   # Cyan LED
                ( 0.00, -0.46, (76.0, 215.0, 125.0)),   # Emerald LED
                ( 0.28, -0.46, (245.0, 90.0,  90.0)),   # Crimson LED
            ]
            for kx, ky, lcol in mini_knobs:
                dr = math.hypot(nx - kx, ny - ky)
                # Soft halo
                if dr < 0.19:
                    glow = math.exp(-((dr / 0.11) ** 2)) * 0.55
                    col = blend(col, lcol, glow)
                # Knob body
                if dr < 0.105:
                    aa = clamp((0.105 - dr) / 0.02)
                    col = blend(col, (20.0, 22.0, 28.0), aa)
                # Glowing center LED
                if dr < 0.055:
                    aa = clamp((0.055 - dr) / 0.02)
                    col = blend(col, lcol, aa)

            # Big central Volume/Gain knob with bright ring
            dr_big = math.hypot(nx, ny + 0.08)
            if dr_big < 0.34:
                glow = math.exp(-(((dr_big - 0.19) / 0.07) ** 2)) * 0.50
                col = blend(col, (65.0, 210.0, 235.0), glow)
            if dr_big < 0.22:
                aa = clamp((0.22 - dr_big) / 0.022)
                col = blend(col, (18.0, 20.0, 25.0), aa)
                # Metallic top cap
                if dr_big < 0.16:
                    aa2 = clamp((0.16 - dr_big) / 0.022)
                    col = blend(col, (48.0, 54.0, 66.0), aa2)
                # Pointer stripe pointing to 1 o'clock
                ang = math.atan2(ny + 0.08, nx)
                if 0.05 < dr_big < 0.17 and abs(ang + 1.05) < 0.18:
                    col = blend(col, (240.0, 245.0, 250.0), 0.95)

            # Chrome stomp footswitch at bottom
            dr_st = math.hypot(nx, ny - 0.44)
            if dr_st < 0.185:
                aa = clamp((0.185 - dr_st) / 0.02)
                col = blend(col, (130.0, 140.0, 155.0), aa)
            if dr_st < 0.125:
                aa = clamp((0.125 - dr_st) / 0.02)
                shade = 195.0 + (-nx - (ny - 0.44)) * 180.0
                s = clamp(shade, 140.0, 245.0)
                col = blend(col, (s, s + 4.0, s + 10.0), aa)

            idx = (py * size + px) * 4
            out[idx + 0] = int(clamp(col[0], 0.0, 255.0))
            out[idx + 1] = int(clamp(col[1], 0.0, 255.0))
            out[idx + 2] = int(clamp(col[2], 0.0, 255.0))
            out[idx + 3] = int(clamp(col[3] * 255.0, 0.0, 255.0))
    return bytes(out)

def encode_png(size: int, rgba: bytes) -> bytes:
    raw = bytearray()
    stride = size * 4
    for y in range(size):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")

def write_ico(path: str, sizes=(16, 24, 32, 48, 64, 128, 256)):
    pngs = [(s, encode_png(s, render(s))) for s in sizes]
    header = struct.pack("<HHH", 0, 1, len(pngs))
    offset = 6 + 16 * len(pngs)
    entries = bytearray()
    body = bytearray()
    for s, data in pngs:
        w = 0 if s >= 256 else s
        entries.extend(struct.pack("<BBBBHHII", w, w, 0, 0, 1, 32, len(data), offset))
        body.extend(data)
        offset += len(data)
    with open(path, "wb") as f:
        f.write(header + entries + body)

if __name__ == "__main__":
    rgba128 = render(128)
    with open(os.path.join(DIR, "icon-128.rgba"), "wb") as f:
        f.write(rgba128)
    write_ico(os.path.join(DIR, "app.ico"))
    print("Generated ToneX One Software icon-128.rgba + app.ico!")
