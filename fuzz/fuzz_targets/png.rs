#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use paperust_image::{ConvertConfig, MemoryBudget, convert_png};

// A PNG from the card, converted at full size and scaled, within three budgets.
fuzz_target!(|data: &[u8]| {
    for (max_width, max_height, one_bit) in [(0, 0, false), (37, 23, true)] {
        let config = ConvertConfig { progressive_jpeg: false, ..ConvertConfig::new(max_width, max_height, one_bit) };
        let _ = convert_png(Cursor::new(data), &mut std::io::sink(), &config, &mut || false);
    }
    // Within a budget that refuses most headers, and within the X4 Pro's.
    for budget in [MemoryBudget::new(8 * 1024, 2048, 3072), MemoryBudget::new(1 << 20, 8192, 8192)] {
        let config = ConvertConfig { budget, ..ConvertConfig::new(120, 90, true) };
        let _ = convert_png(Cursor::new(data), &mut std::io::sink(), &config, &mut || false);
    }
});
