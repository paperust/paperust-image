//! Compares conversions with the C++ converters.
//!
//! `just oracle images` converts `testdata/images` with `ImageConverterFactory` of the C++
//! firmware, built for the X4 Pro (progressive JPEG on), into `testdata/golden/images` and lists in `results.txt` which conversions
//! succeeded. The same conversions here must give the same bytes, or fail where C++ failed.

use std::io::Cursor;
use std::path::PathBuf;

use paperust_image::{ConvertConfig, convert_image};

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata")).join(path)
}

/// The conversions of the oracle (`CONVERSIONS` in `tools/oracle/image/main.cpp`): input,
/// output, maximum width and height, one bit.
const CONVERSIONS: [(&str, &str, i32, i32, bool); 31] = [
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
];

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
