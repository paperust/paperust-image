//! Compares conversions with the C++ converters.
//!
//! `testdata/golden/images` holds the conversions of `testdata/images` made once by
//! `ImageConverterFactory` of the C++ firmware, built for the X4 Pro (progressive JPEG on), and
//! `results.txt` lists which conversions succeeded; they are frozen snapshots now. The same
//! conversions here must give the same bytes, or fail where C++ failed.

use std::io::Cursor;
use std::path::PathBuf;

use paperust_image::{ConvertConfig, convert_image};

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata")).join(path)
}

/// The conversions of the snapshots (`CONVERSIONS` of the C++ program that made them): input,
/// output, maximum width and height, one bit.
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

/// Conversions where the port refuses what C++ converts, on purpose: C++ treats each Adam7
/// pass of an interlaced PNG as rows and writes them with stale row memory, so its output is
/// garbage; the port says "unsupported" instead.
const REFUSED_ON_PURPOSE: [&str; 2] = ["png_interlaced.2bit", "png_interlaced_rgb16.2bit"];

#[test]
fn conversions_match_cpp_byte_for_byte() {
    let results = std::fs::read_to_string(testdata("golden/images/results.txt")).unwrap();
    assert_eq!(results.lines().count(), CONVERSIONS.len(), "the oracle ran the same conversions");
    for ((input, output, max_width, max_height, one_bit), line) in CONVERSIONS.into_iter().zip(results.lines()) {
        let (name, outcome) = line.split_once(' ').unwrap();
        assert_eq!(name, output, "results.txt order");
        let source = std::fs::read(testdata(&format!("images/{input}"))).unwrap();
        let mut actual = Vec::new();
        let config = ConvertConfig { max_width, max_height, one_bit, progressive_jpeg: true };
        let result = convert_image(Cursor::new(source), &mut actual, &config, &mut || false);
        if REFUSED_ON_PURPOSE.contains(&output) {
            assert!(matches!(result, Err(paperust_image::ConvertError::Unsupported)), "{output}: {result:?}");
            continue;
        }
        if outcome == "failed" {
            assert!(result.is_err(), "{output}: C++ refused it, Rust converted it");
            continue;
        }
        result.unwrap_or_else(|error| panic!("{output}: {error:?}"));
        let expected = std::fs::read(testdata(&format!("golden/images/{output}.bmp"))).unwrap();
        assert_eq!(actual.len(), expected.len(), "{output}: size");
        if let Some(at) = actual.iter().zip(&expected).position(|(a, e)| a != e) {
            panic!("{output}: first difference at byte {at}: {} instead of {}", actual[at], expected[at]);
        }
    }
}

/// The cover reductions of the snapshots (`REDUCTIONS` of the C++ program that made them).
const REDUCTIONS: [(&str, i32, i32); 6] = [
    ("photo24.full.1bit", 77, 50),
    ("jpeg_gray.1bit", 128, 65),
    ("jpeg422.1bit", 201, 1),
    ("png_rgb.1bit", 179, 119),
    ("jpeg422.1bit", 33, 149),
    ("photo24.full.1bit", 180, 120),
];

#[test]
fn cover_thumbnails_match_cpp_byte_for_byte() {
    for (source, width, height) in REDUCTIONS {
        let cover = std::fs::read(testdata(&format!("golden/images/{source}.bmp"))).unwrap();
        let mut bitmap = paperust_image::BmpReader::new(Cursor::new(cover), false).unwrap();
        assert!(paperust_image::is_packed_cover(&bitmap, 0, 0), "{source} is a packed cover");
        let mut actual = Vec::new();
        paperust_image::reduce_packed_cover(&mut bitmap, &mut actual, width, height, &mut || false).unwrap();
        let name = format!("{source}.thumb{width}x{height}");
        let expected = std::fs::read(testdata(&format!("golden/images/{name}.bmp"))).unwrap();
        assert_eq!(actual.len(), expected.len(), "{name}: size");
        if let Some(at) = actual.iter().zip(&expected).position(|(a, e)| a != e) {
            panic!("{name}: first difference at byte {at}: {} instead of {}", actual[at], expected[at]);
        }
    }
}
