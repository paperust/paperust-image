//! Compares conversions with the C++ converter.
//!
//! `just oracle images` converts `testdata/images` with `ImageConverterFactory` of the C++
//! firmware into `testdata/golden/images`; the same conversions here must give the same bytes.

use std::io::Cursor;
use std::path::PathBuf;

use paperust_image::{ConvertConfig, convert_bmp};

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata")).join(path)
}

/// The conversions of the oracle (`CONVERSIONS` in `tools/oracle/gfx/main.cpp`).
const CONVERSIONS: [(&str, &str, i32, i32, bool); 8] = [
    ("photo24", "photo24.1bit", 150, 100, true),
    ("photo24", "photo24.2bit", 150, 100, false),
    ("palette8", "palette8.1bit", 150, 100, true),
    ("palette8", "palette8.2bit", 150, 100, false),
    ("rgba32", "rgba32.1bit", 150, 100, true),
    ("rgba32", "rgba32.2bit", 150, 100, false),
    ("photo24", "photo24.full.1bit", 0, 0, true),
    ("photo24", "photo24.full.2bit", 0, 0, false),
];

#[test]
fn conversions_match_cpp_byte_for_byte() {
    for (input, output, max_width, max_height, one_bit) in CONVERSIONS {
        let source = std::fs::read(testdata(&format!("images/{input}.bmp"))).unwrap();
        let expected = std::fs::read(testdata(&format!("golden/images/{output}.bmp"))).unwrap();
        let mut actual = Vec::new();
        let config = ConvertConfig { max_width, max_height, one_bit };
        convert_bmp(Cursor::new(source), &mut actual, &config, &mut || false).unwrap();
        assert_eq!(actual.len(), expected.len(), "{output}: size");
        if let Some(at) = actual.iter().zip(&expected).position(|(a, e)| a != e) {
            panic!("{output}: first difference at byte {at}: {} instead of {}", actual[at], expected[at]);
        }
    }
}
