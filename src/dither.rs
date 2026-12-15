//! Gray conversion, tone adjustment, quantization and error-diffusion dithering, derived from
//! `BitmapHelpers` of the C++ firmware. The constants are tuned to the panel.

/// Gray level of a colour: BT.601 luma in fixed point, `(77 * r + 150 * g + 29 * b) >> 8`. The
/// weights add up to 256, so white stays 255 and every gray `(v, v, v)` stays `v`.
pub fn luminance(r: u8, g: u8, b: u8) -> u8 {
    // At most 256 * 255 >> 8 = 255, so the narrowing is exact.
    ((77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8) as u8
}

/// Contrast factor 1.35 in hundredths: `(int)(1.35f * 100)` in C++.
const CONTRAST_PERCENT: i32 = 135;

/// The tone curve every image goes through before it is quantized: contrast around the middle
/// gray. (The C++ code also has brightness and gamma steps, switched off.)
pub fn adjust_pixel(gray: i32) -> i32 {
    ((gray - 128) * CONTRAST_PERCENT / 100 + 128).clamp(0, 255)
}

/// Four levels without dithering, thresholds tuned to the panel.
pub fn quantize_simple(gray: i32) -> u8 {
    match gray {
        ..45 => 0,
        45..70 => 1,
        70..140 => 2,
        _ => 3,
    }
}

/// Black or white without dithering.
pub fn quantize_1bit(gray: i32) -> u8 {
    u8::from(gray >= 128)
}

/// Three rows of error with two guard cells on each side: the current row, the next and the one
/// after. Error spreads to six neighbours, an eighth each, so a quarter of it is dropped:
///
/// ```text
///     X  1/8 1/8
/// 1/8 1/8 1/8
///     1/8
/// ```
struct AtkinsonRows {
    width: usize,
    rows: [Vec<i16>; 3],
}

impl AtkinsonRows {
    fn new(width: usize) -> Self {
        Self { width, rows: [vec![0; width + 4], vec![0; width + 4], vec![0; width + 4]] }
    }

    fn pending(&self, x: usize) -> i32 {
        i32::from(self.rows[0][x + 2])
    }

    /// C++ adds into `int16_t` cells; the wrap is kept, though real images never reach it.
    fn spread(&mut self, x: usize, error: i32) {
        let error = error as i16;
        for (row, cell) in [(0, x + 3), (0, x + 4), (1, x + 1), (1, x + 2), (1, x + 3), (2, x + 2)] {
            self.rows[row][cell] = self.rows[row][cell].wrapping_add(error);
        }
    }

    fn next_row(&mut self) {
        self.rows.rotate_left(1);
        self.rows[2].fill(0);
    }

    fn reset(&mut self) {
        for row in &mut self.rows {
            row.fill(0);
        }
    }
}

/// Atkinson dithering to the four panel levels. Takes adjusted gray, returns the level 0–3.
pub struct AtkinsonDitherer {
    rows: AtkinsonRows,
}

impl AtkinsonDitherer {
    pub fn new(width: usize) -> Self {
        Self { rows: AtkinsonRows::new(width) }
    }

    /// The level of the pixel at column `x` (below the width given at creation).
    pub fn process_pixel(&mut self, gray: i32, x: usize) -> u8 {
        debug_assert!(x < self.rows.width);
        let adjusted = (gray + self.rows.pending(x)).clamp(0, 255);
        // Levels and the gray each stands for are tuned to the panel, not evenly spaced.
        let (level, value) = match adjusted {
            ..30 => (0, 15),
            30..50 => (1, 30),
            50..140 => (2, 80),
            _ => (3, 210),
        };
        self.rows.spread(x, (adjusted - value) >> 3);
        level
    }

    pub fn next_row(&mut self) {
        self.rows.next_row();
    }

    pub fn reset(&mut self) {
        self.rows.reset();
    }
}

/// Atkinson dithering to black (0) and white (1).
pub struct Atkinson1BitDitherer {
    rows: AtkinsonRows,
}

impl Atkinson1BitDitherer {
    pub fn new(width: usize) -> Self {
        Self { rows: AtkinsonRows::new(width) }
    }

    /// The bit of a pixel from raw gray; applies [`adjust_pixel`] first.
    pub fn process_pixel(&mut self, gray: i32, x: usize) -> u8 {
        self.process_pixel_without_adjustment(adjust_pixel(gray), x)
    }

    pub fn process_pixel_without_adjustment(&mut self, gray: i32, x: usize) -> u8 {
        debug_assert!(x < self.rows.width);
        let adjusted = (gray.clamp(0, 255) + self.rows.pending(x)).clamp(0, 255);
        let bit = u8::from(adjusted >= 128);
        let value = if bit == 1 { 255 } else { 0 };
        self.rows.spread(x, (adjusted - value) >> 3);
        bit
    }

    pub fn next_row(&mut self) {
        self.rows.next_row();
    }

    pub fn reset(&mut self) {
        self.rows.reset();
    }
}
