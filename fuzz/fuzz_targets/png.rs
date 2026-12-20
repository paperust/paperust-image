#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use paperust_image::{ConvertConfig, convert_png};

// A PNG from the card, converted at full size and scaled.
fuzz_target!(|data: &[u8]| {
    for (max_width, max_height, one_bit) in [(0, 0, false), (37, 23, true)] {
        let config = ConvertConfig { max_width, max_height, one_bit, progressive_jpeg: false, ..ConvertConfig::default() };
        let _ = convert_png(Cursor::new(data), &mut std::io::sink(), &config, &mut || false);
    }
});
