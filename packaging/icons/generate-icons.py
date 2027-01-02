#!/usr/bin/env python3
"""Generate the Desktop Rust icon assets using only the Python standard library.

Outputs (next to this script unless --output-dir is given):
  desktop-rust.ico   Windows icon container, 16-256 px
  desktop-rust.icns  macOS icon container with PNG representations
  desktop-rust.png   512 px preview (also usable as a documentation image)

The artwork is deliberately simple vector geometry (a rounded blue tile with a
white Git-style branch glyph) so that it can be regenerated without a design
tool or third-party package. No Windows executable or macOS bundle is modified
by this script; the packaging scripts decide where the assets are copied.
"""

from __future__ import annotations

import argparse
import math
import struct
import zlib
from pathlib import Path


ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)
ICNS_PNG_SIZES = (16, 32, 64, 128, 256, 512, 1024)

# Coordinates are normalized to a 0..1 square with the origin at top-left.
TILE_CENTER = (0.5, 0.5)
TILE_HALF = 0.43
TILE_RADIUS = 0.195
BG_TOP = (59, 130, 246)
BG_BOTTOM = (30, 64, 175)
FOREGROUND = (248, 250, 252)
GLYPH_CIRCLES = (
    (0.34, 0.26, 0.085),
    (0.34, 0.76, 0.085),
    (0.68, 0.39, 0.085),
)
TRUNK = (0.34, 0.26, 0.34, 0.76, 0.046)
BRANCH = ((0.34, 0.50), (0.34, 0.65), (0.68, 0.64), (0.68, 0.39))
BRANCH_HALF_WIDTH = 0.042
BRANCH_SEGMENTS = 32


def clamp01(value: float) -> float:
    if value < 0.0:
        return 0.0
    if value > 1.0:
        return 1.0
    return value


def cubic_points(points: tuple[tuple[float, float], ...], steps: int):
    (x0, y0), (x1, y1), (x2, y2), (x3, y3) = points
    result = []
    for index in range(steps + 1):
        t = index / steps
        u = 1.0 - t
        x = u**3 * x0 + 3 * u * u * t * x1 + 3 * u * t * t * x2 + t**3 * x3
        y = u**3 * y0 + 3 * u * u * t * y1 + 3 * u * t * t * y2 + t**3 * y3
        result.append((x, y))
    return result


CURVE_POINTS = cubic_points(BRANCH, BRANCH_SEGMENTS)
CURVE_SEGMENTS = tuple(
    (CURVE_POINTS[i][0], CURVE_POINTS[i][1], CURVE_POINTS[i + 1][0], CURVE_POINTS[i + 1][1])
    for i in range(len(CURVE_POINTS) - 1)
)


def rounded_box_sd(x: float, y: float) -> float:
    qx = abs(x - TILE_CENTER[0]) - (TILE_HALF - TILE_RADIUS)
    qy = abs(y - TILE_CENTER[1]) - (TILE_HALF - TILE_RADIUS)
    outside = math.hypot(max(qx, 0.0), max(qy, 0.0))
    return outside + min(max(qx, qy), 0.0) - TILE_RADIUS


def capsule_sd(x: float, y: float, ax: float, ay: float, bx: float, by: float, radius: float) -> float:
    dx = bx - ax
    dy = by - ay
    t = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)
    t = clamp01(t)
    return math.hypot(x - (ax + t * dx), y - (ay + t * dy)) - radius


def glyph_sd(x: float, y: float) -> float:
    best = float("inf")
    for cx, cy, radius in GLYPH_CIRCLES:
        best = min(best, math.hypot(x - cx, y - cy) - radius)
    ax, ay, bx, by, radius = TRUNK
    best = min(best, capsule_sd(x, y, ax, ay, bx, by, radius))
    for ax, ay, bx, by in CURVE_SEGMENTS:
        best = min(best, capsule_sd(x, y, ax, ay, bx, by, BRANCH_HALF_WIDTH))
    return best


def render_rgba(size: int) -> bytes:
    """Render with analytic coverage antialiasing (no supersampling or Pillow)."""
    pixels = bytearray(size * size * 4)
    pixel = 1.0 / size
    offset = 0
    for iy in range(size):
        y = (iy + 0.5) * pixel
        gradient = clamp01((y - (TILE_CENTER[1] - TILE_HALF)) / (2.0 * TILE_HALF))
        bg_r = BG_TOP[0] + (BG_BOTTOM[0] - BG_TOP[0]) * gradient
        bg_g = BG_TOP[1] + (BG_BOTTOM[1] - BG_TOP[1]) * gradient
        bg_b = BG_TOP[2] + (BG_BOTTOM[2] - BG_TOP[2]) * gradient
        for ix in range(size):
            x = (ix + 0.5) * pixel
            tile_coverage = clamp01(0.5 - rounded_box_sd(x, y) / pixel)
            if tile_coverage <= 0.0:
                offset += 4
                continue
            glyph_coverage = clamp01(0.5 - glyph_sd(x, y) / pixel)
            pixels[offset] = round(bg_r * (1.0 - glyph_coverage) + FOREGROUND[0] * glyph_coverage)
            pixels[offset + 1] = round(bg_g * (1.0 - glyph_coverage) + FOREGROUND[1] * glyph_coverage)
            pixels[offset + 2] = round(bg_b * (1.0 - glyph_coverage) + FOREGROUND[2] * glyph_coverage)
            pixels[offset + 3] = round(255.0 * tile_coverage)
            offset += 4
    return bytes(pixels)


def png_chunk(kind: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)


def encode_png(rgba: bytes, size: int) -> bytes:
    stride = size * 4
    raw = bytearray()
    for row in range(size):
        raw.append(0)  # PNG filter type 0 (None)
        raw.extend(rgba[row * stride : (row + 1) * stride])
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)  # 8-bit RGBA
    return (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", header)
        + png_chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + png_chunk(b"IEND", b"")
    )


def encode_ico_dib(rgba: bytes, size: int) -> bytes:
    """Classic 32-bit BGRA DIB frame with a 1-bit AND mask for legacy readers."""
    rows = []
    mask = bytearray()
    mask_stride = ((size + 31) // 32) * 4
    for y in range(size - 1, -1, -1):
        row = bytearray()
        mask_row = bytearray(mask_stride)
        for x in range(size):
            i = (y * size + x) * 4
            r, g, b, a = rgba[i : i + 4]
            row.extend((b, g, r, a))
            if a < 128:
                mask_row[x // 8] |= 1 << (7 - (x % 8))
        rows.append(bytes(row))
        mask.extend(mask_row)
    pixel_bytes = b"".join(rows) + bytes(mask)
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(pixel_bytes), 0, 0, 0, 0)
    return header + pixel_bytes


def build_ico(rendered: dict[int, bytes]) -> bytes:
    frames = []
    for size in ICO_SIZES:
        if size == 256:
            frames.append((size, encode_png(rendered[size], size)))
        else:
            frames.append((size, encode_ico_dib(rendered[size], size)))
    header = struct.pack("<HHH", 0, 1, len(frames))
    offset = 6 + 16 * len(frames)
    entries = bytearray()
    payload = bytearray()
    for size, data in frames:
        dimension = 0 if size >= 256 else size
        entries.extend(struct.pack("<BBBBHHII", dimension, dimension, 0, 0, 1, 32, len(data), offset))
        payload.extend(data)
        offset += len(data)
    return header + bytes(entries) + bytes(payload)


def build_icns(rendered_png: dict[int, bytes]) -> bytes:
    # icp4-icp6 are small PNGs; ic07-ic10 are the classic 1x sizes and
    # ic11-ic14 are their @2x counterparts. Reusing the same PNG is valid.
    chunks = (
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
        (b"ic11", 32),
        (b"ic12", 64),
        (b"ic13", 256),
        (b"ic14", 512),
    )
    body = bytearray()
    for kind, size in chunks:
        payload = rendered_png[size]
        body.extend(kind + struct.pack(">I", 8 + len(payload)) + payload)
    return b"icns" + struct.pack(">I", 8 + len(body)) + bytes(body)


def validate(ico: bytes, icns: bytes) -> None:
    if struct.unpack_from("<HHH", ico, 0) != (0, 1, len(ICO_SIZES)):
        raise ValueError("ICO header mismatch")
    cursor = 0
    for index in range(len(ICO_SIZES)):
        width, height, _, _, planes, bits, length, offset = struct.unpack_from("<BBBBHHII", ico, 6 + 16 * index)
        if width != (0 if ICO_SIZES[index] == 256 else ICO_SIZES[index]) or width != height:
            raise ValueError("ICO directory mismatch")
        if planes != 1 or bits != 32 or ico[offset : offset + 4] in (b"", None):
            raise ValueError("ICO payload mismatch")
        cursor = max(cursor, offset + length)
    if cursor != len(ico):
        raise ValueError("ICO has trailing or missing payload bytes")
    magic, total = struct.unpack_from(">4sI", icns, 0)
    if magic != b"icns" or total != len(icns):
        raise ValueError("ICNS header mismatch")
    position = 8
    while position < len(icns):
        kind, length = struct.unpack_from(">4sI", icns, position)
        if length < 8 or position + length > len(icns):
            raise ValueError("ICNS chunk mismatch")
        if icns[position + 8 : position + 16] != b"\x89PNG\r\n\x1a\n":
            raise ValueError("ICNS chunk is not a PNG")
        position += length


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, default=Path(__file__).resolve().parent)
    args = parser.parse_args()
    output_dir: Path = args.output_dir
    output_dir.mkdir(parents=True, exist_ok=True)

    rendered = {size: render_rgba(size) for size in sorted(set(ICO_SIZES) | set(ICNS_PNG_SIZES))}
    png_by_size = {size: encode_png(rendered[size], size) for size in ICNS_PNG_SIZES}
    ico = build_ico(rendered)
    icns = build_icns(png_by_size)
    validate(ico, icns)

    outputs = {
        "desktop-rust.ico": ico,
        "desktop-rust.icns": icns,
        "desktop-rust.png": png_by_size[512],
    }
    for name, data in outputs.items():
        (output_dir / name).write_bytes(data)
        print(f"{name}: {len(data)} bytes")


if __name__ == "__main__":
    main()
