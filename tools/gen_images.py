#!/usr/bin/env python3
"""Generates the deterministic test images in testdata/images.

Three BMPs that cover the reader's input paths: 24-bit colour stored bottom-up, 8-bit with a
256-entry palette stored top-down, and 32-bit colour stored bottom-up. They mix smooth gradients
(dithering), hard edges and fine detail (scaling) and saturated colours (the gray formula).
`just oracle images` converts and draws them with the C++ code; tests/oracle.rs in
paperust-image and tests/images.rs in paperust-gfx compare the Rust output with that.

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


def write_png_cases(out):
    """PNGs written byte by byte (zlib only, no Pillow) for the streaming decoder: the depths and
    colour types Pillow does not write, all five filters (row y uses filter y % 5), transparency
    of every kind, chunk layouts pngle reads in its own way, a zlib bomb, the largest image, and
    damage of every kind pngle checks. Committed like the JPEGs: zlib output may vary by version.
    """
    import zlib

    signature = b"\x89PNG\r\n\x1a\n"
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}

    def chunk(kind, data, crc=None):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) if crc is None else crc)

    def ihdr(width, height, depth, color_type, compression=0, interlace=0):
        return chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, depth, color_type, compression, 0, interlace))

    def pack(samples, depth):
        if depth == 16:
            return b"".join(struct.pack(">H", v) for v in samples)
        if depth == 8:
            return bytes(samples)
        packed, bits, count = bytearray(), 0, 0
        for v in samples:
            bits, count = (bits << depth) | v, count + depth
            if count == 8:
                packed.append(bits)
                bits = count = 0
        if count:
            packed.append(bits << (8 - count))
        return bytes(packed)

    def paeth(a, b, c):
        p = a + b - c
        pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
        return a if pa <= pb and pa <= pc else b if pb <= pc else c

    def filtered(rows, bpp):
        previous, raw = bytes(len(rows[0])), bytearray()
        for y, row in enumerate(rows):
            kind = y % 5
            raw.append(kind)
            for i, x in enumerate(row):
                a = row[i - bpp] if i >= bpp else 0
                b = previous[i]
                c = previous[i - bpp] if i >= bpp else 0
                predictor = [0, a, b, (a + b) // 2, paeth(a, b, c)][kind]
                raw.append((x - predictor) & 255)
            previous = row
        return bytes(raw)

    def raw_image(width, height, depth, color_type, pixel):
        rows = [pack([s for x in range(width) for s in pixel(x, y)], depth) for y in range(height)]
        return filtered(rows, max(1, channels[color_type] * depth // 8))

    def png(width, height, depth, color_type, pixel, before=(), stream=None, after=(), iend=True, **header):
        if stream is None:
            stream = zlib.compress(raw_image(width, height, depth, color_type, pixel), 6)
        data = signature + ihdr(width, height, depth, color_type, **header) + b"".join(before)
        data += chunk(b"IDAT", stream) + b"".join(after)
        return data + (chunk(b"IEND", b"") if iend else b"")

    def write(name, data):
        (out / f"{name}.png").write_bytes(data)

    gray = lambda depth: lambda x, y, w=77, h=51: (gray_pattern(x, y, w, h) >> (8 - depth),)  # noqa: E731
    photo16 = lambda w, h: lambda x, y: tuple(c * 257 ^ noise(x, y, "16") for c in photo(x, y, w, h))  # noqa: E731

    write("png_gray2", png(77, 51, 2, 0, gray(2)))
    write("png_rgb16", png(61, 47, 16, 2, photo16(61, 47)))
    write("png_rgba16", png(61, 47, 16, 6, lambda x, y: photo16(61, 47)(x, y) + ((x * 65535) // 60,)))
    write(
        "png_gray_alpha16",
        png(53, 41, 16, 4, lambda x, y: (gray_pattern(x, y, 53, 41) * 257, 65535 - (y * 65535) // 40)),
    )
    two = chunk(b"PLTE", bytes([20, 40, 60, 250, 240, 230]))
    write("png_palette1", png(70, 33, 1, 3, lambda x, y: (gray_pattern(x, y, 70, 33) >> 7,), before=[two]))
    four = chunk(b"PLTE", bytes([0, 0, 0, 255, 0, 0, 0, 200, 0, 255, 255, 255]))
    write(
        "png_palette2",
        png(70, 33, 2, 3, lambda x, y: (gray_pattern(x, y, 70, 33) >> 6,), before=[four, chunk(b"tRNS", bytes([255, 0, 90]))]),
    )
    levels = [(i * 97) % 256 for i in range(256)]
    palette = chunk(b"PLTE", b"".join(bytes([v, 255 - v, (v * 3) % 256]) for v in levels))
    alphas = chunk(b"tRNS", bytes((i * 37) % 256 for i in range(100)))
    write("png_palette8", png(90, 70, 8, 3, lambda x, y: (gray_pattern(x, y, 90, 70),), before=[palette, alphas]))
    write(
        "png_trns_before_plte",
        png(70, 33, 2, 3, lambda x, y: (gray_pattern(x, y, 70, 33) >> 6,), before=[chunk(b"tRNS", bytes([0, 128])), four]),
    )
    write(
        "png_gray16_trns",
        png(50, 40, 16, 0, lambda x, y: (((x // 5) % 4) * 0x4040,), before=[chunk(b"tRNS", struct.pack(">H", 0x8080))]),
    )
    write(
        "png_rgb16_trns",
        png(
            50,
            40,
            16,
            2,
            lambda x, y: (0x1234, 0x5678, 0x9ABC) if (x + y) % 3 == 0 else photo16(50, 40)(x, y),
            before=[chunk(b"tRNS", struct.pack(">HHH", 0x1234, 0x5678, 0x9ABC))],
        ),
    )
    write("png_gray4_trns", png(77, 51, 4, 0, gray(4), before=[chunk(b"tRNS", struct.pack(">H", 3))]))
    rgb = lambda w, h: lambda x, y: photo(x, y, w, h)  # noqa: E731
    write(
        "png_plte_rgb",
        png(60, 40, 8, 2, rgb(60, 40), before=[chunk(b"gAMA", struct.pack(">I", 45455)), chunk(b"PLTE", bytes(range(48)))]),
    )
    write("png_gama", png(77, 51, 8, 0, gray(8), before=[chunk(b"gAMA", struct.pack(">I", 100000))]))
    stream = zlib.compress(raw_image(120, 80, 8, 2, rgb(120, 80)), 9)
    pieces, at, size = [], 0, 1
    while at < len(stream):
        pieces.append(chunk(b"IDAT", stream[at : at + size]))
        if size == 7:
            pieces.append(chunk(b"tEXt", b"Comment\0between the image data"))
        at, size = at + size, size * 2 + 1
    write("png_split_idat", signature + ihdr(120, 80, 8, 2) + b"".join(pieces) + chunk(b"IEND", b""))
    big_gray = lambda x, y: (gray_pattern(x, y, 300, 200),)  # noqa: E731
    write("png_stored", png(300, 200, 8, 0, big_gray, stream=zlib.compress(raw_image(300, 200, 8, 0, big_gray), 0)))
    fixed = zlib.compressobj(9, zlib.DEFLATED, 15, 9, zlib.Z_FIXED)
    write("png_fixed", png(300, 200, 8, 0, big_gray, stream=fixed.compress(raw_image(300, 200, 8, 0, big_gray)) + fixed.flush()))
    write("png_no_iend", png(77, 51, 8, 0, gray(8), iend=False))
    write("png_trailing", png(77, 51, 8, 0, gray(8)) + bytes(range(256)) * 8)
    write("png_one_pixel", png(1, 1, 8, 6, lambda x, y: (200, 100, 50, 128)))
    largest = zlib.compress(b"".join(b"\0" + bytes(256) for _ in range(3072)), 9)
    write("png_largest", png(2048, 3072, 1, 0, None, stream=largest))
    # 32 MiB inflated from 32 KiB: the image is complete after 3 KiB, the rest is ignored.
    bomb = zlib.compressobj(9)
    stream = bomb.compress(raw_image(64, 48, 8, 0, lambda x, y: ((x * y) % 256,)))
    for _ in range(32):
        stream += bomb.compress(bytes(1 << 20))
    write("png_bomb", png(64, 48, 8, 0, None, stream=stream + bomb.flush()))
    small = zlib.compress(raw_image(77, 51, 8, 0, gray(8)), 6)
    write("png_zlib_trailing_short", png(77, 51, 8, 0, None, stream=small + bytes(8)))
    write("png_zlib_trailing_long", png(77, 51, 8, 0, None, stream=small + bytes(3000)))

    good = png(77, 51, 8, 0, gray(8))
    idat_crc = good.index(b"IEND") - 8
    write("png_crc", good[:idat_crc] + bytes([good[idat_crc] ^ 1]) + good[idat_crc + 1 :])
    write("png_crc_iend", good[:-1] + bytes([good[-1] ^ 1]))
    write("png_adler", png(77, 51, 8, 0, None, stream=small[:-1] + bytes([small[-1] ^ 1])))
    broken = bytearray(raw_image(77, 51, 8, 0, gray(8)))
    broken[3 * 78] = 5
    write("png_filter", png(77, 51, 8, 0, None, stream=zlib.compress(bytes(broken), 6)))
    write("png_index", png(70, 33, 2, 3, lambda x, y: (gray_pattern(x, y, 70, 33) >> 6,), before=[two]))
    write("png_zero_idat", png(77, 51, 8, 0, gray(8), before=[chunk(b"IDAT", b"")]))
    write("png_huge", png(1, 1, 8, 0, None, stream=small).replace(ihdr(1, 1, 8, 0), ihdr(0xFFFFFFFF, 0xFFFFFFFF, 8, 0)))
    write("png_too_tall", png(16, 3073, 1, 0, None, stream=zlib.compress(b"\0\0\0" * 3073, 9)))
    write("png_depth", png(77, 51, 3, 0, None, stream=small))
    write("png_color_type", png(77, 51, 8, 5, None, stream=small))
    write("png_compression", png(77, 51, 8, 0, None, stream=small, compression=1))
    write("png_no_plte", png(70, 33, 2, 3, None, stream=zlib.compress(raw_image(70, 33, 2, 3, lambda x, y: (1,)), 6)))
    write("png_gama_long", png(77, 51, 8, 0, None, stream=small, before=[chunk(b"gAMA", bytes(6))]))
    write("png_cut_stream", png(77, 51, 8, 0, None, stream=small[: len(small) // 2]))
    write("png_trns_rgba", png(20, 20, 8, 6, lambda x, y: (x, y, 0, 255), before=[chunk(b"tRNS", bytes(6))]))
    write("png_interlaced_rgb16", interlaced_png16(photo16(37, 29), 37, 29))


def interlaced_png16(pixel, width, height):
    """An Adam7-interlaced 16-bit RGB PNG."""
    import zlib

    passes = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
    raw = b""
    for x0, y0, dx, dy in passes:
        for y in range(y0, height, dy):
            row = b"".join(struct.pack(">HHH", *pixel(x, y)) for x in range(x0, width, dx))
            if row:
                raw += b"\0" + row

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", width, height, 16, 2, 0, 0, 1)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")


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
    write_png_cases(out)
    write_jpeg440(out)

    for path in sorted(out.iterdir()):
        print(f"{path.name}: {path.stat().st_size} bytes")


if __name__ == "__main__":
    main()
