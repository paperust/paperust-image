#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use paperust_image::{ConvertConfig, JpegDecoder, convert_jpeg};

/// MCUs decoded directly; the converter itself refuses images over 2048 x 3072.
const MAX_MCUS: usize = 20_000;

// A JPEG from the card: the decoder alone, then the conversion at two sizes.
fuzz_target!(|data: &[u8]| {
    if let Ok(mut decoder) = JpegDecoder::new(Cursor::new(data)) {
        for _ in 0..MAX_MCUS {
            if decoder.decode_mcu().is_err() {
                break;
            }
        }
    }
    for (max_width, max_height, one_bit) in [(0, 0, false), (41, 29, true)] {
        let config = ConvertConfig { max_width, max_height, one_bit };
        let _ = convert_jpeg(Cursor::new(data), &mut std::io::sink(), &config, &mut || false);
    }
});
