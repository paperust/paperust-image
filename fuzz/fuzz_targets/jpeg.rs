#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use paperust_image::{ConvertConfig, JpegDecoder, MemoryBudget, convert_image, convert_jpeg};

/// MCUs decoded directly; the converter refuses images over its budget.
const MAX_MCUS: usize = 20_000;

// A JPEG from the card: the baseline decoder alone, its conversion at two sizes, and the
// conversion by kind (baseline or progressive) as on the X4 Pro.
fuzz_target!(|data: &[u8]| {
    if let Ok(mut decoder) = JpegDecoder::new(Cursor::new(data)) {
        for _ in 0..MAX_MCUS {
            if decoder.decode_mcu().is_err() {
                break;
            }
        }
    }
    for (max_width, max_height, one_bit) in [(0, 0, false), (41, 29, true)] {
        let config = ConvertConfig::new(max_width, max_height, one_bit);
        let _ = convert_jpeg(Cursor::new(data), &mut std::io::sink(), &config, &mut || false);
    }
    let config = ConvertConfig::new(120, 90, false);
    let _ = convert_image(Cursor::new(data), &mut std::io::sink(), &config, &mut || false);
    // Within a budget that refuses most frames, and within the X4 Pro's.
    for budget in [MemoryBudget::new(8 * 1024, 2048, 3072), MemoryBudget::new(1 << 20, 8192, 8192)] {
        let config = ConvertConfig { budget, ..ConvertConfig::new(120, 90, true) };
        let _ = convert_image(Cursor::new(data), &mut std::io::sink(), &config, &mut || false);
    }
});
