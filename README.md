# paperust-image

Images for e-ink screens, decoded as a stream: JPEG (baseline and progressive), PNG and BMP in,
1- and 2-bit BMPs out, one row (or one band of rows) at a time, so that no image is ever whole in
memory. Part of the [Paperust] firmware, which uses it for book pictures, covers and home-screen
thumbnails; the output is compared byte for byte with the image converters of the [PapyriX]
firmware.

## Features

- **JPEG**: baseline decoding one row of MCUs at a time (after picojpeg and
  `JpegToBmpConverter`), 4:4:4, 4:2:2, 4:2:0 and 4:4:0 sampling, grayscale, restart markers, EXIF;
  progressive decoding one band at a time (`ProgressiveJpeg`).
- **PNG**: a streaming decoder (after pngle with its tinfl inflater, and
  `PngToBmpConverter`): every color type and bit depth, palettes, `tRNS`, gamma, Adam7 interlacing.
- **BMP**: reading of uncompressed 1/2/8/24/32-bit files, writing of the 1- and 2-bit BMPs the reader draws.
- The tone curve and Atkinson dithering tuned to the panel, area-average scaling into a box
  (`fit_size`, `RowScaler`), and the reduction of covers to thumbnails (`PackedCoverReducer`).
- `convert_image` detects the format and converts any input through `Read + Seek` to a
  `Write`; every conversion can be cancelled through a callback.

## `std` and memory

The crate builds on `std` and has no dependencies and no `unsafe` code
(`unsafe_code = "forbid"`). Memory is bounded by the image width, never by its height or file
size:

| Input | Limits |
|---|---|
| JPEG | at most 2048x3072 pixels for conversion; one row of MCUs, at most 64 KiB of luma |
| Progressive JPEG | at most 512 KiB of file, 32 luma scans, 16 Huffman tables at a time |
| PNG | at most 2048x3072 pixels; scanlines of at most 64 KiB; a 32 KiB inflate window; a 1 KiB read buffer |
| BMP | at most 2048x3072 pixels; one source row at a time |

Damaged, truncated and hostile files (decompression bombs, oversized dimensions, broken
checksums) end in an error, never in a panic or unbounded memory; `just fuzz` checks that.

## Checked against the PapyriX converters

`tests/oracle.rs` compares the output byte for byte with the C++ converters of the firmware built
for the X4 Pro (progressive JPEG on): every image of `testdata/images` is converted to 1 and 2 bits
by both, and `testdata/golden/images/results.txt` lists which conversions the C++ code accepts.

The goldens in `testdata/golden/images` are generated, never edited by hand: `just oracle` builds
`tools/oracle/image` against the C++ sources of [papyrix-reader][PapyriX] (next to this
repository, or `PAPYRIX_CPP`) in a Linux container and rewrites them. The same program also draws
the converted bitmaps with the C++ `GfxRenderer` (`images_*.pbm`); those frames are the reference
for the renderer of [paperust-gfx](https://github.com/paperust/paperust-gfx), whose tests read
them from here.

The test images come from `tools/gen_images.py`: the BMPs and PNGs are byte-stable, the JPEGs
depend on Pillow's libjpeg and are committed. `testdata/images/progressive-fixtures` holds
progressive JPEGs made with libjpeg-turbo and their decoded luma (`.y.pgm`).

## Development

```sh
nix develop -c just check    # fmt, clippy -D warnings, tests
nix develop -c just fuzz 60  # fuzz the JPEG and PNG decoders for 60 s each
just oracle                  # regenerate the goldens (Docker)
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. It contains code derived from the PapyriX firmware (MIT, Copyright (c) 2026 Pavel
Liashkov); see [NOTICE](NOTICE).

[PapyriX]: https://github.com/bigbag/papyrix-reader
[Paperust]: https://github.com/paperust/paperust
