# paperust-image

BMP, baseline and progressive JPEG and PNG decoding, with dithering and scaling row by row.

The image converters of [Paperust](https://github.com/paperust/paperust), an independent project
for [Xteink](https://www.xteink.com) e-paper readers. It turns a BMP, JPEG or PNG file into the
1- or 2-bit BMP the reader draws, one row (or one band of rows) at a time, so memory depends on
the image width and never on its height.
[paperust-app](https://github.com/paperust/paperust/tree/main/crates/paperust-app) uses it for the
pictures of books, covers and home-screen thumbnails, and reads the converted BMPs with
`BmpReader`, as [paperust-gfx](https://github.com/paperust/paperust/tree/main/crates/paperust-gfx) does,
and [paperust-ui](https://github.com/paperust/paperust/tree/main/crates/paperust-ui) takes the thumbnail size from it.

## Features

- `convert_image` recognises the format by its signature (`detect_format`) and converts any
  `Read + Seek` input into a `Write`, scaled down to fit `ConvertConfig::max_width` and
  `max_height`, black and white (`one_bit`) or four gray levels. Every conversion polls a
  `should_abort` callback and ends with `ConvertError::Aborted` when it asks to stop.
- One interface for every decoder, `RowSource` (`info`, `next_row` lending a row of gray from
  the decoder's own buffers, `finish` for what follows the last row), and one `Pipeline` from any `RowSource` to the BMP: scaling,
  tone curve, dithering, encoding. `BmpRows`, `JpegRows`, `ProgressiveDecoder` and `PngRows`
  are the sources of the four formats; the `convert_*` functions are a decoder and a pipeline.
- Baseline JPEG (`JpegDecoder`, `convert_jpeg`): decoded one row of MCUs at a time, luma only;
  4:4:4, 4:2:2, 4:2:0 and 4:4:0 sampling, grayscale, restart markers, EXIF and other segments
  skipped.
- Progressive JPEG (`decode_progressive`, `probe_progressive`, `convert_progressive_jpeg`): luma
  decoded one band of block rows at a time, with a cursor in every scan instead of all
  coefficients. `ConvertConfig::progressive_jpeg` switches it on; `select_jpeg` picks the decoder
  by the frame marker. Arithmetic-coded and lossless JPEG are refused.
- PNG (`PngRows`, `convert_png`): a streaming decoder reading 1 KiB at a time and giving whole
  scanlines; every color type and bit depth, palettes and `tRNS`, laid on white by alpha.
  `gAMA` is read and has no effect. Interlaced PNG is refused as `ConvertError::Unsupported`.
- BMP (`BmpReader`, `convert_bmp`): uncompressed 1, 2 and 8 bits with a palette, 24 and 32 bits,
  bottom-up or top-down, read row by row; `write_header` and `RowEncoder` write the top-down 1-
  and 2-bit BMPs of the converters.
- Gray conversion (`luminance`, BT.601 luma in fixed point: `(77 * r + 150 * g + 29 * b) >> 8`,
  white stays 255) and quantization (`quantize_simple`, `quantize_1bit`).
- Tone and dithering options in `ConvertConfig`, with the panel's tuning as the default:
  `tone: Tone { contrast, gamma }` (in percent; `Tone::DEFAULT` is contrast 135 and no gamma,
  `adjust_pixel`), applied through a table of 256 entries; `dither: Dither::Atkinson` (the
  default: `AtkinsonDitherer`, `Atkinson1BitDitherer`, which drop a quarter of the error and so
  crush the shadows), `Dither::FloydSteinberg` (serpentine, all of the error kept:
  `FloydSteinbergDitherer`) or `Dither::Ordered` (an 8 x 8 Bayer matrix: `OrderedDitherer`).
  Every ditherer maps to the same four panel levels (black, two grays, white, at the thresholds
  of the Atkinson ditherer) or to black and white. The defaults stay until the other options
  are judged on the panel; the snapshots are the default's. Floyd-Steinberg, ordered dithering,
  gamma and linear light are the `extra-dither` feature, on by default; a firmware that keeps
  the defaults builds without it (`default-features = false`), and `just check` tests both.
- Area-average scaling of rows as they stream in (`RowScaler`, `fit_size`), on the gray values
  by default or in linear light (`ConvertConfig::linear_light`, `RowScaler::in_linear_light`:
  sRGB's curve), where fine black-and-white detail keeps the gray it has from afar.
- Cover thumbnails: `reduce_packed_cover` reduces a 1-bit cover to fit
  `THUMBNAIL_MAX_WIDTH` x `THUMBNAIL_MAX_HEIGHT` (320 x 440), one output row at a time.
- One dependency: `miniz_oxide` inflates the PNG data, as it inflates the zip archives of
  [paperust-formats](https://github.com/paperust/paperust-formats).

## Limits and security

One `MemoryBudget` in `ConvertConfig::budget` bounds every conversion: `bytes` of working memory
(the decoder and the pipeline together) and the largest source image (`max_width` x
`max_height`). Each decoder estimates its memory from the header, adds the pipeline's rows and
refuses an image over the budget as `ConvertError::TooLarge` before it allocates anything large.
The budget is an argument of every public decoder entry point (`JpegRows::new`,
`ProgressiveDecoder::new`, `decode_progressive`, `PngRows::new`, `BmpRows::new`), not only of
the `convert_*` functions. The large buffers are reserved with `try_reserve_exact`: one that a
fragmented heap cannot give is `ConvertError::OutOfMemory`, which another attempt may get past.
The 10 KiB of progressive JPEG tables are the exception: stable Rust has no fallible `Box`
allocation without `unsafe`. The progressive decoder jumps between the scans of the file through
a 512-byte window and skips the seek when the next window follows the last; give it the file
unbuffered or behind a buffer of 512 bytes: a 2 MB cover is read 2.1 times over then, and 6.7
times over behind the 8 KiB of a default `BufReader`, which is refilled at every jump.
A `RowSource` asked for a row past its last answers `ConvertError::InvalidData`.
Memory never depends on the image height or the file size. `MemoryBudget::DEFAULT` (120 KiB,
2048 x 3072) takes what the converters took before budgets; the reader gives each board its own
(see [paperust](https://github.com/paperust/paperust)).

| Input | Memory, besides the pipeline | Fixed limits |
|---|---|---|
| BMP | one stored row and its gray | `BmpReader::new`: 2048 x 3072 (`MAX_WIDTH`, `MAX_HEIGHT`); the converter uses the budget's size |
| Baseline JPEG | the decoder (about 2 KiB) and one row of MCUs of luma (8 or 16 rows) | 16384 x 16384 (picojpeg) |
| Progressive JPEG | about 10 KiB of tables and one band of coefficients (`band_bytes`: 136 bytes per block of the band, plus 64 bytes per block column) | at least 20 x 20; a file under 4 GiB, read through a 512-byte window; 32 luma scans (`MAX_LUMA_SCANS`); 16 Huffman tables at a time (`TABLE_POOL`) |
| PNG | the inflater of `miniz_oxide` (a 32 KiB dictionary and its tables), a 1 KiB read buffer, one scanline unfiltered in place and a row of gray | not interlaced |
| Pipeline | one output row of sums and counts (when scaling), the output row and three rows of dithering error | |

- Damaged, truncated and hostile files (decompression bombs, oversized dimensions, broken
  checksums, too many scans) end in an error, never in a panic or unbounded memory.
- The `jpeg`, `png`, `bmp` and `pipeline` fuzz targets run the decoders, the converters and the
  pipeline on generated input (see [Fuzzing](#fuzzing)).
- No `unsafe` code (`unsafe_code = "forbid"` in `[workspace.lints.rust]`), and no `unwrap`,
  `expect` or `panic!` outside tests.

## Usage

```rust
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};

use paperust_image::{ConvertConfig, ConvertError, convert_image};

/// Converts a picture into a 2-bit BMP that fits 464 x 765 pixels.
fn convert(input: &str, output: &str) -> Result<(), ConvertError> {
    let config = ConvertConfig::new(464, 765, false);
    let input = BufReader::new(File::open(input)?);
    let mut output = BufWriter::new(File::create(output)?);
    convert_image(input, &mut output, &config, &mut || false)?;
    output.flush()?;
    Ok(())
}
```

## Building and testing

All tools come from the Nix dev shell (`flake.nix`).

```sh
nix develop -c just check      # cargo fmt --check, clippy -D warnings, tests
nix develop -c just test       # tests only
nix develop -c just bless      # rewrite the snapshots in testdata/golden/images
nix develop -c just fuzz 60    # fuzz every target for 60 s
```

The crate depends on no other Paperust repository and builds on its own, without the sibling
checkouts. If the shared Cargo configuration is installed in the parent directory, Cargo loads
its patches, so the other checkouts must then be present; see
[Development setup](https://github.com/paperust/paperust#development-setup) and
[Library repositories](https://paperust-site.paperust.workers.dev/developers/building/#library-repositories).
Its tests read only its own `testdata`. paperust-gfx and paperust-app read the images and frames
of this repository through `PAPERUST_IMAGE_DIR`.

CI (`.github/workflows/check.yaml`) runs `nix develop -c just check` on this checkout alone,
without the sibling checkouts.

## Test data

- `testdata/images`: BMPs, JPEGs and PNGs made by `tools/gen_images.py` (run it in the dev shell,
  which has Pillow: `nix develop -c python3 tools/gen_images.py`). They cover every input path:
  three BMP layouts, every JPEG sampling at sizes that are no multiple of the MCU, grayscale,
  EXIF, restart markers, progressive files, every PNG color type and depth, transparency,
  interlacing, and damaged, truncated and oversized files. The BMPs and PNGs are byte-stable;
  the JPEGs depend on the libjpeg in Pillow and are committed.
- `testdata/images/progressive-fixtures`: progressive JPEGs made with libjpeg-turbo and their
  decoded luma (`.y.pgm`), the fixtures of the C++ `ProgressiveJpegTest`.
- `testdata/golden/images`: snapshots of the conversions with progressive JPEG on:
  `<name>.1bit.bmp` and `<name>.2bit.bmp`, cover thumbnails (`<name>.thumb<W>x<H>.bmp`),
  `results.txt` with the conversions that succeed, and `images_*.pbm`, scenes of converted
  bitmaps drawn by the renderer of paperust-gfx.

`tests/snapshots.rs` runs 90 conversions and compares the output byte for byte, or checks that a
conversion fails where `results.txt` says so, and compares the thumbnails. `tests/cases.rs` and
`tests/progressive.rs` hold the cases of the C++ unit tests of the bitmap helpers, BMP conversion
and progressive JPEG. The `images_*.pbm` frames are the reference of `tests/images.rs` in
paperust-gfx.

The snapshots were first made by a C++ oracle on the code of
[PapyriX](https://github.com/bigbag/papyrix-reader) (its program is in the history of this
repository) and are now the project's own, with no generator in the tree (architecture review,
D2). A change that alters the output updates them on purpose: `nix develop -c just bless` writes
the current output over the snapshots of this repository, and `just bless` in paperust rewrites
the `images_*.pbm` frames here through `PAPERUST_IMAGE_DIR`.

## Fuzzing

`fuzz/` is a separate cargo-fuzz workspace with four targets: `jpeg` (the baseline decoder alone,
`convert_jpeg` at two sizes and `convert_image` with progressive JPEG on), `png` (`convert_png`
at full size and scaled), `bmp` (`BmpReader` row by row, and `convert_bmp` at two sizes with
every dithering, within the default budget and within 8 KiB) and `pipeline` (rows of any size
through the pipeline to any target size, with every dithering, tone and linear light: the
output must be a complete BMP of the size announced).

```sh
nix develop -c just fuzz-all 120  # every target for 120 s, as the CI is to run them
nix develop -c just fuzz          # every target for 300 s, in parallel
nix develop -c just fuzz 60 png   # the named targets for 60 s
```

The recipe runs `cargo fuzz` on the stable `rustc` of the dev shell (`RUSTC_BOOTSTRAP=1`),
without a sanitizer, with `-rss_limit_mb=256` and `-timeout=10`. The test images seed both
targets; new inputs go to `fuzz/corpus/<target>`, findings to `fuzz/artifacts/<target>`, logs
to `fuzz/logs`.

## Paperust dependencies

Depends on no other Paperust repository.

Used by [paperust-gfx](https://github.com/paperust/paperust/tree/main/crates/paperust-gfx),
[paperust-ui](https://github.com/paperust/paperust/tree/main/crates/paperust-ui) and
[paperust-app](https://github.com/paperust/paperust/tree/main/crates/paperust-app) (normal dependencies), and by
[paperust-net](https://github.com/paperust/paperust-net) (dev dependency).

## Documentation

- [Architecture: repositories](https://paperust-site.paperust.workers.dev/developers/architecture/#repositories)
- [Architecture: memory](https://paperust-site.paperust.workers.dev/developers/architecture/#memory)
- [Features: reading](https://paperust-site.paperust.workers.dev/features/#reading)
- [Compared with other firmwares: images](https://paperust-site.paperust.workers.dev/differences/#images)
- [Verification: snapshots](https://paperust-site.paperust.workers.dev/developers/verification/#snapshots)
  and [fuzzing](https://paperust-site.paperust.workers.dev/developers/verification/#fuzzing)
- [License: third-party code](https://paperust-site.paperust.workers.dev/license/#third-party-code)
- [Building: library repositories](https://paperust-site.paperust.workers.dev/developers/building/#library-repositories)

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. It contains code derived from PapyriX
(https://github.com/bigbag/papyrix-reader, MIT, Copyright (c) 2026 Pavel Liashkov); see
[NOTICE](NOTICE). The PNG decoder is derived from pngle 1.0.2 (MIT, kikuchan), the baseline JPEG
decoder from picojpeg (public domain, Rich Geldreich).
