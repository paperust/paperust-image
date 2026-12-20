#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use paperust_image::{BmpReader, ConvertConfig, Dither, MemoryBudget, convert_bmp};

// A BMP from the card: its rows read as the renderer reads them, and its conversion at two sizes,
// with each dithering, within the default budget and a small one.
fuzz_target!(|data: &[u8]| {
    if let Ok(mut reader) = BmpReader::new(Cursor::new(data), true) {
        let mut out = vec![0u8; (reader.width() as usize).div_ceil(4)];
        let mut raw = vec![0u8; reader.row_bytes()];
        for row in 0..reader.height().min(64) {
            if reader.read_row(&mut out, &mut raw, row).is_err() {
                break;
            }
        }
    }
    let dither = [Dither::Atkinson, Dither::FloydSteinberg, Dither::Ordered][data.len() % 3];
    for (max_width, max_height, one_bit, bytes) in [(0, 0, false, 120 * 1024), (37, 23, true, 8 * 1024)] {
        let config = ConvertConfig {
            dither,
            budget: MemoryBudget { bytes, ..MemoryBudget::DEFAULT },
            ..ConvertConfig::new(max_width, max_height, one_bit)
        };
        let _ = convert_bmp(Cursor::new(data), &mut std::io::sink(), &config, &mut || false);
    }
});
