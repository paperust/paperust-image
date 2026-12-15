//! Compares conversions with their snapshots.
//!
//! `testdata/golden/images` holds the conversions of `testdata/images` and the cover thumbnails
//! reduced from some of them, and `results.txt` lists which conversions succeed. They were made
//! once by the C++ converters of PapyriX and are the project's own snapshots now. With the
//! environment variable `PAPERUST_BLESS` set to anything but an empty string (`just bless`), the
//! tests write their output over the snapshots instead of comparing.

use std::io::Cursor;
use std::path::PathBuf;

use paperust_image::{ConvertConfig, convert_image};

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata")).join(path)
}

fn blessing() -> bool {
    std::env::var_os("PAPERUST_BLESS").is_some_and(|bless| !bless.is_empty())
}

/// Compares an output with its snapshot `testdata/golden/images/<name>.bmp`, or writes it there
/// when blessing.
fn assert_snapshot(name: &str, actual: &[u8]) {
    let path = testdata(&format!("golden/images/{name}.bmp"));
    if blessing() {
        std::fs::write(&path, actual).unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
        return;
    }
    let expected = std::fs::read(&path).unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    if let Some(at) = actual.iter().zip(&expected).position(|(a, e)| a != e) {
        panic!(
            "{name}: first difference at byte {at}: {} instead of {} (`just bless` rewrites the snapshot)",
            actual[at], expected[at]
        );
    }
    assert_eq!(actual.len(), expected.len(), "{name}: size (`just bless` rewrites the snapshot)");
}

/// The conversions of the snapshots, in the order of `results.txt`: input, output, maximum
/// width and height, one bit.
const CONVERSIONS: [(&str, &str, i32, i32, bool); 90] = [
    ("photo24.bmp", "photo24.1bit", 150, 100, true),
    ("photo24.bmp", "photo24.2bit", 150, 100, false),
    ("palette8.bmp", "palette8.1bit", 150, 100, true),
    ("palette8.bmp", "palette8.2bit", 150, 100, false),
    ("rgba32.bmp", "rgba32.1bit", 150, 100, true),
    ("rgba32.bmp", "rgba32.2bit", 150, 100, false),
    ("photo24.bmp", "photo24.full.1bit", 0, 0, true),
    ("photo24.bmp", "photo24.full.2bit", 0, 0, false),
    ("jpeg444.jpg", "jpeg444.1bit", 150, 100, true),
    ("jpeg444.jpg", "jpeg444.2bit", 0, 0, false),
    ("jpeg422.jpg", "jpeg422.1bit", 0, 0, true),
    ("jpeg422.jpg", "jpeg422.2bit", 150, 100, false),
    ("jpeg420.jpg", "jpeg420.1bit", 150, 100, true),
    ("jpeg420.jpg", "jpeg420.2bit", 0, 0, false),
    ("jpeg_gray.jpg", "jpeg_gray.1bit", 0, 0, true),
    ("jpeg_gray.jpg", "jpeg_gray.2bit", 100, 100, false),
    ("jpeg_exif.jpg", "jpeg_exif.2bit", 150, 100, false),
    ("jpeg_restart.jpg", "jpeg_restart.1bit", 0, 0, true),
    ("jpeg_restart.jpg", "jpeg_restart.2bit", 120, 90, false),
    ("jpeg_truncated.jpg", "jpeg_truncated.2bit", 0, 0, false),
    ("jpeg_corrupt.jpg", "jpeg_corrupt.2bit", 0, 0, false),
    ("jpeg_too_wide.jpg", "jpeg_too_wide.2bit", 0, 0, false),
    ("jpeg_progressive.jpg", "jpeg_progressive.2bit", 0, 0, false),
    ("jpeg_progressive.jpg", "jpeg_progressive.1bit", 150, 100, true),
    ("jpeg_progressive.jpg", "jpeg_progressive.full.2bit", 1000, 1000, false),
    ("jpeg_progressive444.jpg", "jpeg_progressive444.2bit", 150, 100, false),
    ("jpeg_progressive422.jpg", "jpeg_progressive422.1bit", 120, 120, true),
    ("jpeg_progressive_gray.jpg", "jpeg_progressive_gray.2bit", 300, 300, false),
    ("jpeg_progressive_restart.jpg", "jpeg_progressive_restart.2bit", 150, 100, false),
    ("jpeg_progressive_small.jpg", "jpeg_progressive_small.2bit", 100, 100, false),
    ("jpeg_progressive_truncated.jpg", "jpeg_progressive_truncated.2bit", 150, 100, false),
    ("png_gray8.png", "png_gray8.2bit", 0, 0, false),
    ("png_gray8.png", "png_gray8.1bit", 100, 60, true),
    ("png_gray1.png", "png_gray1.2bit", 0, 0, false),
    ("png_gray4.png", "png_gray4.2bit", 100, 100, false),
    ("png_gray16.png", "png_gray16.2bit", 0, 0, false),
    ("png_rgb.png", "png_rgb.2bit", 150, 100, false),
    ("png_rgb.png", "png_rgb.1bit", 0, 0, true),
    ("png_rgba.png", "png_rgba.2bit", 0, 0, false),
    ("png_gray_alpha.png", "png_gray_alpha.2bit", 0, 0, false),
    ("png_palette.png", "png_palette.2bit", 0, 0, false),
    ("png_palette.png", "png_palette.1bit", 90, 90, true),
    ("png_gray_trns.png", "png_gray_trns.2bit", 0, 0, false),
    ("png_rgb_trns.png", "png_rgb_trns.2bit", 0, 0, false),
    ("png_interlaced.png", "png_interlaced.2bit", 0, 0, false),
    ("png_truncated.png", "png_truncated.2bit", 0, 0, false),
    ("png_too_wide.png", "png_too_wide.2bit", 0, 0, false),
    ("png_gray2.png", "png_gray2.2bit", 0, 0, false),
    ("png_gray2.png", "png_gray2.1bit", 60, 40, true),
    ("png_rgb16.png", "png_rgb16.2bit", 0, 0, false),
    ("png_rgba16.png", "png_rgba16.2bit", 0, 0, false),
    ("png_rgba16.png", "png_rgba16.1bit", 40, 30, true),
    ("png_gray_alpha16.png", "png_gray_alpha16.2bit", 0, 0, false),
    ("png_palette1.png", "png_palette1.2bit", 0, 0, false),
    ("png_palette2.png", "png_palette2.2bit", 0, 0, false),
    ("png_palette8.png", "png_palette8.2bit", 0, 0, false),
    ("png_palette8.png", "png_palette8.1bit", 50, 50, true),
    ("png_trns_before_plte.png", "png_trns_before_plte.2bit", 0, 0, false),
    ("png_gray16_trns.png", "png_gray16_trns.2bit", 0, 0, false),
    ("png_rgb16_trns.png", "png_rgb16_trns.2bit", 0, 0, false),
    ("png_gray4_trns.png", "png_gray4_trns.2bit", 0, 0, false),
    ("png_plte_rgb.png", "png_plte_rgb.2bit", 0, 0, false),
    ("png_gama.png", "png_gama.2bit", 0, 0, false),
    ("png_split_idat.png", "png_split_idat.2bit", 0, 0, false),
    ("png_stored.png", "png_stored.2bit", 150, 100, false),
    ("png_fixed.png", "png_fixed.2bit", 150, 100, false),
    ("png_no_iend.png", "png_no_iend.2bit", 0, 0, false),
    ("png_trailing.png", "png_trailing.2bit", 0, 0, false),
    ("png_one_pixel.png", "png_one_pixel.2bit", 0, 0, false),
    ("png_one_pixel.png", "png_one_pixel.1bit", 0, 0, true),
    ("png_largest.png", "png_largest.1bit", 150, 100, true),
    ("png_bomb.png", "png_bomb.2bit", 0, 0, false),
    ("png_zlib_trailing_short.png", "png_zlib_trailing_short.2bit", 0, 0, false),
    ("png_zlib_trailing_long.png", "png_zlib_trailing_long.2bit", 0, 0, false),
    ("png_crc.png", "png_crc.2bit", 0, 0, false),
    ("png_crc_iend.png", "png_crc_iend.2bit", 0, 0, false),
    ("png_adler.png", "png_adler.2bit", 0, 0, false),
    ("png_filter.png", "png_filter.2bit", 0, 0, false),
    ("png_index.png", "png_index.2bit", 0, 0, false),
    ("png_zero_idat.png", "png_zero_idat.2bit", 0, 0, false),
    ("png_huge.png", "png_huge.2bit", 0, 0, false),
    ("png_too_tall.png", "png_too_tall.2bit", 0, 0, false),
    ("png_depth.png", "png_depth.2bit", 0, 0, false),
    ("png_color_type.png", "png_color_type.2bit", 0, 0, false),
    ("png_compression.png", "png_compression.2bit", 0, 0, false),
    ("png_no_plte.png", "png_no_plte.2bit", 0, 0, false),
    ("png_gama_long.png", "png_gama_long.2bit", 0, 0, false),
    ("png_cut_stream.png", "png_cut_stream.2bit", 0, 0, false),
    ("png_trns_rgba.png", "png_trns_rgba.2bit", 0, 0, false),
    ("png_interlaced_rgb16.png", "png_interlaced_rgb16.2bit", 0, 0, false),
];

/// Converts `input` of `testdata/images` as the snapshot `output` is made.
fn convert(input: &str, max_width: i32, max_height: i32, one_bit: bool) -> Result<Vec<u8>, String> {
    let source = std::fs::read(testdata(&format!("images/{input}"))).unwrap();
    let mut out = Vec::new();
    let config = ConvertConfig { max_width, max_height, one_bit, progressive_jpeg: true };
    convert_image(Cursor::new(source), &mut out, &config, &mut || false).map_err(|error| format!("{error:?}"))?;
    Ok(out)
}

#[test]
fn conversions_match_their_snapshots() {
    let results_path = testdata("golden/images/results.txt");
    let mut results = String::new();
    for (input, output, max_width, max_height, one_bit) in CONVERSIONS {
        let result = convert(input, max_width, max_height, one_bit);
        results.push_str(&format!("{output} {}\n", if result.is_ok() { "ok" } else { "failed" }));
        if let Ok(actual) = result {
            assert_snapshot(output, &actual);
        } else if blessing() {
            let stale = testdata(&format!("golden/images/{output}.bmp"));
            if stale.exists() {
                std::fs::remove_file(&stale).unwrap();
            }
        }
    }
    if blessing() {
        std::fs::write(&results_path, results).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&results_path).unwrap();
    for (actual, expected) in results.lines().zip(expected.lines()) {
        assert_eq!(actual, expected, "results.txt (`just bless` rewrites it)");
    }
    assert_eq!(results.lines().count(), expected.lines().count(), "results.txt: number of lines");
}

/// The cover reductions of the snapshots: the conversion that makes the cover, and the size.
const REDUCTIONS: [(&str, i32, i32); 6] = [
    ("photo24.full.1bit", 77, 50),
    ("jpeg_gray.1bit", 128, 65),
    ("jpeg422.1bit", 201, 1),
    ("png_rgb.1bit", 179, 119),
    ("jpeg422.1bit", 33, 149),
    ("photo24.full.1bit", 180, 120),
];

#[test]
fn cover_thumbnails_match_their_snapshots() {
    for (source, width, height) in REDUCTIONS {
        // The cover is converted here rather than read from its snapshot, which a concurrent
        // `just bless` may be rewriting.
        let (input, _, max_width, max_height, one_bit) =
            CONVERSIONS.into_iter().find(|conversion| conversion.1 == source).expect("a listed conversion");
        let cover = convert(input, max_width, max_height, one_bit).unwrap_or_else(|error| panic!("{source}: {error}"));
        let mut bitmap = paperust_image::BmpReader::new(Cursor::new(cover), false).unwrap();
        assert!(paperust_image::is_packed_cover(&bitmap, 0, 0), "{source} is a packed cover");
        let mut actual = Vec::new();
        paperust_image::reduce_packed_cover(&mut bitmap, &mut actual, width, height, &mut || false).unwrap();
        assert_snapshot(&format!("{source}.thumb{width}x{height}"), &actual);
    }
}
