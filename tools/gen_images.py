#!/usr/bin/env python3
"""Generates the deterministic test images in testdata/images.

Three BMPs that cover the reader's input paths: 24-bit colour stored bottom-up, 8-bit with a
256-entry palette stored top-down, and 32-bit colour stored bottom-up. They mix smooth gradients
(dithering), hard edges and fine detail (scaling) and saturated colours (the gray formula).
`just oracle images` converts and draws them with the C++ code; tests/oracle.rs in
paperust-image and paperust-gfx compare the Rust output with that.

The JPEGs cover the decoder: every chroma sampling Pillow writes (4:4:4, 4:2:2, 4:2:0) at sizes
that are no multiple of the MCU, grayscale, a large EXIF segment, restart markers, and damaged
files (cut short, corrupted, too wide), and progressive files of the same kinds plus one below
the progressive decoder's 20-pixel minimum. The BMPs are byte-stable anywhere; the
JPEGs depend on the libjpeg in Pillow, which is why they are committed rather than regenerated.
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


def write_jpegs(out):
    from io import BytesIO

    from PIL import Image

    def image(width, height, pixel, mode="RGB"):
        picture = Image.new(mode, (width, height))
        picture.putdata([pixel(x, y, width, height) for y in range(height) for x in range(width)])
        return picture

    def jpeg(picture, **options):
        buffer = BytesIO()
        picture.save(buffer, "JPEG", quality=88, **options)
        return buffer.getvalue()

    photo_odd = image(203, 157, photo)
    (out / "jpeg444.jpg").write_bytes(jpeg(image(200, 150, photo), subsampling=0))
    (out / "jpeg422.jpg").write_bytes(jpeg(image(201, 149, colours), subsampling=1))
    jpeg420 = jpeg(photo_odd, subsampling=2)
    (out / "jpeg420.jpg").write_bytes(jpeg420)
    (out / "jpeg_gray.jpg").write_bytes(jpeg(image(257, 131, gray_pattern, "L")))
    exif = b"Exif\0\0" + bytes(range(256)) * 60
    (out / "jpeg_exif.jpg").write_bytes(jpeg(photo_odd, subsampling=2, exif=exif))
    (out / "jpeg_restart.jpg").write_bytes(jpeg(photo_odd, subsampling=2, restart_marker_blocks=3))
    (out / "jpeg_truncated.jpg").write_bytes(jpeg420[: len(jpeg420) * 2 // 3])
    corrupt = bytearray(jpeg420)
    for offset in range(len(corrupt) // 2, len(corrupt) // 2 + 40, 3):
        corrupt[offset] ^= 0x5A
    (out / "jpeg_corrupt.jpg").write_bytes(bytes(corrupt))
    (out / "jpeg_too_wide.jpg").write_bytes(jpeg(Image.new("L", (2100, 8), 128)))
    (out / "jpeg_progressive.jpg").write_bytes(jpeg(photo_odd, progressive=True))
    (out / "jpeg_progressive444.jpg").write_bytes(jpeg(image(200, 150, photo), progressive=True, subsampling=0))
    (out / "jpeg_progressive_gray.jpg").write_bytes(jpeg(image(257, 131, gray_pattern, "L"), progressive=True))
    (out / "jpeg_progressive_restart.jpg").write_bytes(
        jpeg(photo_odd, progressive=True, subsampling=2, restart_marker_blocks=5)
    )
    (out / "jpeg_progressive_small.jpg").write_bytes(jpeg(image(16, 16, photo), progressive=True))
    progressive = jpeg(image(201, 149, colours), progressive=True, subsampling=1)
    (out / "jpeg_progressive422.jpg").write_bytes(progressive)
    (out / "jpeg_progressive_truncated.jpg").write_bytes(progressive[: len(progressive) * 3 // 4])


def write_pngs(out):
    """PNGs of every color type and depth the converter reads, transparency of every kind, an
    interlaced one (written here: Pillow cannot), and damaged files."""
    from io import BytesIO

    from PIL import Image

    def image(width, height, pixel, mode="RGB"):
        picture = Image.new(mode, (width, height))
        picture.putdata([pixel(x, y, width, height) for y in range(height) for x in range(width)])
        return picture

    def png(picture, **options):
        buffer = BytesIO()
        picture.save(buffer, "PNG", optimize=False, compress_level=6, **options)
        return buffer.getvalue()

    photo_rgb = image(180, 120, photo)
    gray = image(131, 97, gray_pattern, "L")
    (out / "png_gray8.png").write_bytes(png(gray))
    (out / "png_gray1.png").write_bytes(png(gray.point(lambda v: 255 if v > 128 else 0).convert("1")))
    (out / "png_gray4.png").write_bytes(png(gray.quantize(16).convert("L"), bits=4))
    (out / "png_gray16.png").write_bytes(png(image(131, 97, lambda x, y, w, h: gray_pattern(x, y, w, h) * 257, "I;16")))
    (out / "png_rgb.png").write_bytes(png(photo_rgb))
    rgba = photo_rgb.copy()
    rgba.putalpha(image(180, 120, lambda x, y, w, h: (x * 255) // (w - 1), "L"))
    (out / "png_rgba.png").write_bytes(png(rgba))
    la = gray.copy().convert("LA")
    la.putalpha(image(131, 97, lambda x, y, w, h: 255 - (y * 255) // (h - 1), "L"))
    (out / "png_gray_alpha.png").write_bytes(png(la))
    palette = photo_rgb.quantize(16)
    (out / "png_palette.png").write_bytes(png(palette, transparency=bytes([0, 128] + [255] * 14)))
    (out / "png_gray_trns.png").write_bytes(png(gray, transparency=0))
    (out / "png_rgb_trns.png").write_bytes(png(image(90, 60, colours), transparency=(0, 0, 0)))
    (out / "png_interlaced.png").write_bytes(interlaced_png(gray))
    whole = png(photo_rgb)
    (out / "png_truncated.png").write_bytes(whole[: len(whole) // 2])
    (out / "png_too_wide.png").write_bytes(png(Image.new("L", (2100, 4), 200)))


def interlaced_png(picture):
    """An Adam7-interlaced 8-bit gray PNG of a Pillow "L" image."""
    import zlib

    width, height = picture.size
    pixels = picture.tobytes()
    passes = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
    raw = b""
    for x0, y0, dx, dy in passes:
        for y in range(y0, height, dy):
            row = bytes(pixels[y * width + x] for x in range(x0, width, dx))
            if row:
                raw += b"\0" + row

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 1)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")


def write_jpeg440(out):
    """4:4:0 (vertical chroma subsampling), which Pillow cannot write: made by libjpeg-turbo's
    cjpeg, with djpeg's luma as an independent reference. Skipped without the tools; run under
    `nix shell nixpkgs#libjpeg_turbo`."""
    import shutil
    import subprocess

    if not (shutil.which("cjpeg") and shutil.which("djpeg")):
        print("cjpeg/djpeg not found: 4:4:0 images kept as they are")
        return
    sample = ["cjpeg", "-quality", "88", "-sample", "1x2,1x1,1x1"]
    photo_ppm = bmp_to_ppm((out / "photo24.bmp").read_bytes())
    (out / "jpeg440.jpg").write_bytes(subprocess.run(sample, input=photo_ppm, capture_output=True, check=True).stdout)
    white = b"P6\n64 48\n255\n" + b"\xff" * (64 * 48 * 3)
    (out / "jpeg440_white.jpg").write_bytes(subprocess.run(sample, input=white, capture_output=True, check=True).stdout)
    reference = subprocess.run(
        ["djpeg", "-grayscale", "-pnm"], input=(out / "jpeg440.jpg").read_bytes(), capture_output=True, check=True
    )
    (out / "jpeg440.y.pgm").write_bytes(reference.stdout)


def bmp_to_ppm(data):
    """A binary PPM of a 24-bit bottom-up BMP as `bmp()` writes it."""
    offset, width, height = struct.unpack_from("<I", data, 10)[0], *struct.unpack_from("<ii", data, 18)
    row_size = (width * 3 + 3) // 4 * 4
    rows = [data[offset + r * row_size : offset + r * row_size + width * 3] for r in range(height)][::-1]
    pixels = b"".join(b"".join(row[x * 3 : x * 3 + 3][::-1] for x in range(width)) for row in rows)
    return f"P6\n{width} {height}\n255\n".encode() + pixels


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

    write_jpegs(out)
    write_pngs(out)
    write_jpeg440(out)

    for path in sorted(out.iterdir()):
        print(f"{path.name}: {path.stat().st_size} bytes")


if __name__ == "__main__":
    main()
