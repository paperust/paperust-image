#!/usr/bin/env python3
"""Generates the deterministic test images in testdata/images.

Three BMPs that cover the reader's input paths: 24-bit colour stored bottom-up, 8-bit with a
256-entry palette stored top-down, and 32-bit colour stored bottom-up. They mix smooth gradients
(dithering), hard edges and fine detail (scaling) and saturated colours (the gray formula).
`just oracle images` converts and draws them with the C++ code; tests/oracle.rs in
paperust-image and paperust-gfx compare the Rust output with that.
"""

import hashlib
import math  # isqrt only: exact on every system
import struct
import sys
from pathlib import Path


def noise(x, y, seed):
    """A deterministic value in 0..255 per pixel."""
    return hashlib.sha256(f"{seed}:{x}:{y}".encode()).digest()[0]


def photo(x, y, width, height):
    """A sky-to-ground gradient with a sun, a striped wall and some grain."""
    r = int(40 + 200 * y / height)
    g = int(90 + 120 * x / width)
    b = int(230 - 180 * y / height)
    # Integer geometry only: libm functions may round differently on another system.
    if (10 * x - 7 * width) ** 2 + (10 * y - 3 * height) ** 2 < (18 * height // 10) ** 2:
        r, g, b = 250, 220, 60
    if y > height * 0.65 and (x // 6) % 2 == 0:
        r, g, b = r // 3, g // 3, b // 3
    grain = noise(x, y, "photo") // 16 - 8
    return tuple(max(0, min(255, c + grain)) for c in (r, g, b))


def gray_pattern(x, y, width, height):
    """Concentric rings with a diagonal ramp: a test of averaging and of the tone curve."""
    radius = math.isqrt((2 * x - width) ** 2 + (2 * y - height) ** 2)
    ring = abs(radius * 8 % 510 - 255)
    ramp = int(255 * (x + y) / (width + height))
    return (ring + ramp) // 2 if (x // 32 + y // 32) % 2 else ramp


def colours(x, y, width, height):
    """Bands of saturated colours over a vertical ramp, with thin lines."""
    band = [
        (255, 0, 0),
        (0, 255, 0),
        (0, 0, 255),
        (255, 255, 0),
        (0, 255, 255),
        (255, 0, 255),
    ][x * 6 // width]
    level = y / height
    if y % 17 == 0 or x % 23 == 0:
        return (0, 0, 0)
    return tuple(int(c * level + 255 * (1 - level) * 0.3) for c in band)


def bmp(width, height, bpp, rows, palette=b"", top_down=False):
    """A BMP of `rows` given top first; stored bottom-up unless `top_down`."""
    row_size = (width * bpp + 31) // 32 * 4
    stored = rows if top_down else rows[::-1]
    pixels = b"".join(row.ljust(row_size, b"\0") for row in stored)
    offset = 54 + len(palette)
    header = b"BM" + struct.pack("<IHHI", offset + len(pixels), 0, 0, offset)
    colors = len(palette) // 4
    info = struct.pack(
        "<IiiHHIIiiII",
        40,
        width,
        -height if top_down else height,
        1,
        bpp,
        0,
        len(pixels),
        2835,
        2835,
        colors,
        colors,
    )
    return header + info + palette + pixels


def main():
    out = (
        Path(sys.argv[1])
        if len(sys.argv) > 1
        else Path(__file__).resolve().parents[1] / "testdata" / "images"
    )
    out.mkdir(parents=True, exist_ok=True)

    w, h = 180, 120
    rows = [
        b"".join(bytes(photo(x, y, w, h)[::-1]) for x in range(w)) for y in range(h)
    ]
    (out / "photo24.bmp").write_bytes(bmp(w, h, 24, rows))

    w, h = 257, 131
    palette = b"".join(bytes([level, level, level, 0]) for level in range(256))
    rows = [bytes(gray_pattern(x, y, w, h) for x in range(w)) for y in range(h)]
    (out / "palette8.bmp").write_bytes(bmp(w, h, 8, rows, palette, top_down=True))

    w, h = 90, 230
    rows = [
        b"".join(bytes(colours(x, y, w, h)[::-1]) + b"\xff" for x in range(w))
        for y in range(h)
    ]
    (out / "rgba32.bmp").write_bytes(bmp(w, h, 32, rows))

    for path in sorted(out.iterdir()):
        print(f"{path.name}: {path.stat().st_size} bytes")


if __name__ == "__main__":
    main()
